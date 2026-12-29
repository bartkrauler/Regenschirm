//! MeteoLux (Luxembourg, ANA) open API client.
//!
//! Supplies Meteolux app forecasts (hourly + daily, with ranges/arrays for
//! uncertain values), Findel airport 1-minute HVD observations (falling back
//! to `forecast.current`), national text forecasts and official UV from the
//! app's ephemeris/daily fields. Warnings combine the shared MeteoAlarm
//! Luxembourg polygons with MeteoLux vigilances without duplicates.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, ReportHandler, StationMarkersHandler, WeatherHandler};
use crate::api::{
    Alert, AlertSource, AlertsResponse, ApiResult, CurrentResponse, CurrentWeather,
    DailyForecast, WeatherRecord, WeatherResponse, WeatherSource, get_json_url_limited,
};
use crate::provider::{ensure_today_daily, finite_f64, ProviderId};
use crate::report::{DwdReport, ReportForecast};
use crate::uv::OfficialUvReport;
use chrono::{DateTime, Duration, FixedOffset, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration as StdDuration;

const WEATHER_URL: &str = "https://metapi.ana.lu/api/v1/metapp/weather";
const HVD_URL: &str = "https://metapi.ana.lu/api/v1/hvd/observations";
const REPORT_URL: &str = "https://metapi.ana.lu/api/v1/metweb/text/forecast";
const BODY_LIMIT: u64 = 4 * 1024 * 1024;
/// Forecast/UV/vigilance responses change slowly; share one 10-minute cache.
const WEATHER_TTL: StdDuration = StdDuration::from_secs(600);
/// HVD has only the Findel airport station; source distance is relative to it.
const FINDEL_LAT: f64 = 49.63258;
const FINDEL_LON: f64 = 6.23301;

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WeatherRaw {
    #[serde(default)]
    city: CityRaw,
    #[serde(default)]
    forecast: ForecastRaw,
    #[serde(default)]
    vigilances: Vec<Vigilance>,
    #[serde(default)]
    ephemeris: EphemerisRaw,
}

#[derive(Default, Deserialize)]
struct CityRaw {
    #[serde(default)]
    name: String,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ForecastRaw {
    #[serde(default)]
    current: Option<Period>,
    #[serde(default)]
    hourly: Vec<Period>,
    #[serde(default)]
    daily: Vec<Period>,
}

#[derive(Default, Deserialize)]
struct Icon {
    #[serde(default)]
    id: i64,
    #[serde(default)]
    name: String,
}

#[derive(Default, Deserialize)]
struct Wind {
    #[serde(default)]
    direction: String,
    #[serde(default)]
    speed: String,
    #[serde(default)]
    gusts: Option<String>,
}

#[derive(Default, Deserialize)]
struct Temp {
    #[serde(default)]
    temperature: Option<Value>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Period {
    #[serde(default)]
    date: String,
    #[serde(default)]
    icon: Icon,
    #[serde(default)]
    wind: Wind,
    #[serde(default)]
    rain: Option<Value>,
    #[serde(default)]
    snow: Option<Value>,
    #[serde(default)]
    temperature: Option<Temp>,
    #[serde(default)]
    temperature_min: Option<Temp>,
    #[serde(default)]
    temperature_max: Option<Temp>,
    #[serde(default)]
    sunshine: Option<i64>,
    #[serde(default)]
    uv_index: Option<i64>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EphemerisRaw {
    #[serde(default)]
    date: String,
    #[serde(default)]
    uv_index: Option<i64>,
}

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vigilance {
    #[serde(default)]
    datetime_start: String,
    #[serde(default)]
    datetime_end: String,
    #[serde(default)]
    level: i64,
    #[serde(default)]
    r#type: i64,
    #[serde(default)]
    group: i64,
    #[serde(default)]
    region: String,
    #[serde(default)]
    description: String,
}

fn value_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().replace(',', ".").parse::<f64>().ok(),
        _ => None,
    }
    .filter(|x| x.is_finite())
}

/// Meteolux encodes uncertainty as `"4-8"` strings or arrays; use the
/// midpoint for scalar fields (temperature, wind, precip).
fn range_mid_text(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Some((a, b)) = s.split_once('-') {
        return Some((finite_f64(a)? + finite_f64(b)?) / 2.0);
    }
    finite_f64(s)
}

fn range_mid(v: &Value) -> Option<f64> {
    match v {
        Value::Array(items) => {
            let values: Vec<f64> = items.iter().filter_map(value_f64).collect();
            if values.is_empty() {
                None
            } else {
                Some(values.iter().sum::<f64>() / values.len() as f64)
            }
        }
        other => value_f64(other),
    }
}

fn parse_amount(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64().filter(|x| x.is_finite()),
        Value::String(s) => range_mid_text(s),
        _ => None,
    }
}

/// Rain and snow are separate fields; a missing one counts as 0 when the other
/// is present (otherwise the period total is unknown).
fn precip(period: &Period) -> Option<f64> {
    let rain = period.rain.as_ref().and_then(parse_amount);
    let snow = period.snow.as_ref().and_then(parse_amount);
    match (rain, snow) {
        (None, None) => None,
        _ => Some(rain.unwrap_or(0.0) + snow.unwrap_or(0.0)),
    }
}

fn temp_value(temp: &Temp) -> Option<f64> {
    temp.temperature.as_ref().and_then(range_mid)
}

/// Wind direction arrives either as a compass name or a numeric bearing.
fn direction_deg(text: &str) -> Option<f64> {
    let s = text.trim().to_ascii_uppercase();
    crate::provider::nws::compass_deg_pub(&s)
        .or_else(|| s.parse::<f64>().ok().filter(|x| x.is_finite()))
}

/// Prefer the localized icon name keywords; fall back to Meteolux's numeric
/// pictogram ids when the name is unrecognised.
fn icon_condition(icon: &Icon, is_day: bool) -> (&'static str, &'static str) {
    let n = icon.name.to_ascii_lowercase();
    let clear = if is_day { "clear-day" } else { "clear-night" };
    let partly = if is_day { "partly-cloudy-day" } else { "partly-cloudy-night" };
    if n.contains("thunder") {
        return ("thunderstorm", "thunderstorm");
    }
    if n.contains("hail") {
        return ("hail", "hail");
    }
    if n.contains("sleet") || n.contains("freezing") {
        return ("sleet", "sleet");
    }
    if n.contains("snow") {
        return ("snow", "snow");
    }
    if n.contains("rain") || n.contains("drizzle") || n.contains("shower") {
        return ("rain", "rain");
    }
    if n.contains("fog") || n.contains("mist") {
        return ("fog", "fog");
    }
    if n.contains("partly") || n.contains("sunny intervals") {
        return ("dry", partly);
    }
    if n.contains("cloud") || n.contains("overcast") {
        return ("dry", "cloudy");
    }
    if n.contains("sun") || n.contains("clear") || n.contains("fair") {
        return ("dry", clear);
    }
    match icon.id {
        4 | 5 | 10 => ("dry", "cloudy"),
        9 => ("dry", partly),
        17 | 21..=24 | 30..=36 => ("rain", "rain"),
        _ => ("dry", "cloudy"),
    }
}

/// App datetimes are naive Luxembourg wall-clock times (seconds optional);
/// attach the local offset for that date so timestamps sort correctly.
fn local_stamp(text: &str, lat: f64, lon: f64) -> String {
    let naive = NaiveDateTime::parse_from_str(text.trim(), "%Y-%m-%dT%H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(text.trim(), "%Y-%m-%dT%H:%M"))
        .ok();
    let Some(naive) = naive else { return text.to_string() };
    let offset = crate::provider::local_offset(ProviderId::MeteoLux, lat, lon, naive.and_utc());
    offset
        .from_local_datetime(&naive)
        .single()
        .map(|dt| dt.to_rfc3339())
        .unwrap_or_else(|| text.to_string())
}

/// The app API expects `long` (not `lon`) and 3-decimal coordinates.
fn weather_params(lat: f64, lon: f64) -> Vec<(&'static str, String)> {
    vec![
        ("lat", format!("{lat:.3}")),
        ("long", format!("{lon:.3}")),
        ("langcode", "en".to_string()),
    ]
}

fn fetch_weather(lat: f64, lon: f64) -> ApiResult<WeatherRaw> {
    let bytes = crate::provider::cached_get_bytes(
        WEATHER_URL, &weather_params(lat, lon), BODY_LIMIT, WEATHER_TTL,
    )?;
    serde_json::from_slice(&bytes).map_err(|e| format!("parse failed: {e}"))
}

fn record_from_period(period: &Period, lat: f64, lon: f64) -> Option<WeatherRecord> {
    let timestamp = local_stamp(&period.date, lat, lon);
    let is_day = crate::provider::is_solar_day_ts(&timestamp, lon);
    let (condition, icon) = icon_condition(&period.icon, is_day);
    let temp = period.temperature.as_ref().and_then(temp_value);
    Some(WeatherRecord {
        timestamp,
        temperature: temp,
        precipitation: precip(period),
        precipitation_probability: None,
        relative_humidity: None,
        condition: Some(condition.to_string()),
        icon: Some(icon.to_string()),
        solar: None,
        sunshine: None,
        wind_speed: range_mid_text(&period.wind.speed),
        wind_direction: direction_deg(&period.wind.direction),
        wind_gust_speed: period.wind.gusts.as_deref().and_then(range_mid_text),
    })
}

fn daily_from_period(period: &Period) -> Option<DailyForecast> {
    let date = period.date.get(..10)?;
    if NaiveDate::parse_from_str(date, "%Y-%m-%d").is_err() {
        return None;
    }
    let (condition, icon) = icon_condition(&period.icon, true);
    Some(DailyForecast {
        date: date.to_string(),
        tmin: period.temperature_min.as_ref().and_then(temp_value),
        tmax: period.temperature_max.as_ref().and_then(temp_value),
        precipitation: precip(period),
        precipitation_q10: None,
        precipitation_q90: None,
        sunshine_min: period.sunshine.map(|h| h as f64 * 60.0),
        icon: Some(icon.to_string()),
        condition: Some(condition.to_string()),
    })
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let raw = fetch_weather(lat, lon)?;
    let records: Vec<WeatherRecord> = raw
        .forecast
        .hourly
        .iter()
        .filter_map(|p| record_from_period(p, lat, lon))
        .collect();
    let daily: Vec<DailyForecast> = raw
        .forecast
        .daily
        .iter()
        .filter_map(daily_from_period)
        .collect();
    if records.is_empty() && daily.is_empty() {
        return Err("MeteoLux forecast had no data".to_string());
    }
    // The daily list can start tomorrow after the afternoon update; rebuild
    // today's row from the hourly records when it is missing.
    let daily = ensure_today_daily(daily, &records, lat, lon, Utc::now());
    Ok(WeatherResponse {
        weather: records,
        fallback: false,
        days4_10_open_meteo: false,
        daily,
        hourly_open_meteo: false,
        confidence: Vec::new(),
        confidence_open_meteo: false,
    })
}

// ---- current observations (HVD Findel + forecast.current fallback) ----

#[derive(Default, Deserialize)]
struct HvdItem {
    #[serde(default)]
    id: String,
    #[serde(default)]
    value: Option<f64>,
}

#[derive(Default, Deserialize)]
struct HvdRaw {
    #[serde(default)]
    data: Vec<HvdItem>,
    #[serde(default)]
    timestamp: Option<String>,
}

fn hvd_value(items: &[HvdItem], ids: &[&str]) -> Option<f64> {
    ids.iter().find_map(|id| {
        items
            .iter()
            .find(|item| item.id == *id)
            .and_then(|item| item.value)
            .filter(|v| v.is_finite())
    })
}

fn fetch_hvd() -> ApiResult<HvdRaw> {
    get_json_url_limited(HVD_URL, &[], BODY_LIMIT)
}

fn current_from_forecast(raw: &WeatherRaw, lat: f64, lon: f64) -> Option<CurrentResponse> {
    let current = raw.forecast.current.as_ref()?;
    let timestamp = local_stamp(&current.date, lat, lon);
    let is_day = crate::provider::is_solar_day_ts(&timestamp, lon);
    let (condition, icon) = icon_condition(&current.icon, is_day);
    let temperature = current.temperature.as_ref().and_then(temp_value);
    Some(CurrentResponse {
        weather: CurrentWeather {
            timestamp,
            source_id: None,
            icon: Some(icon.to_string()),
            condition: Some(condition.to_string()),
            temperature,
            dew_point: None,
            relative_humidity: None,
            pressure_msl: None,
            visibility: None,
            cloud_cover: None,
            precipitation_60: precip(current),
            sunshine_60: None,
            solar_60: None,
            wind_speed_10: range_mid_text(&current.wind.speed),
            wind_direction_10: direction_deg(&current.wind.direction),
            wind_gust_speed_10: current.wind.gusts.as_deref().and_then(range_mid_text),
        },
        sources: Vec::new(),
        fallback: false,
    })
}

/// HVD is the authoritative current observation; forecast.current supplies the
/// condition text/day-night and fills any missing HVD fields. The sensor id
/// lists are ordered fallbacks for rows that omit some channels.
fn current_from_hvd(raw: &WeatherRaw, hvd: &HvdRaw, lat: f64, lon: f64) -> CurrentResponse {
    let forecast = raw.forecast.current.as_ref().and_then(|c| {
        let timestamp = local_stamp(&c.date, lat, lon);
        let is_day = crate::provider::is_solar_day_ts(&timestamp, lon);
        let (condition, icon) = icon_condition(&c.icon, is_day);
        Some((timestamp, condition, icon, c))
    });
    let items = &hvd.data;
    let timestamp = hvd
        .timestamp
        .as_deref()
        .and_then(crate::api::parse_ts)
        .map(|ts| crate::provider::to_local_dt(ts.with_timezone(&Utc), ProviderId::MeteoLux, lat, lon).to_rfc3339())
        .or_else(|| forecast.as_ref().map(|(ts, _, _, _)| ts.clone()))
        .unwrap_or_else(|| Utc::now().to_rfc3339());
    let (condition, icon) = forecast
        .as_ref()
        .map(|(_, condition, icon, _)| (*condition, *icon))
        .unwrap_or(("dry", "cloudy"));
    let temperature = hvd_value(items, &["st"])
        .or_else(|| forecast.as_ref().and_then(|(_, _, _, c)| c.temperature.as_ref().and_then(temp_value)));
    let humidity = hvd_value(items, &["su"]);
    let dew_point = hvd_value(items, &["std"]).or_else(|| super::dew_point_c(temperature, humidity));
    // HVD wind is m/s; forecast.current wind is already km/h.
    let wind = hvd_value(items, &["s2ff_rwymd0", "s2ff_rwy240", "s2ff_rwy060"])
        .map(|v| v * 3.6)
        .or_else(|| forecast.as_ref().and_then(|(_, _, _, c)| range_mid_text(&c.wind.speed)));
    let gust = hvd_value(items, &["s2ffgust_rwymd0", "s2ffgust_rwy240", "s2ffgust_rwy060"])
        .map(|v| v * 3.6)
        .or_else(|| forecast.as_ref().and_then(|(_, _, _, c)| c.wind.gusts.as_deref().and_then(range_mid_text)));
    let direction = hvd_value(items, &["s2dd_rwymd0", "s2dd_rwy240", "s2dd_rwy060"])
        .or_else(|| forecast.as_ref().and_then(|(_, _, _, c)| direction_deg(&c.wind.direction)));
    // shortcut: HVD publishes 1-minute rainfall; shown as hourly rate (×60).
    // upgrade if an hourly accumulation appears.
    let precipitation = hvd_value(items, &["srr"])
        .map(|v| v * 60.0)
        .or_else(|| forecast.as_ref().and_then(|(_, _, _, c)| precip(c)));
    let dist_km = crate::pollen::distance_km(lat, lon, FINDEL_LAT, FINDEL_LON);
    CurrentResponse {
        weather: CurrentWeather {
            timestamp,
            source_id: Some(1),
            icon: Some(icon.to_string()),
            condition: Some(condition.to_string()),
            temperature,
            dew_point,
            relative_humidity: humidity,
            pressure_msl: hvd_value(items, &["spsl"]),
            visibility: hvd_value(items, &["svv"]),
            cloud_cover: None,
            precipitation_60: precipitation,
            sunshine_60: None,
            solar_60: None,
            wind_speed_10: wind,
            wind_direction_10: direction,
            wind_gust_speed_10: gust,
        },
        sources: vec![WeatherSource {
            id: 1,
            station_name: Some("Luxembourg Findel Airport".to_string()),
            height: Some(376.0),
            distance: Some(dist_km * 1000.0),
        }],
        fallback: false,
    }
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let raw = fetch_weather(lat, lon)?;
    match fetch_hvd() {
        Ok(hvd) => Ok(current_from_hvd(&raw, &hvd, lat, lon)),
        Err(_) => current_from_forecast(&raw, lat, lon)
            .ok_or_else(|| "MeteoLux forecast had no current data".to_string()),
    }
}

// ---- official UV ----

/// Ephemeris carries today's UV and date; tomorrow/day-after come from the
/// daily forecast rows keyed by date prefix.
fn parse_uv(raw: &WeatherRaw, lat: f64, lon: f64, now: DateTime<Utc>) -> Option<OfficialUvReport> {
    let today_str = if raw.ephemeris.date.trim().is_empty() {
        crate::provider::local_date(lat, lon, now).to_string()
    } else {
        raw.ephemeris.date.trim().get(..10).unwrap_or("").to_string()
    };
    let today_date = NaiveDate::parse_from_str(&today_str, "%Y-%m-%d").ok()?;
    let uv_on = |date: &str| -> Option<u8> {
        raw.forecast
            .daily
            .iter()
            .find(|p| p.date.starts_with(date))
            .and_then(|p| p.uv_index)
            .map(|v| v.clamp(0, 255) as u8)
    };
    let today = raw
        .ephemeris
        .uv_index
        .map(|v| v.clamp(0, 255) as u8)
        .or_else(|| uv_on(&today_str))?;
    let tomorrow = uv_on(&(today_date + Duration::days(1)).to_string());
    let dayafter = uv_on(&(today_date + Duration::days(2)).to_string());
    Some(OfficialUvReport {
        last_update: raw
            .forecast
            .current
            .as_ref()
            .map(|c| local_stamp(&c.date, lat, lon))
            .unwrap_or_default(),
        forecast_day: today_str,
        station: if raw.city.name.trim().is_empty() {
            "Luxembourg".to_string()
        } else {
            raw.city.name.clone()
        },
        today,
        tomorrow,
        dayafter,
    })
}

pub fn official_uv(lat: f64, lon: f64) -> ApiResult<Option<OfficialUvReport>> {
    let raw = fetch_weather(lat, lon)?;
    Ok(parse_uv(&raw, lat, lon, Utc::now()))
}

// ---- text report ----

#[derive(Default, Deserialize)]
struct ForecastText {
    #[serde(default)]
    date: String,
    #[serde(default)]
    synop: Option<String>,
    #[serde(default)]
    main: String,
    #[serde(default)]
    supp: Option<String>,
}

/// Text forecast supports German, French and English; other UI languages get
/// English.
fn report_lang() -> &'static str {
    match crate::i18n::lang() {
        crate::i18n::Lang::De => "de",
        crate::i18n::Lang::Fr => "fr",
        _ => "en",
    }
}

/// Each item is one forecast day: merge `main` + `supp` into the forecast row
/// and deduplicate the repeated synopsis text across days.
fn parse_text(items: Vec<ForecastText>) -> Option<DwdReport> {
    let mut synoptic = Vec::new();
    let mut forecasts = Vec::new();
    for item in items {
        if let Some(synop) = item.synop.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if !synoptic.contains(&synop.to_string()) {
                synoptic.push(synop.to_string());
            }
        }
        let mut text = item.main.trim().to_string();
        if let Some(supp) = item.supp.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(supp);
        }
        if !text.is_empty() {
            forecasts.push(ReportForecast { title: item.date, text });
        }
    }
    if synoptic.is_empty() && forecasts.is_empty() {
        return None;
    }
    let headline = synoptic
        .first()
        .or_else(|| forecasts.first().map(|f| &f.text))
        .and_then(|text| text.split('.').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Weather forecast")
        .to_string();
    Some(DwdReport {
        region: "LU".to_string(),
        area_name: "Luxembourg".to_string(),
        office: "MeteoLux".to_string(),
        issued: String::new(),
        headline,
        synoptic: synoptic.join("\n\n"),
        warn_short: String::new(),
        warn_medium: String::new(),
        forecasts,
    })
}

pub fn report(_lat: f64, _lon: f64) -> ApiResult<Option<DwdReport>> {
    let lang = report_lang();
    let mut items: Vec<ForecastText> =
        get_json_url_limited(REPORT_URL, &[("lang", lang.to_string())], BODY_LIMIT)?;
    // Not every language always has a bulletin; French is the reliable fallback.
    if items.is_empty() && lang != "fr" {
        items = get_json_url_limited(REPORT_URL, &[("lang", "fr".to_string())], BODY_LIMIT)?;
    }
    Ok(parse_text(items))
}

// ---- warnings: MeteoAlarm feed + MeteoLux vigilances ----

/// MeteoLux vigilance levels: 2 = yellow (moderate), 3 = orange (severe),
/// 4 = red (extreme); level 1 (green) is filtered out as no warning.
fn severity_from_level(level: i64) -> &'static str {
    match level {
        4 => "extreme",
        3 => "severe",
        _ => "moderate",
    }
}

/// MeteoLux splits the country into north and south at ~49.75°N; unknown
/// regions apply nationwide.
fn region_matches(region: &str, lat: f64) -> bool {
    match region.trim().to_ascii_lowercase().as_str() {
        "north" | "n" => lat >= 49.75,
        "south" | "s" => lat < 49.75,
        _ => true,
    }
}

/// Vigilance timestamps may be full ISO with offset or naive local strings.
fn vigilance_time(text: &str, lat: f64, lon: f64) -> Option<DateTime<FixedOffset>> {
    if let Some(parsed) = crate::api::parse_ts(text) {
        let utc = parsed.with_timezone(&Utc);
        let offset = crate::provider::local_offset(ProviderId::MeteoLux, lat, lon, utc);
        return Some(utc.with_timezone(&offset));
    }
    let naive = NaiveDateTime::parse_from_str(text.trim(), "%Y-%m-%dT%H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(text.trim(), "%Y-%m-%dT%H:%M"))
        .ok()?;
    let offset = crate::provider::local_offset(ProviderId::MeteoLux, lat, lon, naive.and_utc());
    offset.from_local_datetime(&naive).single()
}

fn vigilance_alert(
    v: &Vigilance,
    lat: f64,
    lon: f64,
    now: chrono::DateTime<Utc>,
) -> Option<Alert> {
    if !region_matches(&v.region, lat) || v.level < 2 {
        return None;
    }
    let onset = vigilance_time(&v.datetime_start, lat, lon)?;
    let end = if v.datetime_end.trim().is_empty() {
        None
    } else {
        vigilance_time(&v.datetime_end, lat, lon)
    };
    if let Some(exp) = end {
        if exp.with_timezone(&Utc) <= now {
            return None;
        }
    }
    let severity = severity_from_level(v.level);
    let description = v.description.trim().to_string();
    let headline = if description.is_empty() {
        format!("MeteoLux vigilance level {}", v.level)
    } else {
        description.clone()
    };
    let region = match v.region.trim().to_ascii_lowercase().as_str() {
        "north" => "North Luxembourg",
        "south" => "South Luxembourg",
        _ => "Luxembourg",
    };
    let external_id = format!(
        "meteolux-{}-{}-{}-{}",
        v.r#type, v.group, v.region.trim(), v.datetime_start
    );
    Some(Alert {
        id: crate::provider::fnv1a_id(&external_id),
        severity: Some(severity.to_string()),
        onset: onset.to_rfc3339(),
        expires: end.map(|e| e.to_rfc3339()),
        event_de: None,
        event_en: Some(headline.clone()),
        headline_de: None,
        headline_en: Some(headline),
        description_de: None,
        description_en: (!description.is_empty()).then_some(description),
        instruction_de: None,
        instruction_en: None,
        source: AlertSource::Dwd,
        is_civil: Some(false),
        alert_source_label: Some("MeteoLux".to_string()),
        external_id: Some(external_id),
        area_desc: Some(region.to_string()),
        sender_name: Some("MeteoLux".to_string()),
        url: None,
        is_cancel: false,
        scope: crate::api::WarningScope::Commune,
    })
}

/// Coarse hazard categories (wind, rain, snow_ice, ...) from warning text,
/// used to avoid hiding a distinct hazard in the MeteoAlarm/MeteoLux merge.
fn hazard_categories(text: &str) -> Vec<&'static str> {
    let lower = text.to_ascii_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|w| !w.is_empty())
        .collect();
    let has = |stems: &[&str]| words.iter().any(|w| stems.iter().any(|s| w.starts_with(s)));
    let mut out = Vec::new();
    if has(&["wind", "gust", "gale", "squall"]) {
        out.push("wind");
    }
    if has(&["rain", "shower", "drizzle"]) {
        out.push("rain");
    }
    if has(&["flood", "inundation"]) {
        out.push("flood");
    }
    if has(&["snow", "ice", "icing", "icy", "sleet", "frost", "freez", "glaze"]) {
        out.push("snow_ice");
    }
    if has(&["cold"]) {
        out.push("cold");
    }
    if has(&["heat", "hot"]) {
        out.push("heat");
    }
    if has(&["thunder", "lightning"]) {
        out.push("thunder");
    }
    if has(&["fog", "mist"]) {
        out.push("fog");
    }
    if has(&["ozone", "pollution", "smog"]) {
        out.push("air");
    }
    out
}

fn alert_text(alert: &Alert) -> String {
    [
        alert.event_en.as_deref(),
        alert.headline_en.as_deref(),
        alert.description_en.as_deref(),
        alert.event_de.as_deref(),
        alert.headline_de.as_deref(),
        alert.description_de.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" ")
}

fn phenomenon_matches(existing: &Alert, vigilance: &Alert) -> bool {
    let existing_hazards = hazard_categories(&alert_text(existing));
    let vigilance_hazards = hazard_categories(&alert_text(vigilance));
    existing_hazards.is_empty()
        || vigilance_hazards.is_empty()
        || existing_hazards
            .iter()
            .any(|category| vigilance_hazards.contains(category))
}

fn overlaps(alert: &Alert, onset: chrono::DateTime<Utc>, end: Option<chrono::DateTime<Utc>>) -> bool {
    let Some(other_start) = crate::api::parse_ts(&alert.onset).map(|t| t.with_timezone(&Utc)) else {
        return false;
    };
    let other_end = alert.expires.as_deref().and_then(crate::api::parse_ts).map(|t| t.with_timezone(&Utc));
    let starts_before_end = end.is_none_or(|e| other_start < e);
    let other_starts_before_end = other_end.is_none_or(|e| e > onset);
    starts_before_end && other_starts_before_end
}

/// Append MeteoLux vigilances not already covered by MeteoAlarm: same
/// severity, overlapping window, and matching/unknown hazard categories
/// (generic wording without keywords dedupes conservatively).
fn merge_vigilances(
    alerts: &mut Vec<Alert>,
    meteoalarm_count: usize,
    vigilances: &[Vigilance],
    lat: f64,
    lon: f64,
    now: chrono::DateTime<Utc>,
) {
    let existing_count = meteoalarm_count.min(alerts.len());
    for v in vigilances {
        let Some(alert) = vigilance_alert(v, lat, lon, now) else { continue };
        let Some(onset) = crate::api::parse_ts(&alert.onset).map(|t| t.with_timezone(&Utc)) else {
            alerts.push(alert);
            continue;
        };
        let end = alert.expires.as_deref().and_then(crate::api::parse_ts).map(|t| t.with_timezone(&Utc));
        let duplicate = alerts[..existing_count].iter().any(|existing| {
            existing.severity == alert.severity
                && overlaps(existing, onset, end)
                && phenomenon_matches(existing, &alert)
        });
        if !duplicate {
            alerts.push(alert);
        }
    }
}

/// Merge MeteoAlarm polygons and MeteoLux vigilances; either source alone can
/// answer, and only a double failure is an error.
fn combine_alerts(
    meteoalarm: ApiResult<AlertsResponse>,
    native: ApiResult<WeatherRaw>,
    lat: f64,
    lon: f64,
) -> ApiResult<AlertsResponse> {
    let native_failed = native.is_err();
    let mut resp = match meteoalarm {
        Ok(mut resp) => {
            if native_failed {
                resp.civil_failed = true;
            }
            resp
        }
        // MeteoLux's own vigilances must survive a MeteoAlarm outage, but the
        // partial answer must stay marked incomplete for notification cleanup.
        Err(error) if native_failed => return Err(error),
        Err(_) => AlertsResponse {
            alerts: Vec::new(),
            location: None,
            civil_failed: true,
            civil_fetched_at: None,
        },
    };
    if let Ok(raw) = native {
        let meteoalarm_count = resp.alerts.len();
        merge_vigilances(&mut resp.alerts, meteoalarm_count, &raw.vigilances, lat, lon, Utc::now());
    }
    Ok(resp)
}

pub fn alerts(lat: f64, lon: f64) -> ApiResult<AlertsResponse> {
    combine_alerts(super::meteoalarm::alerts(lat, lon), fetch_weather(lat, lon), lat, lon)
}

/// MeteoLux has one official observation station (Findel airport).
pub fn station_markers_in_bbox(_north: f64, _south: f64, _west: f64, _east: f64) -> ApiResult<Vec<crate::stations::StationMarker>> {
    Ok(vec![crate::stations::StationMarker {
        id: "meteolux:findel".to_string(),
        name: "Luxembourg Findel Airport".to_string(),
        lat: FINDEL_LAT,
        lon: FINDEL_LON,
        elevation_m: Some(376.0),
    }])
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["LU"],
    tz: TzRule::EuDst(60),
    base_credits: &[("MeteoLux / ANA (CC0)", "https://metapi.ana.lu")],
    history_source_label: Some("MeteoLux"),
    forecast_days: 5,
    current: CurrentHandler::Native(super::meteolux::current_weather),
    weather: WeatherHandler::Native(super::meteolux::weather),
    alerts: AlertsHandler::NativePlusMeteoAlarm(super::meteolux::alerts),
    official_uv: Some(super::meteolux::official_uv),
    report: ReportHandler::Simple(super::meteolux::report),
    station_markers: StationMarkersHandler::Bbox(super::meteolux::station_markers_in_bbox),
    ..ProviderSpec::new(super::ProviderId::MeteoLux, "meteolux", "MeteoLux")
};

#[cfg(test)]
mod tests {
    use super::*;

    fn weather_fixture() -> WeatherRaw {
        serde_json::from_str(include_str!("../../../../tests/fixtures/meteolux_weather.json")).unwrap()
    }

    #[test]
    fn partial_feed_failure_marks_the_answer_incomplete() {
        let empty = || Ok(AlertsResponse {
            alerts: Vec::new(),
            location: None,
            civil_failed: false,
            civil_fetched_at: None,
        });
        let native = || Ok(weather_fixture());
        let meteo_err = || Err("meteoalarm offline".to_string());
        let native_err = || Err("meteolux offline".to_string());
        // Either feed alone is a partial answer.
        assert!(combine_alerts(empty(), native_err(), 49.6116, 6.1319).unwrap().civil_failed);
        assert!(combine_alerts(meteo_err(), native(), 49.6116, 6.1319).unwrap().civil_failed);
        // No answer at all stays an error; both answering is complete.
        assert!(combine_alerts(meteo_err(), native_err(), 49.6116, 6.1319).is_err());
        assert!(!combine_alerts(empty(), native(), 49.6116, 6.1319).unwrap().civil_failed);
    }

    #[test]
    fn parses_forecast_ranges_and_daily_rows() {
        let raw = weather_fixture();
        let records: Vec<WeatherRecord> = raw
            .forecast
            .hourly
            .iter()
            .filter_map(|p| record_from_period(p, 49.6116, 6.1319))
            .collect();
        assert_eq!(records.len(), 21);
        let first = &records[0];
        assert!(first.timestamp.ends_with("+01:00"), "{}", first.timestamp);
        assert_eq!(first.temperature, Some(6.0));
        assert_eq!(first.precipitation, Some(0.5));
        assert_eq!(first.wind_speed, Some(7.5));
        assert_eq!(first.condition.as_deref(), Some("rain"));
        let daily: Vec<DailyForecast> = raw
            .forecast
            .daily
            .iter()
            .filter_map(daily_from_period)
            .collect();
        assert_eq!(daily.len(), 5);
        assert_eq!(daily[0].date, "2026-12-18");
        assert_eq!(daily[0].tmin, Some(5.0));
        assert_eq!(daily[0].tmax, Some(9.0));
        assert_eq!(daily[0].precipitation, Some(6.0));
        let now = crate::api::parse_ts("2026-12-17T20:00:00Z").unwrap().with_timezone(&Utc);
        let with_today = ensure_today_daily(daily, &records, 49.6116, 6.1319, now);
        assert_eq!(with_today.len(), 6);
        assert_eq!(with_today[0].date, "2026-12-17");
        assert!(with_today[0].tmin.is_some() && with_today[0].tmax.is_some());
    }

    #[test]
    fn parses_hvd_station_and_fallback_current() {
        let hvd: HvdRaw =
            serde_json::from_str(include_str!("../../../../tests/fixtures/meteolux_hvd.json")).unwrap();
        assert_eq!(hvd_value(&hvd.data, &["st"]), Some(7.0));
        assert_eq!(hvd_value(&hvd.data, &["spsl"]), Some(1010.6));
        assert_eq!(hvd_value(&hvd.data, &["s2ff_rwymd0"]), Some(2.6));
        assert_eq!(hvd_value(&hvd.data, &["s2dd_rwymd0"]), Some(134.0));
        let raw = weather_fixture();
        let current = current_from_forecast(&raw, 49.6116, 6.1319).expect("current");
        assert_eq!(current.weather.temperature, Some(7.0));
        assert_eq!(current.weather.precipitation_60, Some(0.0));
        assert_eq!(current.weather.wind_speed_10, Some(7.5));
        assert_eq!(current.weather.wind_direction_10, Some(135.0));
        assert_eq!(current.weather.condition.as_deref(), Some("rain"));
        assert!(current.weather.timestamp.starts_with("2026-12-17T21:00:00+01:00"));

        // HVD m/s becomes km/h; missing HVD wind falls back to forecast km/h
        // without a second ×3.6, and 1-minute rain becomes an hourly rate.
        let raw = weather_fixture();
        let full = current_from_hvd(&raw, &hvd, 49.6116, 6.1319);
        assert_eq!(full.weather.wind_speed_10, Some(2.6 * 3.6));
        assert_eq!(full.weather.precipitation_60, Some(0.0));
        let sparse = HvdRaw {
            data: vec![HvdItem { id: "srr".into(), value: Some(0.1) }],
            timestamp: None,
        };
        let fallback = current_from_hvd(&raw, &sparse, 49.6116, 6.1319);
        assert_eq!(fallback.weather.wind_speed_10, Some(7.5));
        assert_eq!(fallback.weather.wind_gust_speed_10, None);
        assert_eq!(fallback.weather.precipitation_60, Some(6.0));
    }

    #[test]
    fn official_uv_uses_ephemeris_and_daily_forecast() {
        let raw = weather_fixture();
        let now = crate::api::parse_ts("2026-12-17T20:00:00Z").unwrap().with_timezone(&Utc);
        let report = parse_uv(&raw, 49.6116, 6.1319, now).expect("uv");
        assert_eq!(report.forecast_day, "2026-12-17");
        assert_eq!(report.today, 1);
        assert_eq!(report.tomorrow, Some(1));
        assert_eq!(report.dayafter, Some(1));
        assert_eq!(report.station, "Luxembourg");
    }

    #[test]
    #[ignore = "network: live MeteoLux endpoints"]
    fn live_forecast_current_report_uv_and_alerts() {
        let weather = weather(49.6116, 6.1319).expect("live forecast");
        assert!(!weather.daily.is_empty());
        let current = current_weather(49.6116, 6.1319).expect("live current");
        assert!(current.weather.temperature.is_some());
        assert!(report(49.6116, 6.1319).expect("live report").is_some());
        let _ = official_uv(49.6116, 6.1319).expect("live uv");
        let _ = alerts(49.6116, 6.1319).expect("live alerts");
    }

    #[test]
    fn text_report_maps_synopsis_and_days() {
        let items: Vec<ForecastText> =
            serde_json::from_str(include_str!("../../../../tests/fixtures/meteolux_text.json")).unwrap();
        let report = parse_text(items).expect("report");
        assert_eq!(report.office, "MeteoLux");
        assert!(!report.headline.is_empty());
        assert!(!report.synoptic.is_empty());
        assert_eq!(report.forecasts.len(), 2);
        assert_eq!(report.forecasts[0].title, "2026-12-17");
    }

    #[test]
    fn vigilances_are_filtered_deduped_and_sorted() {
        let vigilances: Vec<Vigilance> =
            serde_json::from_str(include_str!("../../../../tests/fixtures/meteolux_vigilances.json")).unwrap();
        let now = crate::api::parse_ts("2026-12-17T20:00:00Z").unwrap().with_timezone(&Utc);
        let mut alerts = Vec::new();
        merge_vigilances(&mut alerts, 0, &vigilances, 49.6116, 6.1319, now);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].severity.as_deref(), Some("severe"));
        assert_eq!(alerts[0].alert_source_label.as_deref(), Some("MeteoLux"));
        assert_eq!(alerts[0].area_desc.as_deref(), Some("Luxembourg"));
        // Same hazard, severity and overlapping window already present in
        // MeteoAlarm: no duplicate.
        let mut existing = alerts.clone();
        let mut existing_alert = existing[0].clone();
        existing_alert.external_id = Some("meteoalarm-test".into());
        existing_alert.alert_source_label = Some("MeteoAlarm".into());
        existing_alert.severity = Some("severe".into());
        existing.clear();
        existing.push(existing_alert.clone());
        merge_vigilances(&mut existing, 1, &vigilances, 49.6116, 6.1319, now);
        assert_eq!(existing.len(), 1);
        // A different hazard of the same severity (rain vs wind) stays visible.
        let mut other_hazard = existing_alert.clone();
        other_hazard.event_en = Some("Heavy rain warning".into());
        other_hazard.headline_en = Some("Heavy rain warning".into());
        other_hazard.description_en = Some("Heavy rain expected.".into());
        let mut distinct = vec![other_hazard];
        merge_vigilances(&mut distinct, 1, &vigilances, 49.6116, 6.1319, now);
        assert_eq!(distinct.len(), 2);
        // Generic wording without a hazard keyword keeps the conservative
        // same-severity dedupe.
        let mut generic = existing_alert;
        generic.event_en = Some("Official warning".into());
        generic.headline_en = Some("Official warning".into());
        generic.description_en = None;
        let mut generic_alerts = vec![generic];
        merge_vigilances(&mut generic_alerts, 1, &vigilances, 49.6116, 6.1319, now);
        assert_eq!(generic_alerts.len(), 1);
        // Two concurrent vigilances of the same level (e.g. wind + ice) both stay.
        let mut two = vigilances.clone();
        let mut second = vigilances[0].clone();
        second.r#type = 8;
        second.description = "Severe icing expected.".into();
        two.push(second);
        let mut both = Vec::new();
        merge_vigilances(&mut both, 0, &two, 49.6116, 6.1319, now);
        assert_eq!(both.len(), 2);
        // Naive local timestamps are accepted and written with the local offset.
        let mut naive = vigilances.clone();
        naive[0].datetime_start = "2026-12-17T18:00:00".into();
        naive[0].datetime_end = "2026-12-18T06:00:00".into();
        let mut naive_alerts = Vec::new();
        merge_vigilances(&mut naive_alerts, 0, &naive, 49.6116, 6.1319, now);
        assert_eq!(naive_alerts.len(), 1);
        assert_eq!(naive_alerts[0].onset, "2026-12-17T18:00:00+01:00");
        assert_eq!(naive_alerts[0].expires.as_deref(), Some("2026-12-18T06:00:00+01:00"));
        // Expired vigilances disappear.
        let later = crate::api::parse_ts("2026-12-18T06:00:00Z").unwrap().with_timezone(&Utc);
        let mut expired = Vec::new();
        merge_vigilances(&mut expired, 0, &vigilances, 49.6116, 6.1319, later);
        assert!(expired.is_empty());
        // North-only vigilances do not apply to a southern place.
        let mut north = vigilances.clone();
        north[0].region = "north".into();
        let mut south_alerts = Vec::new();
        merge_vigilances(&mut south_alerts, 0, &north, 49.6116, 6.1319, now);
        assert!(south_alerts.is_empty());
        // Both the full and the single-letter region codes select the north.
        north[0].region = "N".into();
        let mut north_alerts = Vec::new();
        merge_vigilances(&mut north_alerts, 0, &north, 49.9, 6.13, now);
        assert_eq!(north_alerts.len(), 1);
        // Green vigilances (level 1) are not warnings.
        let mut green = vigilances.clone();
        green[0].level = 1;
        let mut green_alerts = Vec::new();
        merge_vigilances(&mut green_alerts, 0, &green, 49.6116, 6.1319, now);
        assert!(green_alerts.is_empty());
    }
}