//! Lithuanian Hydrometeorological Service (LHMT / Meteo.lt) API client.
//!
//! Supplies place-based long-term hourly forecasts, automatic station
//! observations (`latest`) and station history (observations by UTC day).
//! Warnings come from the shared MeteoAlarm Lithuania feed in the provider
//! facade. Place and station metadata lists are cached in-process for 24 h.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, HistoryHandler, StationMarkersHandler, WeatherHandler};
use crate::api::{
    ApiResult, CurrentResponse, CurrentWeather, WeatherRecord, WeatherResponse, WeatherSource,
    get_bytes_url_optional, get_json_url_limited,
};
use crate::provider::ProviderId;
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use serde::Deserialize;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const BASE: &str = "https://api.meteo.lt/v1";
const BODY_LIMIT: u64 = 4 * 1024 * 1024;
const META_TTL: Duration = Duration::from_secs(24 * 3600);

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Place {
    code: String,
    #[serde(default)]
    country_code: String,
    coordinates: Coordinates,
}

#[derive(Clone, Deserialize)]
struct Coordinates {
    latitude: f64,
    longitude: f64,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Station {
    code: String,
    #[serde(default)]
    name: String,
    coordinates: Coordinates,
}

type PlacesCache = Option<(Instant, Vec<Place>)>;
type StationsCache = Option<(Instant, Vec<Station>)>;
static PLACES: OnceLock<Mutex<PlacesCache>> = OnceLock::new();
static STATIONS: OnceLock<Mutex<StationsCache>> = OnceLock::new();

/// Codes are interpolated into `/places/{code}/...` and `/stations/{code}/...`
/// URLs; restrict them to path-safe characters.
fn valid_code(code: &str) -> bool {
    !code.is_empty()
        && code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn cached_places() -> ApiResult<Vec<Place>> {
    let cell = PLACES.get_or_init(|| Mutex::new(None));
    if let Some((at, list)) = cell.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && at.elapsed() < META_TTL {
            return Ok(list.clone());
        }
    let all: Vec<Place> = get_json_url_limited(&format!("{BASE}/places"), &[], BODY_LIMIT)?;
    // The Meteo.lt place list also covers neighbouring countries; keep Lithuania.
    let list: Vec<Place> = all
        .into_iter()
        .filter(|p| p.country_code == "LT" && valid_code(&p.code))
        .collect();
    if list.is_empty() {
        return Err("no Meteo.lt places for Lithuania".to_string());
    }
    *cell.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), list.clone()));
    Ok(list)
}

fn cached_stations() -> ApiResult<Vec<Station>> {
    let cell = STATIONS.get_or_init(|| Mutex::new(None));
    if let Some((at, list)) = cell.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && at.elapsed() < META_TTL {
            return Ok(list.clone());
        }
    let all: Vec<Station> = get_json_url_limited(&format!("{BASE}/stations"), &[], BODY_LIMIT)?;
    let list: Vec<Station> = all
        .into_iter()
        .filter(|s| valid_code(&s.code))
        .collect();
    if list.is_empty() {
        return Err("no Meteo.lt stations".to_string());
    }
    *cell.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), list.clone()));
    Ok(list)
}

fn nearest_place(lat: f64, lon: f64) -> ApiResult<Place> {
    cached_places()?
        .into_iter()
        .min_by(|a, b| {
            let da = crate::pollen::distance_km(lat, lon, a.coordinates.latitude, a.coordinates.longitude);
            let db = crate::pollen::distance_km(lat, lon, b.coordinates.latitude, b.coordinates.longitude);
            da.total_cmp(&db)
        })
        .ok_or_else(|| "no Meteo.lt place nearby".to_string())
}

fn nearest_station(lat: f64, lon: f64) -> ApiResult<Station> {
    cached_stations()?
        .into_iter()
        .min_by(|a, b| {
            let da = crate::pollen::distance_km(lat, lon, a.coordinates.latitude, a.coordinates.longitude);
            let db = crate::pollen::distance_km(lat, lon, b.coordinates.latitude, b.coordinates.longitude);
            da.total_cmp(&db)
        })
        .ok_or_else(|| "no Meteo.lt station nearby".to_string())
}

/// Meteo.lt timestamps are naive UTC (`YYYY-MM-DD HH:MM:SS`, no `Z`);
/// treating the wall clock as UTC is correct and local time is applied later.
fn parse_utc(ts: &str) -> Option<DateTime<Utc>> {
    NaiveDateTime::parse_from_str(ts.trim(), "%Y-%m-%d %H:%M:%S")
        .ok()
        .map(|naive| naive.and_utc())
}

fn local_stamp(utc: DateTime<Utc>, lat: f64, lon: f64) -> String {
    crate::provider::to_local_dt(utc, ProviderId::Lhmt, lat, lon).to_rfc3339()
}

/// Meteo.lt `conditionCode` strings (e.g. `partly-cloudy`, `heavy-snow`)
/// mapped to conditions, with keyword fallback for compound codes.
fn condition_icon(code: &str, is_day: bool) -> (&'static str, &'static str) {
    let c = code.trim().to_ascii_lowercase();
    let clear = if is_day { "clear-day" } else { "clear-night" };
    let partly = if is_day { "partly-cloudy-day" } else { "partly-cloudy-night" };
    match c.as_str() {
        "clear" => ("dry", clear),
        "partly-cloudy" | "cloudy-with-sunny-intervals" => ("dry", partly),
        "cloudy" | "overcast" => ("dry", "cloudy"),
        "fog" => ("fog", "fog"),
        _ if c.contains("thunder") => ("thunderstorm", "thunderstorm"),
        _ if c.contains("hail") => ("hail", "hail"),
        _ if c.contains("sleet") => ("sleet", "sleet"),
        _ if c.contains("snow") => ("snow", "snow"),
        _ if c.contains("rain") || c.contains("drizzle") || c.contains("shower") => ("rain", "rain"),
        _ => ("dry", "cloudy"),
    }
}

// ---- forecast ----

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStamp {
    #[serde(default)]
    forecast_time_utc: String,
    #[serde(default)]
    air_temperature: Option<f64>,
    #[serde(default)]
    wind_speed: Option<f64>,
    #[serde(default)]
    wind_gust: Option<f64>,
    #[serde(default)]
    wind_direction: Option<f64>,
    #[serde(default)]
    relative_humidity: Option<f64>,
    #[serde(default)]
    total_precipitation: Option<f64>,
    #[serde(default)]
    condition_code: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ForecastResponse {
    #[serde(default)]
    forecast_timestamps: Vec<RawStamp>,
}

fn parse_forecast(resp: ForecastResponse, lat: f64, lon: f64) -> ApiResult<Vec<WeatherRecord>> {
    let mut records = Vec::new();
    for stamp in resp.forecast_timestamps {
        let Some(utc) = parse_utc(&stamp.forecast_time_utc) else { continue };
        let timestamp = local_stamp(utc, lat, lon);
        let is_day = crate::provider::is_solar_day_ts(&timestamp, lon);
        let (condition, icon) = condition_icon(stamp.condition_code.as_deref().unwrap_or(""), is_day);
        records.push(WeatherRecord {
            timestamp,
            temperature: stamp.air_temperature,
            precipitation: stamp.total_precipitation,
            precipitation_probability: None,
            relative_humidity: stamp.relative_humidity,
            condition: Some(condition.to_string()),
            icon: Some(icon.to_string()),
            solar: None,
            sunshine: None,
            // Meteo.lt wind speeds are m/s; Regenschirm uses km/h.
            wind_speed: stamp.wind_speed.map(|v| v * 3.6),
            wind_direction: stamp.wind_direction,
            wind_gust_speed: stamp.wind_gust.map(|v| v * 3.6),
        });
    }
    if records.is_empty() {
        return Err("Meteo.lt forecast had no data".to_string());
    }
    records.sort_by_cached_key(|r| crate::api::parse_ts(&r.timestamp).map(|t| t.timestamp()));
    Ok(records)
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let place = nearest_place(lat, lon)?;
    let url = format!("{BASE}/places/{}/forecasts/long-term", place.code);
    let resp: ForecastResponse = get_json_url_limited(&url, &[], BODY_LIMIT)?;
    let records = parse_forecast(resp, lat, lon)?;
    Ok(WeatherResponse {
        weather: records,
        fallback: false,
        days4_10_open_meteo: false,
        daily: Vec::new(),
        hourly_open_meteo: false,
        confidence: Vec::new(),
        confidence_open_meteo: false,
    })
}

// ---- current observations ----

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawObservation {
    #[serde(default)]
    observation_time_utc: String,
    #[serde(default)]
    air_temperature: Option<f64>,
    #[serde(default)]
    wind_speed: Option<f64>,
    #[serde(default)]
    wind_gust: Option<f64>,
    #[serde(default)]
    wind_direction: Option<f64>,
    #[serde(default)]
    cloud_cover: Option<f64>,
    #[serde(default)]
    sea_level_pressure: Option<f64>,
    #[serde(default)]
    relative_humidity: Option<f64>,
    #[serde(default)]
    precipitation: Option<f64>,
    #[serde(default)]
    condition_code: Option<String>,
}

#[derive(Default, Deserialize)]
struct ObservationsResponse {
    #[serde(default)]
    observations: Vec<RawObservation>,
}

fn observation_record(obs: &RawObservation, lat: f64, lon: f64) -> Option<WeatherRecord> {
    let utc = parse_utc(&obs.observation_time_utc)?;
    let timestamp = local_stamp(utc, lat, lon);
    let is_day = crate::provider::is_solar_day_ts(&timestamp, lon);
    let (condition, icon) = condition_icon(obs.condition_code.as_deref().unwrap_or(""), is_day);
    Some(WeatherRecord {
        timestamp,
        temperature: obs.air_temperature,
        precipitation: obs.precipitation,
        precipitation_probability: None,
        relative_humidity: obs.relative_humidity,
        condition: Some(condition.to_string()),
        icon: Some(icon.to_string()),
        solar: None,
        sunshine: None,
        wind_speed: obs.wind_speed.map(|v| v * 3.6),
        wind_direction: obs.wind_direction,
        wind_gust_speed: obs.wind_gust.map(|v| v * 3.6),
    })
}

fn latest_observation(
    obs: &[RawObservation],
    lat: f64,
    lon: f64,
) -> Option<(&RawObservation, WeatherRecord)> {
    obs.iter()
        .filter_map(|o| {
            let record = observation_record(o, lat, lon)?;
            let ts = parse_utc(&o.observation_time_utc)?;
            Some((ts, o, record))
        })
        .max_by_key(|(ts, _, _)| *ts)
        .map(|(_, o, record)| (o, record))
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let station = nearest_station(lat, lon)?;
    let url = format!("{BASE}/stations/{}/observations/latest", station.code);
    let resp: ObservationsResponse = get_json_url_limited(&url, &[], BODY_LIMIT)?;
    let (raw, record) = latest_observation(&resp.observations, lat, lon)
        .ok_or_else(|| "Meteo.lt station had no observation".to_string())?;
    let dist_km = crate::pollen::distance_km(
        lat, lon, station.coordinates.latitude, station.coordinates.longitude,
    );
    Ok(CurrentResponse {
        weather: CurrentWeather {
            timestamp: record.timestamp,
            source_id: Some(1),
            icon: record.icon,
            condition: record.condition,
            temperature: record.temperature,
            dew_point: super::dew_point_c(record.temperature, record.relative_humidity),
            relative_humidity: record.relative_humidity,
            pressure_msl: raw.sea_level_pressure,
            visibility: None,
            cloud_cover: raw.cloud_cover,
            precipitation_60: record.precipitation,
            sunshine_60: None,
            solar_60: None,
            wind_speed_10: record.wind_speed,
            wind_direction_10: record.wind_direction,
            wind_gust_speed_10: record.wind_gust_speed,
        },
        sources: vec![WeatherSource {
            id: 1,
            station_name: Some(station.name),
            height: None,
            distance: Some(dist_km * 1000.0),
        }],
        fallback: false,
    })
}

// ---- history ----

fn local_day_records(
    observations: &[RawObservation],
    day: NaiveDate,
    lat: f64,
    lon: f64,
) -> Vec<WeatherRecord> {
    observations
        .iter()
        .filter_map(|o| {
            let record = observation_record(o, lat, lon)?;
            let date = crate::api::parse_ts(&record.timestamp)?.date_naive();
            (date == day).then_some(record)
        })
        .collect()
}

pub fn history_day(lat: f64, lon: f64, date: &str) -> ApiResult<Option<WeatherResponse>> {
    let Ok(day) = NaiveDate::parse_from_str(date, "%Y-%m-%d") else {
        return Ok(None);
    };
    let station = nearest_station(lat, lon)?;
    let mut records = Vec::new();
    // The API groups observations by UTC day, but the requested date is a
    // Lithuanian local day; fetching the previous UTC day too captures early
    // local hours (e.g. 01:00 local at UTC+2 = 23:00 UTC the previous day).
    for utc_day in [day - chrono::Duration::days(1), day] {
        let url = format!(
            "{BASE}/stations/{}/observations/{}",
            station.code,
            utc_day.format("%Y-%m-%d")
        );
        let Some(bytes) = get_bytes_url_optional(&url, &[], BODY_LIMIT)? else {
            continue;
        };
        let resp: ObservationsResponse =
            serde_json::from_slice(&bytes).map_err(|e| format!("parse failed: {e}"))?;
        records.extend(local_day_records(&resp.observations, day, lat, lon));
    }
    if records.is_empty() {
        return Ok(None);
    }
    // The two UTC days are already chronological, but sort by real instant in
    // case the API returns them unordered (local strings break across DST).
    records.sort_by_cached_key(|r| crate::api::parse_ts(&r.timestamp).map(|t| t.timestamp()));
    Ok(Some(WeatherResponse {
        weather: records,
        fallback: false,
        days4_10_open_meteo: false,
        daily: Vec::new(),
        hourly_open_meteo: false,
        confidence: Vec::new(),
        confidence_open_meteo: false,
    }))
}

/// Meteo.lt station network markers.
pub fn station_markers_in_bbox(_north: f64, _south: f64, _west: f64, _east: f64) -> ApiResult<Vec<crate::stations::StationMarker>> {
    Ok(cached_stations()?
        .into_iter()
        .map(|s| crate::stations::StationMarker {
            id: format!("lhmt:{}", s.code),
            name: s.name,
            lat: s.coordinates.latitude,
            lon: s.coordinates.longitude,
            elevation_m: None,
        })
        .collect())
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["LT"],
    tz: TzRule::EuDst(120),
    base_credits: &[(
        "LHMT / Meteo.lt (CC BY-SA 4.0)",
        "https://www.meteo.lt",
    )],
    history_source_label: Some("LHMT / Meteo.lt"),
    forecast_days: 7,
    current: CurrentHandler::Native(super::lhmt::current_weather),
    weather: WeatherHandler::Native(super::lhmt::weather),
    history: HistoryHandler::Native(super::lhmt::history_day),
    alerts: AlertsHandler::MeteoAlarm,
    station_markers: StationMarkersHandler::Bbox(super::lhmt::station_markers_in_bbox),
    ..ProviderSpec::new(
        super::ProviderId::Lhmt,
        "lhmt",
        "Lithuanian Hydrometeorological Service (LHMT)",
    )
};

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Datelike, Timelike};

    #[test]
    fn place_lookup_filters_to_lithuania() {
        let raw = include_str!("../../../../tests/fixtures/lhmt_places.json");
        let places: Vec<Place> = serde_json::from_str(raw).unwrap();
        let lt: Vec<_> = places.into_iter().filter(|p| p.country_code == "LT").collect();
        assert_eq!(lt.len(), 3);
        let nearest = lt
            .iter()
            .min_by(|a, b| {
                crate::pollen::distance_km(54.70, 25.30, a.coordinates.latitude, a.coordinates.longitude)
                    .total_cmp(&crate::pollen::distance_km(54.70, 25.30, b.coordinates.latitude, b.coordinates.longitude))
            })
            .unwrap();
        assert_eq!(nearest.code, "vilnius");
    }

    #[test]
    fn forecast_uses_local_time_hours_and_condition_icons() {
        let raw = include_str!("../../../../tests/fixtures/lhmt_forecast.json");
        let resp: ForecastResponse = serde_json::from_str(raw).unwrap();
        let records = parse_forecast(resp, 54.687, 25.283).unwrap();
        assert!(records.len() >= 80);
        let first = &records[0];
        let ts = crate::api::parse_ts(&first.timestamp).unwrap();
        assert_eq!(ts.offset().local_minus_utc(), 7200);
        assert_eq!(first.wind_speed, Some(5.0 * 3.6));
        assert_eq!(first.condition.as_deref(), Some("dry"));
        assert_eq!(first.icon.as_deref(), Some("cloudy"));
        assert!(records.iter().any(|r| r.icon.as_deref() == Some("rain")));
        assert_eq!(condition_icon("clear", true), ("dry", "clear-day"));
        assert_eq!(condition_icon("partly-cloudy", false), ("dry", "partly-cloudy-night"));
        assert_eq!(condition_icon("freezing-rain", true), ("rain", "rain"));
        assert_eq!(condition_icon("heavy-snow", true), ("snow", "snow"));
    }

    #[test]
    fn latest_observation_picks_newest_and_converts_units() {
        let resp: ObservationsResponse =
            serde_json::from_str(include_str!("../../../../tests/fixtures/lhmt_latest.json")).unwrap();
        let (_, record) = latest_observation(&resp.observations, 54.687, 25.283).unwrap();
        assert_eq!(record.temperature, Some(2.5));
        assert_eq!(record.relative_humidity, Some(98.0));
        assert_eq!(record.wind_speed, Some(3.2 * 3.6));
        assert_eq!(record.wind_gust_speed, Some(6.1 * 3.6));
        assert!(record.timestamp.ends_with("+02:00"), "{}", record.timestamp);
        let ts = crate::api::parse_ts(&record.timestamp).unwrap();
        assert_eq!((ts.month(), ts.day(), ts.hour()), (12, 17, 22));
    }

    #[test]
    #[ignore = "network: live Meteo.lt endpoints"]
    fn live_forecast_current_and_history() {
        let weather = weather(54.687, 25.283).expect("live forecast");
        assert!(!weather.weather.is_empty());
        let current = current_weather(54.687, 25.283).expect("live current");
        assert!(current.weather.temperature.is_some());
        let history = history_day(54.687, 25.283, "2026-12-16").expect("live history");
        assert!(history.is_some_and(|w| !w.weather.is_empty()));
    }

    #[test]
    fn history_tolerates_null_condition_code() {
        let resp: ObservationsResponse = serde_json::from_str(
            r#"{"observations":[{"observationTimeUtc":"2026-12-16 00:00:00","conditionCode":null,"airTemperature":1.0}]}"#,
        )
        .unwrap();
        let record = observation_record(&resp.observations[0], 54.7, 25.3).unwrap();
        assert_eq!(record.icon.as_deref(), Some("cloudy"));
        assert_eq!(record.temperature, Some(1.0));
    }

    #[test]
    fn history_keeps_early_local_hours_from_previous_utc_day() {
        let resp: ObservationsResponse =
            serde_json::from_str(include_str!("../../../../tests/fixtures/lhmt_history.json")).unwrap();
        let day = NaiveDate::from_ymd_opt(2026, 12, 16).unwrap();
        let records = local_day_records(&resp.observations, day, 54.687, 25.283);
        assert_eq!(records.len(), 4);
        assert!(records[0].timestamp.starts_with("2026-12-16T02:00:00+02:00"));
        assert_eq!(records[0].condition.as_deref(), Some("rain"));
        assert_eq!(records[3].condition.as_deref(), Some("snow"));
        assert_eq!(records[3].icon.as_deref(), Some("snow"));
        // 23:00 UTC on the previous day is 01:00 local on the requested day.
        let prev: ObservationsResponse = serde_json::from_str(
            r#"{"observations":[{"observationTimeUtc":"2026-12-15 23:00:00","conditionCode":"clear","airTemperature":-3.0}]}"#,
        )
        .unwrap();
        let early = local_day_records(&prev.observations, day, 54.687, 25.283);
        assert_eq!(early.len(), 1);
        assert_eq!(early[0].timestamp, "2026-12-16T01:00:00+02:00");
        assert_eq!(early[0].temperature, Some(-3.0));
        // 23:00 UTC on the requested day is 01:00 local on the following day.
        let late: ObservationsResponse = serde_json::from_str(
            r#"{"observations":[{"observationTimeUtc":"2026-12-16 23:00:00","conditionCode":"clear","airTemperature":-4.0}]}"#,
        )
        .unwrap();
        assert!(local_day_records(&late.observations, day, 54.687, 25.283).is_empty());
    }
}