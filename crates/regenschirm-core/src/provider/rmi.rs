//! Royal Meteorological Institute of Belgium (RMI / KMI) client.
//!
//! Supplies automatic weather station observations (`aws:aws_10min`) and daily
//! history (`aws:aws_1day`) from the open AWS GeoServer WFS, plus the hourly
//! forecast from Open-Meteo. Warnings use the shared MeteoAlarm Belgium feed.
//! Station pressure is reduced to mean sea level with the station altitude.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, HistoryHandler, StationMarkersHandler, WeatherHandler};
use crate::api::{
    ApiResult, CurrentResponse, CurrentWeather, WeatherRecord, WeatherResponse, WeatherSource,
    get_json_url_limited,
};
use crate::provider::ProviderId;
use chrono::{Duration, NaiveDate, Utc};
use serde::Deserialize;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration as StdDuration, Instant};

const WFS: &str = "https://opendata.meteo.be/geoserver/aws/ows";
const BODY_LIMIT: u64 = 4 * 1024 * 1024;
const STATION_TTL: StdDuration = StdDuration::from_secs(24 * 3600);

#[derive(Clone, Deserialize)]
struct FeatureCollection<T> {
    #[serde(default)]
    features: Vec<Feature<T>>,
}

#[derive(Clone, Deserialize)]
struct Feature<T> {
    #[serde(default)]
    geometry: Geometry,
    #[serde(default)]
    properties: T,
}

#[derive(Clone, Default, Deserialize)]
struct Geometry {
    #[serde(default)]
    coordinates: Vec<f64>,
}

#[derive(Clone, Default, Deserialize)]
struct StationProps {
    #[serde(default)]
    code: i64,
    #[serde(default)]
    name: String,
    #[serde(default)]
    date_end: Option<serde_json::Value>,
    #[serde(default)]
    altitude: Option<f64>,
}

#[derive(Clone)]
struct Station {
    code: i64,
    name: String,
    lat: f64,
    lon: f64,
    altitude: Option<f64>,
}

static STATIONS: OnceLock<Mutex<Option<(Instant, Vec<Station>)>>> = OnceLock::new();

/// Keep active stations (`date_end` is set for closed sites); GeoJSON
/// coordinates are `[lon, lat]`.
fn parse_stations(resp: FeatureCollection<StationProps>) -> Vec<Station> {
    resp.features
        .into_iter()
        .filter_map(|f| {
            let p = f.properties;
            if p.date_end.is_some() || p.code <= 0 || p.name.trim().is_empty() {
                return None;
            }
            let (lon, lat) = (*f.geometry.coordinates.first()?, *f.geometry.coordinates.get(1)?);
            if !lat.is_finite() || !lon.is_finite() {
                return None;
            }
            Some(Station {
                code: p.code,
                name: p.name.trim().to_string(),
                lat,
                lon,
                altitude: p.altitude.filter(|v| v.is_finite()),
            })
        })
        .collect()
}

fn load_stations() -> ApiResult<Vec<Station>> {
    let cell = STATIONS.get_or_init(|| Mutex::new(None));
    if let Some((at, list)) = cell.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if at.elapsed() < STATION_TTL {
            return Ok(list.clone());
        }
    }
    let params = [
        ("service", "WFS".to_string()),
        ("version", "2.0.0".to_string()),
        ("request", "GetFeature".to_string()),
        ("typeNames", "aws:aws_station".to_string()),
        ("outputFormat", "application/json".to_string()),
    ];
    let resp: FeatureCollection<StationProps> = get_json_url_limited(WFS, &params, BODY_LIMIT)?;
    let list = parse_stations(resp);
    if list.is_empty() {
        return Err("no active RMI AWS stations".to_string());
    }
    *cell.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), list.clone()));
    Ok(list)
}

/// Stations within 80 km, sorted by distance (used as fallback candidates when
/// the closest station reports only sparse values).
fn nearest_stations(stations: &[Station], lat: f64, lon: f64) -> Vec<(f64, Station)> {
    let mut list: Vec<(f64, Station)> = stations
        .iter()
        .map(|s| (crate::pollen::distance_km(lat, lon, s.lat, s.lon), s.clone()))
        .filter(|(d, _)| *d <= 80.0)
        .collect();
    list.sort_by(|a, b| a.0.total_cmp(&b.0));
    list
}

fn nearest_station(stations: &[Station], lat: f64, lon: f64) -> Option<(f64, Station)> {
    nearest_stations(stations, lat, lon).into_iter().next()
}

fn local_timestamp(raw: &str, lat: f64, lon: f64) -> String {
    if crate::api::parse_ts(raw).is_some() {
        crate::provider::to_local_rfc3339(raw, ProviderId::Rmi, lat, lon)
    } else {
        crate::provider::to_local_dt(Utc::now(), ProviderId::Rmi, lat, lon).to_rfc3339()
    }
}

// ---- current observations (10-minute WFS) ----

#[derive(Default, Deserialize)]
struct ReadingProps {
    #[serde(default)]
    code: i64,
    #[serde(default)]
    timestamp: String,
    #[serde(default)]
    precip_quantity: Option<f64>,
    #[serde(default)]
    temp_dry_shelter_avg: Option<f64>,
    #[serde(default)]
    wind_speed_10m: Option<f64>,
    #[serde(default)]
    wind_speed_avg_30m: Option<f64>,
    #[serde(default)]
    wind_direction: Option<f64>,
    #[serde(default)]
    wind_gusts_speed: Option<f64>,
    #[serde(default)]
    humidity_rel_shelter_avg: Option<f64>,
    #[serde(default)]
    pressure: Option<f64>,
}

/// Append the common GeoServer WFS GetFeature parameters plus a `CQL_FILTER`.
fn cql(params: &mut Vec<(&'static str, String)>, filter: String) {
    params.push(("service", "WFS".to_string()));
    params.push(("version", "2.0.0".to_string()));
    params.push(("request", "GetFeature".to_string()));
    params.push(("outputFormat", "application/json".to_string()));
    params.push(("CQL_FILTER", filter));
}

fn current_from_reading(
    props: ReadingProps,
    station: &Station,
    dist_km: f64,
    lat: f64,
    lon: f64,
) -> CurrentResponse {
    let timestamp = local_timestamp(&props.timestamp, lat, lon);
    // precip_quantity is a 10-minute accumulation; scale it to an hourly rate.
    let precipitation_60 = props.precip_quantity.map(|v| v * 6.0);
    let temperature = props.temp_dry_shelter_avg;
    let humidity = props.humidity_rel_shelter_avg;
    // Some stations (e.g. Uccle) mount their anemometer at 30 m instead of 10 m.
    let wind_ms = props.wind_speed_10m.or(props.wind_speed_avg_30m);
    // The WFS pressure is station pressure; reduce it with the station
    // altitude. Without an altitude, leave MSL empty rather than pass station
    // pressure off as sea-level pressure.
    let pressure_msl = props.pressure.and_then(|p| {
        station
            .altitude
            .map(|alt| super::sea_level_pressure(p, alt, temperature))
    });
    let (condition, icon) =
        crate::provider::current_icon(temperature, precipitation_60, None, None, lon);
    CurrentResponse {
        weather: CurrentWeather {
            timestamp,
            source_id: Some(1),
            icon,
            condition,
            temperature,
            dew_point: super::dew_point_c(temperature, humidity),
            relative_humidity: humidity,
            pressure_msl,
            visibility: None,
            cloud_cover: None,
            precipitation_60,
            sunshine_60: None,
            solar_60: None,
            wind_speed_10: wind_ms.map(|v| v * 3.6),
            wind_direction_10: props.wind_direction,
            wind_gust_speed_10: props.wind_gusts_speed.map(|v| v * 3.6),
        },
        sources: vec![WeatherSource {
            id: 1,
            station_name: Some(station.name.clone()),
            height: station.altitude,
            distance: Some(dist_km * 1000.0),
        }],
        fallback: false,
    }
}

/// "Complete" means temperature plus at least one of wind/pressure/humidity;
/// sparse coastal sites such as De Haan only report temperature and rain.
fn reading_complete(props: &ReadingProps) -> bool {
    props.temp_dry_shelter_avg.is_some()
        && (props.wind_speed_10m.is_some()
            || props.wind_speed_avg_30m.is_some()
            || props.pressure.is_some()
            || props.humidity_rel_shelter_avg.is_some())
}

/// Query the last 10-minute rows for one station since `start`, then pick the
/// newest valid timestamp client-side (server order is not guaranteed).
fn fetch_latest_reading(code: i64, start: &str) -> ApiResult<Option<ReadingProps>> {
    let filter = format!("code={code} AND timestamp>='{start}'");
    let mut params = vec![("typeNames", "aws:aws_10min".to_string())];
    cql(&mut params, filter);
    let resp: FeatureCollection<ReadingProps> =
        get_json_url_limited(WFS, &params, BODY_LIMIT)?;
    Ok(resp
        .features
        .into_iter()
        .map(|f| f.properties)
        .filter(|p| p.code == code && crate::api::parse_ts(&p.timestamp).is_some())
        .max_by(|a, b| a.timestamp.cmp(&b.timestamp)))
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let stations = load_stations()?;
    let candidates = nearest_stations(&stations, lat, lon);
    if candidates.is_empty() {
        return Err("no RMI station nearby".to_string());
    }
    let start = (Utc::now() - Duration::hours(2))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let mut fallback = None;
    // Some coastal stations (e.g. De Haan) only report temperature/rain;
    // prefer a nearby station that also gives wind, pressure or humidity.
    for (dist_km, station) in candidates.into_iter().take(3) {
        // One failing station must not hide a healthy neighbour.
        let Ok(Some(props)) = fetch_latest_reading(station.code, &start) else {
            continue;
        };
        let complete = reading_complete(&props);
        let current = current_from_reading(props, &station, dist_km, lat, lon);
        if complete {
            return Ok(current);
        }
        if fallback.is_none() {
            fallback = Some(current);
        }
    }
    fallback.ok_or_else(|| "RMI 10-minute observation is unavailable".to_string())
}

// ---- forecast: Open-Meteo ----

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let mut resp = crate::provider::open_meteo::weather(lat, lon)?;
    resp.hourly_open_meteo = true;
    Ok(resp)
}

// ---- daily history ----

#[derive(Default, Deserialize)]
struct DayProps {
    #[serde(default)]
    code: i64,
    #[serde(default)]
    timestamp: String,
    #[serde(default)]
    precip_quantity: Option<f64>,
    #[serde(default)]
    temp_avg: Option<f64>,
    #[serde(default)]
    temp_max: Option<f64>,
    #[serde(default)]
    temp_min: Option<f64>,
    #[serde(default)]
    sun_duration: Option<f64>,
}

/// Turn one daily row into synthetic 03:00/12:00/15:00 local records (min,
/// avg + sunshine, max + precip) for the daily aggregator.
fn parse_day(props: DayProps, date: &str, lat: f64, lon: f64) -> Option<WeatherResponse> {
    if props.temp_avg.is_none() && props.temp_min.is_none() && props.temp_max.is_none() {
        return None;
    }
    let off = crate::provider::local_date_offset(ProviderId::Rmi, lat, lon, date);
    let rec = |hour: u32, temperature: Option<f64>, precip: Option<f64>, sunshine: Option<f64>| {
        WeatherRecord {
            timestamp: crate::provider::local_stamp(date, hour, off),
            temperature,
            precipitation: precip,
            precipitation_probability: None,
            relative_humidity: None,
            condition: None,
            icon: None,
            solar: None,
            sunshine,
            wind_speed: None,
            wind_direction: None,
            wind_gust_speed: None,
        }
    };
    Some(WeatherResponse {
        weather: vec![
            rec(3, props.temp_min, None, None),
            rec(12, props.temp_avg, None, props.sun_duration),
            rec(15, props.temp_max, props.precip_quantity, None),
        ],
        fallback: false,
        days4_10_open_meteo: false,
        daily: Vec::new(),
        hourly_open_meteo: false,
        confidence: Vec::new(),
        confidence_open_meteo: false,
    })
}

/// Requires a station-day row with temperatures; otherwise returns `Err` so
/// the caller can fall back to the ERA5 archive instead of silently showing
/// an empty history.
fn history_from_features(
    resp: FeatureCollection<DayProps>,
    station_code: i64,
    date: &str,
    lat: f64,
    lon: f64,
) -> ApiResult<Option<WeatherResponse>> {
    let matching = resp
        .features
        .into_iter()
        .map(|f| f.properties)
        .find(|p| p.code == station_code && p.timestamp.starts_with(date))
        .ok_or_else(|| "RMI daily history is unavailable".to_string())?;
    match parse_day(matching, date, lat, lon) {
        Some(response) => Ok(Some(response)),
        None => Err("RMI daily history has no temperature values".to_string()),
    }
}

pub fn history_day(lat: f64, lon: f64, date: &str) -> ApiResult<Option<WeatherResponse>> {
    let Ok(day) = NaiveDate::parse_from_str(date, "%Y-%m-%d") else {
        return Ok(None);
    };
    let stations = load_stations()?;
    let (_, station) =
        nearest_station(&stations, lat, lon).ok_or_else(|| "no RMI station nearby".to_string())?;
    // Daily features are timestamped at UTC midnight; select the requested
    // station day with a [date, date+1) UTC window.
    let next = day + Duration::days(1);
    let filter = format!(
        "code={} AND timestamp>='{date}T00:00:00Z' AND timestamp<'{}T00:00:00Z'",
        station.code,
        next.format("%Y-%m-%d")
    );
    let mut params = vec![("typeNames", "aws:aws_1day".to_string())];
    cql(&mut params, filter);
    let resp: FeatureCollection<DayProps> = get_json_url_limited(WFS, &params, BODY_LIMIT)?;
    history_from_features(resp, station.code, date, lat, lon)
}

/// Active RMI automatic weather stations as map markers.
pub fn station_markers_in_bbox(_north: f64, _south: f64, _west: f64, _east: f64) -> ApiResult<Vec<crate::stations::StationMarker>> {
    Ok(load_stations()?
        .into_iter()
        .map(|s| crate::stations::StationMarker {
            id: format!("rmi:{}", s.code),
            name: s.name,
            lat: s.lat,
            lon: s.lon,
            elevation_m: s.altitude.filter(|h| h.is_finite()),
        })
        .collect())
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["BE"],
    tz: TzRule::EuDst(60),
    base_credits: &[(
        "RMI / KMI Belgium (CC BY 4.0)",
        "https://opendata.meteo.be",
    )],
    history_source_label: Some("RMI / KMI"),
    forecast_days: 10,
    current: CurrentHandler::Native(super::rmi::current_weather),
    weather: WeatherHandler::OpenMeteoHourlyByDesign(super::rmi::weather),
    history: HistoryHandler::Native(super::rmi::history_day),
    alerts: AlertsHandler::MeteoAlarm,
    station_markers: StationMarkersHandler::Bbox(super::rmi::station_markers_in_bbox),
    ..ProviderSpec::new(
        super::ProviderId::Rmi,
        "rmi",
        "Royal Meteorological Institute of Belgium (RMI / KMI)",
    )
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_active_stations() {
        let raw = include_str!("../../../../tests/fixtures/rmi_stations.json");
        let resp: FeatureCollection<StationProps> = serde_json::from_str(raw).unwrap();
        let stations = parse_stations(resp);
        assert_eq!(stations.len(), 14);
        let uccle = stations.iter().find(|s| s.name == "UCCLE").unwrap();
        assert_eq!(uccle.code, 6447);
        assert_eq!(uccle.altitude, Some(100.6));
        assert!((uccle.lat - 50.797).abs() < 1e-6);
        assert!((uccle.lon - 4.358).abs() < 1e-6);
    }

    #[test]
    fn current_reading_converts_units_and_reduces_pressure() {
        let raw = include_str!("../../../../tests/fixtures/rmi_10min.json");
        let resp: FeatureCollection<ReadingProps> = serde_json::from_str(raw).unwrap();
        let stations = parse_stations(
            serde_json::from_str(include_str!("../../../../tests/fixtures/rmi_stations.json"))
                .unwrap(),
        );
        let station = stations.iter().find(|s| s.code == 6447).unwrap();
        let latest = resp
            .features
            .into_iter()
            .map(|f| f.properties)
            .max_by(|a, b| a.timestamp.cmp(&b.timestamp))
            .unwrap();
        let current = current_from_reading(latest, station, 3.0, 50.85, 4.35);
        assert!(current.weather.temperature.is_some());
        assert!(current.weather.timestamp.ends_with("+01:00"), "{}", current.weather.timestamp);
        assert_eq!(current.weather.precipitation_60, Some(0.0));
        assert!(current.weather.relative_humidity.unwrap() > 50.0);
        // The fixture stores station pressure (~989 hPa at 100 m); MSL must be higher.
        assert!(current.weather.pressure_msl.unwrap() > 1000.0);
        // Wind speed falls back to the 30-minute mean when 10m is null.
        assert!(current.weather.wind_speed_10.unwrap() > 0.0);
        assert!(current.weather.wind_gust_speed_10.is_some());
        assert_eq!(current.sources[0].station_name.as_deref(), Some("UCCLE"));
        assert_eq!(current.sources[0].height, Some(100.6));
        // A reading with no wind/pressure/humidity is treated as incomplete.
        let resp: FeatureCollection<ReadingProps> = serde_json::from_str(raw).unwrap();
        let complete = resp.features.into_iter().any(|f| reading_complete(&f.properties));
        assert!(complete);
        assert!(!reading_complete(&ReadingProps::default()));
        let no_temp = ReadingProps { pressure: Some(1013.0), ..ReadingProps::default() };
        assert!(!reading_complete(&no_temp));
    }

    #[test]
    fn daily_history_builds_min_mean_max_records() {
        let raw = include_str!("../../../../tests/fixtures/rmi_1day.json");
        let resp: FeatureCollection<DayProps> = serde_json::from_str(raw).unwrap();
        let code = resp.features[0].properties.code;
        let date = resp.features[0].properties.timestamp.get(..10).unwrap().to_string();
        let day = history_from_features(resp, code, &date, 50.85, 4.35).unwrap().unwrap();
        assert_eq!(day.weather.len(), 3);
        assert!(day.weather[0].timestamp.contains("T03:00:00+01:00"), "{}", day.weather[0].timestamp);
        assert!(day.weather[0].temperature.unwrap() < day.weather[1].temperature.unwrap());
        assert!(day.weather[2].temperature.unwrap() > day.weather[1].temperature.unwrap());
        assert!(day.weather[2].precipitation.is_some());
        assert!(day.weather[1].sunshine.is_some());
        // Missing or all-null daily rows must return Err so the caller falls
        // back to the ERA5 archive.
        let empty: FeatureCollection<DayProps> = serde_json::from_str(r#"{"features":[]}"#).unwrap();
        assert!(history_from_features(empty, code, &date, 50.85, 4.35).is_err());
        let nulls: FeatureCollection<DayProps> = serde_json::from_str(&format!(
            r#"{{"features":[{{"properties":{{"code":{code},"timestamp":"{date}T00:00:00Z","temp_avg":null}}}}]}}"#
        ))
        .unwrap();
        assert!(history_from_features(nulls, code, &date, 50.85, 4.35).is_err());
    }

    #[test]
    #[ignore = "network: live RMI WFS, Open-Meteo and MeteoAlarm endpoints"]
    fn live_current_forecast_history_and_alerts() {
        let current = current_weather(50.8503, 4.3517).expect("live current");
        assert!(current.weather.temperature.is_some());
        // Ostend would pick the sparse De Haan station first; a nearby full
        // synoptic station (Zeebrugge) must be preferred.
        let coastal = current_weather(51.2154, 2.9286).expect("live coastal current");
        assert!(coastal.weather.wind_speed_10.is_some(), "coastal station lacks wind");
        assert!(coastal.weather.pressure_msl.is_some(), "coastal station lacks pressure");
        let forecast = weather(50.8503, 4.3517).expect("live forecast");
        assert!(forecast.hourly_open_meteo && !forecast.weather.is_empty());
        let date = (Utc::now() - Duration::days(2)).format("%Y-%m-%d").to_string();
        let history = history_day(50.8503, 4.3517, &date).expect("live history");
        assert!(history.is_some_and(|w| !w.weather.is_empty()));
        let _ = crate::provider::alerts(50.8503, 4.3517, "Europe/Brussels").expect("live alerts");
        let _ = crate::provider::warning_map(50.8503, 4.3517, Utc::now()).expect("live map");
    }
}