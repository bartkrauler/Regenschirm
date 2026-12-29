//! Icelandic Meteorological Office (Veðurstofa Íslands / IMO).
//!
//! Supplies automatic station observations (10-minute latest, hourly
//! fallback), hourly station history and CAP weather warnings with polygons.
//! Forecasts come from `xmlweather.vedur.is` for the full 10-day horizon;
//! Open-Meteo supplies only the shared fetch fallback.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, HistoryHandler, StationMarkersHandler, WarningMapHandler, WeatherHandler};
use crate::api::{
    Alert, AlertsResponse, ApiResult, CurrentResponse, CurrentWeather, WeatherRecord,
    WeatherResponse, WeatherSource, get_bytes_url_optional, get_json_url_limited,
};
use crate::provider::{ProviderId, cached_get_bytes, to_local_rfc3339};
use crate::warning_map::{WarningArea, WarningMap, WarningPoly};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration as StdDuration, Instant};

const BASE: &str = "https://api.vedur.is";
const STATIONS_URL: &str = "https://api.vedur.is/weather/stations";
const CAP_URL: &str = "https://api.vedur.is/cap/v1/capbroker/active/detailed/all";
const BODY_LIMIT: u64 = 4 * 1024 * 1024;
const CAP_LIMIT: u64 = 8 * 1024 * 1024;
const STATION_TTL: StdDuration = StdDuration::from_secs(24 * 3600);

#[derive(Clone, Deserialize)]
struct Station {
    #[serde(default)]
    station: i64,
    #[serde(default)]
    name: String,
    #[serde(rename = "type", default)]
    station_type: String,
    #[serde(default)]
    lat: f64,
    #[serde(default)]
    lon: f64,
    #[serde(default)]
    ele: Option<f64>,
    #[serde(default)]
    ending: Option<serde_json::Value>,
}

/// Active automatic station list cached in-process for 24 h.
type StationsCache = Option<(Instant, Vec<Station>)>;
static STATIONS: OnceLock<Mutex<StationsCache>> = OnceLock::new();

/// Keep active automatic stations: `ending` is set for closed stations and
/// `type == "sj"` is IMO's automatic weather-station category.
fn active_aws_stations(all: Vec<Station>) -> Vec<Station> {
    all.into_iter()
        .filter(|s| {
            s.ending.is_none()
                && s.station_type == "sj"
                && s.station > 0
                && s.lat.is_finite()
                && s.lon.is_finite()
                && !s.name.trim().is_empty()
        })
        .collect()
}

fn load_stations() -> ApiResult<Vec<Station>> {
    let cell = STATIONS.get_or_init(|| Mutex::new(None));
    if let Some((at, list)) = cell.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && at.elapsed() < STATION_TTL {
            return Ok(list.clone());
        }
    let all: Vec<Station> = get_json_url_limited(
        STATIONS_URL,
        &[("format", "json".to_string())],
        BODY_LIMIT,
    )?;
    let list = active_aws_stations(all);
    if list.is_empty() {
        return Err("no active IMO stations".to_string());
    }
    *cell.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), list.clone()));
    Ok(list)
}

fn nearest_stations(stations: &[Station], lat: f64, lon: f64) -> Vec<(f64, Station)> {
    let mut list: Vec<(f64, Station)> = stations
        .iter()
        .map(|s| (crate::pollen::distance_km(lat, lon, s.lat, s.lon), s.clone()))
        .filter(|(d, _)| *d <= 180.0)
        .collect();
    list.sort_by(|a, b| a.0.total_cmp(&b.0));
    list
}

/// Observation row from the AWS latest/hourly endpoints. `p` is sea-level
/// pressure; the station-pressure field `ps` is deliberately not mapped.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Reading {
    time: String,
    t: Option<f64>,
    rh: Option<f64>,
    td: Option<f64>,
    f: Option<f64>,
    fg: Option<f64>,
    d: Option<f64>,
    p: Option<f64>,
    r: Option<f64>,
}

fn parse_latest(bytes: &[u8]) -> ApiResult<Vec<Reading>> {
    let readings: Vec<Reading> = serde_json::from_slice(bytes)
        .map_err(|e| format!("IMO observation parse: {e}"))?;
    Ok(readings)
}

/// Fetch `latest` for 10-minute or hourly data; an absent station/endpoint or
/// an empty body (204) is `Ok(None)`, and the newest row wins.
fn fetch_latest(station_id: i64, kind: &str) -> ApiResult<Option<Reading>> {
    let url = format!("{BASE}/weather/observations/aws/{kind}/latest");
    let params = [
        ("station_id", station_id.to_string()),
        ("format", "json".to_string()),
    ];
    let Some(bytes) = get_bytes_url_optional(&url, &params, BODY_LIMIT)? else {
        return Ok(None);
    };
    if bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(None);
    }
    let readings = parse_latest(&bytes)?;
    Ok(readings.into_iter().max_by(|a, b| a.time.cmp(&b.time)))
}

/// IMO timestamps are UTC and sometimes omit the `Z`; append it when the
/// string is not already RFC3339 so `to_local_rfc3339` can parse it.
fn local_timestamp(raw: &str, lat: f64, lon: f64) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Utc::now().to_rfc3339();
    }
    if crate::api::parse_ts(trimmed).is_some() {
        return to_local_rfc3339(trimmed, ProviderId::Imo, lat, lon);
    }
    let rfc = format!("{trimmed}Z");
    to_local_rfc3339(&rfc, ProviderId::Imo, lat, lon)
}

fn current_from_reading(
    station: &Station,
    reading: &Reading,
    ten_minute: bool,
    dist_km: f64,
    lat: f64,
    lon: f64,
) -> CurrentResponse {
    let timestamp = local_timestamp(&reading.time, lat, lon);
    // shortcut: IMO 10-minute rainfall `r` is an interval accumulation; shown
    // as hourly rate (×6) while the hourly fallback is already hourly.
    let precipitation_60 = reading.r.map(|v| if ten_minute { v * 6.0 } else { v });
    let (condition, icon) = crate::provider::current_icon(reading.t, precipitation_60, None, None, lon);
    CurrentResponse {
        weather: CurrentWeather {
            timestamp,
            source_id: Some(1),
            icon,
            condition,
            temperature: reading.t,
            dew_point: reading.td.or_else(|| super::dew_point_c(reading.t, reading.rh)),
            relative_humidity: reading.rh,
            // `p` is mean sea level pressure; station-pressure `ps` is never mapped.
            pressure_msl: reading.p,
            visibility: None,
            cloud_cover: None,
            precipitation_60,
            sunshine_60: None,
            solar_60: None,
            wind_speed_10: reading.f.map(|v| v * 3.6),
            wind_direction_10: reading.d,
            wind_gust_speed_10: reading.fg.map(|v| v * 3.6),
        },
        sources: vec![WeatherSource {
            id: 1,
            station_name: Some(station.name.clone()),
            height: station.ele,
            distance: Some(dist_km * 1000.0),
        }],
        fallback: false,
    }
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let stations = load_stations()?;
    let candidates = nearest_stations(&stations, lat, lon);
    if candidates.is_empty() {
        return Err("no IMO station nearby".to_string());
    }
    // Probe the three nearest stations to tolerate failing/sparse sensors.
    let probe: Vec<&(f64, Station)> = candidates.iter().take(3).collect();
    // Prefer 10-minute data for every probe before falling back to hourly;
    // some older stations only serve the hourly latest. Wind-only AWS sensors
    // (t is null) are kept only as a last resort.
    let mut wind_only: Option<CurrentResponse> = None;
    for (kind, ten_minute) in [("10min", true), ("hour", false)] {
        for (dist, station) in &probe {
            // One failing station must not hide a healthy neighbour.
            let Ok(Some(reading)) = fetch_latest(station.station, kind) else { continue };
            if reading.t.is_some() {
                return Ok(current_from_reading(station, &reading, ten_minute, *dist, lat, lon));
            }
            if wind_only.is_none() {
                wind_only = Some(current_from_reading(station, &reading, ten_minute, *dist, lat, lon));
            }
        }
    }
    wind_only.ok_or_else(|| "no IMO observation data for nearby stations".to_string())
}

// ---- forecast: xmlweather.vedur.is + Open-Meteo horizon ----

const XML_FORECAST_URL: &str = "https://xmlweather.vedur.is/";

/// Major Icelandic forecast station IDs for `xmlweather.vedur.is` (live-verified
/// forecast stations from IMO's station list).
const FORECAST_STATIONS: &[(&str, &str, f64, f64)] = &[
    ("1", "Reykjavík", 64.1289, -21.9082),
    ("3471", "Akureyri", 65.6961, -18.1113),
    ("2644", "Ísafjörður", 66.06, -23.1847),
    ("571", "Egilsstaðir", 65.283, -14.4025),
    ("5544", "Höfn", 64.2691, -15.2135),
    ("36049", "Vík", 63.4521, -19.0378),
    ("990", "Keflavík", 63.9802, -22.5953),
    ("6300", "Selfoss", 63.9355, -20.9707),
];

fn nearest_forecast_station(lat: f64, lon: f64) -> (&'static str, &'static str) {
    FORECAST_STATIONS
        .iter()
        .map(|(id, name, la, lo)| (crate::pollen::distance_km(lat, lon, *la, *lo), *id, *name))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, id, name)| (id, name))
        .unwrap_or(("1", "Reykjavík"))
}

fn vedur_icon(text: &str) -> (&'static str, &'static str) {
    let l = text.to_ascii_lowercase();
    if l.contains("thunder") {
        ("thunderstorm", "thunderstorm")
    } else if l.contains("snow") || l.contains("sleet") {
        ("snow", "snow")
    } else if l.contains("rain") || l.contains("shower") || l.contains("drizzle") {
        ("rain", "rain")
    } else if l.contains("fog") || l.contains("mist") {
        ("fog", "fog")
    } else if l.contains("clear") {
        ("dry", "clear-day")
    } else if l.contains("partly") || l.contains("scattered") {
        ("dry", "partly-cloudy-day")
    } else {
        ("dry", "cloudy")
    }
}

fn parse_vedur_xml(xml: &str, lat: f64, lon: f64) -> Vec<WeatherRecord> {
    let mut out = Vec::new();
    for block in crate::provider::xml::blocks(xml, "<forecast>", "</forecast>") {
        let Some(ftime) = crate::provider::xml::text(block, "ftime") else { continue };
        let iso = format!("{}Z", ftime.trim().replace(' ', "T"));
        let ts = local_timestamp(&iso, lat, lon);
        let temp = crate::provider::xml::f64(block, "T");
        let wind_ms = crate::provider::xml::f64(block, "F");
        let wx = crate::provider::xml::text(block, "W").unwrap_or_default();
        let (cond, icon) = vedur_icon(&wx);
        out.push(WeatherRecord {
            timestamp: ts,
            temperature: temp,
            precipitation: None,
            precipitation_probability: None,
            relative_humidity: None,
            condition: Some(cond.to_string()),
            icon: Some(icon.to_string()),
            solar: None,
            sunshine: None,
            wind_speed: wind_ms.map(|v| v * 3.6),
            wind_direction: crate::provider::xml::text(block, "D")
                .and_then(|d| crate::provider::nws::compass_deg_pub(&d)),
            wind_gust_speed: None,
        });
    }
    out
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let (id, _name) = nearest_forecast_station(lat, lon);
    let bytes = cached_get_bytes(
        XML_FORECAST_URL,
        &[
            ("op_w", "xml".to_string()),
            ("type", "forec".to_string()),
            ("lang", "en".to_string()),
            ("view", "xml".to_string()),
            ("ids", id.to_string()),
        ],
        512 * 1024,
        StdDuration::from_secs(1800),
    )?;
    let records = parse_vedur_xml(&String::from_utf8_lossy(&bytes), lat, lon);
    if records.is_empty() {
        return Err(format!("IMO xmlweather forecast for station {id} is empty"));
    }
    Ok(WeatherResponse {
        weather: records,
        daily: Vec::new(),
        fallback: false,
        days4_10_open_meteo: false,
        hourly_open_meteo: false,
        confidence: Vec::new(),
        confidence_open_meteo: false,
    })
}

// ---- hourly history ----

fn parse_history(bytes: &[u8], date: &str, lat: f64, lon: f64) -> ApiResult<Vec<WeatherRecord>> {
    let rows: Vec<Reading> = serde_json::from_slice(bytes)
        .map_err(|e| format!("IMO history parse: {e}"))?;
    let mut records = Vec::new();
    for row in rows {
        if !row.time.starts_with(date) {
            continue;
        }
        records.push(WeatherRecord {
            timestamp: local_timestamp(&row.time, lat, lon),
            temperature: row.t,
            precipitation: row.r,
            precipitation_probability: None,
            relative_humidity: row.rh,
            condition: None,
            icon: None,
            solar: None,
            sunshine: None,
            wind_speed: row.f.map(|v| v * 3.6),
            wind_direction: row.d,
            wind_gust_speed: row.fg.map(|v| v * 3.6),
        });
    }
    records.sort_by_cached_key(|r| crate::api::parse_ts(&r.timestamp).map(|t| t.timestamp()));
    Ok(records)
}

fn history_response(records: Vec<WeatherRecord>) -> WeatherResponse {
    WeatherResponse {
        weather: records,
        fallback: false,
        days4_10_open_meteo: false,
        daily: Vec::new(),
        hourly_open_meteo: false,
        confidence: Vec::new(),
        confidence_open_meteo: false,
    }
}

/// Prefer a station that reports temperatures; wind-only stations (t = null)
/// are kept only as a last resort.
fn better_history(
    records: Vec<WeatherRecord>,
    wind_only: &mut Option<Vec<WeatherRecord>>,
) -> Option<Vec<WeatherRecord>> {
    if records.is_empty() {
        return None;
    }
    if records.iter().any(|r| r.temperature.is_some()) {
        return Some(records);
    }
    wind_only.get_or_insert(records);
    None
}

pub fn history_day(lat: f64, lon: f64, date: &str) -> ApiResult<Option<WeatherResponse>> {
    let stations = load_stations()?;
    let candidates = nearest_stations(&stations, lat, lon);
    let url = format!("{BASE}/weather/observations/aws/hour");
    let mut wind_only = None;
    // Try the three nearest stations; a station with temperature beats a
    // closer wind-only sensor, which is only returned as a last resort.
    for (_, station) in candidates.iter().take(3) {
        let params = [
            ("station_id", station.station.to_string()),
            ("day_from", date.to_string()),
            ("day_to", date.to_string()),
            ("format", "json".to_string()),
        ];
        let Some(bytes) = get_bytes_url_optional(&url, &params, BODY_LIMIT)? else {
            continue;
        };
        if bytes.iter().all(|b| b.is_ascii_whitespace()) {
            continue;
        }
        let records = parse_history(&bytes, date, lat, lon)?;
        if let Some(records) = better_history(records, &mut wind_only) {
            return Ok(Some(history_response(records)));
        }
    }
    Ok(wind_only.map(history_response))
}

// ---- CAP warnings ----

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
struct CapWarning {
    identifier: String,
    event_en: String,
    event_is: String,
    headline_en: String,
    headline_is: String,
    description_en: String,
    description_is: String,
    severity: String,
    onset: String,
    expires: String,
    sent: String,
    sender: String,
    msgtype: String,
    polygon: Vec<String>,
    geocode_en: HashMap<String, Vec<String>>,
    geocode_is: HashMap<String, Vec<String>>,
}

/// CAP polygon strings are space-separated `lat,lon` latitudes/longitudes.
fn warning_polygons(warning: &CapWarning) -> Vec<WarningPoly> {
    warning
        .polygon
        .iter()
        .filter_map(|raw| crate::provider::meteoalarm::parse_polygon(raw))
        .collect()
}

fn parse_active_warnings(bytes: &[u8]) -> ApiResult<Vec<CapWarning>> {
    if bytes.iter().all(|b| b.is_ascii_whitespace()) {
        // HTTP 204 No Content: no active warnings right now.
        return Ok(Vec::new());
    }
    serde_json::from_slice(bytes).map_err(|e| format!("IMO CAP parse: {e}"))
}

fn fetch_warnings() -> ApiResult<Vec<CapWarning>> {
    // alerts and warning_map fetch together; share one short-lived response.
    let bytes = cached_get_bytes(CAP_URL, &[], CAP_LIMIT, StdDuration::from_secs(60))?;
    parse_active_warnings(&bytes)
}

fn local_cap_stamp(raw: &str, lat: f64, lon: f64) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Some(parsed) = crate::api::parse_ts(trimmed) else { return trimmed.to_string() };
    parsed
        .with_timezone(&Utc)
        .with_timezone(&crate::provider::local_offset(ProviderId::Imo, lat, lon, parsed.with_timezone(&Utc)))
        .to_rfc3339()
}

/// Human-readable area list from CAP geocodes; keys are sorted for stable
/// output (serde_json maps are unordered), English first, Icelandic fallback.
fn area_desc(warning: &CapWarning) -> Option<String> {
    let collect = |map: &HashMap<String, Vec<String>>| -> Vec<String> {
        let mut keys: Vec<&String> = map.keys().collect();
        keys.sort();
        keys.into_iter()
            .flat_map(|k| map.get(k).cloned().unwrap_or_default())
            .filter(|s| !s.trim().is_empty())
            .collect()
    };
    let mut names = collect(&warning.geocode_en);
    if names.is_empty() {
        names = collect(&warning.geocode_is);
    }
    (!names.is_empty()).then(|| names.join(", "))
}

fn warning_alert(warning: &CapWarning, lat: f64, lon: f64) -> Alert {
    let pick = |en: &str, is: &str| -> Option<String> {
        let value = if !en.trim().is_empty() { en } else { is };
        (!value.trim().is_empty()).then(|| value.trim().to_string())
    };
    let onset_raw = if !warning.onset.trim().is_empty() { &warning.onset } else { &warning.sent };
    let onset = local_cap_stamp(onset_raw, lat, lon);
    let expires = if warning.expires.trim().is_empty() {
        None
    } else {
        Some(local_cap_stamp(&warning.expires, lat, lon))
    };
    Alert {
        id: crate::provider::fnv1a_id(&warning.identifier),
        severity: Some(super::meteoalarm::severity_from_cap(&warning.severity).to_string()),
        onset,
        expires,
        event_de: None,
        event_en: pick(&warning.event_en, &warning.event_is),
        headline_de: None,
        headline_en: pick(&warning.headline_en, &warning.headline_is),
        description_de: None,
        description_en: pick(&warning.description_en, &warning.description_is),
        instruction_de: None,
        instruction_en: None,
        source: crate::api::AlertSource::Dwd,
        is_civil: Some(false),
        alert_source_label: Some("IMO".to_string()),
        external_id: (!warning.identifier.is_empty()).then(|| warning.identifier.clone()),
        area_desc: area_desc(warning),
        sender_name: (!warning.sender.trim().is_empty()).then(|| warning.sender.clone()),
        url: Some("https://www.vedur.is/".to_string()),
        is_cancel: warning.msgtype.eq_ignore_ascii_case("Cancel"),
        scope: crate::api::WarningScope::Commune,
    }
}

fn warning_expired(warning: &CapWarning, now: DateTime<Utc>) -> bool {
    if warning.expires.trim().is_empty() {
        return false;
    }
    crate::api::parse_ts(warning.expires.trim())
        .is_some_and(|exp| exp.with_timezone(&Utc) <= now)
}

fn alerts_from_warnings(
    warnings: &[CapWarning],
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> Vec<Alert> {
    let mut seen = HashSet::new();
    let mut alerts = Vec::new();
    for warning in warnings {
        if warning.msgtype.eq_ignore_ascii_case("Cancel")
            || warning_expired(warning, now)
        {
            continue;
        }
        // Alerts without polygons are kept (unlike MET Norway), but a polygon
        // must contain the point.
        let polygons = warning_polygons(warning);
        if !polygons.is_empty() && !crate::warning_map::point_in_polys(lat, lon, &polygons) {
            continue;
        }
        if !warning.identifier.is_empty() && !seen.insert(warning.identifier.clone()) {
            continue;
        }
        alerts.push(warning_alert(warning, lat, lon));
    }
    alerts
}

/// One CAP identifier can arrive once per affected area; merge those into a
/// single map area with combined polygons and the highest severity rank.
fn warning_map_from_warnings(
    warnings: &[CapWarning],
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> WarningMap {
    let mut grouped: std::collections::BTreeMap<String, WarningArea> =
        std::collections::BTreeMap::new();
    for (index, warning) in warnings.iter().enumerate() {
        if warning.msgtype.eq_ignore_ascii_case("Cancel")
            || warning_expired(warning, now)
        {
            continue;
        }
        let polygons = warning_polygons(warning);
        if polygons.is_empty() {
            continue;
        }
        let expires = if warning.expires.trim().is_empty() {
            None
        } else {
            Some(local_cap_stamp(&warning.expires, lat, lon))
        };
        let key = if warning.identifier.trim().is_empty() {
            format!("__warning_{index}")
        } else {
            warning.identifier.clone()
        };
        if let Some(existing) = grouped.get_mut(&key) {
            existing.polygons.extend(polygons);
            let severity = super::meteoalarm::severity_from_cap(&warning.severity);
            if crate::alerts::severity_rank(Some(severity))
                > crate::alerts::severity_rank(Some(&existing.severity))
            {
                existing.severity = severity.to_string();
                let (r, g, b) = crate::alerts::severity_color(Some(&existing.severity));
                existing.color = (r, g, b);
            }
            continue;
        }
        let severity = super::meteoalarm::severity_from_cap(&warning.severity).to_string();
        let (r, g, b) = crate::alerts::severity_color(Some(&severity));
        let event = if !warning.event_en.trim().is_empty() {
            warning.event_en.trim().to_string()
        } else {
            warning.event_is.trim().to_string()
        };
        let headline = if !warning.headline_en.trim().is_empty() {
            warning.headline_en.trim().to_string()
        } else {
            warning.headline_is.trim().to_string()
        };
        let description = if !warning.description_en.trim().is_empty() {
            warning.description_en.trim().to_string()
        } else {
            warning.description_is.trim().to_string()
        };
        grouped.insert(
            key,
            WarningArea {
                event,
                severity,
                color: (r, g, b),
                headline,
                description,
                instruction: None,
                onset: Some(local_cap_stamp(&warning.onset, lat, lon)).filter(|s| !s.is_empty()),
                expires,
                polygons,
                hit_iso: None,
                hit_emma_ids: Vec::new(),
                scope: crate::api::WarningScope::Commune,
                identifier: None,
                area_desc: None,
                sender_name: None,
            },
        );
    }
    let mut areas: Vec<WarningArea> = grouped.into_values().collect();
    areas.sort_by_key(|area| crate::alerts::severity_rank(Some(&area.severity)));
    WarningMap { areas }
}

pub fn alerts(lat: f64, lon: f64) -> ApiResult<AlertsResponse> {
    let warnings = fetch_warnings()?;
    Ok(AlertsResponse {
        alerts: alerts_from_warnings(&warnings, lat, lon, Utc::now()),
        location: None,
        civil_failed: false,
        civil_fetched_at: None,
    })
}

pub fn warning_map(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<WarningMap> {
    let warnings = fetch_warnings()?;
    Ok(warning_map_from_warnings(&warnings, lat, lon, now))
}

/// Active automatic IMO weather stations as map markers.
pub fn station_markers_in_bbox(_north: f64, _south: f64, _west: f64, _east: f64) -> ApiResult<Vec<crate::stations::StationMarker>> {
    Ok(load_stations()?
        .into_iter()
        .map(|s| crate::stations::StationMarker {
            id: format!("imo:{}", s.station),
            name: s.name,
            lat: s.lat,
            lon: s.lon,
            elevation_m: s.ele.filter(|h| h.is_finite()),
        })
        .collect())
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["IS"],
    tz: TzRule::Fixed(0),
    base_credits: &[(
        "Veðurstofa Íslands / IMO (CC BY 4.0)",
        "https://www.vedur.is",
    )],
    history_source_label: Some("Veðurstofa Íslands"),
    forecast_days: 10,
    current: CurrentHandler::Native(super::imo::current_weather),
    weather: WeatherHandler::Native(super::imo::weather),
    history: HistoryHandler::Native(super::imo::history_day),
    alerts: AlertsHandler::Native(super::imo::alerts),
    warning_map: Some(WarningMapHandler::WithNow(super::imo::warning_map)),
    station_markers: StationMarkersHandler::Bbox(super::imo::station_markers_in_bbox),
    ..ProviderSpec::new(
        super::ProviderId::Imo,
        "imo",
        "Icelandic Meteorological Office (Veðurstofa Íslands)",
    )
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn station_list_keeps_only_automatic_weather_stations() {
        let all: Vec<Station> =
            serde_json::from_str(include_str!("../../../../tests/fixtures/imo_stations.json")).unwrap();
        assert!(all.len() >= 3);
        assert!(all.iter().any(|s| s.station == 1350));
        let active = active_aws_stations(all);
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].station, 1350);
        assert_eq!(active[0].station_type, "sj");
    }

    #[test]
    fn parses_latest_reading_and_units() {
        let readings: Vec<Reading> =
            serde_json::from_str(include_str!("../../../../tests/fixtures/imo_10min.json")).unwrap();
        let reading = readings.last().unwrap();
        assert_eq!(reading.t, Some(-0.89));
        assert_eq!(reading.rh, Some(83.0));
        let station = Station {
            station: 1350,
            name: "Keflavíkurflugvöllur".into(),
            station_type: "sj".into(),
            lat: 63.985,
            lon: -22.605,
            ele: Some(50.0),
            ending: None,
        };
        let current = current_from_reading(&station, reading, true, 2.0, 63.985, -22.605);
        assert!(current.weather.wind_speed_10.unwrap() > 10.0);
        assert!(current.weather.wind_gust_speed_10.unwrap() > current.weather.wind_speed_10.unwrap());
        assert!(current.weather.timestamp.ends_with("+00:00"));
        assert!(current.weather.pressure_msl.unwrap() > 950.0);
    }

    #[test]
    fn parses_hourly_history_fixture() {
        let bytes = include_bytes!("../../../../tests/fixtures/imo_history.json");
        let rows = parse_history(bytes, "2026-12-16", 63.985, -22.605).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].temperature, Some(2.4));
        assert!(rows[0].wind_speed.unwrap() > 0.0);
        assert!(rows[0].timestamp.starts_with("2026-12-16T00:00:00"));
    }

    #[test]
    fn parses_cap_warnings_and_handles_204() {
        assert!(parse_active_warnings(b"").unwrap().is_empty());
        let warnings = parse_active_warnings(include_bytes!("../../../../tests/fixtures/imo_alerts.json")).unwrap();
        assert_eq!(warnings.len(), 1);
        let polygons = warning_polygons(&warnings[0]);
        assert_eq!(polygons.len(), 1);
        let now = crate::api::parse_ts("2026-11-26T21:00:00Z").unwrap().with_timezone(&Utc);
        let north = alerts_from_warnings(&warnings, 65.8, -17.5, now);
        assert_eq!(north.len(), 1);
        assert_eq!(north[0].alert_source_label.as_deref(), Some("IMO"));
        assert_eq!(north[0].severity.as_deref(), Some("moderate"));
        assert!(north[0].expires.is_some());
        let south = alerts_from_warnings(&warnings, 64.0, -22.0, now);
        assert!(south.is_empty());
        let expired = now + chrono::Duration::days(2);
        assert!(alerts_from_warnings(&warnings, 65.8, -17.5, expired).is_empty());
        let map = warning_map_from_warnings(&warnings, 64.0, -22.0, now);
        assert_eq!(map.areas.len(), 1);
        assert!(map.areas[0].onset.is_some());

        // The same CAP identifier can arrive once per area; map polygons merge.
        let mut same_id = warnings.clone();
        let mut second = warnings[0].clone();
        second.polygon = vec!["65.0,-19.0 65.0,-18.0 65.5,-18.0 65.5,-19.0 65.0,-19.0".into()];
        same_id.push(second);
        let merged = warning_map_from_warnings(&same_id, 64.0, -22.0, now);
        assert_eq!(merged.areas.len(), 1);
        assert_eq!(merged.areas[0].polygons.len(), 2);
    }

    #[test]
    fn history_prefers_temperature_station_over_wind_only() {
        let ok_bytes = include_bytes!("../../../../tests/fixtures/imo_history.json");
        let with_temp = parse_history(ok_bytes, "2026-12-16", 63.985, -22.605).unwrap();
        let wind_only = parse_history(
            br#"[{"time":"2026-12-16T00:00:00","f":10.1,"d":20,"t":null}]"#,
            "2026-12-16",
            66.07,
            -23.13,
        )
        .unwrap();
        assert!(wind_only.iter().all(|r| r.temperature.is_none()));
        let mut fallback = None;
        assert!(better_history(wind_only.clone(), &mut fallback).is_none());
        assert_eq!(fallback.as_ref().map(|r| r.len()), Some(1));
        let chosen = better_history(with_temp, &mut fallback).expect("temperature station");
        assert!(chosen.iter().any(|r| r.temperature.is_some()));
    }

    #[test]
    fn parses_vedur_xml_forecast() {
        let xml = r#"<forecasts><station id="1"><forecast><ftime>2026-12-21 10:00:00</ftime><F>6</F><D>NNE</D><T>2</T><W>Light rain</W></forecast></station></forecasts>"#;
        let recs = parse_vedur_xml(xml, 64.15, -21.94);
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].temperature, Some(2.0));
        assert_eq!(recs[0].icon.as_deref(), Some("rain"));
        assert_eq!(recs[0].wind_direction, Some(22.5));
    }

    #[test]
    #[ignore = "network: live IMO endpoints"]
    fn live_current_forecast_history_and_alerts() {
        let current = current_weather(64.1466, -21.9426).expect("live current");
        assert!(current.weather.temperature.is_some());
        let weather = weather(64.1466, -21.9426).expect("live forecast");
        assert!(!weather.hourly_open_meteo && !weather.weather.is_empty());
        let history = history_day(64.1466, -21.9426, "2026-12-16").expect("live history");
        assert!(history.is_some_and(|w| !w.weather.is_empty()));
        let alerts = alerts(64.1466, -21.9426).expect("live alerts");
        assert!(alerts.alerts.len() <= 20);
        let _ = warning_map(64.1466, -21.9426, Utc::now()).expect("live map");
    }
}