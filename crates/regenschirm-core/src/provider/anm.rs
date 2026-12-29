//! Administrația Națională de Meteorologie (ANM, Romania).
//!
//! Supplies automatic station observations from `starea-vremii`: JSON whose
//! coordinates arrive as EPSG:3857 values in strings and are converted to
//! WGS84 here. Warnings use the shared MeteoAlarm Romania feed; the forecast
//! is Open-Meteo. ANM reports station pressure (QFE) without station altitude,
//! so `pressure_msl` stays empty rather than mixing pressure references.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, StationMarkersHandler, WeatherHandler};
use crate::api::{
    ApiResult, CurrentResponse, CurrentWeather, WeatherResponse, WeatherSource, parse_ts,
};
use crate::provider::{ProviderId, cached_get_bytes};
use chrono::{NaiveDateTime, TimeZone, Utc};
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration as StdDuration;

const BASE: &str = "https://www.meteoromania.ro/wp-json/meteoapi/v2/starea-vremii";
const BODY_LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Default, Deserialize)]
struct AnmResponse {
    #[serde(default)]
    date: String,
    #[serde(default)]
    features: Vec<Feature>,
}

#[derive(Default, Deserialize)]
struct Feature {
    #[serde(default)]
    geometry: Geometry,
    #[serde(default)]
    properties: Props,
}

#[derive(Default, Deserialize)]
struct Geometry {
    #[serde(default)]
    coordinates: Vec<Value>,
}

#[derive(Default, Deserialize)]
struct Props {
    #[serde(default)]
    nume: String,
    #[serde(default)]
    tempe: Value,
    #[serde(default)]
    umezeala: Value,
    #[serde(default)]
    vant: String,
    #[serde(default)]
    nebulozitate: String,
    #[serde(default)]
    fenomen_e: String,
    #[serde(default)]
    actualizat: String,
}

#[derive(Clone)]
struct Station {
    name: String,
    lat: f64,
    lon: f64,
    temperature: Option<f64>,
    humidity: Option<f64>,
    wind_speed: Option<f64>,
    wind_direction: Option<f64>,
    cloud_cover: Option<f64>,
    phenomenon: String,
    clouds: String,
    timestamp: String,
}

/// ANM sends measurements as JSON numbers or Romanian-formatted strings
/// (comma decimal separator, `indisponibil` for missing).
fn value_num(v: &Value) -> Option<f64> {
    let number = match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let s = s.trim();
            if s.is_empty() || s.eq_ignore_ascii_case("indisponibil") {
                None
            } else {
                s.replace(',', ".").parse::<f64>().ok()
            }
        }
        _ => None,
    }?;
    number.is_finite().then_some(number)
}

/// Inverse Web Mercator (EPSG:3857 metres) to WGS84 (lat, lon) degrees.
fn web_mercator_to_latlon(x: f64, y: f64) -> (f64, f64) {
    const R: f64 = 6_378_137.0;
    let lon = (x / R).to_degrees();
    let lat = (2.0 * (y / R).exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees();
    (lat, lon)
}

/// Parse `vant` values like `"4.3 m/s, directia : V"`: speed is converted
/// from m/s to km/h, and Romanian `V` (west) is mapped to the English `W`
/// before the shared compass lookup.
fn parse_wind(raw: &str) -> (Option<f64>, Option<f64>) {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() || lower.contains("indisponibil") {
        return (None, None);
    }
    let speed = lower
        .split("m/s")
        .next()
        .and_then(|s| s.trim().replace(',', ".").parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .map(|v| v * 3.6);
    let direction = lower.find("directia").and_then(|index| {
        let after = &lower[index + "directia".len()..];
        let token = after
            .trim_start_matches(|c: char| c == ':' || c.is_whitespace())
            .split(|c: char| c.is_whitespace() || c == ',')
            .next()?;
        crate::provider::nws::compass_deg_pub(&token.to_ascii_uppercase().replace('V', "W"))
    });
    (speed, direction)
}

/// `actualizat` looks like `18-12-2026 ora 09:00` (possibly with `&nbsp;`).
/// Resolve it with Romania's local offset for that date, falling back to the
/// envelope `date`, then to now so a bad timestamp never drops a station.
fn parse_updated(raw: &str, fallback: &str, lat: f64, lon: f64) -> String {
    let cleaned = raw.replace("&nbsp;", " ");
    let cleaned: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Ok(naive) = NaiveDateTime::parse_from_str(&cleaned, "%d-%m-%Y ora %H:%M") {
        let date = naive.date().to_string();
        let offset = crate::provider::local_date_offset(ProviderId::Anm, lat, lon, &date);
        if let Some(dt) = offset.from_local_datetime(&naive).single() {
            return dt.to_rfc3339();
        }
    }
    if parse_ts(fallback).is_some() {
        fallback.to_string()
    } else {
        crate::provider::to_local_dt(Utc::now(), ProviderId::Anm, lat, lon).to_rfc3339()
    }
}

/// `nebulozitate` is Romanian text: `senin` (clear), `partial`,
/// `acoperit` (overcast); map it to coarse 0/50/100 % buckets.
fn cloud_cover_for(clouds: &str) -> Option<f64> {
    let lower = clouds.trim().to_ascii_lowercase();
    if lower.contains("senin") {
        Some(0.0)
    } else if lower.contains("partial") {
        Some(50.0)
    } else if lower.contains("acoperit") {
        Some(100.0)
    } else {
        None
    }
}

/// Map Romanian phenomenon/cloud text to a canonical condition and icon.
/// The cloud text only decides the icon when no precipitation matched.
fn condition_icon(phenomenon: &str, clouds: &str, is_day: bool) -> (&'static str, &'static str) {
    let p = phenomenon.trim().to_ascii_lowercase();
    let clear = if is_day { "clear-day" } else { "clear-night" };
    let partly = if is_day { "partly-cloudy-day" } else { "partly-cloudy-night" };
    if p.contains("polei") {
        return ("sleet", "sleet");
    }
    if p.contains("ceata") || p.contains("cetos") {
        return ("fog", "fog");
    }
    if p.contains("vijelie") || p.contains("fulger") || p.contains("tunet") || p.contains("thunder") {
        return ("thunderstorm", "thunderstorm");
    }
    if p.contains("grindina") || p.contains("hail") {
        return ("hail", "hail");
    }
    if p.contains("lapovita") || p.contains("sleet") {
        return ("sleet", "sleet");
    }
    if p.contains("ninsoare") || p.contains("zapada") || p.contains("snow") {
        return ("snow", "snow");
    }
    if p.contains("ploaie") || p.contains("rain") || p.contains("shower") {
        return ("rain", "rain");
    }
    let c = clouds.trim().to_ascii_lowercase();
    if c.contains("senin") {
        ("dry", clear)
    } else if c.contains("acoperit") {
        ("dry", "cloudy")
    } else if c.contains("invizibil") {
        ("fog", "fog")
    } else {
        ("dry", partly)
    }
}

/// Build a station from one GeoJSON feature; the coordinate bounds reject
/// bad Mercator conversions and stations outside Romania.
fn parse_feature(feature: Feature, response_date: &str) -> Option<Station> {
    let props = feature.properties;
    let name = props.nume.trim();
    if name.is_empty() {
        return None;
    }
    let x = feature.geometry.coordinates.first().and_then(value_num)?;
    let y = feature.geometry.coordinates.get(1).and_then(value_num)?;
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    let (lat, lon) = web_mercator_to_latlon(x, y);
    if !lat.is_finite() || !lon.is_finite() || !(43.0..=48.8).contains(&lat) || !(20.0..=30.3).contains(&lon) {
        return None;
    }
    let timestamp = parse_updated(&props.actualizat, response_date, lat, lon);
    let (wind_speed, wind_direction) = parse_wind(&props.vant);
    Some(Station {
        name: name.to_string(),
        lat,
        lon,
        temperature: value_num(&props.tempe),
        humidity: value_num(&props.umezeala),
        wind_speed,
        wind_direction,
        cloud_cover: cloud_cover_for(&props.nebulozitate),
        phenomenon: props.fenomen_e.trim().to_string(),
        clouds: props.nebulozitate.trim().to_string(),
        timestamp,
    })
}

fn load_stations() -> ApiResult<Vec<Station>> {
    // Shared feed refreshed every 5 minutes; cache the body for the same span.
    let bytes = cached_get_bytes(
        BASE,
        &[("lang", "en".to_string())],
        BODY_LIMIT,
        StdDuration::from_secs(300),
    )?;
    let resp: AnmResponse =
        serde_json::from_slice(&bytes).map_err(|e| format!("ANM observation parse: {e}"))?;
    let stations: Vec<Station> = resp
        .features
        .into_iter()
        .filter_map(|f| parse_feature(f, &resp.date))
        .collect();
    if stations.is_empty() {
        return Err("ANM observations had no stations".to_string());
    }
    Ok(stations)
}

fn current_response(station: &Station, dist_km: f64, lon: f64) -> CurrentResponse {
    let is_day = crate::provider::is_solar_day_ts(&station.timestamp, lon);
    let (condition, icon) = condition_icon(&station.phenomenon, &station.clouds, is_day);
    CurrentResponse {
        weather: CurrentWeather {
            timestamp: station.timestamp.clone(),
            source_id: Some(1),
            icon: Some(icon.to_string()),
            condition: Some(condition.to_string()),
            temperature: station.temperature,
            dew_point: super::dew_point_c(station.temperature, station.humidity),
            relative_humidity: station.humidity,
            // ANM reports station pressure (QFE) without station altitude.
            pressure_msl: None,
            visibility: None,
            cloud_cover: station.cloud_cover,
            precipitation_60: None,
            sunshine_60: None,
            solar_60: None,
            wind_speed_10: station.wind_speed,
            wind_direction_10: station.wind_direction,
            wind_gust_speed_10: None,
        },
        sources: vec![WeatherSource {
            id: 1,
            station_name: Some(station.name.clone()),
            height: None,
            distance: Some(dist_km * 1000.0),
        }],
        fallback: false,
    }
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let stations = load_stations()?;
    // Only stations reporting a temperature qualify; 150 km is the cutoff for
    // still calling the nearest one local.
    let (dist_km, station) = stations
        .iter()
        .filter(|s| s.temperature.is_some())
        .map(|s| (crate::pollen::distance_km(lat, lon, s.lat, s.lon), s))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .filter(|(d, _)| *d <= 150.0)
        .ok_or_else(|| "no ANM station nearby".to_string())?;
    Ok(current_response(station, dist_km, lon))
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    // ANM has no machine-readable hourly forecast here; Open-Meteo serves it.
    let mut resp = crate::provider::open_meteo::weather(lat, lon)?;
    resp.hourly_open_meteo = true;
    Ok(resp)
}

/// Romanian observation stations as map markers.
pub fn station_markers_in_bbox(_north: f64, _south: f64, _west: f64, _east: f64) -> ApiResult<Vec<crate::stations::StationMarker>> {
    Ok(load_stations()?
        .into_iter()
        .map(|s| crate::stations::StationMarker {
            id: format!("anm:{:.4},{:.4}", s.lat, s.lon),
            name: s.name,
            lat: s.lat,
            lon: s.lon,
            elevation_m: None,
        })
        .collect())
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["RO"],
    tz: TzRule::EuDst(120),
    base_credits: &[(
        "Administrația Națională de Meteorologie (CC BY 4.0)",
        "https://www.meteoromania.ro",
    )],
    forecast_days: 10,
    current: CurrentHandler::Native(super::anm::current_weather),
    weather: WeatherHandler::OpenMeteoHourlyByDesign(super::anm::weather),
    alerts: AlertsHandler::MeteoAlarm,
    station_markers: StationMarkersHandler::Bbox(super::anm::station_markers_in_bbox),
    ..ProviderSpec::new(
        super::ProviderId::Anm,
        "anm",
        "Administrația Națională de Meteorologie (ANM)",
    )
};

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Vec<Station> {
        let resp: AnmResponse =
            serde_json::from_str(include_str!("../../../../tests/fixtures/anm_stations.json")).unwrap();
        assert!(!resp.date.is_empty());
        resp.features
            .into_iter()
            .filter_map(|f| parse_feature(f, &resp.date))
            .collect()
    }

    #[test]
    fn parses_stations_and_converts_mercator_coordinates() {
        let stations = fixture();
        assert_eq!(stations.len(), 13);
        let baneasa = stations.iter().find(|s| s.name == "BUCURESTI BANEASA").unwrap();
        assert!((baneasa.lat - 44.48).abs() < 0.05, "{}", baneasa.lat);
        assert!((baneasa.lon - 26.08).abs() < 0.05, "{}", baneasa.lon);
        assert_eq!(baneasa.temperature, Some(-3.4));
        assert_eq!(baneasa.humidity, Some(98.0));
        assert_eq!(baneasa.wind_speed, Some(0.2 * 3.6));
        assert_eq!(baneasa.wind_direction, Some(202.5)); // SSV
        assert!(baneasa.timestamp.starts_with("2026-12-18T09:00:00"), "{}", baneasa.timestamp);
        assert!(baneasa.timestamp.ends_with("+02:00"), "{}", baneasa.timestamp);
        assert_eq!(baneasa.phenomenon, "aer cetos");
        let (condition, icon) = condition_icon(&baneasa.phenomenon, &baneasa.clouds, true);
        assert_eq!((condition, icon), ("fog", "fog"));
        let current = current_response(baneasa, 2.0, 26.08);
        // Station pressure (QFE) is not reduced to sea level by ANM.
        assert_eq!(current.weather.pressure_msl, None);
        assert!(current.weather.temperature.is_some());
    }

    #[test]
    fn handles_indisponibil_and_wind_directions() {
        assert_eq!(value_num(&Value::String("indisponibil".into())), None);
        assert_eq!(value_num(&Value::String("12.5".into())), Some(12.5));
        assert_eq!(value_num(&Value::String("-0.1".into())), Some(-0.1));
        assert_eq!(parse_wind("indisponibil"), (None, None));
        assert_eq!(parse_wind("4.3 m/s, directia : V"), (Some(4.3 * 3.6), Some(270.0)));
        assert_eq!(parse_wind("  4.3 m/s, directia : V"), (Some(4.3 * 3.6), Some(270.0)));
        assert_eq!(parse_wind("2.0 m/s, directia : SV").1, Some(225.0));
        assert_eq!(parse_wind("2.0 m/s, directia : NV").1, Some(315.0));
        assert_eq!(parse_wind("2.0 m/s, directia : VNV").1, Some(292.5));
        assert_eq!(parse_wind("2.0 m/s, directia : NNV").1, Some(337.5));
        let stations = fixture();
        let constanta = stations.iter().find(|s| s.name == "CONSTANTA").unwrap();
        assert_eq!(constanta.phenomenon, "indisponibil");
        assert_eq!(constanta.temperature, Some(8.0));
        assert_eq!(constanta.wind_direction, Some(180.0));
        let (condition, icon) = condition_icon("", "cer senin", true);
        assert_eq!((condition, icon), ("dry", "clear-day"));
        let (condition, icon) = condition_icon("precipitatii cu depunere de polei", "cer acoperit", true);
        assert_eq!((condition, icon), ("sleet", "sleet"));
    }

    #[test]
    #[ignore = "network: live ANM and MeteoAlarm endpoints"]
    fn live_current_forecast_and_alerts() {
        let current = current_weather(44.4268, 26.1025).expect("live current");
        assert!(current.weather.temperature.is_some());
        assert!(current.weather.timestamp.contains('T'));
        let forecast = weather(44.4268, 26.1025).expect("live forecast");
        assert!(forecast.hourly_open_meteo && !forecast.weather.is_empty());
        let _ = crate::provider::alerts(44.4268, 26.1025, "Europe/Bucharest").expect("live alerts");
        let _ = crate::provider::warning_map(44.4268, 26.1025, Utc::now()).expect("live map");
    }
}