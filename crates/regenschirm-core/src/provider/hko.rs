//! Hong Kong Observatory (HKO) open data (`data.weather.gov.hk/weatherAPI`).
//!
//! Supplies the current weather report (`rhrread`), a 9-day daily forecast
//! (`fnd`, hourly chart via Open-Meteo), local weather forecast text (`flw`),
//! official UV index (from `rhrread`) and territory-wide warnings
//! (`warningInfo`, list only, no polygons).
//!
//! shortcut: history delegates to the Open-Meteo ERA5 archive; HKO station
//! archives are separate daily files. upgrade if a compact archive appears.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, HistoryHandler, ReportHandler, StationMarkersHandler, WeatherHandler};
use crate::api::{
    Alert, AlertSource, AlertsResponse, ApiResult, CurrentResponse, CurrentWeather, DailyForecast,
    WeatherResponse, WeatherSource, get_json_url_limited,
};
use crate::report::{DwdReport, ReportForecast};
use crate::uv::OfficialUvReport;
use chrono::{NaiveDate, Utc};
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration as StdDuration;

const API: &str = "https://data.weather.gov.hk/weatherAPI/opendata/weather.php";
const BODY_LIMIT: u64 = 2 * 1024 * 1024;
/// `rhrread` feeds both current weather and official UV; share a 5-minute cache.
const RHRREAD_TTL: StdDuration = StdDuration::from_secs(300);

/// Representative coordinates for HKO's 18 rainfall districts.
const DISTRICTS: &[(&str, f64, f64)] = &[
    ("Central & Western District", 22.286, 114.150),
    ("Eastern District", 22.284, 114.225),
    ("Kwai Tsing", 22.356, 114.130),
    ("Islands District", 22.260, 113.950),
    ("North District", 22.500, 114.130),
    ("Sai Kung", 22.380, 114.270),
    ("Sha Tin", 22.390, 114.195),
    ("Southern District", 22.250, 114.160),
    ("Tai Po", 22.450, 114.170),
    ("Tsuen Wan", 22.370, 114.110),
    ("Tuen Mun", 22.400, 113.970),
    ("Wan Chai", 22.279, 114.175),
    ("Yuen Long", 22.445, 114.035),
    ("Yau Tsim Mong", 22.310, 114.170),
    ("Sham Shui Po", 22.330, 114.160),
    ("Kowloon City", 22.328, 114.190),
    ("Wong Tai Sin", 22.345, 114.195),
    ("Kwun Tong", 22.315, 114.225),
];

fn district_coords(name: &str) -> Option<(f64, f64)> {
    DISTRICTS
        .iter()
        .find(|(n, _, _)| *n == name)
        .map(|(_, lat, lon)| (*lat, *lon))
}

/// Automatic weather station/town coordinates (OpenStreetMap, ODbL).
const STATIONS: &[(&str, f64, f64)] = &[
    ("Hong Kong Observatory", 22.3020, 114.1740),
    ("King's Park", 22.3119, 114.1731),
    ("Wong Chuk Hang", 22.2478, 114.1694),
    ("Ta Kwu Ling", 22.5286, 114.1567),
    ("Lau Fau Shan", 22.4686, 113.9836),
    ("Tai Po", 22.4460, 114.1830),
    ("Sha Tin", 22.4025, 114.2100),
    ("Tuen Mun", 22.4090, 113.9640),
    ("Tseung Kwan O", 22.3147, 114.2550),
    ("Sai Kung", 22.3756, 114.2744),
    ("Cheung Chau", 22.2011, 114.0272),
    ("Chek Lap Kok", 22.3089, 113.9183),
    ("Tsing Yi", 22.3444, 114.1100),
    ("Shek Kong", 22.4361, 114.0847),
    ("Tsuen Wan Ho Koon", 22.3828, 114.1086),
    ("Tsuen Wan Shing Mun Valley", 22.3744, 114.1403),
    ("Hong Kong Park", 22.2783, 114.1622),
    ("Shau Kei Wan", 22.2817, 114.2292),
    ("Kowloon City", 22.3300, 114.1850),
    ("Happy Valley", 22.2706, 114.1828),
    ("Wong Tai Sin", 22.3400, 114.1930),
    ("Stanley", 22.2142, 114.2150),
    ("Kwun Tong", 22.3175, 114.2240),
    ("Sham Shui Po", 22.3303, 114.1622),
    ("Kai Tak Runway Park", 22.3047, 114.2147),
    ("Yuen Long Park", 22.4428, 114.0236),
    ("Tai Mei Tuk", 22.4742, 114.2372),
];

fn station_coords(name: &str) -> Option<(f64, f64)> {
    STATIONS
        .iter()
        .find(|(n, _, _)| *n == name)
        .map(|(_, lat, lon)| (*lat, *lon))
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadingSet {
    #[serde(default)]
    data: Vec<Reading>,
}

#[derive(Default, Deserialize)]
struct Reading {
    #[serde(default)]
    place: String,
    #[serde(default)]
    value: Option<Value>,
}

#[derive(Default, Deserialize)]
struct RainfallDistrict {
    #[serde(default)]
    place: String,
    #[serde(default)]
    max: Option<f64>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RainfallSet {
    #[serde(default)]
    data: Vec<RainfallDistrict>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RhrRead {
    #[serde(default)]
    update_time: String,
    #[serde(default)]
    icon_update_time: String,
    #[serde(default)]
    icon: Vec<i64>,
    #[serde(default)]
    uvindex: Option<Value>,
    #[serde(default)]
    temperature: ReadingSet,
    #[serde(default)]
    humidity: ReadingSet,
    #[serde(default)]
    rainfall: RainfallSet,
}

fn value_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|x| x.is_finite())
}

fn reading_value(reading: &Reading) -> Option<f64> {
    reading.value.as_ref().and_then(value_f64)
}

/// `uvindex` comes as a number, numeric string, `{value: ...}` or a
/// `{data: [{place, value}, ...]}` station list; for the list, use the max.
fn parse_uv_value(v: Option<&Value>) -> Option<u8> {
    let value = match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let s = s.trim();
            if s.is_empty() {
                None
            } else {
                s.parse::<f64>().ok()
            }
        }
        Value::Object(map) => {
            if let Some(items) = map.get("data").and_then(|d| d.as_array()) {
                items
                    .iter()
                    .filter_map(|item| item.get("value").and_then(value_f64))
                    .fold(None, |acc: Option<f64>, v| Some(acc.map_or(v, |a| a.max(v))))
            } else {
                map.get("value").and_then(value_f64)
            }
        }
        _ => None,
    };
    value.map(|x| x.round().clamp(0.0, 255.0) as u8)
}

/// Map HKO weather icon codes to conditions. Codes 90..=93 are generic
/// "weather picture" icons (cool/hot/etc.) without precipitation meaning;
/// `daily_condition` resolves those from the forecast text instead.
fn icon_condition(code: i64, is_day: bool) -> (&'static str, &'static str) {
    let clear = if is_day { "clear-day" } else { "clear-night" };
    let partly = if is_day { "partly-cloudy-day" } else { "partly-cloudy-night" };
    match code {
        50 => ("dry", clear),
        51 | 52 => ("dry", partly),
        53 | 54 => ("rain", "rain"),
        60 | 61 => ("dry", "cloudy"),
        62..=64 => ("rain", "rain"),
        65 => ("thunderstorm", "thunderstorm"),
        70..=77 => ("dry", "clear-night"),
        80 => ("dry", partly),
        81 | 82 => ("dry", partly),
        83..=85 => ("fog", "fog"),
        90..=93 => ("dry", partly),
        _ => ("dry", "cloudy"),
    }
}

fn daily_condition(icon: i64, text: &str) -> (&'static str, &'static str) {
    let t = text.to_ascii_lowercase();
    if (90..=93).contains(&icon) {
        if t.contains("thunder") {
            return ("thunderstorm", "thunderstorm");
        }
        if t.contains("rain") || t.contains("shower") {
            return ("rain", "rain");
        }
        if t.contains("sunny") || t.contains("fine") {
            return ("dry", "clear-day");
        }
        if t.contains("cloudy") || t.contains("overcast") {
            return ("dry", "cloudy");
        }
        return ("dry", "partly-cloudy-day");
    }
    icon_condition(icon, true)
}

/// One endpoint serves every HKO product via `dataType`; content is always
/// fetched in English.
fn api_params(data_type: &str) -> Vec<(&'static str, String)> {
    vec![("dataType", data_type.to_string()), ("lang", "en".to_string())]
}

fn fetch_rhrread() -> ApiResult<RhrRead> {
    let bytes = crate::provider::cached_get_bytes(
        API, &api_params("rhrread"), BODY_LIMIT, RHRREAD_TTL,
    )?;
    serde_json::from_slice(&bytes).map_err(|e| format!("parse failed: {e}"))
}

/// District rainfall maximum (mm) of the nearest district; a district under
/// maintenance reports `max: null` and is skipped rather than shown as 0.
fn nearest_rainfall(readings: &[RainfallDistrict], lat: f64, lon: f64) -> Option<f64> {
    readings
        .iter()
        .filter_map(|d| {
            let (d_lat, d_lon) = district_coords(&d.place)?;
            let max = d.max.filter(|v| v.is_finite())?;
            let distance = crate::pollen::distance_km(lat, lon, d_lat, d_lon);
            Some((distance, max))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, value)| value)
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let raw = fetch_rhrread()?;
    let timestamp = if raw.update_time.trim().is_empty() {
        raw.icon_update_time.clone()
    } else {
        raw.update_time.clone()
    };
    let is_day = crate::provider::is_solar_day_ts(&timestamp, lon);
    let icon_code = raw.icon.first().copied().unwrap_or(60);
    let (condition, icon) = icon_condition(icon_code, is_day);
    let mut best: Option<(f64, &Reading, Option<(f64, f64)>)> = None;
    for reading in &raw.temperature.data {
        if reading_value(reading).is_none() {
            continue;
        }
        if let Some((s_lat, s_lon)) = station_coords(&reading.place) {
            let dist = crate::pollen::distance_km(lat, lon, s_lat, s_lon);
            if best.as_ref().is_none_or(|(d, _, _)| dist < *d) {
                best = Some((dist, reading, Some((s_lat, s_lon))));
            }
        }
    }
    let fallback = raw.temperature.data.iter().find(|r| reading_value(r).is_some());
    let (station_reading, station_name, distance) = match (best, fallback) {
        (Some((dist, reading, _)), _) => (reading, reading.place.clone(), Some(dist * 1000.0)),
        (None, Some(reading)) => (reading, reading.place.clone(), None),
        _ => return Err("HKO current report had no temperature".to_string()),
    };
    let temperature = reading_value(station_reading);
    // Humidity is territory-wide in practice; take the first station that
    // reports it rather than trying to pair it with the temperature station.
    let humidity = raw.humidity.data.iter().find_map(reading_value);
    let precip = nearest_rainfall(&raw.rainfall.data, lat, lon);
    Ok(CurrentResponse {
        weather: CurrentWeather {
            timestamp,
            source_id: Some(1),
            icon: Some(icon.to_string()),
            condition: Some(condition.to_string()),
            temperature,
            dew_point: super::dew_point_c(temperature, humidity),
            relative_humidity: humidity,
            pressure_msl: None,
            visibility: None,
            cloud_cover: None,
            precipitation_60: precip,
            sunshine_60: None,
            solar_60: None,
            wind_speed_10: None,
            wind_direction_10: None,
            wind_gust_speed_10: None,
        },
        sources: vec![WeatherSource {
            id: 1,
            station_name: Some(station_name),
            height: None,
            distance,
        }],
        fallback: false,
    })
}

// ---- 9-day forecast ----

#[derive(Default, Deserialize)]
struct TempValue {
    #[serde(default)]
    value: Option<f64>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FndDay {
    #[serde(default)]
    forecast_date: String,
    #[serde(default)]
    forecast_weather: String,
    #[serde(default)]
    forecast_maxtemp: Option<TempValue>,
    #[serde(default)]
    forecast_mintemp: Option<TempValue>,
    #[serde(rename = "ForecastIcon", default)]
    forecast_icon: i64,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FndResponse {
    #[serde(default)]
    weather_forecast: Vec<FndDay>,
}

fn parse_fnd_daily(resp: FndResponse) -> Vec<DailyForecast> {
    let mut days = Vec::new();
    for item in resp.weather_forecast {
        if item.forecast_date.len() != 8 {
            continue;
        }
        let Ok(date) = NaiveDate::parse_from_str(&item.forecast_date, "%Y%m%d") else {
            continue;
        };
        let (condition, icon) = daily_condition(item.forecast_icon, &item.forecast_weather);
        days.push(DailyForecast {
            date: date.to_string(),
            tmin: item.forecast_mintemp.and_then(|t| t.value),
            tmax: item.forecast_maxtemp.and_then(|t| t.value),
            precipitation: None,
            precipitation_q10: None,
            precipitation_q90: None,
            sunshine_min: None,
            icon: Some(icon.to_string()),
            condition: Some(condition.to_string()),
        });
    }
    days
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let fnd: FndResponse = get_json_url_limited(API, &api_params("fnd"), BODY_LIMIT)?;
    let daily = parse_fnd_daily(fnd);
    if daily.is_empty() {
        return Err("HKO 9-day forecast had no data".to_string());
    }
    // A failed Open-Meteo hourly call must not throw away the national 9-day list.
    let mut resp = crate::provider::open_meteo::weather(lat, lon).unwrap_or(WeatherResponse {
        weather: Vec::new(),
        fallback: false,
        days4_10_open_meteo: false,
        daily: Vec::new(),
        hourly_open_meteo: false,
        confidence: Vec::new(),
        confidence_open_meteo: false,
    });
    resp.hourly_open_meteo = !resp.weather.is_empty();
    resp.daily = super::ensure_today_daily(daily, &resp.weather, lat, lon, Utc::now());
    Ok(resp)
}

pub fn history_day(lat: f64, lon: f64, date: &str) -> ApiResult<Option<WeatherResponse>> {
    crate::provider::open_meteo::history_day(lat, lon, date)
}

// ---- local weather forecast text ----

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FlwResponse {
    #[serde(default)]
    general_situation: String,
    #[serde(default)]
    tc_info: String,
    #[serde(default)]
    fire_danger_warning: String,
    #[serde(default)]
    forecast_period: String,
    #[serde(default)]
    forecast_desc: String,
    #[serde(default)]
    outlook: String,
    #[serde(default)]
    update_time: String,
}

fn parse_flw(flw: FlwResponse) -> Option<DwdReport> {
    let mut synoptic_parts = Vec::new();
    if !flw.general_situation.trim().is_empty() {
        synoptic_parts.push(flw.general_situation.trim().to_string());
    }
    if !flw.tc_info.trim().is_empty() {
        synoptic_parts.push(flw.tc_info.trim().to_string());
    }
    let mut forecasts = Vec::new();
    if !flw.forecast_desc.trim().is_empty() {
        let title = if flw.forecast_period.trim().is_empty() {
            "Forecast".to_string()
        } else {
            flw.forecast_period.trim().to_string()
        };
        forecasts.push(ReportForecast {
            title,
            text: flw.forecast_desc.trim().to_string(),
        });
    }
    if !flw.outlook.trim().is_empty() {
        forecasts.push(ReportForecast {
            title: "Outlook".to_string(),
            text: flw.outlook.trim().to_string(),
        });
    }
    if synoptic_parts.is_empty() && forecasts.is_empty() {
        return None;
    }
    // `update_time` is already RFC3339 with +08:00; use it as issued time.
    let headline = {
        let period = flw.forecast_period.trim();
        if !period.is_empty() {
            period.to_string()
        } else {
            let first = flw
                .general_situation
                .trim()
                .split('.')
                .next()
                .unwrap_or("")
                .trim();
            if first.is_empty() {
                "Local weather forecast".to_string()
            } else {
                first.to_string()
            }
        }
    };
    Some(DwdReport {
        region: "HK".to_string(),
        area_name: "Hong Kong".to_string(),
        office: "Hong Kong Observatory".to_string(),
        issued: flw.update_time,
        headline,
        synoptic: synoptic_parts.join("\n\n"),
        warn_short: flw.fire_danger_warning,
        warn_medium: String::new(),
        forecasts,
    })
}

pub fn report(_lat: f64, _lon: f64) -> ApiResult<Option<DwdReport>> {
    let flw: FlwResponse = get_json_url_limited(API, &api_params("flw"), BODY_LIMIT)?;
    Ok(parse_flw(flw))
}

// ---- official UV ----

pub fn official_uv(lat: f64, lon: f64) -> ApiResult<Option<OfficialUvReport>> {
    let raw = fetch_rhrread()?;
    let Some(today) = parse_uv_value(raw.uvindex.as_ref()) else {
        return Ok(None);
    };
    // Report date follows the observation's +08 timestamp, not the device TZ.
    let forecast_day = crate::api::parse_ts(&raw.update_time)
        .map(|ts| ts.date_naive().to_string())
        .unwrap_or_else(|| crate::provider::local_date(lat, lon, Utc::now()).to_string());
    Ok(Some(OfficialUvReport {
        last_update: raw.update_time,
        forecast_day,
        station: "Hong Kong Observatory".to_string(),
        today,
        tomorrow: None,
        dayafter: None,
    }))
}

// ---- warnings ----

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WarningDetail {
    #[serde(default)]
    contents: Vec<String>,
    #[serde(default)]
    warning_statement_code: String,
    #[serde(default)]
    subtype: Option<String>,
    #[serde(default)]
    update_time: String,
}

#[derive(Default, Deserialize)]
struct WarningInfo {
    #[serde(default)]
    details: Vec<WarningDetail>,
}

/// HKO warning statement codes and subtype variants -> human-readable names.
fn warning_name(code: &str, subtype: Option<&str>) -> String {
    match code {
        "WFIRE" => match subtype {
            Some("WFIRER") => "Red Fire Danger Warning".to_string(),
            Some("WFIREY") => "Yellow Fire Danger Warning".to_string(),
            _ => "Fire Danger Warning".to_string(),
        },
        "WFROST" => "Frost Warning".to_string(),
        "WHOT" => "Very Hot Weather Warning".to_string(),
        "WCOLD" => "Cold Weather Warning".to_string(),
        "WMSGNL" => "Strong Monsoon Signal".to_string(),
        "WRAIN" => match subtype {
            Some("WRAINA") => "Amber Rainstorm Warning Signal".to_string(),
            Some("WRAINR") => "Red Rainstorm Warning Signal".to_string(),
            Some("WRAINB") => "Black Rainstorm Warning Signal".to_string(),
            _ => "Rainstorm Warning Signal".to_string(),
        },
        "WFNTSA" => "Special Announcement on Flooding in the Northern New Territories".to_string(),
        "WL" => "Landslip Warning".to_string(),
        "WTCSGNL" => match subtype {
            Some("TC1") => "Standby Signal No. 1".to_string(),
            Some("TC3") => "Strong Wind Signal No. 3".to_string(),
            Some("TC8NE") => "No. 8 Northeast Gale or Storm Signal".to_string(),
            Some("TC8SE") => "No. 8 Southeast Gale or Storm Signal".to_string(),
            Some("TC8NW") => "No. 8 Northwest Gale or Storm Signal".to_string(),
            Some("TC8SW") => "No. 8 Southwest Gale or Storm Signal".to_string(),
            Some("TC9") => "Increasing Gale or Storm Signal No. 9".to_string(),
            Some("TC10") => "Hurricane Signal No. 10".to_string(),
            Some("CANCEL") => "Tropical Cyclone Signal Cancelled".to_string(),
            _ => "Tropical Cyclone Warning Signal".to_string(),
        },
        "WTMW" => "Tsunami Warning".to_string(),
        "WTS" => "Thunderstorm Warning".to_string(),
        other => other.to_string(),
    }
}

/// Local severity mapping for HKO signals: black rain, TC 9-10 and tsunami
/// are extreme; red rain, TC 8/3, WTS/WMSGNL/WFNTSA/WL are severe; other
/// rain/TC signals, red fire danger, hot and cold warnings are moderate;
/// cancels and unknown signals are minor.
fn warning_severity(code: &str, subtype: Option<&str>) -> &'static str {
    match (code, subtype.unwrap_or("")) {
        ("WTCSGNL", "CANCEL") => "minor",
        ("WRAIN", "WRAINB") | ("WTCSGNL", "TC10") | ("WTCSGNL", "TC9") | ("WTMW", _) => "extreme",
        ("WRAIN", "WRAINR")
        | ("WTCSGNL", "TC8NE")
        | ("WTCSGNL", "TC8SE")
        | ("WTCSGNL", "TC8NW")
        | ("WTCSGNL", "TC8SW")
        | ("WTCSGNL", "TC3")
        | ("WTS", _)
        | ("WMSGNL", _)
        | ("WFNTSA", _)
        | ("WL", _) => "severe",
        ("WRAIN", _) | ("WTCSGNL", _) | ("WFIRE", "WFIRER") | ("WHOT", _) | ("WCOLD", _) => "moderate",
        _ => "minor",
    }
}

/// Active warnings are a flat territory-wide list (no polygons): the stable
/// id is `hko-{code}` or `hko-{code}-{subtype}`. Including the subtype means
/// a level change (e.g. TC3 -> TC8NE) creates a new notification key.
fn parse_warnings(info: WarningInfo) -> Vec<Alert> {
    let mut alerts = Vec::new();
    for detail in info.details {
        let code = detail.warning_statement_code.trim();
        if code.is_empty() {
            continue;
        }
        let subtype = detail.subtype.as_deref().map(str::trim).filter(|s| !s.is_empty());
        // HKO signals have no expiry; a CANCEL subtype marks cancellation.
        let is_cancel = subtype.is_some_and(|s| s.eq_ignore_ascii_case("CANCEL"));
        let name = warning_name(code, subtype);
        let body = detail
            .contents
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let external_id = match subtype {
            Some(sub) => format!("hko-{code}-{sub}"),
            None => format!("hko-{code}"),
        };
        alerts.push(Alert {
            id: crate::provider::fnv1a_id(&external_id),
            severity: Some(warning_severity(code, subtype).to_string()),
            onset: detail.update_time.clone(),
            expires: None,
            event_de: None,
            event_en: Some(name.clone()),
            headline_de: None,
            headline_en: Some(name),
            description_de: None,
            description_en: (!body.is_empty()).then_some(body),
            instruction_de: None,
            instruction_en: None,
            source: AlertSource::Dwd,
            is_civil: Some(false),
            alert_source_label: Some("HKO".to_string()),
            external_id: Some(external_id),
            area_desc: Some("Hong Kong".to_string()),
            sender_name: Some("Hong Kong Observatory".to_string()),
            url: None,
            is_cancel,
            scope: crate::api::WarningScope::Commune,
        });
    }
    alerts
}

/// Warnings apply to all of Hong Kong; coordinates are ignored.
pub fn alerts(_lat: f64, _lon: f64) -> ApiResult<AlertsResponse> {
    let info: WarningInfo = get_json_url_limited(API, &api_params("warningInfo"), BODY_LIMIT)?;
    Ok(AlertsResponse {
        alerts: parse_warnings(info),
        location: None,
        civil_failed: false,
        civil_fetched_at: None,
    })
}

/// HKO automatic weather stations as map markers.
pub fn station_markers_in_bbox(_north: f64, _south: f64, _west: f64, _east: f64) -> ApiResult<Vec<crate::stations::StationMarker>> {
    Ok(STATIONS
        .iter()
        .map(|&(name, lat, lon)| crate::stations::StationMarker {
            id: format!("hko:{name}"),
            name: name.to_string(),
            lat,
            lon,
            elevation_m: None,
        })
        .collect())
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["HK"],
    tz: TzRule::Fixed(480),
    base_credits: &[(
        "Hong Kong Observatory (DATA.GOV.HK)",
        "https://data.gov.hk",
    )],
    forecast_days: 9,
    current: CurrentHandler::Native(super::hko::current_weather),
    weather: WeatherHandler::Native(super::hko::weather),
    history: HistoryHandler::OpenMeteoByDesign(super::hko::history_day),
    alerts: AlertsHandler::Native(super::hko::alerts),
    official_uv: Some(super::hko::official_uv),
    report: ReportHandler::Simple(super::hko::report),
    station_markers: StationMarkersHandler::Bbox(super::hko::station_markers_in_bbox),
    ..ProviderSpec::new(
        super::ProviderId::Hko,
        "hko",
        "Hong Kong Observatory",
    )
};

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_read() -> RhrRead {
        serde_json::from_str(include_str!("../../../../tests/fixtures/hko_rhrread.json")).unwrap()
    }

    #[test]
    fn current_report_picks_nearest_station_and_maps_icon() {
        let raw = fixture_read();
        let timestamp = raw.update_time.clone();
        assert!(timestamp.ends_with("+08:00"));
        let sha_tin = raw
            .temperature
            .data
            .iter()
            .find(|r| r.place == "Sha Tin")
            .unwrap();
        assert_eq!(reading_value(sha_tin), Some(20.0));
        assert_eq!(icon_condition(62, false), ("rain", "rain"));
        assert_eq!(icon_condition(50, true), ("dry", "clear-day"));
        assert_eq!(icon_condition(60, true), ("dry", "cloudy"));
        assert_eq!(icon_condition(83, true), ("fog", "fog"));
        assert_eq!(raw.rainfall.data.len(), 18);
        let humidity = raw.humidity.data.iter().find_map(reading_value);
        assert_eq!(humidity, Some(91.0));
        assert_eq!(station_coords("Sha Tin"), Some((22.4025, 114.21)));
        // Only Tsuen Wan reports 1 mm; Central must stay at its own 0 mm.
        assert_eq!(nearest_rainfall(&raw.rainfall.data, 22.282, 114.158), Some(0.0));
        assert_eq!(nearest_rainfall(&raw.rainfall.data, 22.371, 114.114), Some(1.0));
        // A district in maintenance (max: null) is skipped, not shown as 0 mm.
        let maintenance = vec![
            RainfallDistrict { place: "Central & Western District".into(), max: None },
            RainfallDistrict { place: "Wan Chai".into(), max: Some(2.5) },
        ];
        assert_eq!(nearest_rainfall(&maintenance, 22.282, 114.158), Some(2.5));
        let all_down = vec![RainfallDistrict { place: "Central & Western District".into(), max: None }];
        assert_eq!(nearest_rainfall(&all_down, 22.282, 114.158), None);
    }

    #[test]
    fn nine_day_forecast_maps_dates_temperatures_and_codes() {
        let fnd: FndResponse =
            serde_json::from_str(include_str!("../../../../tests/fixtures/hko_fnd.json")).unwrap();
        assert_eq!(fnd.weather_forecast.len(), 9);
        let days = parse_fnd_daily(fnd);
        assert_eq!(days.len(), 9);
        assert_eq!(days[0].date, "2026-12-18");
        assert_eq!(days[0].tmin, Some(19.0));
        assert_eq!(days[0].tmax, Some(22.0));
        assert_eq!(days[0].icon.as_deref(), Some("rain"));
        // ForecastIcon 92 ("Cool") on a "Cloudy with a few rain patches" day
        // must still show rain, not a temperature icon.
        assert_eq!(days[1].icon.as_deref(), Some("rain"));
        assert_eq!(days[1].tmin, Some(13.0));
        assert_eq!(days[0].precipitation, None);
    }

    #[test]
    fn local_forecast_maps_to_report() {
        let flw: FlwResponse =
            serde_json::from_str(include_str!("../../../../tests/fixtures/hko_flw.json")).unwrap();
        let report = parse_flw(flw).expect("report");
        assert_eq!(report.office, "Hong Kong Observatory");
        assert!(!report.headline.is_empty());
        assert!(report.synoptic.contains("northeast monsoon"));
        assert_eq!(report.forecasts.len(), 2);
        assert_eq!(report.forecasts[1].title, "Outlook");
        assert!(report.issued.ends_with("+08:00"));
    }

    #[test]
    fn warning_info_empty_and_active() {
        let empty: WarningInfo =
            serde_json::from_str(include_str!("../../../../tests/fixtures/hko_warning_info.json")).unwrap();
        assert!(parse_warnings(empty).is_empty());
        let active: WarningInfo = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/hko_warning_info_active.json"
        ))
        .unwrap();
        let alerts = parse_warnings(active);
        assert_eq!(alerts.len(), 3);
        let thunder = alerts.iter().find(|a| a.event_en.as_deref() == Some("Thunderstorm Warning")).unwrap();
        assert_eq!(thunder.severity.as_deref(), Some("severe"));
        assert_eq!(thunder.alert_source_label.as_deref(), Some("HKO"));
        assert!(thunder.description_en.as_deref().unwrap().contains("Thunderstorms"));
        let tc = alerts.iter().find(|a| a.event_en.as_deref() == Some("Strong Wind Signal No. 3")).unwrap();
        assert_eq!(tc.severity.as_deref(), Some("severe"));
        let rain = alerts.iter().find(|a| a.event_en.as_deref() == Some("Red Rainstorm Warning Signal")).unwrap();
        assert_eq!(rain.severity.as_deref(), Some("severe"));
        assert_eq!(warning_severity("WRAIN", Some("WRAINB")), "extreme");
        assert_eq!(warning_severity("WFIRE", Some("WFIREY")), "minor");
    }

    #[test]
    fn cyclone_cancel_is_marked_as_cancelled() {
        let info: WarningInfo = serde_json::from_str(
            r#"{"details":[{"contents":["All tropical cyclone signals cancelled."],"subtype":"CANCEL","warningStatementCode":"WTCSGNL","updateTime":"2026-12-17T20:00:00+08:00"}]}"#,
        )
        .unwrap();
        let alerts = parse_warnings(info);
        assert_eq!(alerts.len(), 1);
        assert!(alerts[0].is_cancel);
        assert_eq!(alerts[0].severity.as_deref(), Some("minor"));
        assert_eq!(
            alerts[0].event_en.as_deref(),
            Some("Tropical Cyclone Signal Cancelled")
        );
    }

    #[test]
    #[ignore = "network: live HKO endpoints"]
    fn live_forecast_current_report_uv_and_warnings() {
        let weather = weather(22.302, 114.174).expect("live forecast");
        assert!(weather.daily.len() >= 9);
        let today = crate::provider::local_date(22.302, 114.174, Utc::now()).to_string();
        assert!(weather.daily.iter().any(|d| d.date == today), "today missing: {:?}", weather.daily);
        assert!(weather.hourly_open_meteo);
        let current = current_weather(22.302, 114.174).expect("live current");
        assert!(current.weather.temperature.is_some());
        assert!(report(22.302, 114.174).expect("live report").is_some());
        let _ = official_uv(22.302, 114.174).expect("live uv");
        let alerts = alerts(22.302, 114.174).expect("live warnings");
        assert!(alerts.alerts.iter().all(|a| a.alert_source_label.as_deref() == Some("HKO")));
        let history = history_day(22.302, 114.174, "2026-12-16").expect("live history");
        assert!(history.is_some_and(|w| !w.weather.is_empty()));
    }

    #[test]
    fn uv_parser_accepts_strings_objects_and_empty() {
        assert_eq!(parse_uv_value(Some(&Value::String("".into()))), None);
        assert_eq!(parse_uv_value(Some(&Value::String("5".into()))), Some(5));
        let obj: Value = serde_json::from_str(
            r#"{"data":[{"place":"HK","value":3,"desc":"high"},{"place":"KP","value":"7"}]}"#,
        )
        .unwrap();
        assert_eq!(parse_uv_value(Some(&obj)), Some(7));
    }

    #[test]
    fn weather_keeps_today_when_hko_fnd_starts_tomorrow() {
        let fnd: FndResponse =
            serde_json::from_str(include_str!("../../../../tests/fixtures/hko_fnd.json")).unwrap();
        // Afternoon issuance drops 2026-12-18 from fnd (starts on the 19th).
        let daily: Vec<DailyForecast> = parse_fnd_daily(fnd)
            .into_iter()
            .filter(|d| d.date != "2026-12-18")
            .collect();
        let now = crate::api::parse_ts("2026-12-17T20:00:00Z").unwrap().with_timezone(&Utc);
        let record = crate::api::WeatherRecord {
            timestamp: "2026-12-18T10:00:00+08:00".into(),
            temperature: Some(21.0),
            precipitation: None,
            precipitation_probability: None,
            relative_humidity: None,
            condition: Some("dry".into()),
            icon: Some("partly-cloudy-day".into()),
            solar: None,
            sunshine: None,
            wind_speed: None,
            wind_direction: None,
            wind_gust_speed: None,
        };
        let with_today =
            crate::provider::ensure_today_daily(daily, &[record], 22.302, 114.174, now);
        assert_eq!(with_today.len(), 9);
        assert_eq!(with_today[0].date, "2026-12-18");
        assert_eq!(with_today[0].tmin, Some(21.0));
        assert_eq!(with_today[0].tmax, Some(21.0));
        assert_eq!(with_today[0].condition.as_deref(), Some("dry"));
    }
}