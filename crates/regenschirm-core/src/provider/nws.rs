//! NOAA National Weather Service client (api.weather.gov).
//!
//! Supplies point/grid forecasts, station observations, CAP alerts (incl.
//! civil categories), Area Forecast Discussions and RIDGE2 radar WMS. The
//! `/points` lookup (cached 24 h per 0.01° cell) yields grid ids and child
//! resource URLs, which are validated to stay on api.weather.gov. Grid data
//! series are expanded per hour and merged over the hourly periods.
//!
//! shortcut: history delegates to the Open-Meteo ERA5 archive (NCEI
//! station inventories are too heavy for a mobile client).

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, FireDangerHandler, FloodHandler, HistoryHandler, RadarHandler, ReportHandler, StationMarkersHandler, WarningMapHandler, WeatherHandler};
use crate::api::{
    ApiResult, CurrentResponse, CurrentWeather, WeatherRecord, WeatherResponse,
    WeatherSource, get_bytes_url, get_json_url_limited,
};
use crate::fire_danger::{FireDangerDay, FireDangerReport};
use crate::provider::{ProviderId, limit_radar_frames, trusted_provider_url, valid_path_id};
use crate::radar::{
    RadarFrameData, RadarFrames, WIDGET_FALLBACK_6_10MIN, WidgetRadarRequest,
};
use crate::report::TextReport;
use crate::warning_map::{WarningArea, WarningMap};
use chrono::{DateTime, Duration, NaiveDate, Timelike, Utc};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

const BASE: &str = "https://api.weather.gov";
const SPC_FIRE_URL: &str = "https://mapservices.weather.noaa.gov/vector/rest/services/fire_weather/SPC_firewx/MapServer/identify";
const BODY_LIMIT: u64 = 12 * 1024 * 1024;
/// Upper bound for one expanded grid series (hours), so a crafted answer with
/// many long durations cannot exhaust memory.
const MAX_EXPANDED_HOURS: usize = 100_000;

// ---- /points lookup (cached per rounded coordinate) ----

#[derive(Debug, Clone, Default, Deserialize)]
struct RelativeLocationProps {
    #[serde(default)]
    city: String,
    #[serde(default)]
    state: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct RelativeLocation {
    #[serde(default)]
    properties: RelativeLocationProps,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct PointsProps {
    #[serde(default, rename = "gridId")]
    grid_id: String,
    #[serde(default, rename = "gridX")]
    grid_x: i64,
    #[serde(default, rename = "gridY")]
    grid_y: i64,
    #[serde(default, rename = "forecastHourly")]
    forecast_hourly: String,
    #[serde(default, rename = "forecastGridData")]
    forecast_grid: String,
    #[serde(default, rename = "observationStations")]
    obs_stations: String,
    #[serde(default, rename = "relativeLocation")]
    relative_location: RelativeLocation,
}

#[derive(Debug, Deserialize)]
struct PointsResp {
    #[serde(default)]
    properties: PointsProps,
}

type PointsCache = HashMap<(i64, i64), (Instant, PointsProps)>;
static POINTS_CACHE: OnceLock<Mutex<PointsCache>> = OnceLock::new();

/// Reject an all-default answer (200 with a changed shape) before it poisons
/// the cache for a day; the error lets the Open-Meteo fallback engage.
/// Provider-supplied URLs and the grid path id are also validated here so a
/// malformed answer cannot steer requests to another host or path.
fn checked_points(resp: PointsResp) -> ApiResult<PointsProps> {
    let p = resp.properties;
    if p.grid_id.is_empty() || !valid_path_id(&p.grid_id) {
        return Err("NWS points answer has no grid".to_string());
    }
    for url in [&p.obs_stations, &p.forecast_hourly, &p.forecast_grid] {
        if !url.is_empty() && !trusted_provider_url(BASE, url) {
            return Err("NWS points answer has an untrusted URL".to_string());
        }
    }
    Ok(p)
}

fn points(lat: f64, lon: f64) -> ApiResult<PointsProps> {
    let key = ((lat * 100.0).round() as i64, (lon * 100.0).round() as i64);
    let cell = POINTS_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((at, p)) = cell.lock().unwrap().get(&key)
        && at.elapsed().as_secs() < 24 * 3600 {
            return Ok(p.clone());
        }
    let resp: PointsResp = get_json_url_limited(
        &format!("{BASE}/points/{:.4},{:.4}", lat, lon),
        &[],
        BODY_LIMIT,
    )?;
    let p = checked_points(resp)?;
    let mut map = cell.lock().unwrap();
    if map.len() >= 64 {
        // Drop expired entries first; only then the single oldest one. A full
        // clear would evict the current location and refetch it every call.
        map.retain(|_, (at, _)| at.elapsed().as_secs() < 24 * 3600);
        if map.len() >= 64
            && let Some(oldest) = map.iter().min_by_key(|(_, (at, _))| *at).map(|(key, _)| *key) {
                map.remove(&oldest);
            }
    }
    map.insert(key, (Instant::now(), p.clone()));
    Ok(p)
}

// ---- official UV (EPA Envirofacts, city/state from /points) ----

const EPA_UV_BASE: &str = "https://data.epa.gov/efservice/getEnvirofactsUVDAILY";

/// RFC 3986 path-segment encoding: unreserved bytes stay, everything else `%XX`.
fn encode_path_segment(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        let b = *byte;
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[derive(Debug, Deserialize)]
struct EpaUvEntry {
    #[serde(default, rename = "CITY")]
    city: Option<String>,
    #[serde(default, rename = "STATE")]
    state: Option<String>,
    #[serde(default, rename = "UV_INDEX")]
    uv_index: Option<serde_json::Value>,
    #[serde(default, rename = "DATE")]
    date: Option<String>,
}

fn epa_uv_value(value: &serde_json::Value) -> Option<u8> {
    match value {
        serde_json::Value::String(s) => s.trim().parse::<u8>().ok(),
        serde_json::Value::Number(n) => n.as_u64().and_then(|v| u8::try_from(v).ok()),
        _ => None,
    }
}

fn parse_epa_uv(body: &str) -> ApiResult<Option<crate::uv::OfficialUvReport>> {
    let entries: Vec<EpaUvEntry> =
        serde_json::from_str(body).map_err(|e| format!("EPA UV parse failed: {e}"))?;
    let Some(entry) = entries.first() else {
        return Ok(None);
    };
    let today = entry
        .uv_index
        .as_ref()
        .and_then(epa_uv_value)
        .ok_or_else(|| "EPA UV entry has an invalid UV_INDEX".to_string())?;
    let date = entry
        .date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "EPA UV entry has no DATE".to_string())?;
    let parsed = NaiveDate::parse_from_str(date, "%b/%d/%Y")
        .map_err(|e| format!("EPA UV date parse failed: {e}"))?;
    let city = entry.city.as_deref().map(str::trim).unwrap_or("");
    let state = entry.state.as_deref().map(str::trim).unwrap_or("");
    let station = match (city.is_empty(), state.is_empty()) {
        (false, false) => format!("{city}, {state}"),
        (false, true) => city.to_string(),
        (true, false) => state.to_string(),
        (true, true) => return Err("EPA UV entry has no location".to_string()),
    };
    let forecast_day = parsed.to_string();
    Ok(Some(crate::uv::OfficialUvReport {
        last_update: forecast_day.clone(),
        forecast_day,
        station,
        today,
        tomorrow: None,
        dayafter: None,
    }))
}

fn epa_uv_missing_status(error: &str) -> bool {
    error.contains("http status: 404") || error.contains("http status: 500")
}

pub fn official_uv(lat: f64, lon: f64) -> ApiResult<Option<crate::uv::OfficialUvReport>> {
    let p = points(lat, lon)?;
    let city = p.relative_location.properties.city.trim();
    let state = p.relative_location.properties.state.trim();
    if city.is_empty() || state.is_empty() {
        return Ok(None);
    }
    let url = format!(
        "{EPA_UV_BASE}/CITY/{}/STATE/{}/JSON",
        encode_path_segment(city),
        encode_path_segment(state),
    );
    let bytes = match crate::provider::cached_get_bytes(
        &url,
        &[],
        64 * 1024,
        std::time::Duration::from_secs(3600),
    ) {
        Ok(bytes) => bytes,
        // EPA returns HTTP 500 for unknown city names; keep Open-Meteo UV as
        // the seamless fallback instead of surfacing an error.
        Err(error) if epa_uv_missing_status(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    parse_epa_uv(&String::from_utf8_lossy(&bytes))
}

// ---- icon helpers ----

/// NWS icon URLs look like `.../icons/land/{day|night}/{code}?size=...`,
/// sometimes with a `/day/rain,70` probability suffix. Extract the code and
/// day flag; default to `ovc` when the path has no icon segment.
fn icon_code_from_url(url: &str) -> (String, bool) {
    // .../icons/land/{day|night}/{code}?size=...  (also land/{day}/{code}/{prob})
    let path = url.split('?').next().unwrap_or(url);
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let day = segments.contains(&"day");
    // NWS appends a probability: snow,30 / rain,70 — keep the code before the comma.
    let code = segments
        .iter()
        .position(|s| *s == "day" || *s == "night")
        .and_then(|i| segments.get(i + 1))
        .map(|s| s.split(',').next().unwrap_or(s))
        .filter(|s| !s.is_empty())
        .unwrap_or("ovc")
        .to_string();
    (code, day)
}

/// Map NWS icon codes (`skc` clear, `sct` scattered, `bkn`/`ovc` cloudy,
/// `ra` rain, `sn` snow, `tsra` thunderstorm, `fzra` freezing rain, ...) to
/// condition+icon; substring checks handle compound codes like `rain_snow`.
fn nws_icon(url: &str) -> (String, String) {
    let (code, day) = icon_code_from_url(url);
    let (condition, icon): (&str, String) = match code.as_str() {
        "skc" => ("dry", if day { "clear-day" } else { "clear-night" }.into()),
        "few" | "sct" => ("dry", if day { "partly-cloudy-day" } else { "partly-cloudy-night" }.into()),
        "bkn" | "ovc" => ("dry", "cloudy".into()),
        "wind" => ("dry", "wind".into()),
        "fog" | "dust" | "smoke" | "haze" => ("fog", "fog".into()),
        "rain" | "ra" | "fzra" | "march" => {
            if code == "fzra" { ("sleet", "sleet".into()) } else { ("rain", "rain".into()) }
        }
        "snow" | "sn" | "blizzard" => ("snow", "snow".into()),
        "rain_snow" | "snow_rain" | "sleet" => ("sleet", "sleet".into()),
        "tsra" | "tshra" => ("thunderstorm", "thunderstorm".into()),
        "hail" => ("hail", "hail".into()),
        _ if code.contains("ts") => ("thunderstorm", "thunderstorm".into()),
        _ if code.contains("sn") => ("snow", "snow".into()),
        _ if code.contains("ra") => ("rain", "rain".into()),
        _ => ("dry", "cloudy".into()),
    };
    (condition.to_string(), icon)
}

fn condition_from_text(text: &str) -> &'static str {
    let t = text.to_ascii_lowercase();
    if t.contains("thunder") { "thunderstorm" }
    else if t.contains("hail") { "hail" }
    else if t.contains("snow") || t.contains("blizzard") { "snow" }
    else if t.contains("sleet") || t.contains("freezing") { "sleet" }
    else if t.contains("fog") || t.contains("haze") || t.contains("smoke") { "fog" }
    else if t.contains("rain") || t.contains("drizzle") || t.contains("shower") { "rain" }
    else { "dry" }
}

/// Compass-degrees helper shared with the ECCC provider.
pub fn compass_deg_pub(s: &str) -> Option<f64> {
    compass_deg(s)
}

fn compass_deg(s: &str) -> Option<f64> {
    Some(match s.trim() {
        "N" => 0.0, "NNE" => 22.5, "NE" => 45.0, "ENE" => 67.5,
        "E" => 90.0, "ESE" => 112.5, "SE" => 135.0, "SSE" => 157.5,
        "S" => 180.0, "SSW" => 202.5, "SW" => 225.0, "WSW" => 247.5,
        "W" => 270.0, "WNW" => 292.5, "NW" => 315.0, "NNW" => 337.5,
        _ => return None,
    })
}

/// Parse NWS period wind strings (`"5 mph"`, `"5 to 10 mph"`, `"12 km/h"`)
/// to km/h; range strings use the upper bound.
fn parse_wind_string(s: &str) -> Option<f64> {
    let parts: Vec<&str> = s.split_whitespace().collect();
    let unit = *parts.last()?;
    // Period forecasts read "5 to 10 mph"; take the upper bound.
    let value = if parts.len() >= 3 && parts[1].eq_ignore_ascii_case("to") {
        parts[2].parse().ok()?
    } else {
        parts[0].parse().ok()?
    };
    let kmh = match unit {
        "mph" => value * 1.609344,
        "m/s" => value * 3.6,
        "km/h" => value,
        "kt" | "knots" => value * 1.852,
        _ => return None,
    };
    Some(kmh)
}

// ---- current weather from the nearest observation station ----

#[derive(Debug, Deserialize)]
struct StationsResp {
    #[serde(default)]
    features: Vec<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct ObsResp {
    #[serde(default)]
    properties: ObsProps,
}

#[derive(Debug, Default, Deserialize)]
struct ObsProps {
    #[serde(default)]
    timestamp: String,
    #[serde(default)]
    #[serde(rename = "stationName")]
    station_name: Option<String>,
    #[serde(default)]
    elevation: Option<ObsValue>,
    #[serde(default)]
    temperature: Option<ObsValue>,
    #[serde(default)]
    dewpoint: Option<ObsValue>,
    #[serde(default)]
    #[serde(rename = "relativeHumidity")]
    relative_humidity: Option<ObsValue>,
    #[serde(default)]
    #[serde(rename = "windSpeed")]
    wind_speed: Option<ObsValue>,
    #[serde(default)]
    #[serde(rename = "windGust")]
    wind_gust: Option<ObsValue>,
    #[serde(default)]
    #[serde(rename = "windDirection")]
    wind_direction: Option<ObsValue>,
    #[serde(default)]
    #[serde(rename = "barometricPressure")]
    barometric_pressure: Option<ObsValue>,
    #[serde(default, rename = "precipitationLastHour")]
    precipitation_last_hour: Option<ObsValue>,
    #[serde(default, rename = "cloudLayers")]
    cloud_layers: Option<Vec<CloudLayer>>,
    #[serde(default)]
    visibility: Option<ObsValue>,
    #[serde(default)]
    #[serde(rename = "textDescription")]
    text_description: Option<String>,
    #[serde(default)]
    icon: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ObsValue {
    #[serde(default, rename = "unitCode")]
    unit_code: Option<String>,
    #[serde(default)]
    value: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct CloudLayer {
    #[serde(default)]
    amount: Option<String>,
}

/// Convert NWS temperature observations to °C (degF -> °C; missing or other
/// `unitCode` is assumed to be °C).
fn obs_temp(v: &ObsValue) -> Option<f64> {
    let x = v.value?;
    match v.unit_code.as_deref().unwrap_or("") {
        u if u.contains("degF") => Some((x - 32.0) * 5.0 / 9.0),
        _ => Some(x),
    }
}

/// Convert wind observations to km/h based on their `unitCode` (m/s, mph, or
/// already km/h).
fn obs_wind_kmh(v: &ObsValue) -> Option<f64> {
    let x = v.value?;
    match v.unit_code.as_deref().unwrap_or("") {
        u if u.contains("m_s-1") || u.contains("m/s") => Some(x * 3.6),
        u if u.contains("mph") => Some(x * 1.609344),
        _ => Some(x),
    }
}

/// Convert precipitation observations to mm based on their `unitCode`.
fn obs_precip_mm(v: &ObsValue) -> Option<f64> {
    let x = v.value?;
    if !x.is_finite() || x < 0.0 {
        return None;
    }
    let unit = v.unit_code.as_deref().unwrap_or("").trim().to_ascii_lowercase();
    if unit.is_empty() || unit == "mm" || unit.ends_with(":mm") {
        Some(x)
    } else if unit == "cm" || unit.ends_with(":cm") {
        Some(x * 10.0)
    } else if unit == "m" || unit.ends_with(":m") {
        Some(x * 1000.0)
    } else if unit == "in" || unit.ends_with(":in") {
        Some(x * 25.4)
    } else {
        None
    }
}

/// Highest recognized METAR sky-cover amount across the observation layers.
fn obs_cloud_cover(layers: Option<&[CloudLayer]>) -> Option<f64> {
    let layers = layers?;
    layers
        .iter()
        .filter_map(|layer| {
            let amount = layer.amount.as_deref()?.trim().to_ascii_uppercase();
            match amount.as_str() {
                "SKC" | "CLR" | "NSC" | "NCD" => Some(0.0),
                "FEW" => Some(20.0),
                "SCT" => Some(40.0),
                "BKN" => Some(75.0),
                "OVC" | "VV" => Some(100.0),
                _ => None,
            }
        })
        .reduce(f64::max)
}

fn observation_to_current(p: &ObsProps, lat: f64, lon: f64) -> CurrentResponse {
    let (condition, icon) = match (&p.text_description, &p.icon) {
        (_, Some(url)) => nws_icon(url),
        (Some(text), None) => (condition_from_text(text).to_string(), String::new()),
        _ => (String::new(), String::new()),
    };
    let name = p.station_name.clone().unwrap_or_default();
    let height = p.elevation.as_ref().and_then(|v| v.value);
    CurrentResponse {
        weather: CurrentWeather {
            timestamp: crate::provider::to_local_rfc3339(&p.timestamp, ProviderId::Nws, lat, lon),
            source_id: None,
            icon: Some(icon).filter(|s| !s.is_empty()),
            condition: Some(condition).filter(|s| !s.is_empty()),
            temperature: p.temperature.as_ref().and_then(obs_temp),
            dew_point: p.dewpoint.as_ref().and_then(obs_temp),
            relative_humidity: p.relative_humidity.as_ref().and_then(|v| v.value),
            // NWS reports pressure in pascals; Regenschirm uses hPa.
            pressure_msl: p.barometric_pressure.as_ref().and_then(|v| v.value).map(|pa| pa / 100.0),
            visibility: p.visibility.as_ref().and_then(|v| v.value),
            cloud_cover: obs_cloud_cover(p.cloud_layers.as_deref()),
            precipitation_60: p.precipitation_last_hour.as_ref().and_then(obs_precip_mm),
            sunshine_60: None,
            solar_60: None,
            wind_speed_10: p.wind_speed.as_ref().and_then(obs_wind_kmh),
            wind_direction_10: p.wind_direction.as_ref().and_then(|v| v.value),
            wind_gust_speed_10: p.wind_gust.as_ref().and_then(obs_wind_kmh),
        },
        sources: vec![WeatherSource {
            id: -1,
            station_name: Some(name),
            height,
            distance: None,
        }],
        fallback: false,
    }
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let pts = points(lat, lon)?;
    let stations_url = if pts.obs_stations.is_empty() {
        format!("{BASE}/gridpoints/{}/{},{}/stations", pts.grid_id, pts.grid_x, pts.grid_y)
    } else {
        pts.obs_stations.clone()
    };
    let stations: StationsResp = get_json_url_limited(&stations_url, &[("limit", "3".to_string())], BODY_LIMIT)?;
    let mut last_err = String::new();
    for f in &stations.features {
        let Some(id) = f.get("properties").and_then(|p| p.get("stationIdentifier")).and_then(|v| v.as_str()) else {
            continue;
        };
        if !valid_path_id(id) {
            continue;
        }
        match get_json_url_limited::<ObsResp>(
            &format!("{BASE}/stations/{id}/observations/latest"),
            &[],
            BODY_LIMIT,
        ) {
            Ok(obs) => {
                let mut resp = observation_to_current(&obs.properties, lat, lon);
                if let Some(src) = resp.sources.first_mut()
                    && src.station_name.as_deref().is_none_or(|s| s.is_empty()) {
                        src.station_name = Some(id.to_string());
                    }
                if resp.weather.temperature.is_some() {
                    return Ok(resp);
                }
                last_err = "observation without temperature".into();
            }
            Err(e) => last_err = e,
        }
    }
    Err(if last_err.is_empty() { "no observation station".into() } else { last_err })
}

// ---- hourly forecast (periods + grid-data merge) ----

#[derive(Debug, Deserialize)]
struct HourlyResp {
    #[serde(default)]
    properties: HourlyProps,
}

#[derive(Debug, Default, Deserialize)]
struct HourlyProps {
    #[serde(default)]
    periods: Vec<HourlyPeriod>,
}

#[derive(Debug, Deserialize)]
struct HourlyPeriod {
    #[serde(default, rename = "startTime")]
    start_time: String,
    #[serde(default)]
    temperature: Option<f64>,
    #[serde(default, rename = "temperatureUnit")]
    temperature_unit: Option<String>,
    #[serde(default, rename = "probabilityOfPrecipitation")]
    pop: Option<ObsValue>,
    #[serde(default, rename = "relativeHumidity")]
    relative_humidity: Option<ObsValue>,
    #[serde(default, rename = "windSpeed")]
    wind_speed: String,
    #[serde(default, rename = "windDirection")]
    wind_direction: String,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default, rename = "shortForecast")]
    short_forecast: String,
}

#[derive(Debug, Deserialize)]
struct GridResp {
    #[serde(default)]
    properties: GridProps,
}

#[derive(Debug, Default, Deserialize)]
struct GridProps {
    #[serde(default)]
    temperature: Option<GridSeries>,
    #[serde(default)]
    #[serde(rename = "relativeHumidity")]
    relative_humidity: Option<GridSeries>,
    #[serde(default, rename = "windSpeed")]
    wind_speed: Option<GridSeries>,
    #[serde(default, rename = "windGust")]
    wind_gust: Option<GridSeries>,
    #[serde(default, rename = "windDirection")]
    wind_direction: Option<GridSeries>,
    #[serde(default, rename = "skyCover")]
    sky_cover: Option<GridSeries>,
    #[serde(default, rename = "probabilityOfPrecipitation")]
    pop: Option<GridSeries>,
    #[serde(default, rename = "quantitativePrecipitation")]
    qpf: Option<GridSeries>,
    #[serde(default, rename = "grasslandFireDangerIndex")]
    grassland_fire_danger_index: Option<GridSeries>,
    #[serde(default, rename = "redFlagThreatIndex")]
    red_flag_threat_index: Option<GridSeries>,
}

#[derive(Debug, Deserialize)]
struct GridSeries {
    #[serde(default)]
    values: Vec<GridValue>,
}

#[derive(Debug, Deserialize)]
struct GridValue {
    #[serde(default, rename = "validTime")]
    valid_time: String,
    #[serde(default)]
    value: Option<f64>,
}

fn parse_duration_hours(dur: &str) -> Option<f64> {
    // ISO8601 durations like PT1H, PT6H, PT30M, P1D, P3DT6H.
    let s = dur.strip_prefix('P')?;
    let mut hours = 0.0;
    let mut num = String::new();
    let mut in_time = false;
    for c in s.chars() {
        match c {
            'T' => in_time = true,
            'D' => { hours += num.parse::<f64>().ok()? * 24.0; num.clear(); }
            'H' if in_time => { hours += num.parse::<f64>().ok()?; num.clear(); }
            'M' if in_time => { hours += num.parse::<f64>().ok()? / 60.0; num.clear(); }
            'S' if in_time => { hours += num.parse::<f64>().ok()? / 3600.0; num.clear(); }
            _ => num.push(c),
        }
    }
    Some(hours)
}

/// Expand a grid series into per-hour values keyed by UTC epoch hour.
/// With `split_across_hours` an amount (rain total) is divided over its span
/// instead of being copied into every hour.
fn expand_series(series: &GridSeries, split_across_hours: bool) -> BTreeMap<i64, f64> {
    let mut out = BTreeMap::new();
    for v in &series.values {
        let Some(val) = v.value else { continue };
        let Some((start, dur)) = v.valid_time.split_once('/') else { continue };
        let Some(t0) = crate::api::parse_ts(start) else { continue };
        let Some(hours) = parse_duration_hours(dur).filter(|h| *h > 0.0 && *h <= 744.0) else {
            continue;
        };
        let steps = hours.max(1.0) as usize;
        let per_hour = if split_across_hours { val / steps as f64 } else { val };
        for h in 0..steps {
            // Bound the total map too: the per-value cap alone still allows
            // 100k values × 744 hours.
            if out.len() >= MAX_EXPANDED_HOURS {
                break;
            }
            let key = t0.timestamp() + h as i64 * 3600;
            out.entry(key).or_insert(per_hour);
        }
    }
    out
}

/// Merge `/forecast/hourly` periods with the raw gridpoint series: grid values
/// are keyed by UTC epoch hour and take precedence where present, while the
/// period rows supply the icon/condition text. The grid payload is optional.
fn parse_hourly(body: &str, grid_body: Option<&str>, lat: f64, lon: f64) -> ApiResult<Vec<WeatherRecord>> {
    let resp: HourlyResp = serde_json::from_str(body).map_err(|e| format!("parse failed: {e}"))?;
    let grid: Option<GridProps> = match grid_body {
        Some(body) => match serde_json::from_str::<GridResp>(body) {
            Ok(grid) => Some(grid.properties),
            Err(error) => {
                // The hourly periods still carry wind/values; a changed or
                // broken grid payload must be visible in the logs, not silent.
                eprintln!("NWS grid parse failed: {error}");
                None
            }
        },
        None => None,
    };
    let exp = |s: &Option<GridSeries>| s.as_ref().map(|s| expand_series(s, false)).unwrap_or_default();
    let (m_temp, m_rh, m_wind, m_gust, m_dir, m_pop) = match &grid {
        Some(g) => (
            exp(&g.temperature),
            exp(&g.relative_humidity),
            exp(&g.wind_speed),
            exp(&g.wind_gust),
            exp(&g.wind_direction),
            exp(&g.pop),
        ),
        None => (BTreeMap::new(), BTreeMap::new(), BTreeMap::new(), BTreeMap::new(), BTreeMap::new(), BTreeMap::new()),
    };
    let (m_qpf, m_sky) = match &grid {
        Some(g) => (
            g.qpf.as_ref().map(|s| expand_series(s, true)).unwrap_or_default(),
            exp(&g.sky_cover),
        ),
        None => (BTreeMap::new(), BTreeMap::new()),
    };
    let mut records = Vec::new();
    for p in &resp.properties.periods {
        let ts = crate::api::parse_ts(&p.start_time);
        let key = ts.map(|t| t.timestamp()).unwrap_or(0);
        let mut temp_c = match (p.temperature, p.temperature_unit.as_deref()) {
            (Some(t), Some("F")) => Some((t - 32.0) * 5.0 / 9.0),
            (Some(t), _) => Some(t),
            _ => None,
        };
        if let Some(v) = m_temp.get(&key) {
            temp_c = Some(*v);
        }
        let (condition, mut icon) = match &p.icon {
            Some(url) => nws_icon(url),
            None => (condition_from_text(&p.short_forecast).to_string(), String::new()),
        };
        if icon.is_empty() {
            icon = "cloudy".to_string();
        }
        // A clear icon over near-total grid sky cover is an hourly-period
        // leftover; darken it to cloudy.
        if let Some(sky) = m_sky.get(&key)
            && *sky >= 90.0 && condition == "dry" && icon.starts_with("clear") {
                icon = "cloudy".to_string();
            }
        let precip = m_qpf.get(&key).copied();
        records.push(WeatherRecord {
            timestamp: crate::provider::to_local_rfc3339(&p.start_time, ProviderId::Nws, lat, lon),
            temperature: temp_c,
            precipitation: precip,
            precipitation_probability: m_pop.get(&key).copied()
                .or_else(|| p.pop.as_ref().and_then(|v| v.value)),
            relative_humidity: m_rh.get(&key).copied()
                .or_else(|| p.relative_humidity.as_ref().and_then(|v| v.value)),
            condition: Some(condition),
            icon: Some(icon),
            solar: None,
            sunshine: None,
            wind_speed: m_wind.get(&key).copied().or_else(|| parse_wind_string(&p.wind_speed)),
            wind_direction: m_dir.get(&key).copied().or_else(|| compass_deg(&p.wind_direction)),
            wind_gust_speed: m_gust.get(&key).copied(),
        });
    }
    Ok(records)
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let pts = points(lat, lon)?;
    let hourly_url = if pts.forecast_hourly.is_empty() {
        format!("{BASE}/gridpoints/{}/{},{}/forecast/hourly", pts.grid_id, pts.grid_x, pts.grid_y)
    } else {
        pts.forecast_hourly.clone()
    };
    let hourly_body = get_bytes_url(&hourly_url, &[], BODY_LIMIT)?;
    let hourly_text = String::from_utf8_lossy(&hourly_body).into_owned();
    let grid_url = if pts.forecast_grid.is_empty() {
        format!("{BASE}/gridpoints/{}/{},{}", pts.grid_id, pts.grid_x, pts.grid_y)
    } else {
        pts.forecast_grid.clone()
    };
    let grid_text = crate::provider::cached_get_bytes(
        &grid_url,
        &[],
        BODY_LIMIT,
        std::time::Duration::from_secs(300),
    )
    .map(|b| String::from_utf8_lossy(&b).into_owned())
    .ok();
    Ok(WeatherResponse { weather: parse_hourly(&hourly_text, grid_text.as_deref(), lat, lon)?, fallback: false, days4_10_open_meteo: false, daily: Vec::new(), hourly_open_meteo: false, confidence: Vec::new(), confidence_open_meteo: false, })
}

// ---- alerts (CAP via api.weather.gov) ----

#[derive(Debug, Deserialize)]
struct AlertsResp {
    #[serde(default)]
    features: Vec<serde_json::Value>,
}

fn fetch_alerts(lat: f64, lon: f64) -> ApiResult<AlertsResp> {
    let body = crate::provider::cached_get_bytes(
        &format!("{BASE}/alerts/active?point={:.4},{:.4}", lat, lon),
        &[],
        BODY_LIMIT,
        std::time::Duration::from_secs(60),
    )?;
    serde_json::from_slice(&body).map_err(|e| format!("parse failed: {e}"))
}

fn severity_of(s: &str) -> String {
    match s.to_ascii_lowercase().as_str() {
        "extreme" => "extreme".into(),
        "severe" => "severe".into(),
        "moderate" => "moderate".into(),
        _ => "minor".into(),
    }
}

/// Classify non-weather/civil-protection alerts so the UI can style and
/// badge them separately (CAP categories + common event phrases).
fn is_civil_alert(event: &str, category: &str) -> bool {
    matches!(category, "Safety" | "Security" | "Rescue" | "CBRNE" | "Env" | "Fire")
        || ["civil emergency", "evacuation", "shelter in place", "amber"]
            .iter()
            .any(|k| event.to_ascii_lowercase().contains(k))
}

fn alert_from_feature(f: &serde_json::Value, lat: f64, lon: f64) -> Option<crate::api::Alert> {
    let p = f.get("properties")?;
    let get_str = |k: &str| p.get(k).and_then(|v| v.as_str()).map(|s| s.to_string());
    let event = get_str("event").unwrap_or_default();
    let category = get_str("category").unwrap_or_default();
    let civil = is_civil_alert(&event, &category);
    // Without a provider id two alerts collapse into one notification key.
    let id_str = get_str("id").filter(|s| !s.is_empty())?;
    Some(crate::api::Alert {
        id: crate::provider::fnv1a_id(&id_str),
        severity: Some(severity_of(&get_str("severity").unwrap_or_default())),
        onset: get_str("onset")
            .map(|ts| crate::provider::to_local_rfc3339(&ts, ProviderId::Nws, lat, lon))
            .unwrap_or_default(),
        // Prefer the actual end time over the broader expiry if both exist.
        expires: get_str("ends").or_else(|| get_str("expires"))
            .map(|ts| crate::provider::to_local_rfc3339(&ts, ProviderId::Nws, lat, lon)),
        event_de: None,
        event_en: Some(event),
        headline_de: None,
        headline_en: get_str("headline"),
        description_de: None,
        description_en: get_str("description"),
        instruction_de: None,
        instruction_en: get_str("instruction"),
        source: crate::api::AlertSource::Dwd,
        is_civil: Some(civil),
        alert_source_label: Some(if civil { "NWS Civil" } else { "NWS" }.to_string()),
        external_id: Some(id_str),
        area_desc: get_str("areaDesc"),
        sender_name: get_str("senderName"),
        url: None,
        is_cancel: false,
        scope: crate::api::WarningScope::Commune,
    })
}

pub fn alerts(lat: f64, lon: f64) -> ApiResult<crate::api::AlertsResponse> {
    let resp = fetch_alerts(lat, lon)?;
    let out = resp.features.iter()
        .filter_map(|f| alert_from_feature(f, lat, lon))
        .collect();
    Ok(crate::api::AlertsResponse {
        alerts: out,
        location: None,
        civil_failed: false,
        civil_fetched_at: None,
    })
}

pub fn warning_map(lat: f64, lon: f64) -> ApiResult<WarningMap> {
    let resp = fetch_alerts(lat, lon)?;
    let mut areas = Vec::new();
    for f in &resp.features {
        let polys = crate::warning_map::geojson_polygons(f);
        if polys.is_empty() {
            continue;
        }
        let Some(p) = f.get("properties") else { continue };
        let get_str = |k: &str| p.get(k).and_then(|v| v.as_str()).map(|s| s.to_string());
        let severity = severity_of(&get_str("severity").unwrap_or_default());
        let (r, g, b) = crate::alerts::severity_color(Some(&severity));
        areas.push(WarningArea {
            event: get_str("event").unwrap_or_default(),
            severity,
            color: (r, g, b),
            headline: get_str("headline").unwrap_or_default(),
            description: get_str("description").unwrap_or_default(),
            instruction: get_str("instruction"),
            onset: None,
            expires: get_str("ends").or_else(|| get_str("expires"))
                .map(|ts| crate::provider::to_local_rfc3339(&ts, ProviderId::Nws, lat, lon)),
            polygons: polys,
            hit_iso: None,
            hit_emma_ids: Vec::new(),
            scope: crate::api::WarningScope::Commune,
            identifier: None,
            area_desc: None,
            sender_name: None,
        });
    }
    areas.sort_by_key(|a| crate::alerts::severity_rank(Some(&a.severity)));
    Ok(WarningMap { areas })
}

// ---- Area Forecast Discussion ----

pub fn report(lat: f64, lon: f64) -> ApiResult<Option<TextReport>> {
    let pts = points(lat, lon)?;
    let wfo = pts.grid_id.clone();
    let v: serde_json::Value = get_json_url_limited(
        &format!("{BASE}/products/types/AFD/locations/{wfo}/latest"),
        &[],
        BODY_LIMIT,
    )?;
    Ok(parse_afd(&v, &wfo, lat, lon))
}

/// Area Forecast Discussion JSON -> report. The product text starts with WMO
/// and AFD header lines, so the headline comes from `productName` or the first
/// readable sentence.
/// Parse the AFD JSON (top-level or under `properties`). The body starts with
/// WMO/AFD header lines (mostly uppercase codes), so the headline comes from
/// `productName` or the first readable non-code line.
fn parse_afd(v: &serde_json::Value, wfo: &str, lat: f64, lon: f64) -> Option<TextReport> {
    let text = v.get("productText")
        .or_else(|| v.get("properties").and_then(|p| p.get("productText")))
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if text.is_empty() {
        return None;
    }
    let issued = v.get("issuanceTime")
        .or_else(|| v.get("properties").and_then(|p| p.get("issuanceCreation")))
        .and_then(|t| t.as_str())
        .map(|ts| crate::provider::to_local_rfc3339(ts, ProviderId::Nws, lat, lon))
        .unwrap_or_default();
    let office = v.get("issuingOffice")
        .and_then(|t| t.as_str())
        .unwrap_or(wfo)
        .to_string();
    let looks_like_code = |line: &str| {
        let mut has_alpha = false;
        line.chars().all(|c| {
            if c.is_ascii_alphabetic() { has_alpha = true; }
            c.is_ascii_uppercase() || c.is_ascii_digit() || c == ' '
        }) && has_alpha
    };
    let headline = v.get("productName").and_then(|t| t.as_str()).map(|s| s.to_string())
        .or_else(|| text.lines()
            .map(|l| l.trim())
            .find(|l| !l.is_empty() && l.len() > 3
                && !l.chars().all(|c| c.is_ascii_digit())
                && !looks_like_code(l))
            .map(|s| s.to_string()))
        .unwrap_or_default();
    Some(TextReport {
        region: wfo.to_string(),
        area_name: format!("National Weather Service {wfo}"),
        office,
        issued,
        headline,
        synoptic: text,
        warn_short: String::new(),
        warn_medium: String::new(),
        forecasts: Vec::new(),
    })
}

// ---- history via Open-Meteo archive (see module shortcut) ----


// ---- RIDGE2 radar WMS ----

/// RIDGE2 WMS splits coverage into Alaska, Hawaii, Guam, Caribbean and CONUS
/// workspaces; these bounding boxes pick the right one.
pub(crate) fn radar_region(lat: f64, lon: f64) -> &'static str {
    if lat < 25.0 && lon > 140.0 {
        "guam"
    } else if lat > 51.0 && (lon < -130.0 || lon > 140.0) {
        "alaska"
    } else if (18.0..=23.0).contains(&lat) && (-161.0..=-154.0).contains(&lon) {
        "hawaii"
    } else if lat < 20.0 && lon > -70.0 {
        "carib"
    } else {
        "conus"
    }
}

fn wms_layer(lat: f64, lon: f64) -> &'static str {
    match radar_region(lat, lon) {
        "guam" => "guam/guam_bref_qcd:guam_bref_qcd",
        "alaska" => "alaska/alaska_bref_qcd:alaska_bref_qcd",
        "hawaii" => "hawaii/hawaii_bref_qcd:hawaii_bref_qcd",
        "carib" => "carib/carib_bref_qcd:carib_bref_qcd",
        _ => "conus/conus_bref_qcd:conus_bref_qcd",
    }
}

pub fn radar_frames(lat: f64, lon: f64, coverage: &str) -> ApiResult<RadarFrames> {
    radar_frames_limited(lat, lon, coverage, Utc::now(), None)
}

pub(crate) fn widget_radar_frames(
    lat: f64,
    lon: f64,
    coverage: &str,
    now: DateTime<Utc>,
    request: WidgetRadarRequest,
) -> ApiResult<RadarFrames> {
    radar_frames_limited(lat, lon, coverage, now, Some(request))
}

fn radar_frames_limited(
    lat: f64,
    lon: f64,
    coverage: &str,
    now: DateTime<Utc>,
    widget: Option<WidgetRadarRequest>,
) -> ApiResult<RadarFrames> {
    let radius = crate::settings::radar_radius_m(coverage) as f64;
    let (min_x, min_y, max_x, max_y, north, south, west, east) =
        crate::provider::wms_mercator_box(lat, lon, radius);
    // Layer strings are `workspace:layer`; GeoServer's workspace path is
    // separate from the WMS `layers` parameter.
    let layer_full = wms_layer(lat, lon);
    let (workspace, layer) = layer_full.split_once(':').unwrap_or(("", layer_full));
    // RIDGE2 composites update every 10 minutes; 12 frames cover the last 2 h.
    let floor10 = now - Duration::minutes(now.minute() as i64 % 10) - Duration::seconds(now.second() as i64);
    let times: Vec<DateTime<Utc>> = (0..12).map(|i| floor10 - Duration::minutes(10 * i)).collect::<Vec<_>>().into_iter().rev().collect();
    let times = if widget.is_some() {
        let timestamps: Vec<String> = times.iter()
            .map(|t| crate::provider::to_local_rfc3339(&t.to_rfc3339(), ProviderId::Nws, lat, lon))
            .collect();
        limit_radar_frames(times, &timestamps, now, widget, WIDGET_FALLBACK_6_10MIN)
    } else {
        times
    };
    let frames: Vec<(String, RadarFrameData)> = crate::provider::map_ordered(&times, 6, |t| {
        let url = format!(
            "https://opengeo.ncep.noaa.gov/geoserver/{workspace}/{}?service=WMS&version=1.3.0&request=GetMap&layers={layer}&bbox={min_x},{min_y},{max_x},{max_y}&width=512&height=512&crs=EPSG:3857&format=image/png&transparent=true&TIME={}",
            "ows", t.format("%Y-%m-%dT%H:%M:%SZ")
        );
        let bytes = crate::provider::cached_get_bytes(
            &url, &[], 4 * 1024 * 1024, std::time::Duration::from_secs(300),
        ).ok()?;
        Some((crate::provider::to_local_rfc3339(
            &t.to_rfc3339(), ProviderId::Nws, lat, lon,
        ), RadarFrameData::Png {
            bytes, north, south, west, east, dim: true,
        }))
    }).into_iter().flatten().collect();
    if frames.is_empty() {
        return Err("NWS radar unavailable".into());
    }
    Ok(RadarFrames { frames, has_forecast: false, quota: None })
}

type NwsStationsCache = Option<(Instant, Vec<crate::stations::StationMarker>)>;
static NWS_STATIONS: OnceLock<Mutex<NwsStationsCache>> = OnceLock::new();

fn parse_nws_stations(resp: &serde_json::Value, out: &mut Vec<crate::stations::StationMarker>) {
    for f in resp.get("features").and_then(|v| v.as_array()).into_iter().flatten() {
        let p = f.get("properties");
        let coords = f.get("geometry").and_then(|g| g.get("coordinates")).and_then(|c| c.as_array());
        let (Some(p), Some(coords)) = (p, coords) else { continue };
        let (Some(id), Some(lon), Some(lat)) = (
            p.get("stationIdentifier").and_then(|v| v.as_str()),
            coords.first().and_then(|v| v.as_f64()),
            coords.get(1).and_then(|v| v.as_f64()),
        ) else { continue };
        let name = p.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
        if id.is_empty() || name.is_empty() || !lat.is_finite() || !lon.is_finite() {
            continue;
        }
        out.push(crate::stations::StationMarker {
            id: format!("nws:{id}"),
            name: name.to_string(),
            lat,
            lon,
            elevation_m: p
                .get("elevation")
                .and_then(|e| e.get("value"))
                .and_then(|v| v.as_f64())
                .filter(|h| h.is_finite()),
        });
    }
}

fn fetch_nws_stations() -> ApiResult<Vec<crate::stations::StationMarker>> {
    let mut out = Vec::new();
    let mut next = Some(format!("{BASE}/stations?limit=500"));
    for _ in 0..10 {
        let Some(url) = next.take() else { break };
        if !trusted_provider_url(BASE, &url) {
            break;
        }
        let resp: serde_json::Value = get_json_url_limited(&url, &[], BODY_LIMIT)?;
        parse_nws_stations(&resp, &mut out);
        next = resp
            .get("pagination")
            .and_then(|p| p.get("next"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
    }
    if out.is_empty() {
        return Err("NWS station list is empty".to_string());
    }
    Ok(out)
}

/// NWS observation station network markers, cached in-process for 24 h.
pub fn station_markers_in_bbox(_north: f64, _south: f64, _west: f64, _east: f64) -> ApiResult<Vec<crate::stations::StationMarker>> {
    let cell = NWS_STATIONS.get_or_init(|| Mutex::new(None));
    if let Some((at, stations)) = cell.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && at.elapsed().as_secs() < 24 * 3600 {
            return Ok(stations.clone());
        }
    let stations = fetch_nws_stations()?;
    *cell.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), stations.clone()));
    Ok(stations)
}

// ---- fire weather danger (NOAA SPC outlook + NWS gridpoint indices) ----

fn spc_probability(attrs: &serde_json::Value) -> Option<f64> {
    let parse = |v: &serde_json::Value| match v {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    };
    if let Some(v) = attrs
        .get("LABEL")
        .or_else(|| attrs.get("label"))
        .and_then(parse)
        .filter(|v| v.is_finite())
    {
        return Some(v);
    }
    attrs
        .get("DN")
        .or_else(|| attrs.get("dn"))
        .and_then(parse)
        .filter(|v| v.is_finite())
        .map(|v| v / 100.0)
}

fn spc_outlook_level(layer_id: Option<u64>, attrs: &serde_json::Value) -> Option<u8> {
    let label = attrs.get("LABEL").or_else(|| attrs.get("label"));
    let probability = spc_probability(attrs);
    if matches!(layer_id, Some(7 | 10 | 13)) {
        let p = probability?;
        return if p >= 0.39 {
            Some(4)
        } else if p >= 0.09 {
            Some(3)
        } else {
            None
        };
    }
    if matches!(layer_id, Some(8 | 11 | 14)) {
        let p = probability?;
        return if p >= 0.69 {
            Some(4)
        } else if p >= 0.39 {
            Some(3)
        } else {
            None
        };
    }
    if layer_id.is_none() && label.is_some() {
        let p = probability?;
        return if p >= 0.69 {
            Some(4)
        } else if p >= 0.09 {
            Some(3)
        } else {
            None
        };
    }
    let raw = attrs
        .get("Outlook")
        .or_else(|| attrs.get("dn"))
        .or_else(|| attrs.get("DN"))?;
    let value = match raw {
        serde_json::Value::Number(n) => n.as_f64()?,
        serde_json::Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    if !value.is_finite() {
        return None;
    }
    match value.round() as i64 {
        5 => Some(3),
        8 => Some(4),
        10 => Some(5),
        _ => None,
    }
}

fn spc_valid_date(attrs: &serde_json::Value) -> Option<String> {
    let raw = attrs
        .get("Valid Date Time")
        .or_else(|| attrs.get("valid"))
        .or_else(|| attrs.get("VALID"))
        .and_then(|v| v.as_str())?
        .trim();
    if raw.len() >= 8 && raw.as_bytes()[..8].iter().all(|b| b.is_ascii_digit()) {
        let date = NaiveDate::parse_from_str(&raw[..8], "%Y%m%d").ok()?;
        return Some(date.to_string());
    }
    NaiveDate::parse_from_str(raw.get(..10)?, "%Y-%m-%d")
        .ok()
        .map(|date| date.to_string())
}

fn parse_spc_fire_outlook(body: &[u8]) -> ApiResult<BTreeMap<String, u8>> {
    let value: serde_json::Value = serde_json::from_slice(body)
        .map_err(|e| format!("SPC fire outlook parse: {e}"))?;
    if let Some(error) = value.get("error") {
        return Err(format!("SPC fire outlook error: {error}"));
    }
    if value.get("status").and_then(|s| s.as_str()) == Some("error") {
        return Err(format!(
            "SPC fire outlook error: {}",
            value.get("messages").unwrap_or(&value)
        ));
    }
    let mut out: BTreeMap<String, u8> = BTreeMap::new();
    let results = value
        .get("results")
        .and_then(|r| r.as_array())
        .ok_or("SPC fire outlook missing results")?;
    for result in results {
        let Some(attrs) = result.get("attributes") else { continue };
        let layer_id = result.get("layerId").and_then(|v| v.as_u64());
        let Some(level) = spc_outlook_level(layer_id, attrs) else { continue };
        let Some(date) = spc_valid_date(attrs) else { continue };
        out.entry(date)
            .and_modify(|current| *current = (*current).max(level))
            .or_insert(level);
    }
    Ok(out)
}

fn fetch_spc_fire_outlook(lat: f64, lon: f64) -> ApiResult<BTreeMap<String, u8>> {
    let params = [
        ("geometry", format!("{lon:.4},{lat:.4}")),
        ("geometryType", "esriGeometryPoint".to_string()),
        ("sr", "4326".to_string()),
        ("layers", "all:1,2,4,5,7,8,10,11,13,14".to_string()),
        ("tolerance", "0".to_string()),
        (
            "mapExtent",
            format!(
                "{:.2},{:.2},{:.2},{:.2}",
                lon - 1.0,
                lat - 1.0,
                lon + 1.0,
                lat + 1.0
            ),
        ),
        ("imageDisplay", "600,400,96".to_string()),
        ("returnGeometry", "false".to_string()),
        ("f", "json".to_string()),
    ];
    let body = crate::provider::cached_get_bytes_if(
        SPC_FIRE_URL,
        &params,
        BODY_LIMIT,
        std::time::Duration::from_secs(15 * 60),
        |b| parse_spc_fire_outlook(b).is_ok(),
    )?
    .ok_or_else(|| "SPC fire outlook returned an invalid or error response".to_string())?;
    parse_spc_fire_outlook(&body)
}

fn grassland_level(value: f64) -> Option<u8> {
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    Some(if value < 3.0 {
        1
    } else if value < 8.0 {
        2
    } else if value < 20.0 {
        3
    } else if value < 50.0 {
        4
    } else {
        5
    })
}

fn red_flag_level(value: f64) -> Option<u8> {
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    Some(if value <= 2.0 {
        2
    } else if value <= 4.0 {
        3
    } else if value <= 6.0 {
        4
    } else {
        5
    })
}

fn merge_grid_series(
    series: Option<&GridSeries>,
    lat: f64,
    lon: f64,
    level_of: fn(f64) -> Option<u8>,
    out: &mut BTreeMap<String, u8>,
) {
    let Some(series) = series else { return };
    for (hour, value) in expand_series(series, false) {
        let Some(level) = level_of(value) else { continue };
        let Some(utc) = DateTime::<Utc>::from_timestamp(hour, 0) else { continue };
        let date = crate::provider::to_local_dt(utc, ProviderId::Nws, lat, lon)
            .date_naive()
            .to_string();
        out.entry(date)
            .and_modify(|current| *current = (*current).max(level))
            .or_insert(level);
    }
}

fn merge_grid_fire_levels(
    props: &GridProps,
    lat: f64,
    lon: f64,
    out: &mut BTreeMap<String, u8>,
) {
    merge_grid_series(
        props.grassland_fire_danger_index.as_ref(),
        lat,
        lon,
        grassland_level,
        out,
    );
    merge_grid_series(
        props.red_flag_threat_index.as_ref(),
        lat,
        lon,
        red_flag_level,
        out,
    );
}

fn fetch_grid_fire_props(lat: f64, lon: f64) -> ApiResult<GridProps> {
    let pts = points(lat, lon)?;
    let grid_url = if pts.forecast_grid.is_empty() {
        format!("{BASE}/gridpoints/{}/{},{}", pts.grid_id, pts.grid_x, pts.grid_y)
    } else {
        pts.forecast_grid.clone()
    };
    let body = crate::provider::cached_get_bytes(
        &grid_url,
        &[],
        BODY_LIMIT,
        std::time::Duration::from_secs(300),
    )?;
    let resp: GridResp =
        serde_json::from_slice(&body).map_err(|e| format!("NWS grid parse failed: {e}"))?;
    Ok(resp.properties)
}

fn finish_fire_danger(
    levels: BTreeMap<String, u8>,
    today: NaiveDate,
) -> Option<FireDangerReport> {
    let today_str = today.to_string();
    let days: Vec<FireDangerDay> = levels
        .into_iter()
        .filter(|(date, _)| date.as_str() >= today_str.as_str())
        .take(5)
        .map(|(date, level)| FireDangerDay { date, level })
        .collect();
    if days.is_empty() {
        return None;
    }
    Some(FireDangerReport {
        station_name: "NOAA SPC / NWS".into(),
        distance_km: 0.0,
        issued_date: today_str,
        days,
        grassland: None,
    })
}

fn combine_fire_danger(
    spc: ApiResult<BTreeMap<String, u8>>,
    grid: ApiResult<GridProps>,
    lat: f64,
    lon: f64,
    today: NaiveDate,
) -> ApiResult<Option<FireDangerReport>> {
    match (spc, grid) {
        (Err(spc_err), Err(grid_err)) => Err(format!(
            "SPC fire outlook: {spc_err}; NWS grid: {grid_err}"
        )),
        (spc, grid) => {
            let failure = match (&spc, &grid) {
                (Err(e), _) | (_, Err(e)) => Some(e.clone()),
                _ => None,
            };
            let mut levels: BTreeMap<String, u8> = BTreeMap::new();
            if let Ok(map) = spc {
                for (date, level) in map {
                    levels
                        .entry(date)
                        .and_modify(|current| *current = (*current).max(level))
                        .or_insert(level);
                }
            }
            if let Ok(props) = grid {
                merge_grid_fire_levels(&props, lat, lon, &mut levels);
            }
            match (finish_fire_danger(levels, today), failure) {
                (Some(report), _) => Ok(Some(report)),
                (None, Some(error)) => Err(error),
                (None, None) => Ok(None),
            }
        }
    }
}

pub fn fire_danger(lat: f64, lon: f64) -> ApiResult<Option<FireDangerReport>> {
    let today = crate::provider::local_date(lat, lon, Utc::now());
    let (spc, grid) = std::thread::scope(|scope| {
        let spc_task = scope.spawn(|| fetch_spc_fire_outlook(lat, lon));
        let grid_task = scope.spawn(|| fetch_grid_fire_props(lat, lon));
        (
            spc_task
                .join()
                .unwrap_or_else(|_| Err("SPC fire outlook worker failed".into())),
            grid_task
                .join()
                .unwrap_or_else(|_| Err("NWS grid worker failed".into())),
        )
    });
    combine_fire_danger(spc, grid, lat, lon, today)
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["US", "PR", "VI", "GU", "MP"],
    tz: TzRule::Custom(super::time::nws_offset),
    base_credits: &[(
        "NOAA / National Weather Service",
        "https://api.weather.gov",
    )],
    forecast_days: 7,
    civil_alerts: true,
    map_layers: true,
    precip_type_radar: true,
    current: CurrentHandler::Native(super::nws::current_weather),
    weather: WeatherHandler::Native(super::nws::weather),
    history: HistoryHandler::OpenMeteoByDesign,
    alerts: AlertsHandler::Native(super::nws::alerts),
    fire_danger: FireDangerHandler::Simple(super::nws::fire_danger),
    warning_map: Some(WarningMapHandler::Coords(super::nws::warning_map)),
    report: ReportHandler::Simple(super::nws::report),
    flood: FloodHandler::SharedFlood,
    official_uv: Some(super::nws::official_uv),
    radar: RadarHandler::Coverage {
        frames: super::nws::radar_frames,
        widget: super::nws::widget_radar_frames,
    },
    station_markers: StationMarkersHandler::Bbox(super::nws::station_markers_in_bbox),
    ..ProviderSpec::new(
        super::ProviderId::Nws,
        "nws",
        "National Weather Service (NOAA)",
    )
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_points_and_observation_fixtures() {
        let pts: PointsResp = serde_json::from_str(include_str!("../../../../tests/fixtures/nws_points.json")).unwrap();
        assert_eq!(pts.properties.grid_id, "TOP");
        assert!(!pts.properties.forecast_hourly.is_empty());
        assert_eq!(pts.properties.relative_location.properties.city, "Linn");
        assert_eq!(pts.properties.relative_location.properties.state, "KS");
        let obs: ObsResp = serde_json::from_str(include_str!("../../../../tests/fixtures/nws_observation.json")).unwrap();
        let resp = observation_to_current(&obs.properties, 39.07, -95.8);
        assert!(resp.weather.temperature.is_some());
        assert!(resp.weather.icon.is_some());
        assert!(resp.weather.timestamp.ends_with("-06:00"), "{}", resp.weather.timestamp);
        assert_eq!(resp.weather.cloud_cover, Some(0.0));
        assert_eq!(resp.weather.precipitation_60, None);
    }

    #[test]
    fn obs_precipitation_converts_units_and_rejects_invalid_values() {
        let obs = |unit: Option<&str>, value: Option<f64>| ObsValue {
            unit_code: unit.map(str::to_string),
            value,
        };
        assert_eq!(obs_precip_mm(&obs(Some("wmoUnit:mm"), Some(2.5))), Some(2.5));
        assert_eq!(obs_precip_mm(&obs(Some("wmoUnit:m"), Some(0.0025))), Some(2.5));
        assert_eq!(obs_precip_mm(&obs(Some("wmoUnit:cm"), Some(0.25))), Some(2.5));
        assert_eq!(obs_precip_mm(&obs(Some("wmoUnit:in"), Some(1.0))), Some(25.4));
        assert_eq!(obs_precip_mm(&obs(None, Some(1.5))), Some(1.5));
        assert_eq!(obs_precip_mm(&obs(Some("wmoUnit:mm"), Some(-1.0))), None);
        assert_eq!(obs_precip_mm(&obs(Some("wmoUnit:mm"), Some(f64::NAN))), None);
        assert_eq!(obs_precip_mm(&obs(Some("wmoUnit:Pa"), Some(1.0))), None);
        let wet: ObsResp = serde_json::from_str(
            r#"{"properties":{"precipitationLastHour":{"unitCode":"wmoUnit:m","value":0.0025}}}"#,
        )
        .unwrap();
        assert_eq!(observation_to_current(&wet.properties, 39.07, -95.8).weather.precipitation_60, Some(2.5));
        let dry: ObsResp =
            serde_json::from_str(r#"{"properties":{"precipitationLastHour":null}}"#).unwrap();
        assert!(dry.properties.precipitation_last_hour.is_none());
        assert_eq!(observation_to_current(&dry.properties, 39.07, -95.8).weather.precipitation_60, None);
    }

    #[test]
    fn obs_cloud_cover_picks_highest_layer() {
        let layer = |amount: Option<&str>| CloudLayer { amount: amount.map(str::to_string) };
        assert_eq!(obs_cloud_cover(Some(&[layer(Some("FEW")), layer(Some("BKN"))])), Some(75.0));
        assert_eq!(obs_cloud_cover(Some(&[layer(Some("OVC"))])), Some(100.0));
        assert_eq!(obs_cloud_cover(Some(&[layer(Some("vv"))])), Some(100.0));
        assert_eq!(obs_cloud_cover(Some(&[layer(Some("CLR"))])), Some(0.0));
        assert_eq!(obs_cloud_cover(None), None);
        assert_eq!(obs_cloud_cover(Some(&[])), None);
        assert_eq!(obs_cloud_cover(Some(&[layer(Some("NOPE"))])), None);
        let null: ObsResp = serde_json::from_str(r#"{"properties":{"cloudLayers":null}}"#).unwrap();
        assert!(null.properties.cloud_layers.is_none());
    }

    #[test]
    fn parses_hourly_with_grid_merge() {
        let hourly = include_str!("../../../../tests/fixtures/nws_hourly.json");
        let grid = include_str!("../../../../tests/fixtures/nws_griddata.json");
        let records = parse_hourly(hourly, Some(grid), 39.07, -95.8).unwrap();
        assert!(records.len() >= 24);
        assert!(records.iter().any(|r| r.temperature.is_some()));
        assert!(records.iter().all(|r| r.icon.as_deref().is_some_and(|i| !i.is_empty())));
        assert!(records[0].timestamp.ends_with("-06:00"));
        // The 3-day probability block must cover more than the first hour.
        assert!(records.iter().take(24).filter(|r| r.precipitation_probability.is_some()).count() > 12);
    }

    #[test]
    fn wms_layers_cover_outlying_territories() {
        assert_eq!(wms_layer(13.444, 144.794), "guam/guam_bref_qcd:guam_bref_qcd");
        assert_eq!(wms_layer(15.185, 145.747), "guam/guam_bref_qcd:guam_bref_qcd");
        assert_eq!(wms_layer(52.0, 172.0), "alaska/alaska_bref_qcd:alaska_bref_qcd");
        assert_eq!(wms_layer(21.3, -157.8), "hawaii/hawaii_bref_qcd:hawaii_bref_qcd");
        assert_eq!(wms_layer(18.338, -64.894), "carib/carib_bref_qcd:carib_bref_qcd");
        assert_eq!(wms_layer(18.4655, -66.1057), "carib/carib_bref_qcd:carib_bref_qcd");
        assert_eq!(wms_layer(39.05, -95.68), "conus/conus_bref_qcd:conus_bref_qcd");
    }

    #[test]
    fn parses_alerts_and_civil_classification() {
        let resp: AlertsResp = serde_json::from_str(include_str!("../../../../tests/fixtures/nws_alerts.json")).unwrap();
        assert!(!resp.features.is_empty());
        assert!(!is_civil_alert("Freeze Warning", "Met"));
        assert!(is_civil_alert("Civil Emergency Message", "Safety"));
        assert!(is_civil_alert("Evacuation Immediate", "Other"));
        assert_eq!(severity_of("Severe"), "severe");
        assert_eq!(parse_wind_string("5 mph"), Some(5.0 * 1.609344));
        assert_eq!(parse_wind_string("12 km/h"), Some(12.0));
        assert_eq!(parse_wind_string("5 to 10 mph"), Some(10.0 * 1.609344));
        assert_eq!(parse_wind_string("10"), None);
        assert_eq!(parse_wind_string("10 furlongs"), None);
        assert_eq!(parse_wind_string("calm"), None);
        assert_eq!(compass_deg("NW"), Some(315.0));
        assert_eq!(
            nws_icon("https://api.weather.gov/icons/land/day/ra?size=small").0,
            "rain"
        );
        assert_eq!(
            nws_icon("https://api.weather.gov/icons/land/night/skc?size=medium").1,
            "clear-night"
        );
        // Probability suffixes (as in the nws_hourly fixture) must not hide the code.
        assert_eq!(
            nws_icon("https://api.weather.gov/icons/land/day/snow,30?size=small").0,
            "snow"
        );
        assert_eq!(
            nws_icon("https://api.weather.gov/icons/land/night/rain,70/night/rain,70?size=medium"),
            ("rain".to_string(), "rain".to_string())
        );
        assert_eq!(
            nws_icon("https://api.weather.gov/icons/land/day/rain_snow?size=small").0,
            "sleet"
        );
        let mut no_id = resp.features[0].clone();
        no_id["properties"].as_object_mut().unwrap().remove("id");
        assert!(alert_from_feature(&no_id, 40.0, -74.0).is_none());
    }

    #[test]
    fn empty_points_answer_is_rejected() {
        let empty: PointsResp = serde_json::from_str("{}").unwrap();
        assert!(checked_points(empty).is_err());
        let real: PointsResp = serde_json::from_str(r#"{"properties":{"gridId":"OKX","gridX":33,"gridY":35}}"#).unwrap();
        assert_eq!(checked_points(real).unwrap().grid_id, "OKX");
    }

    #[test]
    fn absurd_grid_duration_is_skipped() {
        let s: GridSeries = serde_json::from_str(
            r#"{"uom":"wmoUnit:degC","values":[{"validTime":"2026-12-13T06:00:00+00:00/P99999999D","value":1.5}]}"#,
        )
        .unwrap();
        assert!(expand_series(&s, false).is_empty());
    }

    #[test]
    fn expanded_series_total_is_capped() {
        let values: Vec<String> = (0..200)
            .map(|i| format!(
                r#"{{"validTime":"{}+00:00/PT744H","value":1.0}}"#,
                chrono::DateTime::from_timestamp(1_800_000_000 + (i as i64) * 745 * 3600, 0)
                    .unwrap().format("%Y-%m-%dT%H:%M:%S")
            ))
            .collect();
        let raw = format!(r#"{{"uom":"wmoUnit:degC","values":[{}]}}"#, values.join(","));
        let s: GridSeries = serde_json::from_str(&raw).unwrap();
        let map = expand_series(&s, false);
        assert_eq!(map.len(), MAX_EXPANDED_HOURS);
    }

    #[test]
    fn expand_series_offsets_hours() {
        let s: GridSeries = serde_json::from_str(r#"{"uom":"wmoUnit:degC","values":[{"validTime":"2026-12-13T06:00:00+00:00/PT3H","value":1.5}]}"#).unwrap();
        let m = expand_series(&s, false);
        assert_eq!(m.len(), 3);
        assert!(m.values().all(|v| *v == 1.5));
    }

    #[test]
    fn durations_support_days_and_split_precipitation() {
        assert_eq!(parse_duration_hours("PT1H"), Some(1.0));
        assert_eq!(parse_duration_hours("PT6H"), Some(6.0));
        assert_eq!(parse_duration_hours("P1D"), Some(24.0));
        assert_eq!(parse_duration_hours("P3DT6H"), Some(78.0));
        let s: GridSeries = serde_json::from_str(r#"{"uom":"wmoUnit:mm","values":[{"validTime":"2026-12-13T06:00:00+00:00/PT6H","value":6.0}]}"#).unwrap();
        let m = expand_series(&s, true);
        assert_eq!(m.len(), 6);
        assert!((m.values().sum::<f64>() - 6.0).abs() < 1e-9);
        assert!(m.values().all(|v| (*v - 1.0).abs() < 1e-9));
    }

    #[test]
    fn parses_afd_fixture_with_product_name() {
        let v: serde_json::Value = serde_json::from_str(include_str!("../../../../tests/fixtures/nws_afd.json")).unwrap();
        let report = parse_afd(&v, "TOP", 39.07, -95.8).unwrap();
        assert_eq!(report.headline, "Area Forecast Discussion");
        assert!(report.issued.ends_with("-06:00"), "{}", report.issued);
    }

    #[test]
    fn alerts_carry_provider_badges_and_local_times() {
        let resp: AlertsResp = serde_json::from_str(include_str!("../../../../tests/fixtures/nws_alerts.json")).unwrap();
        let alert = alert_from_feature(&resp.features[0], 39.07, -95.8).unwrap();
        assert_eq!(alert.alert_source_label.as_deref(), Some("NWS"));
        assert!(alert.onset.ends_with("-06:00"), "{}", alert.onset);
    }

    #[test]
    fn parses_spc_fire_outlook_levels_and_dates() {
        let json = r#"{"results":[
            {"attributes":{"Outlook":"5","Valid Date Time":"202701021200"}},
            {"attributes":{"Outlook":8,"Valid Date Time":"202701021200"}},
            {"attributes":{"dn":10,"valid":"202701031200"}},
            {"attributes":{"Outlook":"0","Valid Date Time":"202701031200"}},
            {"attributes":{"Outlook":5}}
        ]}"#;
        let levels = parse_spc_fire_outlook(json.as_bytes()).unwrap();
        assert_eq!(levels.get("2027-01-02"), Some(&4));
        assert_eq!(levels.get("2027-01-03"), Some(&5));
        assert_eq!(levels.len(), 2);
        let err = parse_spc_fire_outlook(r#"{"error":{"code":400,"message":"bad layers"}}"#.as_bytes())
            .unwrap_err();
        assert!(err.contains("bad layers"), "{err}");
        for (raw, want) in [(serde_json::json!(5), Some(3)), (serde_json::json!("8"), Some(4)), (serde_json::json!(10), Some(5)), (serde_json::json!(3), None)] {
            let attrs = serde_json::json!({ "Outlook": raw });
            assert_eq!(spc_outlook_level(None, &attrs), want);
        }
    }

    #[test]
    fn parses_spc_day3_to_5_identify_payloads() {
        for (layer_id, valid, dn, label, date, want) in [
            (7, "202701041200", 10, "0.10", "2027-01-04", 3),
            (10, "202701051200", 40, "0.40", "2027-01-05", 4),
            (8, "202701041200", 40, "0.40", "2027-01-04", 3),
            (11, "202701051200", 70, "0.70", "2027-01-05", 4),
        ] {
            let json = serde_json::json!({
                "results": [{
                    "layerId": layer_id,
                    "attributes": { "VALID": valid, "DN": dn, "LABEL": label }
                }]
            })
            .to_string();
            let levels = parse_spc_fire_outlook(json.as_bytes()).unwrap();
            assert_eq!(levels.get(date), Some(&want), "layer {layer_id}");
            assert_eq!(levels.len(), 1, "layer {layer_id}");
        }
    }

    #[test]
    fn rejects_spc_fire_outlook_error_payloads() {
        let err = parse_spc_fire_outlook(
            br#"{"status":"error","messages":["Could not access any server machines"]}"#,
        )
        .unwrap_err();
        assert!(err.contains("Could not access any server machines"), "{err}");
        assert!(parse_spc_fire_outlook(b"{}").is_err());
        assert!(parse_spc_fire_outlook(b"<html>error</html>").is_err());
    }

    #[test]
    fn maps_nws_grid_fire_indices() {
        assert_eq!(grassland_level(0.0), None);
        assert_eq!(grassland_level(2.9), Some(1));
        assert_eq!(grassland_level(3.0), Some(2));
        assert_eq!(grassland_level(7.9), Some(2));
        assert_eq!(grassland_level(8.0), Some(3));
        assert_eq!(grassland_level(19.9), Some(3));
        assert_eq!(grassland_level(20.0), Some(4));
        assert_eq!(grassland_level(49.9), Some(4));
        assert_eq!(grassland_level(50.0), Some(5));
        assert_eq!(grassland_level(f64::NAN), None);
        for (raw, want) in [(1.0, Some(2)), (2.0, Some(2)), (3.0, Some(3)), (4.0, Some(3)), (5.0, Some(4)), (6.0, Some(4)), (7.0, Some(5)), (10.0, Some(5)), (0.0, None), (-1.0, None)] {
            assert_eq!(red_flag_level(raw), want, "red flag {raw}");
        }

        let props: GridProps = serde_json::from_str(r#"{
            "grasslandFireDangerIndex":{"values":[
                {"validTime":"2026-07-10T12:00:00+00:00/PT3H","value":0},
                {"validTime":"2026-07-10T15:00:00+00:00/PT1H","value":2.9},
                {"validTime":"2026-07-11T12:00:00+00:00/PT1H","value":20.0}
            ]},
            "redFlagThreatIndex":{"values":[
                {"validTime":"2026-07-10T12:00:00+00:00/PT1H","value":1},
                {"validTime":"2026-07-10T13:00:00+00:00/PT1H","value":7},
                {"validTime":"2026-07-11T12:00:00+00:00/PT1H","value":3},
                {"validTime":"2026-07-12T12:00:00+00:00/PT1H","value":0}
            ]}
        }"#).unwrap();
        let (lat, lon) = (39.0473, -95.6752);
        let mut levels = BTreeMap::new();
        merge_grid_fire_levels(&props, lat, lon, &mut levels);
        assert_eq!(levels.get("2026-07-10"), Some(&5));
        assert_eq!(levels.get("2026-07-11"), Some(&4));
        assert!(!levels.contains_key("2026-07-12"));
    }

    #[test]
    fn combined_fire_danger_merges_drops_past_and_tolerates_one_failure() {
        let today = NaiveDate::from_ymd_opt(2026, 7, 10).unwrap();
        let (lat, lon) = (39.0473, -95.6752);
        let grid_json = r#"{
            "grasslandFireDangerIndex":{"values":[
                {"validTime":"2026-07-09T12:00:00+00:00/PT1H","value":49.9},
                {"validTime":"2026-07-10T12:00:00+00:00/PT1H","value":50.0},
                {"validTime":"2026-07-11T12:00:00+00:00/PT1H","value":8.0}
            ]}
        }"#;
        let grid = || serde_json::from_str::<GridProps>(grid_json).unwrap();
        let spc = || {
            let mut map = BTreeMap::new();
            map.insert("2026-07-09".to_string(), 3);
            map.insert("2026-07-10".to_string(), 3);
            map.insert("2026-07-11".to_string(), 4);
            map
        };
        let report = combine_fire_danger(Ok(spc()), Ok(grid()), lat, lon, today)
            .unwrap()
            .expect("report");
        assert_eq!(report.station_name, "NOAA SPC / NWS");
        assert_eq!(report.days, vec![
            FireDangerDay { date: "2026-07-10".into(), level: 5 },
            FireDangerDay { date: "2026-07-11".into(), level: 4 },
        ]);

        let grid_only = combine_fire_danger(Err("spc down".into()), Ok(grid()), lat, lon, today)
            .unwrap()
            .expect("grid only");
        assert_eq!(grid_only.days.len(), 2);
        let spc_only = combine_fire_danger(Ok(spc()), Err("grid down".into()), lat, lon, today)
            .unwrap()
            .expect("spc only");
        assert_eq!(spc_only.days.len(), 2);
        assert!(combine_fire_danger(Err("a".into()), Err("b".into()), lat, lon, today).is_err());
        assert!(combine_fire_danger(Ok(BTreeMap::new()), Ok(GridProps::default()), lat, lon, today)
            .unwrap()
            .is_none());
        assert!(combine_fire_danger(Err("spc down".into()), Ok(GridProps::default()), lat, lon, today)
            .is_err());
        assert!(combine_fire_danger(Ok(BTreeMap::new()), Err("grid down".into()), lat, lon, today)
            .is_err());

        let mut many = BTreeMap::new();
        for day in 10..=16 {
            many.insert(format!("2026-07-{day}"), 3);
        }
        let capped = finish_fire_danger(many, today).unwrap();
        assert_eq!(capped.days.len(), 5);
        assert_eq!(capped.days.last().unwrap().date, "2026-07-14");
        let mut past = BTreeMap::new();
        past.insert("2026-07-09".to_string(), 3);
        assert!(finish_fire_danger(past, today).is_none());
    }

    #[test]
    fn parses_epa_uv_string_and_numeric_values() {
        let string = r#"[{"CITY":"Topeka","STATE":"KS","UV_INDEX":"1","UV_ALERT":"0","DATE":"Jan/02/2027"}]"#;
        let report = parse_epa_uv(string).unwrap().expect("report");
        assert_eq!(report.station, "Topeka, KS");
        assert_eq!(report.forecast_day, "2027-01-02");
        assert_eq!(report.last_update, "2027-01-02");
        assert_eq!(report.today, 1);
        assert_eq!(report.tomorrow, None);
        assert_eq!(report.dayafter, None);

        let numeric = r#"[{"CITY":"New York","STATE":"NY","UV_INDEX":7,"DATE":"Jul/04/2027"}]"#;
        let report = parse_epa_uv(numeric).unwrap().expect("report");
        assert_eq!(report.station, "New York, NY");
        assert_eq!(report.today, 7);
        assert_eq!(parse_epa_uv("[]").unwrap(), None);

        let city_only = r#"[{"CITY":"Topeka","UV_INDEX":"1","DATE":"Jan/02/2027"}]"#;
        assert_eq!(parse_epa_uv(city_only).unwrap().unwrap().station, "Topeka");
        let state_only = r#"[{"STATE":"KS","UV_INDEX":"1","DATE":"Jan/02/2027"}]"#;
        assert_eq!(parse_epa_uv(state_only).unwrap().unwrap().station, "KS");
        assert!(parse_epa_uv(r#"[{"UV_INDEX":"1","DATE":"Jan/02/2027"}]"#).is_err());
        assert!(parse_epa_uv(r#"[{"CITY":"Topeka","STATE":"KS","UV_INDEX":"x","DATE":"Jan/02/2027"}]"#).is_err());
        assert!(parse_epa_uv(r#"[{"CITY":"Topeka","STATE":"KS","UV_INDEX":"1","DATE":"01/02/2027"}]"#).is_err());
        assert!(parse_epa_uv("not json").is_err());
    }

    #[test]
    fn epa_uv_paths_encode_city_and_state_segments() {
        assert_eq!(encode_path_segment("New York"), "New%20York");
        assert_eq!(encode_path_segment("St. Louis"), "St.%20Louis");
        assert_eq!(encode_path_segment("Coeur d'Alene"), "Coeur%20d%27Alene");
        assert_eq!(encode_path_segment("A-Z_0.9~"), "A-Z_0.9~");
        assert_eq!(encode_path_segment("../x"), "..%2Fx");
        assert!(epa_uv_missing_status("request failed: http status: 500"));
        assert!(epa_uv_missing_status("request failed: http status: 404"));
        assert!(!epa_uv_missing_status("request failed: http status: 503"));
        assert!(!epa_uv_missing_status("request failed: timed out"));
    }

    #[test]
    fn nws_supports_official_uv_in_the_us() {
        assert!(crate::provider::supports_official_uv(39.0473, -95.6752));
    }
}


#[cfg(test)]
mod station_marker_tests {
    use super::*;

    #[test]
    fn parses_station_collection_features() {
        let v: serde_json::Value = serde_json::from_str(r#"{
            "features": [{
                "geometry": {"type": "Point", "coordinates": [-97.09, 39.74]},
                "properties": {
                    "stationIdentifier": "KTOP",
                    "name": "Topeka",
                    "elevation": {"unitCode": "wmoUnit:m", "value": 267.0}
                }
            }]
        }"#).unwrap();
        let mut out = Vec::new();
        parse_nws_stations(&v, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].id, "nws:KTOP");
        assert_eq!(out[0].name, "Topeka");
        assert_eq!(out[0].lat, 39.74);
        assert_eq!(out[0].lon, -97.09);
        assert_eq!(out[0].elevation_m, Some(267.0));
    }
}