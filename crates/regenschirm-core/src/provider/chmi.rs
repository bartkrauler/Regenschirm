//! Czech Hydrometeorological Institute (ČHMÚ) open data.
//!
//! Supplies 10-minute automatic station observations, daily station history,
//! a national JSON text forecast, and the 2 km PseudoCAPPI PNG radar composite
//! with its 60-minute TAR extrapolation (also used for the rain nowcast).
//! Warnings use the shared MeteoAlarm Czechia feed; the hourly forecast comes
//! from Open-Meteo and is credited separately. Station lists are indexed by
//! WSI and cached in-process for 24 h.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, HistoryHandler, RadarHandler, RainNowcastHandler, ReportHandler, StationMarkersHandler, WeatherHandler};
use crate::api::{
    ApiResult, CurrentResponse, CurrentWeather, DailyForecast, WeatherResponse, WeatherSource,
    get_bytes_url_optional,
};
use crate::provider::{
    ProviderId, cached_get_bytes, limit_radar_frames, map_ordered, to_local_dt,
    to_local_rfc3339,
};
use crate::radar::{
    Nowcast, RadarFrames, RadarOverlayImage, RadarFrameData, WIDGET_FALLBACK_5MIN,
    WIDGET_RADAR_FRAMES, color_rgba_for, decode_png_rgba, nowcast_from_samples_with_horizon,
};
use crate::report::{DwdReport, ReportForecast};
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, Timelike, Utc};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration as StdDuration, Instant};

const BASE: &str = "https://opendata.chmi.cz/meteorology";
const RADAR_PAST: &str =
    "https://opendata.chmi.cz/meteorology/weather/radar/composite/pseudocappi2km/png";
const RADAR_FCT: &str =
    "https://opendata.chmi.cz/meteorology/weather/radar/composite/fct_pseudocappi2km/png";
const REPORT_LIST: &str = "https://opendata.chmi.cz/meteorology/weather/forecast/now/";
const BODY_LIMIT: u64 = 4 * 1024 * 1024;
const RADAR_BODY_LIMIT: u64 = 2 * 1024 * 1024;
const REPORT_BODY_LIMIT: u64 = 256 * 1024;
const META_TTL: StdDuration = StdDuration::from_secs(24 * 3600);
const RADAR_WEST: f64 = 11.267;
const RADAR_EAST: f64 = 20.770;
const RADAR_SOUTH: f64 = 48.047;
const RADAR_NORTH: f64 = 52.167;

#[derive(Clone)]
struct Station {
    wsi: String,
    name: String,
    lat: f64,
    lon: f64,
    elevation: Option<f64>,
}

#[derive(Default, Deserialize)]
struct Envelope {
    #[serde(default)]
    data: Payload,
}

#[derive(Default, Deserialize)]
struct Payload {
    #[serde(default)]
    data: Table,
}

#[derive(Default, Deserialize)]
struct Table {
    #[serde(default)]
    values: Vec<Vec<Value>>,
}

/// Process-local cache for the filtered Czech temperature-station list.
static METADATA: OnceLock<Mutex<Option<(Instant, Vec<Station>)>>> = OnceLock::new();

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64().filter(|x| x.is_finite()),
        Value::String(s) => s.trim().replace(',', ".").parse::<f64>().ok().filter(|x| x.is_finite()),
        _ => None,
    }
}

fn text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn parse_stations(table: &Table) -> Vec<Station> {
    let mut out = Vec::new();
    for row in &table.values {
        let Some(wsi) = row.first().and_then(text) else { continue };
        let Some(name) = row.get(2).and_then(text) else { continue };
        let (Some(lon), Some(lat)) = (
            row.get(3).and_then(num),
            row.get(4).and_then(num),
        ) else {
            continue;
        };
        // The metadata also lists Reykjavik; keep only Czech stations.
        if !(48.3..=51.2).contains(&lat) || !(12.0..=18.95).contains(&lon) {
            continue;
        }
        // WSI is interpolated into the data file name; accept only safe ids.
        if wsi.is_empty()
            || !wsi.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
            || wsi.contains("..")
        {
            continue;
        }
        let elevation = row.get(5).and_then(num);
        out.push(Station { wsi, name, lat, lon, elevation });
    }
    out
}

fn fetch_metadata_for(day: NaiveDate) -> ApiResult<Option<Vec<Station>>> {
    let stamp = day.format("%Y%m%d");
    let url = format!("{BASE}/climate/now/metadata/meta1-{stamp}.json");
    let Some(bytes) = get_bytes_url_optional(&url, &[], BODY_LIMIT)? else {
        return Ok(None);
    };
    let env: Envelope = serde_json::from_slice(&bytes)
        .map_err(|e| format!("CHMI metadata parse: {e}"))?;
    let stations = parse_stations(&env.data.data);
    if stations.is_empty() {
        return Err("CHMI metadata had no Czech stations".into());
    }
    Ok(Some(stations))
}

fn parse_temperature_wsis(table: &Table) -> HashSet<String> {
    let mut wsis = HashSet::new();
    for row in &table.values {
        let obs_type = row.first().and_then(text);
        let element = row.get(2).and_then(text);
        if obs_type.as_deref() == Some("10M") && element.as_deref() == Some("T") {
            if let Some(wsi) = row.get(1).and_then(text) {
                wsis.insert(wsi);
            }
        }
    }
    wsis
}

fn fetch_temperature_wsis_for(day: NaiveDate) -> ApiResult<Option<HashSet<String>>> {
    let stamp = day.format("%Y%m%d");
    let url = format!("{BASE}/climate/now/metadata/meta2-{stamp}.json");
    let Some(bytes) = get_bytes_url_optional(&url, &[], BODY_LIMIT)? else {
        return Ok(None);
    };
    let env: Envelope = serde_json::from_slice(&bytes)
        .map_err(|e| format!("CHMI element metadata parse: {e}"))?;
    let wsis = parse_temperature_wsis(&env.data.data);
    if wsis.is_empty() {
        return Err("CHMI element metadata had no 10-minute temperature stations".into());
    }
    Ok(Some(wsis))
}

fn load_stations() -> ApiResult<Vec<Station>> {
    let cell = METADATA.get_or_init(|| Mutex::new(None));
    if let Some((at, list)) = cell.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if at.elapsed() < META_TTL {
            return Ok(list.clone());
        }
    }
    // Metadata files are stamped with today's UTC date; before the daily
    // publication lands, yesterday's file is still the latest one available.
    let today = Utc::now().date_naive();
    let stations = match fetch_metadata_for(today)? {
        Some(list) => list,
        None => fetch_metadata_for(today - Duration::days(1))?
            .ok_or_else(|| "CHMI metadata is unavailable".to_string())?,
    };
    let wsis = match fetch_temperature_wsis_for(today)? {
        Some(set) => set,
        None => fetch_temperature_wsis_for(today - Duration::days(1))?
            .ok_or_else(|| "CHMI element metadata is unavailable".to_string())?,
    };
    // Roughly 460 metadata entries are precipitation-only gauges without
    // 10-minute temperature files; only stations measuring temperature can
    // serve current conditions and daily temperature history.
    let stations: Vec<Station> = stations
        .into_iter()
        .filter(|s| wsis.contains(&s.wsi))
        .collect();
    if stations.is_empty() {
        return Err("CHMI metadata had no temperature stations".into());
    }
    *cell.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), stations.clone()));
    Ok(stations)
}

fn nearest_station(stations: &[Station], lat: f64, lon: f64) -> Option<(f64, Station)> {
    stations
        .iter()
        .map(|s| (crate::pollen::distance_km(lat, lon, s.lat, s.lon), s.clone()))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .filter(|(d, _)| *d <= 80.0)
}

// ---- current observations (10-minute data) ----

/// True once the table has any timestamped temperature value; empty or
/// gauge-only tables exist for some stations on some days.
fn has_measurements(table: &Table) -> bool {
    table.values.iter().any(|row| {
        row.get(1).and_then(text).is_some_and(|el| el == "T")
            && row.get(3).and_then(num).is_some()
    })
}

fn fetch_10m(station: &Station) -> ApiResult<Table> {
    // Today's file can be missing just after UTC midnight; try yesterday too.
    let today = Utc::now().date_naive();
    let mut found = None;
    for day in [today, today - Duration::days(1)] {
        let stamp = day.format("%Y%m%d");
        let url = format!("{BASE}/climate/now/data/10m-{}-{stamp}.json", station.wsi);
        if let Some(bytes) = get_bytes_url_optional(&url, &[], BODY_LIMIT)? {
            let env: Envelope = serde_json::from_slice(&bytes)
                .map_err(|e| format!("CHMI 10m parse: {e}"))?;
            let table = env.data.data;
            if has_measurements(&table) {
                found = Some(table);
                break;
            }
        }
    }
    found.ok_or_else(|| "CHMI 10-minute data is unavailable".to_string())
}

fn parse_current(table: &Table, station: &Station, dist_km: f64, lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    // The 10-minute table is a long element/timestamp/value list; keep the
    // newest non-null row per element, then discard elements that lag the
    // reference time by more than 30 minutes.
    let mut latest: std::collections::HashMap<String, (String, f64)> =
        std::collections::HashMap::new();
    for row in &table.values {
        let (Some(el), Some(dt)) = (row.get(1).and_then(text), row.get(2).and_then(text)) else {
            continue;
        };
        let Some(val) = row.get(3).and_then(num) else { continue };
        let newer = latest
            .get(&el)
            .is_none_or(|(old_dt, _)| dt.as_str() >= old_dt.as_str());
        if newer {
            latest.insert(el, (dt, val));
        }
    }
    let reference_raw = ["T", "H", "P"]
        .into_iter()
        .filter_map(|name| latest.get(name).map(|(dt, _)| dt.as_str()))
        .max()
        .or_else(|| latest.values().map(|(dt, _)| dt.as_str()).max())
        .map(str::to_string);
    let reference_time = reference_raw
        .as_deref()
        .and_then(crate::api::parse_ts)
        .map(|t| t.with_timezone(&Utc))
        .unwrap_or_else(Utc::now);
    let value = |name: &str| -> Option<f64> {
        let (dt, val) = latest.get(name)?;
        let at = crate::api::parse_ts(dt)?.with_timezone(&Utc);
        (reference_time - at <= Duration::minutes(30)).then_some(*val)
    };
    let timestamp_utc = reference_raw.unwrap_or_else(|| Utc::now().to_rfc3339());
    let timestamp = to_local_rfc3339(&timestamp_utc, ProviderId::Chmi, lat, lon);
    let temperature = value("T");
    let humidity = value("H");
    // CHMI P is station pressure; reduce to MSL with the station altitude
    // when metadata provides one, otherwise leave it as reported.
    let pressure = value("P").map(|p| {
        match station.elevation {
            Some(elev) => super::sea_level_pressure(p, elev, temperature),
            None => p,
        }
    });
    // SRA10M: mm accumulated over the last 10 minutes -> hourly rate.
    let precipitation_60 = value("SRA10M").map(|v| v * 6.0);
    // SSV10M is sunshine seconds in the last 10-minute slot; dividing by 10
    // turns it into sunshine minutes per hour (5 min of sun -> 30).
    let sunshine_sec = value("SSV10M");
    let sunshine_60 = sunshine_sec.map(|s| s / 10.0);
    let sunny = sunshine_sec.map(|s| s > 0.0);
    let (condition, icon) =
        crate::provider::current_icon(temperature, precipitation_60, None, sunny, lon);
    Ok(CurrentResponse {
        weather: CurrentWeather {
            timestamp,
            source_id: Some(1),
            icon,
            condition,
            temperature,
            dew_point: super::dew_point_c(temperature, humidity),
            relative_humidity: humidity,
            pressure_msl: pressure,
            visibility: None,
            cloud_cover: None,
            precipitation_60,
            sunshine_60,
            solar_60: None,
            wind_speed_10: value("F").map(|v| v * 3.6),
            wind_direction_10: value("D"),
            wind_gust_speed_10: value("Fmax").map(|v| v * 3.6),
        },
        sources: vec![WeatherSource {
            id: 1,
            station_name: Some(station.name.clone()),
            height: station.elevation,
            distance: Some(dist_km * 1000.0),
        }],
        fallback: false,
    })
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let stations = load_stations()?;
    let (dist, station) = nearest_station(&stations, lat, lon)
        .ok_or_else(|| "no CHMI station nearby".to_string())?;
    let table = fetch_10m(&station)?;
    parse_current(&table, &station, dist, lat, lon)
}

// ---- forecast: Open-Meteo (credited separately) ----

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let mut resp = crate::provider::open_meteo::weather(lat, lon)?;
    resp.hourly_open_meteo = true;
    Ok(resp)
}

// ---- daily history ----

fn parse_daily_history(table: &Table, date: &str) -> Option<WeatherResponse> {
    let mut values: std::collections::HashMap<String, Option<f64>> = std::collections::HashMap::new();
    for row in &table.values {
        let (Some(el), Some(dt)) = (row.get(1).and_then(text), row.get(3).and_then(text)) else {
            continue;
        };
        if !dt.starts_with(date) {
            continue;
        }
        values.insert(el, row.get(4).and_then(num));
    }
    let tmin = values.get("TMI").copied().flatten();
    let tmax = values.get("TMA").copied().flatten();
    let precipitation = values.get("SRA").copied().flatten();
    // SSV is the daily sunshine duration in hours in CHMI's climatological table.
    let sunshine_min = values.get("SSV").copied().flatten().map(|v| v * 60.0);
    if tmin.is_none() && tmax.is_none() && precipitation.is_none() {
        return None;
    }
    let daily = DailyForecast {
        date: date.to_string(),
        tmin,
        tmax,
        precipitation,
        precipitation_q10: None,
        precipitation_q90: None,
        sunshine_min,
        icon: None,
        condition: None,
    };
    Some(WeatherResponse {
        weather: Vec::new(),
        fallback: false,
        days4_10_open_meteo: false,
        daily: vec![daily],
        hourly_open_meteo: false,
        confidence: Vec::new(),
        confidence_open_meteo: false,
    })
}

pub fn history_day(lat: f64, lon: f64, date: &str) -> ApiResult<Option<WeatherResponse>> {
    let day = NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .map_err(|e| format!("invalid date {date}: {e}"))?;
    let stations = load_stations()?;
    let (_, station) = nearest_station(&stations, lat, lon)
        .ok_or_else(|| "no CHMI station nearby".to_string())?;
    let month = day.format("%m");
    let year_month = day.format("%Y%m");
    let filename = format!("dly-{}-{year_month}.json", station.wsi);
    // Recent daily files are served either flat or under a month directory
    // depending on the archive layout; try the flat path first.
    let mut bytes = get_bytes_url_optional(
        &format!("{BASE}/climate/recent/data/daily/{filename}"),
        &[],
        BODY_LIMIT,
    )?;
    if bytes.is_none() {
        bytes = get_bytes_url_optional(
            &format!("{BASE}/climate/recent/data/daily/{month}/{filename}"),
            &[],
            BODY_LIMIT,
        )?;
    }
    let Some(bytes) = bytes else {
        return Err("CHMI daily history file is unavailable".to_string());
    };
    let env: Envelope = serde_json::from_slice(&bytes)
        .map_err(|e| format!("CHMI daily history parse: {e}"))?;
    Ok(parse_daily_history(&env.data.data, date))
}

// ---- national text report ----

/// Pick the newest national report link from the directory HTML. Only
/// `web_pCR0tx_*.json` / `web_pCR1tx_*.json` basenames are accepted; the
/// href is appended to the report base URL, so slashes, backslashes and `..`
/// are rejected to prevent path escapes.
fn latest_report_href(html: &str) -> Option<String> {
    let mut best: Option<(NaiveDateTime, String)> = None;
    for line in html.lines() {
        let Some(href_start) = line.find("href=\"") else { continue };
        let rest = &line[href_start + 6..];
        let Some(href_end) = rest.find('"') else { continue };
        let href = &rest[..href_end];
        if !(href.starts_with("web_pCR0tx_") || href.starts_with("web_pCR1tx_"))
            || !href.ends_with(".json")
            || href.contains("_CCA")
            || href.contains('/')
            || href.contains('\\')
            || href.contains("..")
        {
            continue;
        }
        let after = rest.get(href_end + 1..).and_then(|r| r.split("</a>").nth(1)).unwrap_or("");
        let mut parts = after.split_whitespace();
        let date = parts.next().unwrap_or("");
        let time = parts.next().unwrap_or("");
        let stamp = NaiveDateTime::parse_from_str(&format!("{date} {time}"), "%d-%b-%Y %H:%M").ok();
        let candidate = stamp.unwrap_or_default();
        // Keep web_pCR0tx (today) when today and tomorrow were listed in the
        // same minute (web_pCR1tx is listed after it); a later pCR1 wins.
        if best.as_ref().is_none_or(|(old, _)| candidate > *old) {
            best = Some((candidate, href.to_string()));
        }
    }
    best.map(|(_, href)| href)
}

/// National forecast is one GeoJSON feature whose `properties.data` list
/// holds named text sections (`textIntro`, `textWeather`, ...). Intro and
/// weather sections double as the synoptic summary.
fn parse_report(value: &Value) -> Option<DwdReport> {
    let feature = value.pointer("/data/features/0")?;
    let props = feature.get("properties")?;
    let place = props.pointer("/place/name").and_then(Value::as_str).unwrap_or("Česká republika");
    let area_name = place.trim_start_matches("pro ").trim().to_string();
    let headline = props
        .pointer("/headline-main/headline")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            props
                .get("data")
                .and_then(Value::as_array)
                .and_then(|a| a.iter().find_map(|d| d.get("headline").and_then(Value::as_str)))
                .map(str::to_string)
        })
        .unwrap_or_else(|| "Předpověď počasí".to_string());
    let issued = props
        .get("sent")
        .or_else(|| props.get("referenceTime"))
        .and_then(Value::as_str)
        .map(|raw| to_local_rfc3339(raw, ProviderId::Chmi, 50.0, 15.0))
        .unwrap_or_default();
    let mut forecasts = Vec::new();
    let mut synoptic = Vec::new();
    if let Some(data) = props.get("data").and_then(Value::as_array) {
        for item in data {
            let name = item.get("name").and_then(Value::as_str).unwrap_or("");
            let raw = item.get("displayText").and_then(Value::as_str).unwrap_or("").trim();
            if raw.is_empty() {
                continue;
            }
            let title = item
                .get("headline")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| report_section_title(name).to_string());
            if name == "textIntro" || name == "textWeather" {
                synoptic.push(format!("{title} {raw}").trim().to_string());
            }
            forecasts.push(ReportForecast { title, text: raw.to_string() });
        }
    }
    if forecasts.is_empty() {
        return None;
    }
    Some(DwdReport {
        region: "CZ".to_string(),
        area_name,
        office: "ČHMÚ".to_string(),
        issued,
        headline,
        synoptic: synoptic.join("\n\n"),
        warn_short: String::new(),
        warn_medium: String::new(),
        forecasts,
    })
}

fn report_section_title(name: &str) -> &'static str {
    match name {
        "textIntro" => "Shrnutí",
        "textWeather" => "Počasí",
        "textWind" => "Vítr",
        "textPrecipitation" => "Srážky",
        "textPrecipitationProbability" => "Pravděpodobnost srážek",
        "textMaximumTemperature" => "Nejvyšší teploty",
        "textMinimumTemperature" => "Nejnižší teploty",
        "textPressure" => "Tlak",
        "textDispersionConditions" => "Rozptylové podmínky",
        _ => "Předpověď",
    }
}

pub fn report(_lat: f64, _lon: f64) -> ApiResult<Option<DwdReport>> {
    let html = String::from_utf8_lossy(&cached_get_bytes(
        REPORT_LIST, &[], REPORT_BODY_LIMIT, StdDuration::from_secs(300),
    )?)
    .into_owned();
    let Some(href) = latest_report_href(&html) else {
        return Ok(None);
    };
    let bytes = cached_get_bytes(
        &format!("{REPORT_LIST}{href}"),
        &[],
        REPORT_BODY_LIMIT,
        StdDuration::from_secs(300),
    )?;
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("CHMI report parse: {e}"))?;
    Ok(parse_report(&value))
}

// ---- radar (PseudoCAPPI 2 km PNG + extrapolation TAR) ----

/// CHMI reflectivity palette (dBZ) -> mm/h palette. The PNG legend maps the
/// palette colours to 4..60 dBZ in 4 dBZ steps.
const RADAR_COLORS: [([u8; 3], f64); 15] = [
    ([56, 0, 112], 4.0),
    ([48, 0, 168], 8.0),
    ([0, 0, 252], 12.0),
    ([0, 108, 192], 16.0),
    ([0, 160, 0], 20.0),
    ([0, 188, 0], 24.0),
    ([52, 216, 0], 28.0),
    ([156, 220, 0], 32.0),
    ([224, 220, 0], 36.0),
    ([252, 176, 0], 40.0),
    ([252, 132, 0], 44.0),
    ([252, 88, 0], 48.0),
    ([252, 0, 0], 52.0),
    ([160, 0, 0], 56.0),
    ([252, 252, 252], 60.0),
];

/// Marshall-Palmer Z-R relation: dBZ = 10 log10(Z), Z = 200 R^1.6.
fn dbz_to_mmh(dbz: f64) -> f64 {
    (10f64.powf(dbz / 10.0) / 200.0).powf(1.0 / 1.6)
}

fn color_value(r: u8, g: u8, b: u8) -> Option<i16> {
    let (_, dbz) = RADAR_COLORS.iter().find(|([cr, cg, cb], _)| {
        *cr == r && *cg == g && *cb == b
    })?;
    let mmh = dbz_to_mmh(*dbz);
    Some(((mmh / 0.12).round() as i16).max(1))
}

/// Repaint a CHMI radar PNG in the shared palette; unknown colours and
/// transparent pixels become fully transparent.
fn radar_overlay_from_png(bytes: &[u8]) -> Option<RadarOverlayImage> {
    let (width, height, mut rgba) = decode_png_rgba(bytes).ok()?;
    // Map colours in place: a second full-size buffer doubles peak memory.
    for pixel in rgba.chunks_exact_mut(4) {
        let mapped = if pixel[3] == 0 { None } else { color_value(pixel[0], pixel[1], pixel[2]) };
        match mapped {
            Some(value) => pixel.copy_from_slice(&color_rgba_for(value)),
            None => pixel.fill(0),
        }
    }
    Some(RadarOverlayImage {
        width,
        height,
        north: RADAR_NORTH,
        south: RADAR_SOUTH,
        west: RADAR_WEST,
        east: RADAR_EAST,
        rgba,
    })
}

/// Read one pixel for a point from a radar PNG (linear longitude, Mercator
/// latitude) and decode it to palette units; transparent means no rain.
fn sample_radar_png(bytes: &[u8], lat: f64, lon: f64) -> Option<i16> {
    let (width, height, rgba) = decode_png_rgba(bytes).ok()?;
    if !(RADAR_SOUTH..=RADAR_NORTH).contains(&lat)
        || !(RADAR_WEST..=RADAR_EAST).contains(&lon)
    {
        return None;
    }
    let x = ((lon - RADAR_WEST) / (RADAR_EAST - RADAR_WEST) * width as f64) as usize;
    let y_north = crate::radar::mercator_xy(RADAR_NORTH, 0.0).1;
    let y_south = crate::radar::mercator_xy(RADAR_SOUTH, 0.0).1;
    let ratio = ((crate::radar::mercator_xy(lat, 0.0).1 - y_north) / (y_south - y_north))
        .clamp(0.0, 1.0);
    let y = (ratio * height as f64) as usize;
    let x = x.min(width as usize - 1);
    let y = y.min(height as usize - 1);
    let off = (y * width as usize + x) * 4;
    let px = rgba.get(off..off + 4)?;
    if px[3] == 0 {
        return None;
    }
    color_value(px[0], px[1], px[2])
}

/// Minimal TAR reader for the extrapolation archive: walk 512-byte headers
/// (octal size in bytes 124..136, typeflag at 156), pull `*.png` members and
/// derive their UTC timestamp from the `YYYYMMDD.HHMM` filename pieces.
fn parse_tar_frames(bytes: &[u8]) -> Vec<(DateTime<Utc>, Vec<u8>)> {
    let mut frames = Vec::new();
    let mut pos = 0usize;
    while pos + 512 <= bytes.len() {
        let header = &bytes[pos..pos + 512];
        if header.iter().all(|&b| b == 0) {
            break;
        }
        let name_end = header[..100].iter().position(|&b| b == 0).unwrap_or(100);
        let name = String::from_utf8_lossy(&header[..name_end]).into_owned();
        let size_field = String::from_utf8_lossy(&header[124..136]);
        let size = usize::from_str_radix(size_field.trim_matches(|c: char| c == '\0' || c.is_whitespace()), 8)
            .unwrap_or(0);
        let typeflag = header.get(156).copied().unwrap_or(b'0');
        let data_start = pos + 512;
        let data_end = data_start.saturating_add(size);
        if data_end > bytes.len() {
            break;
        }
        if matches!(typeflag, b'0' | 0) && name.ends_with(".png") {
            let base = name.rsplit('/').next().unwrap_or(&name);
            let parts: Vec<&str> = base.split('.').collect();
            let mut stamp = None;
            for pair in parts.windows(2) {
                if pair[0].len() == 8
                    && pair[1].len() == 4
                    && pair[0].bytes().all(|b| b.is_ascii_digit())
                    && pair[1].bytes().all(|b| b.is_ascii_digit())
                {
                    stamp = NaiveDateTime::parse_from_str(
                        &format!("{}{}", pair[0], pair[1]),
                        "%Y%m%d%H%M",
                    )
                    .ok();
                    if stamp.is_some() {
                        break;
                    }
                }
            }
            if let Some(stamp) = stamp {
                frames.push((stamp.and_utc(), bytes[data_start..data_end].to_vec()));
            }
        }
        pos = data_start + ((size + 511) / 512) * 512;
    }
    frames.sort_by_key(|(ts, _)| *ts);
    frames
}

fn floor_five(now: DateTime<Utc>) -> DateTime<Utc> {
    let minute = (now.minute() / 5) * 5;
    now.date_naive()
        .and_hms_opt(now.hour(), minute, 0)
        .expect("valid time")
        .and_utc()
}

/// The TAR name embeds its 5-minute slot; publication lags, so walk back up
/// to 30 minutes looking for the newest archive that actually exists.
fn fetch_forecast_tar(now: DateTime<Utc>) -> ApiResult<Vec<(DateTime<Utc>, Vec<u8>)>> {
    let start = floor_five(now);
    for step in 0..6 {
        let t = start - Duration::minutes(step * 5);
        let url = format!(
            "{RADAR_FCT}/pacz2gmaps3.fct_z_cappi020.{}.{}.ft60s10.tar",
            t.format("%Y%m%d"),
            t.format("%H%M")
        );
        let cached = cached_get_bytes(&url, &[], RADAR_BODY_LIMIT, StdDuration::from_secs(60));
        let Ok(bytes) = cached else { continue };
        let frames = parse_tar_frames(&bytes);
        if !frames.is_empty() {
            return Ok(frames);
        }
    }
    Err("CHMI radar forecast archive is unavailable".to_string())
}

fn past_png_url(t: DateTime<Utc>) -> String {
    format!(
        "{RADAR_PAST}/pacz2gmaps3.z_cappi020.{}.{}.0.png",
        t.format("%Y%m%d"),
        t.format("%H%M")
    )
}

fn local_frame_ts(utc: DateTime<Utc>, lat: f64, lon: f64) -> String {
    to_local_rfc3339(&utc.to_rfc3339(), ProviderId::Chmi, lat, lon)
}

enum RadarJob {
    Past(DateTime<Utc>),
    Forecast(DateTime<Utc>, Vec<u8>),
}

impl RadarJob {
    fn time(&self) -> DateTime<Utc> {
        match self {
            Self::Past(time) | Self::Forecast(time, _) => *time,
        }
    }
}

fn small_radar_overlay(bytes: &[u8]) -> Option<RadarOverlayImage> {
    let img = radar_overlay_from_png(bytes)?;
    // 25 frames stay in memory for the client's life; keep them small.
    Some(if img.width.max(img.height) > 1024 {
        let (width, height, rgba) = crate::radar::downscale_rgba(&img.rgba, img.width, img.height, 1024);
        RadarOverlayImage { width, height, rgba, ..img }
    } else {
        img
    })
}

pub fn radar_frames(lat: f64, lon: f64) -> ApiResult<RadarFrames> {
    radar_frames_limited(lat, lon, Utc::now(), None)
}

pub(crate) fn widget_radar_frames(
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> ApiResult<RadarFrames> {
    radar_frames_limited(lat, lon, now, Some(WIDGET_RADAR_FRAMES))
}

fn radar_frames_limited(
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
    max_frames: Option<usize>,
) -> ApiResult<RadarFrames> {
    // 25 past frames at 5-minute steps cover the last two hours.
    let end = floor_five(now);
    let past_times: Vec<DateTime<Utc>> = (0..25)
        .rev()
        .map(|i| end - Duration::minutes(i * 5))
        .collect();
    let forecast_frames = fetch_forecast_tar(now).unwrap_or_default();
    let mut jobs: Vec<RadarJob> = past_times
        .into_iter()
        .map(RadarJob::Past)
        .chain(forecast_frames.into_iter().map(|(ts, bytes)| RadarJob::Forecast(ts, bytes)))
        .collect();
    // Sort by UTC instant: local RFC3339 strings break lexical order across
    // the DST fall-back hour.
    jobs.sort_by_key(RadarJob::time);
    if max_frames.is_some() {
        let timestamps: Vec<String> = jobs.iter()
            .map(|job| local_frame_ts(job.time(), lat, lon))
            .collect();
        jobs = limit_radar_frames(jobs, &timestamps, now, max_frames, WIDGET_FALLBACK_5MIN);
    }
    let frames: Vec<(String, RadarFrameData)> = map_ordered(&jobs, 6, |job| {
        let (ts, img) = match job {
            RadarJob::Past(time) => {
                let bytes = cached_get_bytes(
                    &past_png_url(*time), &[], RADAR_BODY_LIMIT, StdDuration::from_secs(300),
                ).ok()?;
                (*time, small_radar_overlay(&bytes)?)
            }
            RadarJob::Forecast(time, bytes) => (*time, small_radar_overlay(bytes)?),
        };
        Some((local_frame_ts(ts, lat, lon), RadarFrameData::Overlay(img)))
    }).into_iter().flatten().collect();
    if frames.is_empty() {
        return Err("CHMI radar frames unavailable".to_string());
    }
    let has_forecast = frames.iter().any(|(ts, _)| {
        crate::api::parse_ts(ts).is_some_and(|t| t.with_timezone(&Utc) > end)
    });
    Ok(RadarFrames { frames, has_forecast, quota: None })
}

pub fn rain_nowcast(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<Option<Nowcast>> {
    let mut samples: Vec<(DateTime<chrono::FixedOffset>, i16)> = Vec::new();
    // The forecast TAR starts at +10 minutes; use the newest available past
    // frame (walking back up to 15 minutes) as the current observation.
    let end = floor_five(now);
    for step in 0..4 {
        let t = end - Duration::minutes(step * 5);
        let url = past_png_url(t);
        let Ok(bytes) = cached_get_bytes(&url, &[], RADAR_BODY_LIMIT, StdDuration::from_secs(120)) else {
            continue;
        };
        let value = sample_radar_png(&bytes, lat, lon).unwrap_or(0);
        samples.push((to_local_dt(t, ProviderId::Chmi, lat, lon), value));
        break;
    }
    if let Ok(frames) = fetch_forecast_tar(now) {
        for (ts, bytes) in frames {
            let value = sample_radar_png(&bytes, lat, lon).unwrap_or(0);
            samples.push((to_local_dt(ts, ProviderId::Chmi, lat, lon), value));
        }
    }
    if samples.is_empty() {
        return Ok(None);
    }
    samples.sort_by_key(|(ts, _)| *ts);
    // CHMI's extrapolation covers +10..+60 minutes, so a dry nowcast horizon
    // of 45 minutes is enough and the frame cadence is not checked.
    Ok(nowcast_from_samples_with_horizon(samples, now, 45, None))
}

/// Active CHMI temperature stations as map markers.
pub fn station_markers_in_bbox(_north: f64, _south: f64, _west: f64, _east: f64) -> ApiResult<Vec<crate::stations::StationMarker>> {
    Ok(load_stations()?
        .into_iter()
        .map(|s| crate::stations::StationMarker {
            id: format!("chmi:{}", s.wsi),
            name: s.name,
            lat: s.lat,
            lon: s.lon,
            elevation_m: s.elevation.filter(|h| h.is_finite()),
        })
        .collect())
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["CZ"],
    tz: TzRule::EuDst(60),
    base_credits: &[("ČHMÚ (CC BY 4.0)", "https://opendata.chmi.cz")],
    history_source_label: Some("ČHMÚ"),
    forecast_days: 10,
    current: CurrentHandler::Native(super::chmi::current_weather),
    weather: WeatherHandler::OpenMeteoHourlyByDesign(super::chmi::weather),
    history: HistoryHandler::Native(super::chmi::history_day),
    alerts: AlertsHandler::MeteoAlarm,
    rain_nowcast: RainNowcastHandler::Simple(super::chmi::rain_nowcast),
    report: ReportHandler::Simple(super::chmi::report),
    radar: RadarHandler::National {
        frames: super::chmi::radar_frames,
        widget: Some(super::chmi::widget_radar_frames),
    },
    station_markers: StationMarkersHandler::Bbox(super::chmi::station_markers_in_bbox),
    ..ProviderSpec::new(
        super::ProviderId::Chmi,
        "chmi",
        "Czech Hydrometeorological Institute (ČHMÚ)",
    )
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_metadata_and_filters_czech_stations() {
        let env: Envelope =
            serde_json::from_str(include_str!("../../../../tests/fixtures/chmi_meta.json")).unwrap();
        let stations = parse_stations(&env.data.data);
        assert!(!stations.is_empty());
        assert!(stations.iter().all(|s| (48.3..=51.2).contains(&s.lat)));
        assert!(stations.iter().any(|s| s.name.contains("Praha")));
        assert!(!stations.iter().any(|s| s.name.contains("Reykjavik")));
    }

    #[test]
    fn parses_current_10m_latest_values() {
        let env: Envelope =
            serde_json::from_str(include_str!("../../../../tests/fixtures/chmi_10m.json")).unwrap();
        let mut table = env.data.data;
        // A sunny slot and a newer empty slot (must not erase the reading).
        for row in &mut table.values {
            if row[1] == "SSV10M" {
                row[3] = Value::from(300);
            }
        }
        table.values.push(vec![
            Value::from("0-20000-0-11406"),
            Value::from("T"),
            Value::from("2026-12-17T21:50:00Z"),
            Value::from(""),
            Value::from(""),
            Value::from(5),
        ]);
        let station = Station {
            wsi: "0-20000-0-11406".into(),
            name: "Cheb".into(),
            lat: 50.068,
            lon: 12.391,
            elevation: Some(483.0),
        };
        let current = parse_current(&table, &station, 1.0, 50.07, 12.39).unwrap();
        assert_eq!(current.weather.temperature, Some(0.6));
        assert!(current.weather.timestamp.ends_with("+01:00"), "{}", current.weather.timestamp);
        assert!(current.weather.wind_speed_10.unwrap() > 0.0);
        assert!(current.weather.pressure_msl.unwrap() > 990.0);
        assert!(current.weather.precipitation_60.is_some());
        assert_eq!(current.weather.visibility, None);
        assert_eq!(current.weather.sunshine_60, Some(30.0));
        assert_eq!(current.weather.condition.as_deref(), Some("dry"));
        assert!(current.weather.icon.as_deref().is_some_and(|i| i.starts_with("clear")));
    }

    #[test]
    fn drops_stale_elements_and_detects_empty_tables() {
        let env: Envelope =
            serde_json::from_str(include_str!("../../../../tests/fixtures/chmi_10m.json")).unwrap();
        let mut table = env.data.data;
        assert!(has_measurements(&table));
        assert!(!has_measurements(&Table::default()));
        let rain_only = Table {
            values: vec![vec![
                Value::from("0-20000-0-11406"),
                Value::from("SRA10M"),
                Value::from("2026-12-17T21:40:00Z"),
                Value::from(0.0),
            ]],
        };
        assert!(!has_measurements(&rain_only));
        // Reference T stays at 21:40Z; SSV10M from 20:50Z is 50 minutes old.
        for row in &mut table.values {
            if row[1] == "SSV10M" {
                row[2] = Value::from("2026-12-17T20:50:00Z");
                row[3] = Value::from(300);
            }
        }
        let station = Station {
            wsi: "0-20000-0-11406".into(),
            name: "Cheb".into(),
            lat: 50.068,
            lon: 12.391,
            elevation: Some(483.0),
        };
        let current = parse_current(&table, &station, 1.0, 50.07, 12.39).unwrap();
        assert_eq!(current.weather.sunshine_60, None);
        assert!(current.weather.temperature.is_some());
    }

    #[test]
    fn parses_temperature_wsi_metadata() {
        let env: Envelope =
            serde_json::from_str(include_str!("../../../../tests/fixtures/chmi_meta2.json")).unwrap();
        let wsis = parse_temperature_wsis(&env.data.data);
        assert!(wsis.contains("0-20000-0-11406"));
        assert!(!wsis.contains("0-203-0-41502109601"));
    }

    #[test]
    fn parses_daily_history_row() {
        let env: Envelope =
            serde_json::from_str(include_str!("../../../../tests/fixtures/chmi_daily.json")).unwrap();
        let resp = parse_daily_history(&env.data.data, "2026-12-15").unwrap();
        let day = &resp.daily[0];
        assert_eq!(day.date, "2026-12-15");
        assert!(day.tmin.is_some() && day.tmax.is_some());
        assert!(day.tmin.unwrap() <= day.tmax.unwrap());
    }

    #[test]
    fn parses_national_report_text_blocks() {
        let value: Value =
            serde_json::from_str(include_str!("../../../../tests/fixtures/chmi_report.json")).unwrap();
        let report = parse_report(&value).unwrap();
        assert_eq!(report.office, "ČHMÚ");
        assert!(!report.headline.is_empty());
        assert!(!report.forecasts.is_empty());
        assert!(report.issued.ends_with("+01:00"), "{}", report.issued);
    }

    #[test]
    fn parses_radar_palette_and_tar_frames() {
        let png = include_bytes!("../../../../tests/fixtures/chmi_radar.png");
        assert!(radar_overlay_from_png(png).is_some());
        // Palette colours map to increasing mm/h values.
        assert!(color_value(56, 0, 112).unwrap() < color_value(252, 0, 0).unwrap());
        let tar = include_bytes!("../../../../tests/fixtures/chmi_forecast.tar");
        let frames = parse_tar_frames(tar);
        assert!(!frames.is_empty());
        assert!(frames.windows(2).all(|w| w[0].0 <= w[1].0));
    }

    #[test]
    fn classifies_chmi_nowcast_from_past_and_forecast_samples() {
        let at = |s: &str| crate::api::parse_ts(s).unwrap();
        let now = at("2026-12-17T22:00:00Z").with_timezone(&Utc);
        let classify = |samples, now| {
            crate::radar::nowcast_from_samples_with_horizon(samples, now, 45, None)
        };
        let dry = vec![
            (at("2026-12-17T22:00:00Z"), 0),
            (at("2026-12-17T22:20:00Z"), 0),
            (at("2026-12-17T22:50:00Z"), 0),
        ];
        assert_eq!(classify(dry, now), Some(Nowcast::Dry));
        let raining = vec![
            (at("2026-12-17T22:00:00Z"), 5),
            (at("2026-12-17T22:20:00Z"), 0),
        ];
        match classify(raining, now) {
            Some(Nowcast::Raining { ends_at: Some(end) }) => {
                assert_eq!(end.with_timezone(&Utc), now + Duration::minutes(20));
            }
            other => panic!("expected raining nowcast, got {other:?}"),
        }
        let starting = vec![
            (at("2026-12-17T21:55:00Z"), 0),
            (at("2026-12-17T22:15:00Z"), 6),
            (at("2026-12-17T22:35:00Z"), 0),
        ];
        match classify(starting, now) {
            Some(Nowcast::Starting { starts_in_min, ends_at: Some(end) }) => {
                assert_eq!(starts_in_min, 15);
                assert_eq!(end.with_timezone(&Utc), now + Duration::minutes(35));
            }
            other => panic!("expected starting nowcast, got {other:?}"),
        }
        // A stale current frame cannot produce a nowcast.
        let stale = vec![(at("2026-12-17T21:40:00Z"), 0)];
        assert_eq!(classify(stale, now), None);
    }

    #[test]
    fn picks_latest_national_report_file() {
        let html = r#"<a href="web_pCR1tx_170315.json">x</a> 17-Dec-2026 03:28 1
            <a href="web_pCR1tx_172100.json">x</a> 17-Dec-2026 21:05 1
            <a href="web_pCR0tx_171600.json">x</a> 17-Dec-2026 16:04 1"#;
        assert_eq!(latest_report_href(html).as_deref(), Some("web_pCR1tx_172100.json"));
        // Same publication minute: web_pCR0tx (today) is listed first and wins.
        let same_minute = r#"<a href="web_pCR0tx_171600.json">x</a> 17-Dec-2026 16:04 1
            <a href="web_pCR1tx_171600.json">x</a> 17-Dec-2026 16:04 1"#;
        assert_eq!(latest_report_href(same_minute).as_deref(), Some("web_pCR0tx_171600.json"));
    }

    #[test]
    fn radar_jobs_sort_by_utc_across_dst_fallback() {
        let early = DateTime::parse_from_rfc3339("2026-10-25T00:30:00Z")
            .unwrap().with_timezone(&Utc);
        let late = DateTime::parse_from_rfc3339("2026-10-25T01:30:00Z")
            .unwrap().with_timezone(&Utc);
        let mut jobs = vec![RadarJob::Past(late), RadarJob::Past(early)];
        jobs.sort_by_key(RadarJob::time);
        assert_eq!(jobs[0].time(), early);
        assert_eq!(jobs[1].time(), late);
        // Both render as 02:30 local time; the UTC sort keeps them in order.
        assert_eq!(local_frame_ts(early, 50.0, 14.0), "2026-10-25T02:30:00+02:00");
        assert_eq!(local_frame_ts(late, 50.0, 14.0), "2026-10-25T02:30:00+01:00");
    }

    #[test]
    #[ignore = "network: live CHMI endpoints"]
    fn live_current_history_report_and_radar() {
        let current = current_weather(50.0755, 14.4378).expect("live current");
        assert!(current.weather.temperature.is_some());
        let history = history_day(50.0755, 14.4378, "2026-12-15").expect("live history");
        assert!(history.is_some_and(|w| !w.daily.is_empty()));
        // Brno's two nearest metadata stations are precipitation-only gauges.
        let brno = current_weather(49.1951, 16.6068).expect("live Brno current");
        assert!(brno.weather.temperature.is_some(), "Brno temperature");
        let brno_history = history_day(49.1951, 16.6068, "2026-12-15").expect("live Brno history");
        assert!(
            brno_history.is_some_and(|w| w.daily.first().is_some_and(|d| d.tmin.is_some())),
            "Brno history temperature"
        );
        assert!(report(50.0755, 14.4378).expect("live report").is_some());
        let frames = radar_frames(50.0755, 14.4378).expect("live radar");
        assert!(!frames.is_empty());
        assert!(frames.has_forecast, "forecast TAR frames present");
        let nowcast = rain_nowcast(50.0755, 14.4378, Utc::now()).expect("live nowcast");
        assert!(nowcast.is_some(), "nowcast from past + TAR frames");
    }
}