//! SMHI (Sweden) open data.
//!
//! Supplies SNOW1g point forecasts, METOBS station observations (active
//! stations only), impact-based warnings (IBWW GeoJSON polygons), VMA civil
//! alerts via Sveriges Radio's CAP-JSON feed (matched by reverse-geocoded
//! county name), the FWIF forest-fire index and the national radar composite
//! (SWEREF99 TM PNGs reprojected to Web Mercator).
//!
//! shortcut: history is not served (the corrected-archive endpoint is a
//! whole-series download, too heavy for mobile); VMA location filtering
//! matches the reverse-geocoded county name instead of polygons.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, FireDangerHandler, RadarHandler, StationMarkersHandler, WarningMapHandler, WeatherHandler};
use crate::api::{
    ApiResult, CurrentResponse, CurrentWeather, WeatherRecord, WeatherResponse,
    WeatherSource, get_bytes_url, get_json_url_limited,
};
use crate::fire_danger::{FireDangerDay, FireDangerReport};
use crate::pollen::distance_km;
use crate::provider::{ProviderId, finite_f64, limit_radar_frames, trusted_provider_url};
use crate::radar::{
    RadarFrameData, RadarFrames, WIDGET_FALLBACK_5MIN, WidgetRadarRequest, decode_png_rgba,
    smhi_tm_to_mercator,
};
use crate::warning_map::{WarningArea, WarningMap};
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const FCST: &str = "https://opendata-download-metfcst.smhi.se/api/category";
const METOBS: &str = "https://opendata-download-metobs.smhi.se/api/version/1.0";
const BODY_LIMIT: u64 = 12 * 1024 * 1024;

// ---- SNOW1g forecast ----

#[derive(Debug, Deserialize)]
struct Snow1g {
    #[serde(default)]
    #[allow(dead_code)]
    created_time: Option<String>,
    #[serde(default)]
    #[serde(rename = "timeSeries")]
    time_series: Vec<SnowStep>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnowStep {
    #[serde(default)]
    time: String,
    #[serde(default)]
    data: SnowData,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
struct SnowData {
    #[serde(default)]
    air_temperature: Option<f64>,
    #[serde(default)]
    wind_from_direction: Option<f64>,
    #[serde(default)]
    wind_speed: Option<f64>,
    #[serde(default)]
    wind_speed_of_gust: Option<f64>,
    #[serde(default)]
    relative_humidity: Option<f64>,
    #[serde(default)]
    precipitation_amount_mean_deterministic: Option<f64>,
    #[serde(default)]
    probability_of_precipitation: Option<f64>,
    #[serde(default)]
    symbol_code: Option<i64>,
}

/// SMHI symbol_code groups (1..27) -> canonical (condition, icon stem,
/// is_precip). The codes carry no day/night flag; `symbol_icon` adds it from
/// solar time.
fn symbol_group(code: i64) -> (&'static str, &'static str, bool) {
    match code {
        1 | 2 => ("dry", "clear", false),
        3 | 4 => ("dry", "partly-cloudy", false),
        5 | 6 => ("dry", "cloudy", false),
        7 => ("fog", "fog", false),
        8..=10 | 18..=20 => ("rain", "rain", true),
        11 => ("thunderstorm", "thunderstorm", true),
        12..=14 | 21 | 22 => ("sleet", "sleet", true),
        15..=17 | 23..=25 => ("snow", "snow", true),
        26 | 27 => ("hail", "hail", true),
        _ => ("dry", "cloudy", false),
    }
}

fn symbol_icon(code: Option<i64>, timestamp: &str, lon: f64) -> (String, String) {
    let code = code.unwrap_or(6);
    let (condition, stem, _) = symbol_group(code);
    // Day/night from rough local solar time (lon offset), codes carry no flag.
    let day = crate::provider::is_solar_day_ts(timestamp, lon);
    let icon = match stem {
        "clear" => if day { "clear-day" } else { "clear-night" }.to_string(),
        "partly-cloudy" => if day { "partly-cloudy-day" } else { "partly-cloudy-night" }.to_string(),
        other => other.to_string(),
    };
    (condition.to_string(), icon)
}

/// SNOW1g point forecast: wind m/s -> km/h, precip mean deterministic,
/// probability already percent; times are UTC in JSON and converted local.
fn parse_snow1g(body: &str, lat: f64, lon: f64) -> ApiResult<Vec<WeatherRecord>> {
    let resp: Snow1g = serde_json::from_str(body).map_err(|e| format!("parse failed: {e}"))?;
    Ok(resp.time_series.iter().map(|s| {
        let d = &s.data;
        let (condition, icon) = symbol_icon(d.symbol_code, &s.time, lon);
        WeatherRecord {
            timestamp: crate::provider::to_local_rfc3339(&s.time, ProviderId::Smhi, lat, lon),
            temperature: d.air_temperature,
            precipitation: d.precipitation_amount_mean_deterministic,
            precipitation_probability: d.probability_of_precipitation,
            relative_humidity: d.relative_humidity,
            condition: Some(condition),
            icon: Some(icon),
            solar: None,
            sunshine: None,
            wind_speed: d.wind_speed.map(|w| w * 3.6),
            wind_direction: d.wind_from_direction,
            wind_gust_speed: d.wind_speed_of_gust.map(|w| w * 3.6),
        }
    }).collect())
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let body = get_bytes_url(
        &format!("{FCST}/snow1g/version/1/geotype/point/lon/{lon:.4}/lat/{lat:.4}/data.json"),
        &[],
        BODY_LIMIT,
    )?;
    let text = String::from_utf8_lossy(&body).into_owned();
    Ok(WeatherResponse { weather: parse_snow1g(&text, lat, lon)?, fallback: false, days4_10_open_meteo: false, daily: Vec::new(), hourly_open_meteo: false, confidence: Vec::new(), confidence_open_meteo: false, })
}

// ---- METOBS stations + current weather ----

#[derive(Debug, Clone)]
struct MetobsStation {
    key: String,
    name: String,
    lat: f64,
    lon: f64,
    height: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct MetobsStationList {
    #[serde(default)]
    station: Vec<MetobsStationRaw>,
}

#[derive(Debug, Deserialize)]
struct MetobsStationRaw {
    #[serde(default)]
    key: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    latitude: Option<f64>,
    #[serde(default)]
    longitude: Option<f64>,
    #[serde(default)]
    height: Option<f64>,
    #[serde(default)]
    active: Option<bool>,
}

/// Keep only running stations: the list also carries hundreds of closed
/// historical stations, often closer than the active one (Stockholm, Malmö).
fn parse_metobs_stations(raw: Vec<MetobsStationRaw>) -> Vec<MetobsStation> {
    raw.into_iter()
        .filter(|s| s.active.unwrap_or(true))
        .filter_map(|s| {
            let summary = parse_summary_coords(&s.summary);
            let (lat, lon) = match (s.latitude, s.longitude) {
                (Some(lat), Some(lon)) => (lat, lon),
                _ => {
                    let (lat, lon, _) = summary?;
                    (lat, lon)
                }
            };
            let name = if s.name.is_empty() { &s.title } else { &s.name };
            Some(MetobsStation {
                key: s.key,
                name: clean_station_name(name),
                lat,
                lon,
                height: s.height.or(summary.and_then(|(_, _, h)| h)),
            })
        })
        .collect()
}

/// Older METOBS station rows omit numeric coordinates and put them in a
/// Swedish summary string (`Latitud: 59.3537 Longitud: 17.9513 Höjd: 14.0`).
fn parse_summary_coords(summary: &str) -> Option<(f64, f64, Option<f64>)> {
    let num_after = |marker: &str| -> Option<f64> {
        let i = summary.find(marker)? + marker.len();
        summary[i..].split_whitespace().next()?.parse().ok()
    };
    Some((
        num_after("Latitud:")?,
        num_after("Longitud:")?,
        num_after("Höjd:"),
    ))
}

fn clean_station_name(title: &str) -> String {
    // "Lufttemperatur - Stockholm-Bromma Flygplats" -> "Stockholm-Bromma Flygplats"
    match title.split_once(" - ") {
        Some((_, rest)) => rest.trim().to_string(),
        None => title.to_string(),
    }
}

const STATION_TIMEOUT: Duration = Duration::from_secs(10);

type StationListCache = Option<(Instant, ApiResult<Vec<MetobsStation>>)>;
static STATION_CACHE: OnceLock<Mutex<StationListCache>> = OnceLock::new();

fn metobs_stations() -> ApiResult<Vec<MetobsStation>> {
    let fetch_started = Instant::now();
    let cell = STATION_CACHE.get_or_init(|| Mutex::new(None));
    if let Some((at, cached)) = cell.lock().unwrap().as_ref()
        && crate::provider::station_cache_fresh(cached.is_ok(), at.elapsed()) {
            return cached.clone();
        }
    let fetched = (|| -> ApiResult<Vec<MetobsStation>> {
        let body = crate::api::get_bytes_url_timeout(
            &format!("{METOBS}/parameter/1.json"),
            &[],
            BODY_LIMIT,
            STATION_TIMEOUT,
        )?;
        let list: MetobsStationList =
            serde_json::from_slice(&body).map_err(|e| format!("parse failed: {e}"))?;
        let stations = parse_metobs_stations(list.station);
        if stations.is_empty() {
            return Err("METOBS station list is empty".into());
        }
        Ok(stations)
    })();
    let mut guard = cell.lock().unwrap();
    let existing = guard.as_ref().map(|(at, cached)| (*at, cached.is_ok()));
    if crate::provider::station_cache_store_ok(fetched.is_ok(), fetch_started, existing) {
        *guard = Some((Instant::now(), fetched.clone()));
    }
    drop(guard);
    fetched
}

/// Cached SMHI METOBS station markers for the map overlay.
pub fn station_markers() -> ApiResult<Vec<crate::stations::StationMarker>> {
    Ok(metobs_stations()?
        .into_iter()
        .map(|s| crate::stations::StationMarker {
            id: s.key,
            name: s.name,
            lat: s.lat,
            lon: s.lon,
            elevation_m: s.height.filter(|h| h.is_finite()),
        })
        .collect())
}

#[derive(Debug, Deserialize)]
struct MetobsValue {
    #[serde(default)]
    value: Vec<MetobsValueItem>,
}

#[derive(Debug, Deserialize)]
struct MetobsValueItem {
    #[serde(default)]
    date: Option<i64>,
    #[serde(default)]
    value: serde_json::Value,
}

/// Latest-hour value for one METOBS parameter/station; `date` is epoch
/// milliseconds. Returns `(date, value, "")` to match the tuple layout used by
/// `metobs_remaining`.
fn metobs_latest(param: u32, station_key: &str) -> Option<(i64, f64, String)> {
    let resp: MetobsValue = get_json_url_limited(
        &format!("{METOBS}/parameter/{param}/station/{station_key}/period/latest-hour/data.json"),
        &[],
        1024 * 1024,
    )
    .ok()?;
    let item = resp.value.first()?;
    let v = match &item.value {
        serde_json::Value::Number(n) => n.as_f64()?,
        serde_json::Value::String(s) => finite_f64(s)?,
        _ => return None,
    };
    Some((item.date.unwrap_or(0), v, String::new()))
}

/// Remaining parameters after the temperature probe.
fn metobs_remaining(station_key: &str) -> Vec<Option<(i64, f64, String)>> {
    let key = station_key.to_string();
    // param: 39 dew, 6 RH, 9 pressure MSL, 4 wind m/s, 21 gust,
    // 3 direction, 7 precip mm/1h, 12 visibility m, 16 cloud amount.
    std::thread::scope(|scope| {
        [39u32, 6, 9, 4, 21, 3, 7, 12, 16]
            .iter()
            .map(|&p| {
                let key = key.clone();
                scope.spawn(move || metobs_latest(p, &key))
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| h.join().unwrap_or(None))
            .collect()
    })
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let stations = metobs_stations()?;
    let mut nearest: Vec<&MetobsStation> = stations.iter().collect();
    nearest.sort_by(|a, b| {
        distance_km(lat, lon, a.lat, a.lon)
            .total_cmp(&distance_km(lat, lon, b.lat, b.lon))
    });
    // Probe with temperature only; a dead station then costs one request
    // instead of ten. The remaining parameters are fetched once, for the
    // winning station.
    let mut probe = None;
    for station in nearest.into_iter().take(4) {
        if let Some(sample) = metobs_latest(1, &station.key) {
            probe = Some((station, sample));
            break;
        }
    }
    let (station, temperature) = probe.ok_or("no METOBS observation nearby")?;
    let mut fetched = vec![Some(temperature)];
    fetched.extend(metobs_remaining(&station.key));
    let val = |i: usize| fetched.get(i).and_then(|o| o.as_ref()).map(|(_, v, _)| *v);
    let ts_ms = fetched.first().and_then(|o| o.as_ref()).map(|(d, _, _)| *d).unwrap_or(0);
    let timestamp = if ts_ms > 0 {
        DateTime::<Utc>::from_timestamp_millis(ts_ms)
            .map(|d| crate::provider::to_local_dt(d, ProviderId::Smhi, lat, lon).to_rfc3339())
            .unwrap_or_else(|| {
                crate::provider::to_local_dt(Utc::now(), ProviderId::Smhi, lat, lon).to_rfc3339()
            })
    } else {
        crate::provider::to_local_dt(Utc::now(), ProviderId::Smhi, lat, lon).to_rfc3339()
    };
    // Parameter 16 (cloud amount) is in oktas 0..8 in older rows and percent
    // otherwise; values <= 8 are scaled to percent.
    let cloud = val(9).map(|c| if c <= 8.0 { c * 100.0 / 8.0 } else { c });
    let (condition, icon) = crate::provider::current_icon(
        val(0),
        val(7),
        val(8),
        cloud.map(|c| c < 30.0),
        lon,
    );
    Ok(CurrentResponse {
        weather: CurrentWeather {
            timestamp,
            source_id: None,
            icon,
            condition,
            temperature: val(0),
            dew_point: val(1),
            relative_humidity: val(2),
            pressure_msl: val(3),
            visibility: val(8),
            cloud_cover: cloud,
            precipitation_60: val(7),
            sunshine_60: None,
            solar_60: None,
            wind_speed_10: val(4).map(|w| w * 3.6),
            wind_direction_10: val(6),
            wind_gust_speed_10: val(5).map(|w| w * 3.6),
        },
        sources: vec![WeatherSource {
            id: -1,
            station_name: Some(station.name.clone()),
            height: station.height,
            distance: Some(distance_km(lat, lon, station.lat, station.lon) * 1000.0),
        }],
        fallback: false,
    })
}

// ---- IBWW warnings ----

#[derive(Debug, Deserialize)]
struct IbwwWarning {
    #[serde(default)]
    event: IbwwLang,
    #[serde(default)]
    #[serde(rename = "warningAreas")]
    areas: Vec<IbwwArea>,
}

#[derive(Debug, Default, Deserialize)]
struct IbwwLang {
    #[serde(default)]
    sv: Option<String>,
    #[serde(default)]
    en: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IbwwArea {
    #[serde(default)]
    id: i64,
    #[serde(default)]
    approximate_start: Option<String>,
    #[serde(default)]
    approximate_end: Option<String>,
    #[serde(default)]
    area_name: Option<IbwwLang>,
    #[serde(default)]
    warning_level: Option<IbwwCode>,
    #[serde(default)]
    event_description: Option<IbwwLang>,
    #[serde(default)]
    descriptions: Vec<IbwwDesc>,
    #[serde(default)]
    area: Option<IbwwGeom>,
}

#[derive(Debug, Deserialize)]
struct IbwwCode {
    #[serde(default)]
    code: String,
}

#[derive(Debug, Deserialize)]
struct IbwwDesc {
    #[serde(default)]
    title: Option<IbwwCode>,
    #[serde(default)]
    text: Option<IbwwLang>,
}

#[derive(Debug, Deserialize)]
struct IbwwGeom {
    #[serde(default)]
    geometry: Option<serde_json::Value>,
}

/// IBWW warning-level codes (Swedish/English): RED/RÖD is severe (SMHI's top
/// level), ORANGE moderate, anything else minor.
fn ibww_severity(code: &str) -> &'static str {
    match code.to_ascii_uppercase().as_str() {
        "RED" | "RÖD" => "severe",
        "ORANGE" => "moderate",
        _ => "minor",
    }
}

fn parse_ibww(body: &str) -> ApiResult<Vec<IbwwWarning>> {
    serde_json::from_str(body).map_err(|e| format!("parse failed: {e}"))
}

fn fetch_ibww() -> ApiResult<Vec<IbwwWarning>> {
    let body = crate::provider::cached_get_bytes(
        "https://opendata-download-warnings.smhi.se/ibww/api/version/1/warning.json",
        &[],
        BODY_LIMIT,
        Duration::from_secs(60),
    )?;
    parse_ibww(&String::from_utf8_lossy(&body))
}

fn ibww_desc(area: &IbwwArea, code: &str) -> Option<String> {
    area.descriptions.iter()
        .find(|d| d.title.as_ref().is_some_and(|t| t.code == code))
        .and_then(|d| d.text.as_ref())
        .and_then(|t| t.en.clone().or_else(|| t.sv.clone()))
}

pub fn alerts(lat: f64, lon: f64) -> ApiResult<crate::api::AlertsResponse> {
    let warnings = fetch_ibww()?;
    let mut alerts = Vec::new();
    let mut civil_failed = false;
    for w in &warnings {
        for area in &w.areas {
            let Some(geom) = &area.area else { continue };
            let Some(gv) = &geom.geometry else { continue };
            let polys = crate::warning_map::geojson_polygons(gv);
            // Alerts are per point: require the point inside the polygon.
            if !crate::warning_map::point_in_polys(lat, lon, &polys) {
                continue;
            }
            let severity = ibww_severity(
                area.warning_level.as_ref().map(|l| l.code.as_str()).unwrap_or(""),
            )
            .to_string();
            let event_en = w.event.en.clone().or_else(|| w.event.sv.clone());
            let headline_en = area.event_description.as_ref()
                .and_then(|e| e.en.clone())
                .or_else(|| w.event.en.clone());
            let description_en = ibww_desc(area, "INCIDENT");
            let instruction_en = ibww_desc(area, "AFFECT");
            let onset = area.approximate_start.as_deref()
                .map(|ts| crate::provider::to_local_rfc3339(ts, ProviderId::Smhi, lat, lon))
                .unwrap_or_default();
            let expires = area.approximate_end.as_deref()
                .map(|ts| crate::provider::to_local_rfc3339(ts, ProviderId::Smhi, lat, lon));
            alerts.push(crate::api::Alert {
                id: area.id,
                severity: Some(severity),
                onset,
                expires,
                event_de: None,
                event_en,
                headline_de: None,
                headline_en,
                description_de: None,
                description_en,
                instruction_de: None,
                instruction_en,
                source: crate::api::AlertSource::Dwd,
                is_civil: Some(false),
                alert_source_label: Some("SMHI".to_string()),
                external_id: Some(area.id.to_string()),
                area_desc: area.area_name.as_ref()
                    .and_then(|a| a.en.clone().or_else(|| a.sv.clone())),
                sender_name: Some("SMHI".to_string()),
                url: None,
                is_cancel: false,
                scope: crate::api::WarningScope::Commune,
            });
        }
    }
    // Civil protection (VMA) via Sveriges Radio's CAP feed, filtered to the
    // user's county (reverse-geocoded state name matched against areaDesc).
    match vma_alerts(lat, lon) {
        Ok(mut civil) => alerts.append(&mut civil),
        Err(_) => civil_failed = true,
    }
    Ok(crate::api::AlertsResponse {
        alerts,
        location: None,
        civil_failed,
        civil_fetched_at: None,
    })
}

pub fn warning_map(lat: f64, lon: f64) -> ApiResult<WarningMap> {
    let warnings = fetch_ibww()?;
    let mut areas = Vec::new();
    for w in &warnings {
        for area in &w.areas {
            let Some(geom) = &area.area else { continue };
            let Some(gv) = &geom.geometry else { continue };
            let polys = crate::warning_map::geojson_polygons(gv);
            // The map shows nearby polygons, not just the containing one, so
            // keep any polygon whose bbox is within ~3.5° of the point.
            if polys.is_empty() || !polys.iter().any(|p| {
                let (min_lat, max_lat, min_lon, max_lon) = p.bbox;
                min_lat < lat + 3.5 && max_lat > lat - 3.5
                    && min_lon < lon + 3.5 && max_lon > lon - 3.5
            }) {
                continue;
            }
            let severity = ibww_severity(
                area.warning_level.as_ref().map(|l| l.code.as_str()).unwrap_or(""),
            );
            let (r, g, b) = crate::alerts::severity_color(Some(severity));
            areas.push(WarningArea {
                event: w.event.en.clone().or_else(|| w.event.sv.clone()).unwrap_or_default(),
                severity: severity.to_string(),
                color: (r, g, b),
                headline: area.event_description.as_ref()
                    .and_then(|e| e.en.clone())
                    .or_else(|| w.event.en.clone())
                    .unwrap_or_default(),
                description: ibww_desc(area, "INCIDENT").unwrap_or_default(),
                instruction: ibww_desc(area, "AFFECT"),
                onset: None,
                expires: area.approximate_end.as_deref()
                    .map(|ts| crate::provider::to_local_rfc3339(ts, ProviderId::Smhi, lat, lon)),
                polygons: polys,
                hit_iso: None,
                hit_emma_ids: Vec::new(),
                scope: crate::api::WarningScope::Commune,
                identifier: None,
                area_desc: None,
                sender_name: None,
            });
        }
    }
    areas.sort_by_key(|a| crate::alerts::severity_rank(Some(&a.severity)));
    Ok(WarningMap { areas })
}

// ---- VMA civil alerts (Sveriges Radio CAP-JSON) ----

#[derive(Debug, Deserialize)]
struct SrFeed {
    #[serde(default)]
    alerts: Vec<SrAlert>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SrAlert {
    #[serde(default)]
    identifier: String,
    #[serde(default)]
    sent: Option<String>,
    #[serde(default)]
    msg_type: Option<String>,
    #[serde(default)]
    references: Option<String>,
    #[serde(default)]
    info: Option<Vec<SrInfo>>,
}

#[derive(Debug, Deserialize)]
struct SrInfo {
    #[serde(default)]
    language: Option<String>,
    #[serde(default)]
    event: Option<String>,
    #[serde(default)]
    severity: Option<String>,
    #[serde(default)]
    expires: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    instruction: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    sender_name: Option<String>,
    #[serde(default)]
    area: Vec<SrArea>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SrArea {
    #[serde(default)]
    area_desc: Option<String>,
}

fn normalize_name(s: &str) -> String {
    s.chars()
        .map(|c| match c.to_ascii_lowercase() {
            'å' | 'Å' => 'a',
            'ä' | 'Ä' => 'a',
            'ö' | 'Ö' => 'o',
            'é' | 'É' => 'e',
            'ü' | 'Ü' => 'u',
            other => other,
        })
        .collect()
}

type CountyCache = HashMap<(i64, i64), (Instant, String)>;
static COUNTY_CACHE: OnceLock<Mutex<CountyCache>> = OnceLock::new();

fn county_of(lat: f64, lon: f64) -> ApiResult<String> {
    let key = ((lat * 100.0).round() as i64, (lon * 100.0).round() as i64);
    let cache = COUNTY_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((at, county)) = cache.lock().unwrap().get(&key)
        && at.elapsed() < Duration::from_secs(24 * 3600) {
            return Ok(county.clone());
        }
    // Nominatim at state zoom (5 = state/county level for Sweden); the
    // result is cached for a day so widget clients do not re-ask.
    let resp: serde_json::Value = crate::api::get_json_url_limited(
        &format!(
            "https://nominatim.openstreetmap.org/reverse?lat={lat}&lon={lon}&format=jsonv2&zoom=5"
        ),
        &[],
        256 * 1024,
    )?;
    let county = resp.get("address")
        .and_then(|a| a.get("state"))
        .and_then(|s| s.as_str())
        .map(normalize_name)
        .ok_or_else(|| "no county from reverse geocode".to_string())?;
    let mut cache = cache.lock().unwrap();
    if cache.len() >= 128 {
        cache.clear();
    }
    cache.insert(key, (Instant::now(), county.clone()));
    Ok(county)
}

/// Sveriges Radio CAP-JSON: drop Cancel messages and the identifiers they
/// reference, then prefer English `info` text over Swedish, falling back to
/// Swedish only when English is absent.
fn parse_sr_feed(body: &str, lat: f64, lon: f64) -> ApiResult<Vec<crate::api::Alert>> {
    let feed: SrFeed = serde_json::from_str(body).map_err(|e| format!("parse failed: {e}"))?;
    // Cancelled identifiers: "sender,identifier,sent" in references.
    let mut cancelled: HashSet<String> = HashSet::new();
    for a in &feed.alerts {
        if a.msg_type.as_deref() == Some("Cancel") {
            if let Some(id) = a.references.as_deref().and_then(|r| r.split(',').nth(1)) {
                cancelled.insert(id.trim().to_string());
            }
            if !a.identifier.is_empty() {
                cancelled.insert(a.identifier.clone());
            }
        }
    }
    let mut out = Vec::new();
    let mut seq: i64 = 0;
    for a in &feed.alerts {
        if a.msg_type.as_deref() == Some("Cancel") || cancelled.contains(&a.identifier) {
            continue;
        }
        let Some(infos) = &a.info else { continue };
        let sv = infos.iter().find(|i| i.language.as_deref().is_some_and(|l| l.starts_with("sv")));
        let en = infos.iter().find(|i| i.language.as_deref().is_some_and(|l| l.starts_with("en")));
        let pick = |i: Option<&SrInfo>, f: &dyn Fn(&SrInfo) -> Option<String>| {
            i.and_then(f)
        };
        seq += 1;
        let event_en = pick(en, &|i| i.event.clone())
            .or_else(|| pick(sv, &|i| i.event.clone()));
        let headline_en = pick(en, &|i| i.event.clone())
            .or_else(|| pick(sv, &|i| i.event.clone()));
        let description_en = pick(en, &|i| i.description.clone())
            .or_else(|| pick(sv, &|i| i.description.clone()));
        let instruction_en = pick(en, &|i| i.instruction.clone())
            .or_else(|| pick(sv, &|i| i.instruction.clone()));
        let onset = a.sent.as_deref()
            .map(|ts| crate::provider::to_local_rfc3339(ts, ProviderId::Smhi, lat, lon))
            .unwrap_or_default();
        let expires = pick(en.or(sv), &|i| i.expires.clone())
            .map(|ts| crate::provider::to_local_rfc3339(&ts, ProviderId::Smhi, lat, lon));
        out.push(crate::api::Alert {
            id: seq,
            severity: pick(sv.or(en), &|i| i.severity.clone())
                .map(|s| s.to_ascii_lowercase()),
            onset,
            expires,
            event_de: None,
            event_en,
            headline_de: None,
            headline_en,
            description_de: None,
            description_en,
            instruction_de: None,
            instruction_en,
            source: crate::api::AlertSource::Nina,
            is_civil: Some(true),
            alert_source_label: Some("VMA".to_string()),
            external_id: Some(a.identifier.clone()),
            area_desc: sv.or(en)
                .and_then(|i| i.area.first())
                .and_then(|ar| ar.area_desc.clone()),
            sender_name: Some("Sveriges Radio / Krisinformation".to_string()),
            url: None,
            is_cancel: false,
            scope: crate::api::WarningScope::Commune,
        });
    }
    Ok(out)
}

fn vma_alerts(lat: f64, lon: f64) -> ApiResult<Vec<crate::api::Alert>> {
    let body = get_bytes_url("https://vmaapi.sr.se/api/v3/alerts", &[], 2 * 1024 * 1024)?;
    let all = parse_sr_feed(&String::from_utf8_lossy(&body), lat, lon)?;
    if all.is_empty() {
        return Ok(all);
    }
    let county = county_of(lat, lon)?;
    Ok(all.into_iter()
        .filter(|a| a.area_desc.as_deref()
            .is_some_and(|d| normalize_name(d).contains(&county)))
        .collect())
}

// ---- FWIF forest-fire danger ----

#[derive(Debug, Deserialize)]
struct FwifResp {
    #[serde(default)]
    #[serde(rename = "timeSeries")]
    series: Vec<FwifStep>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FwifStep {
    #[serde(default)]
    valid_time: String,
    #[serde(default)]
    parameters: Vec<FwifParam>,
}

#[derive(Debug, Deserialize)]
struct FwifParam {
    #[serde(default)]
    name: String,
    #[serde(default)]
    values: Vec<f64>,
}

/// Prefer SMHI's precomputed 1..5 `fwiindex`; fall back to FWI value class
/// thresholds when the index is missing.
fn fwif_level(index: Option<f64>, fwi: Option<f64>) -> Option<u8> {
    if let Some(i) = index.filter(|v| *v >= 1.0) {
        return Some((i.round() as u8).clamp(1, 5));
    }
    fwi.map(|f| if f <= 1.0 { 1 } else if f <= 4.0 { 2 } else if f <= 8.0 { 3 } else if f <= 14.0 { 4 } else { 5 })
}

pub fn fire_danger(lat: f64, lon: f64) -> ApiResult<Option<FireDangerReport>> {
    let body = get_bytes_url(
        &format!("{FCST}/fwif1g/version/1/daily/geotype/point/lon/{lon:.4}/lat/{lat:.4}/data.json"),
        &[],
        BODY_LIMIT,
    )?;
    let resp: FwifResp = serde_json::from_str(&String::from_utf8_lossy(&body))
        .map_err(|e| format!("parse failed: {e}"))?;
    let get = |step: &FwifStep, name: &str| step.parameters.iter()
        .find(|p| p.name == name)
        .and_then(|p| p.values.first().copied());
    let days: Vec<FireDangerDay> = resp.series.iter()
        .filter_map(|s| {
            let date = s.valid_time.get(..10)?.to_string();
            let level = fwif_level(get(s, "fwiindex"), get(s, "fwi"))?;
            Some(FireDangerDay { date, level })
        })
        .collect();
    if days.is_empty() {
        return Ok(None);
    }
    // FWIF is a gridded point product with no station name; label it with the
    // nearest METOBS station for display (fallback "SMHI FWIF").
    let nearest = metobs_stations().ok()
        .and_then(|stations| stations.iter()
            .map(|s| (distance_km(lat, lon, s.lat, s.lon), s.name.clone()))
            .min_by(|a, b| a.0.total_cmp(&b.0)));
    let (station_name, distance_km) = nearest
        .map(|(d, n)| (n, d))
        .unwrap_or_else(|| ("SMHI FWIF".to_string(), 0.0));
    Ok(Some(FireDangerReport {
        station_name,
        distance_km,
        issued_date: resp.series.first().and_then(|s| s.valid_time.get(..10)).unwrap_or("").to_string(),
        days,
        grassland: None,
        nearby_fires: None,
    }))
}

// ---- radar (SWEREF99 TM PNG frames, last 2 h) ----

#[derive(Debug, Clone, Deserialize)]
struct RadarDay {
    #[serde(default)]
    files: Vec<RadarFile>,
}

#[derive(Debug, Clone, Deserialize)]
struct RadarFile {
    #[serde(default)]
    valid: String,
    #[serde(default)]
    formats: Vec<RadarFormat>,
}

#[derive(Debug, Clone, Deserialize)]
struct RadarFormat {
    #[serde(default)]
    key: String,
    #[serde(default)]
    link: String,
}

/// Fetch one day's SMHI radar listing (`YYYY/MM/DD.json`); `back` days before
/// now chooses today or yesterday.
fn fetch_radar_day(now: DateTime<Utc>, back: i64) -> Option<RadarDay> {
    let day = (now - chrono::Duration::days(back)).date_naive();
    let url = format!(
        "https://opendata-download-radar.smhi.se/api/version/latest/area/sweden/product/comp/{}/{:02}/{:02}.json",
        day.year(), day.month(), day.day()
    );
    let body = crate::provider::cached_get_bytes(
        &url, &[], 2 * 1024 * 1024, Duration::from_secs(60),
    ).ok()?;
    serde_json::from_slice::<RadarDay>(&body).ok()
}

/// PNG frame links (valid time, URL) from one or more day listings, oldest
/// first, without duplicates. The day file lists `h5` and `png` per frame;
/// only `png` is used here.
fn png_links_from_days(days: &[RadarDay], limit: usize) -> Vec<(String, String)> {
    let mut files: Vec<(String, String)> = days.iter()
        .flat_map(|day| day.files.iter())
        .filter_map(|f| {
            let link = f.formats.iter().find(|x| x.key == "png")?.link.clone();
            if !trusted_provider_url("https://opendata-download-radar.smhi.se", &link) {
                return None;
            }
            Some((f.valid.clone(), link))
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files.dedup_by(|a, b| a.0 == b.0);
    let skip = files.len().saturating_sub(limit);
    files.into_iter().skip(skip).collect()
}

pub fn radar_frames(lat: f64, lon: f64) -> ApiResult<RadarFrames> {
    radar_frames_limited(lat, lon, Utc::now(), None)
}

pub(crate) fn widget_radar_frames(
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
    request: WidgetRadarRequest,
) -> ApiResult<RadarFrames> {
    radar_frames_limited(lat, lon, now, Some(request))
}

fn radar_frames_limited(
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
    widget: Option<WidgetRadarRequest>,
) -> ApiResult<RadarFrames> {
    let mut days: Vec<RadarDay> = Vec::new();
    if let Some(today) = fetch_radar_day(now, 0) {
        days.push(today);
    }
    let mut links = png_links_from_days(&days, 24);
    if links.len() < 24
        && let Some(yesterday) = fetch_radar_day(now, 1)
    {
        // Around midnight the current day has fewer than two hours of frames.
        days.insert(0, yesterday);
        links = png_links_from_days(&days, 24);
    }
    if days.is_empty() {
        return Err("SMHI radar listing unavailable".into());
    }
    if links.is_empty() {
        return Err("SMHI radar listing has no PNG frames".into());
    }
    // `valid` is `"YYYY-MM-DD HH:MM"` in UTC; append seconds and +00:00.
    let link_ts = |valid: &str| {
        crate::provider::to_local_rfc3339(
            &format!("{}:00+00:00", valid.replace(' ', "T")),
            ProviderId::Smhi, lat, lon,
        )
    };
    if widget.is_some() {
        let timestamps: Vec<String> = links.iter().map(|(valid, _)| link_ts(valid)).collect();
        links = limit_radar_frames(links, &timestamps, now, widget, WIDGET_FALLBACK_5MIN);
    }
    let frames: Vec<(String, RadarFrameData)> = crate::provider::map_ordered(&links, 6, |(valid, link)| {
        let ts = link_ts(valid);
        let bytes = crate::provider::cached_get_bytes(
            link, &[], 2 * 1024 * 1024, Duration::from_secs(300),
        ).ok()?;
        let (w, h, rgba) = decode_png_rgba(&bytes).ok()?;
        // Keep close to the native 471x887 so Stockholm's radar
        // structure survives the Android downscale to 512.
        let img = smhi_tm_to_mercator(&rgba, w, h, 896)?;
        Some((ts, RadarFrameData::Overlay(img)))
    }).into_iter().flatten().collect();
    if frames.is_empty() {
        return Err("SMHI radar frames unavailable".into());
    }
    Ok(RadarFrames { frames, has_forecast: false, quota: None })
}

// ---- Pollen (Pollenrapporten / Naturhistoriska riksmuseet, CC BY-SA 4.0) ----

const POLLEN_BASE: &str = "https://api.pollenrapporten.se/v1";

#[derive(Debug, Clone, Deserialize)]
struct PollenRegionsResp {
    #[serde(default)]
    items: Vec<PollenRegion>,
}

#[derive(Debug, Clone, Deserialize)]
struct PollenRegion {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    latitude: String,
    #[serde(default)]
    longitude: String,
}

#[derive(Debug, Deserialize)]
struct PollenForecastResp {
    #[serde(default)]
    items: Vec<PollenForecastItem>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PollenForecastItem {
    #[serde(default)]
    start_date: String,
    #[serde(default)]
    is_end_of_season: bool,
    #[serde(default)]
    level_series: Vec<PollenLevelPoint>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PollenLevelPoint {
    #[serde(default)]
    pollen_id: String,
    #[serde(default)]
    level: i32,
    #[serde(default)]
    time: String,
}

fn sweden_pollen_kind(id: &str) -> Option<crate::pollen::PollenKind> {
    use crate::pollen::PollenKind;
    // Fixed IDs from https://api.pollenrapporten.se/v1/pollen-types.
    match id {
        "2a2a2a2a-2a2a-4a2a-aa2a-2a313a323233" => Some(PollenKind::Hasel),
        "2a2a2a2a-2a2a-4a2a-aa2a-2a313a323236" => Some(PollenKind::Erle),
        "2a2a2a2a-2a2a-4a2a-aa2a-2a313a323332" => Some(PollenKind::Birke),
        "2a2a2a2a-2a2a-4a2a-aa2a-2a313a323335" => Some(PollenKind::Buche),
        "2a2a2a2a-2a2a-4a2a-aa2a-2a313a323337" => Some(PollenKind::Eiche),
        "2a2a2a2a-2a2a-4a2a-aa2a-2a313a323433" => Some(PollenKind::Graeser),
        "2a2a2a2a-2a2a-4a2a-aa2a-2a313a323530" => Some(PollenKind::Beifuss),
        "2a2a2a2a-2a2a-4a2a-aa2a-2a313a323533" => Some(PollenKind::Ambrosia),
        _ => None,
    }
}

fn sweden_pollen_level(level: i32) -> Option<crate::pollen::PollenLevel> {
    use crate::pollen::PollenLevel;
    match level {
        0 => Some(PollenLevel::None),
        1 => Some(PollenLevel::Low),
        2 => Some(PollenLevel::LowToModerate),
        3 => Some(PollenLevel::Moderate),
        4 => Some(PollenLevel::ModerateToHigh),
        5..=7 => Some(PollenLevel::High),
        _ => None,
    }
}

fn parse_pollen_report(
    region_name: &str,
    resp: PollenForecastResp,
    today: chrono::NaiveDate,
) -> Option<crate::pollen::PollenReport> {
    use crate::pollen::{PollenKind, PollenReport, PollenSeries};
    use std::collections::BTreeMap;
    let item = resp.items.into_iter().next()?;
    if item.is_end_of_season || item.level_series.is_empty() {
        return None;
    }
    let mut by_kind: BTreeMap<PollenKind, [Option<crate::pollen::PollenLevel>; 3]> = BTreeMap::new();
    for point in &item.level_series {
        let Some(kind) = sweden_pollen_kind(&point.pollen_id) else { continue };
        let Some(level) = sweden_pollen_level(point.level) else { continue };
        let Some(date) = point
            .time
            .get(..10)
            .and_then(|text| NaiveDate::parse_from_str(text, "%Y-%m-%d").ok())
        else {
            continue;
        };
        let offset = (date - today).num_days();
        let Some(idx) = usize::try_from(offset).ok().filter(|&i| i < 3) else {
            continue;
        };
        let slot = by_kind.entry(kind).or_insert([None, None, None]);
        slot[idx] = Some(slot[idx].map_or(level, |cur| cur.max(level)));
    }
    if by_kind.is_empty() {
        return None;
    }
    let series = by_kind
        .into_iter()
        .map(|(k, v)| {
            (
                k,
                PollenSeries {
                    today: v[0],
                    tomorrow: v[1],
                    dayafter: v[2],
                },
            )
        })
        .collect();
    Some(PollenReport {
        last_update: item.start_date,
        region: region_name.to_string(),
        partregion: "Pollenrapporten (NRM)".to_string(),
        series,
        source: Some("pollenrapporten".to_string()),
    })
}

fn valid_pollen_region_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Official Swedish pollen forecast (`api.pollenrapporten.se`, CC BY-SA 4.0).
/// Returns `Ok(None)` outside season or when no supported species is active.
pub fn pollen(lat: f64, lon: f64) -> ApiResult<Option<crate::pollen::PollenReport>> {
    let regions_bytes = crate::provider::cached_get_bytes(
        &format!("{POLLEN_BASE}/regions"),
        &[],
        512 * 1024,
        Duration::from_secs(24 * 3600),
    )?;
    let regions: PollenRegionsResp =
        serde_json::from_slice(&regions_bytes).map_err(|e| format!("SE pollen regions: {e}"))?;
    let nearest = regions
        .items
        .into_iter()
        .filter_map(|r| {
            let rlat = r.latitude.parse::<f64>().ok()?;
            let rlon = r.longitude.parse::<f64>().ok()?;
            let dist = crate::pollen::distance_km(lat, lon, rlat, rlon);
            Some((dist, r))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .filter(|(d, _)| *d <= 350.0)
        .map(|(_, r)| r);
    let Some(region) = nearest else { return Ok(None) };
    if !valid_pollen_region_id(&region.id) {
        return Err("invalid pollen region id".to_string());
    }
    let bytes = crate::provider::cached_get_bytes(
        &format!("{POLLEN_BASE}/forecasts"),
        &[("region_id", region.id), ("current", "true".to_string())],
        1024 * 1024,
        Duration::from_secs(3600),
    )?;
    let resp: PollenForecastResp =
        serde_json::from_slice(&bytes).map_err(|e| format!("SE pollen forecast: {e}"))?;
    let today = crate::provider::local_date(lat, lon, Utc::now());
    Ok(parse_pollen_report(&region.name, resp, today))
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["SE"],
    tz: TzRule::EuDst(60),
    base_credits: &[("SMHI (CC BY 4.0)", "https://opendata.smhi.se")],
    pollen_credit: Some((
        "Pollenrapporten / NRM (CC BY-SA 4.0)",
        "https://api.pollenrapporten.se",
    )),
    civil_credit: Some((
        "Sveriges Radio / Krisinformation (VMA)",
        "https://vmaapi.sr.se",
    )),
    forecast_days: 10,
    civil_alerts: true,
    current: CurrentHandler::Native(super::smhi::current_weather),
    weather: WeatherHandler::Native(super::smhi::weather),
    alerts: AlertsHandler::Native(super::smhi::alerts),
    warning_map: Some(WarningMapHandler::Coords(super::smhi::warning_map)),
    radar: RadarHandler::National {
        frames: super::smhi::radar_frames,
        widget: Some(super::smhi::widget_radar_frames),
    },
    pollen: Some(super::smhi::pollen),
    pollen_fallback_on_err: true,
    fire_danger: FireDangerHandler::Simple(super::smhi::fire_danger),
    station_markers: StationMarkersHandler::National(super::smhi::station_markers),
    ..ProviderSpec::new(super::ProviderId::Smhi, "smhi", "SMHI")
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_snow1g_fixture() {
        let body = include_str!("../../../../tests/fixtures/smhi_snow1g.json");
        let records = parse_snow1g(body, 59.33, 18.0686).unwrap();
        assert!(records.len() > 24);
        assert!(records.iter().any(|r| r.temperature.is_some()));
        assert!(records.iter().all(|r| r.icon.as_deref().is_some_and(|i| !i.is_empty())));
        // m/s -> km/h conversion happened.
        assert!(records.iter().any(|r| r.wind_speed.is_some_and(|w| w > 0.0)));
        assert!(records[0].timestamp.ends_with("+01:00") || records[0].timestamp.ends_with("+02:00"));
    }

    #[test]
    fn symbol_groups() {
        assert_eq!(symbol_group(1).0, "dry");
        assert_eq!(symbol_group(6).0, "dry");
        assert_eq!(symbol_group(7).0, "fog");
        assert_eq!(symbol_group(9).0, "rain");
        assert_eq!(symbol_group(11).0, "thunderstorm");
        assert_eq!(symbol_group(16).0, "snow");
        assert_eq!(symbol_group(20).0, "rain");
        assert_eq!(symbol_icon(Some(1), "2026-06-21T10:00:00Z", 18.0).1, "clear-day");
        assert_eq!(symbol_icon(Some(1), "2026-06-21T22:00:00Z", 18.0).1, "clear-night");
    }

    #[test]
    fn metobs_station_list_skips_inactive_entries() {
        let body = r#"{"station":[
            {"key":"98210","title":"Lufttemperatur - Stockholm-Observatoriekullen","summary":"Latitud: 59.3417 Longitud: 18.0549 Höjd: 44.0","active":false},
            {"key":"98230","title":"Lufttemperatur - Stockholm-Observatoriekullen A","summary":"Latitud: 59.3417 Longitud: 18.0549 Höjd: 44.0","active":true},
            {"key":"97200","name":"Stockholm-Bromma Flygplats","latitude":59.3537,"longitude":17.9513,"height":14.0,"active":true}
        ]}"#;
        let list: MetobsStationList = serde_json::from_str(body).unwrap();
        let stations = parse_metobs_stations(list.station);
        assert_eq!(stations.len(), 2, "{stations:?}");
        assert_eq!(stations[0].key, "98230");
        assert_eq!(stations[1].name, "Stockholm-Bromma Flygplats");
        assert_eq!((stations[1].lat, stations[1].lon), (59.3537, 17.9513));
        assert_eq!(stations[1].height, Some(14.0));
    }

    #[test]
    fn parses_metobs_station_value_and_summary() {
        let body = include_str!("../../../../tests/fixtures/smhi_metobs_station.json");
        let resp: MetobsValue = serde_json::from_str(body).unwrap();
        let first = resp.value.first().unwrap();
        assert!(first.date.is_some_and(|d| d > 0));
        let (lat, lon, h) = parse_summary_coords("Latitud: 59.3537 Longitud: 17.9513 Höjd: 14.0").unwrap();
        assert_eq!((lat, lon, h), (59.3537, 17.9513, Some(14.0)));
        assert_eq!(clean_station_name("Lufttemperatur - Stockholm-Bromma Flygplats"), "Stockholm-Bromma Flygplats");
    }

    #[test]
    fn parses_ibww_fixture_and_hits_region() {
        let body = include_str!("../../../../tests/fixtures/smhi_warnings.json");
        let warnings = parse_ibww(body).unwrap();
        assert!(!warnings.is_empty());
        assert!(!warnings[0].areas.is_empty());
        assert!(warnings[0].areas[0].approximate_end.is_some());
        let area = &warnings[0].areas[0];
        let polys = crate::warning_map::geojson_polygons(area.area.as_ref().unwrap().geometry.as_ref().unwrap());
        assert!(!polys.is_empty());
        assert_eq!(ibww_severity("MESSAGE"), "minor");
        assert_eq!(ibww_severity("RED"), "severe");
    }

    #[test]
    fn fwif_levels() {
        assert_eq!(fwif_level(Some(3.0), None), Some(3));
        assert_eq!(fwif_level(Some(-1.0), Some(0.3)), Some(1));
        assert_eq!(fwif_level(None, Some(10.0)), Some(4));
        assert_eq!(fwif_level(None, None), None);
    }

    #[test]
    fn vma_county_names_ignore_case() {
        // Sveriges Radio writes some areas in upper case; reverse geocoding
        // returns mixed case. Both must normalize to the same ASCII name.
        assert_eq!(normalize_name("SKÅNE LÄN"), "skane lan");
        assert_eq!(normalize_name("Skåne län"), "skane lan");
        assert_eq!(normalize_name("ÖREBRO LÄN"), normalize_name("Örebro län"));
        assert!(normalize_name("VÄSTRA GÖTALANDS LÄN")
            .contains(&normalize_name("Västra Götalands län")));
    }

    #[test]
    fn sweden_pollen_parses_active_and_skips_end_of_season() {
        let off: PollenForecastResp = serde_json::from_str(
            r#"{"items":[{"startDate":"2026-11-23","isEndOfSeason":true,"levelSeries":[]}]}"#,
        ).unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 5, 1).unwrap();
        assert!(parse_pollen_report("Stockholm", off, today).is_none());
        let active: PollenForecastResp = serde_json::from_str(
            r#"{"items":[{"startDate":"2026-05-01","isEndOfSeason":false,"levelSeries":[{"pollenId":"2a2a2a2a-2a2a-4a2a-aa2a-2a313a323332","level":5,"time":"2026-05-01T00:00:00Z"},{"pollenId":"2a2a2a2a-2a2a-4a2a-aa2a-2a313a323332","level":3,"time":"2026-05-02T00:00:00Z"}]}]}"#,
        ).unwrap();
        let report = parse_pollen_report("Stockholm", active, today).expect("active pollen");
        assert_eq!(report.source.as_deref(), Some("pollenrapporten"));
        assert_eq!(report.series[0].0, crate::pollen::PollenKind::Birke);
        assert_eq!(report.series[0].1.today, Some(crate::pollen::PollenLevel::High));
        assert_eq!(report.series[0].1.tomorrow, Some(crate::pollen::PollenLevel::Moderate));
        assert!(valid_pollen_region_id("2a2a2a2a-2a2a-4a2a-aa2a-2a2a2a303a32"));
        assert!(!valid_pollen_region_id(""));
        assert!(!valid_pollen_region_id("id?x=1"));
    }

    #[test]
    fn sweden_pollen_maps_long_weekend_forecast_by_local_date() {
        let active: PollenForecastResp = serde_json::from_str(
            r#"{"items":[{"startDate":"2026-07-17","isEndOfSeason":false,"levelSeries":[
                {"pollenId":"2a2a2a2a-2a2a-4a2a-aa2a-2a313a323332","level":5,"time":"2026-07-17T00:00:00"},
                {"pollenId":"2a2a2a2a-2a2a-4a2a-aa2a-2a313a323332","level":4,"time":"2026-07-18T00:00:00"},
                {"pollenId":"2a2a2a2a-2a2a-4a2a-aa2a-2a313a323332","level":3,"time":"2026-07-19T00:00:00"},
                {"pollenId":"2a2a2a2a-2a2a-4a2a-aa2a-2a313a323332","level":2,"time":"2026-07-20T00:00:00"},
                {"pollenId":"2a2a2a2a-2a2a-4a2a-aa2a-2a313a323332","level":1,"time":"2026-07-21T00:00:00"}
            ]}]}"#,
        ).unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 7, 20).unwrap();
        let report = parse_pollen_report("Stockholm", active, today).expect("weekend pollen");
        let birch = &report.series[0].1;
        assert_eq!(birch.today, Some(crate::pollen::PollenLevel::LowToModerate));
        assert_eq!(birch.tomorrow, Some(crate::pollen::PollenLevel::Low));
        assert_eq!(birch.dayafter, None);
    }

    #[test]
    fn parses_sr_vma_example() {
        let body = r#"{"alerts":[{"identifier":"X1","sent":"2026-12-13T10:00:00+01:00","msgType":"Alert","info":[{"language":"sv-SE","event":"Viktigt meddelande","severity":"Severe","expires":"2026-12-20T10:00:00+01:00","description":"Berört område: Östra Göinge kommun (Skåne län).","area":[{"areaDesc":"Östra Göinge kommun (Skåne län)"}]},{"language":"en-US","event":"Important Public Announcement","severity":"Severe","expires":"2026-12-20T10:00:00+01:00","description":"Area concerned: Östra Göinge municipality (Skåne county).","area":[{"areaDesc":"Östra Göinge kommun (Skåne län)"}]}]},{"identifier":"X2","sent":"2026-12-13T11:00:00+01:00","msgType":"Cancel","references":"https://vmaapi.sr.se,X1,2026-12-13T10:00:00+01:00","info":null}]}"#;
        let alerts = parse_sr_feed(body, 55.9, 14.0).unwrap();
        assert!(alerts.is_empty(), "cancelled VMA must not surface: {alerts:?}");
        let body2 = body.replace("\"msgType\":\"Cancel\"", "\"msgType\":\"Update\"");
        let alerts = parse_sr_feed(&body2, 55.9, 14.0).unwrap();
        assert_eq!(alerts.len(), 1);
        assert!(alerts[0].is_civil.unwrap());
        assert_eq!(alerts[0].alert_source_label.as_deref(), Some("VMA"));
        // German users must see the English text, never the Swedish one.
        assert!(alerts[0].event_de.is_none() && alerts[0].headline_de.is_none());
        assert_eq!(alerts[0].event(true), "Important Public Announcement");
        assert_eq!(alerts[0].description(true), "Area concerned: Östra Göinge municipality (Skåne county).");
    }

    #[test]
    fn extracts_png_links_even_when_h5_is_listed_first() {
        let day: RadarDay = serde_json::from_str(include_str!("../../../../tests/fixtures/smhi_radar_day.json")).unwrap();
        let links = png_links_from_days(std::slice::from_ref(&day), 24);
        assert_eq!(links.len(), 3);
        assert!(links.iter().all(|(_, link)| link.ends_with(".png")));
        assert!(links.windows(2).all(|w| w[0].0 <= w[1].0));
        let mut yesterday = day.clone();
        for f in &mut yesterday.files {
            f.valid = f.valid.replace("2026-12-13", "2026-12-12");
        }
        let merged = png_links_from_days(&[yesterday, day], 24);
        assert!(merged.len() >= 6);
        assert!(merged.windows(2).all(|w| w[0].0 <= w[1].0));
    }
}