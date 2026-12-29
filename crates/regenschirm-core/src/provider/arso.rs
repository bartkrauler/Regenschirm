//! Slovenian Environment Agency (ARSO).
//!
//! Supplies XML station observations (`observation_si_latest.xml`), a 5-day
//! national XML daily forecast, seven regional XML text reports and one
//! SRD-3 rain-radar frame (PseudoCAPPI-like composite in ARSO's Lambert
//! projection, decoded to the shared palette). Warnings use the shared
//! MeteoAlarm Slovenia feed; the hourly forecast and optional day 6–10
//! extension use Open-Meteo and are credited separately.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, HorizonExtend, RadarHandler, ReportHandler, StationMarkersHandler, WeatherHandler};
use crate::api::{
    ApiResult, CurrentResponse, CurrentWeather, DailyForecast, WeatherResponse, WeatherSource,
};
use crate::provider::{ProviderId, cached_get_bytes, projection, to_local_dt, to_local_rfc3339};
use crate::radar::{RadarFrameData, RadarFrames, RadarOverlayImage, color_rgba_for};
use crate::report::{DwdReport, ReportForecast};
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, Utc};
use std::cmp::Ordering;
use std::time::Duration as StdDuration;

const OBS_URL: &str = "https://meteo.arso.gov.si/uploads/probase/www/observ/surface/text/sl/observation_si_latest.xml";
const NATIONAL_URL: &str = "https://meteo.arso.gov.si/uploads/probase/www/fproduct/text/sl/fcast_SLOVENIA_latest.xml";
const REGION_BASE: &str = "https://meteo.arso.gov.si/uploads/probase/www/fproduct/text/sl";
const RADAR_URL: &str = "https://meteo.arso.gov.si/uploads/probase/www/observ/radar/si0-rrg.srd";
const BODY_LIMIT: u64 = 2 * 1024 * 1024;
const RADAR_LIMIT: u64 = 1024 * 1024;
const RADAR_WEST: f64 = 12.0;
const RADAR_EAST: f64 = 17.5;
const RADAR_SOUTH: f64 = 44.65;
const RADAR_NORTH: f64 = 47.42;

const REGIONS: [(&str, &str, f64, f64); 7] = [
    ("GORISKA", "Goriška", 45.9, 13.7),
    ("GORENJSKA", "Gorenjska", 46.25, 14.15),
    ("OSREDNJESLOVENSKA", "Osrednjeslovenska", 46.0, 14.6),
    ("SAVINJSKA", "Savinjska", 46.22, 15.22),
    ("KOROSKA", "Koroška", 46.5, 15.0),
    ("PODRAVSKA", "Podravska", 46.48, 15.8),
    ("POMURSKA", "Pomurska", 46.7, 16.2),
];

fn text(block: &str, tag: &str) -> Option<String> {
    crate::provider::xml::text(block, tag)
}

fn f64_tag(block: &str, tag: &str) -> Option<f64> {
    text(block, tag)?.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

fn parse_utc_stamp(raw: &str) -> Option<DateTime<Utc>> {
    let clean = raw.trim().trim_end_matches(" UTC").trim();
    NaiveDateTime::parse_from_str(clean, "%d.%m.%Y %H:%M")
        .ok()
        .map(|naive| naive.and_utc())
}

/// Local CET/CEST stamps are only used for `.date_naive()`, so treating the
/// wall clock as UTC is sufficient here.
fn parse_local_stamp(raw: &str) -> Option<DateTime<Utc>> {
    let clean = raw.trim().trim_end_matches(" CET").trim_end_matches(" CEST").trim();
    NaiveDateTime::parse_from_str(clean, "%d.%m.%Y %H:%M")
        .ok()
        .map(|naive| naive.and_utc())
}

fn local_stamp(utc: DateTime<Utc>, lat: f64, lon: f64) -> String {
    to_local_dt(utc, ProviderId::Arso, lat, lon).to_rfc3339()
}

/// Map ARSO's icon name and Slovenian weather text (`dež` rain, `sneg` snow,
/// `nevihta` storm, `megla` fog, ...) to the canonical condition and icon.
fn condition_from_text(icon: &str, weather_short: &str, weather_long: &str, is_day: bool) -> (&'static str, &'static str) {
    let text = format!("{weather_short} {weather_long}").to_lowercase();
    let clear = if is_day { "clear-day" } else { "clear-night" };
    let partly = if is_day { "partly-cloudy-day" } else { "partly-cloudy-night" };
    if text.contains("dež") || text.contains("plohe") || text.contains("rosi") || text.contains("padavine") {
        if text.contains("sneg") { return ("snow", "snow"); }
        if text.contains("sodra") || text.contains("susnež") { return ("sleet", "sleet"); }
        if text.contains("toča") { return ("hail", "hail"); }
        return ("rain", "rain");
    }
    if text.contains("sneg") || text.contains("snežen") { return ("snow", "snow"); }
    if text.contains("nevihta") || text.contains("grme") || text.contains("blisk") { return ("thunderstorm", "thunderstorm"); }
    if text.contains("megla") { return ("fog", "fog"); }
    if text.contains("toča") { return ("hail", "hail"); }
    let icon = icon.to_lowercase();
    if icon == "fg" || icon.contains("fog") { return ("fog", "fog"); }
    if icon.contains("clear") || icon.contains("sunny") {
        return ("dry", clear);
    }
    if icon.contains("partly") || icon.contains("prev") || icon.contains("mostly") {
        return ("dry", partly);
    }
    if icon.contains("rain") { return ("rain", "rain"); }
    if icon.contains("snow") { return ("snow", "snow"); }
    ("dry", "cloudy")
}

// ---- current observations ----

struct ObsStation {
    long_name: String,
    lat: f64,
    lon: f64,
    altitude: Option<f64>,
    timestamp_utc: Option<DateTime<Utc>>,
    temp: Option<f64>,
    humidity: Option<f64>,
    dew_point: Option<f64>,
    pressure: Option<f64>,
    visibility: Option<f64>,
    wind_dir: Option<f64>,
    wind_ms: Option<f64>,
    wind_gust_ms: Option<f64>,
    condition: (&'static str, &'static str),
}

/// Parse `<metData>` observation blocks. Units differ per tag: `vis_value`
/// is km (converted to m), wind speed falls back from `ff_val_kmh` to m/s,
/// and only `msl` counts as pressure so station pressure `p` is ignored.
fn parse_obs(xml: &str) -> Vec<ObsStation> {
    let mut out = Vec::new();
    for block in crate::provider::xml::blocks(xml, "<metData>", "</metData>") {
        let (Some(lat), Some(lon)) = (f64_tag(block, "domain_lat"), f64_tag(block, "domain_lon")) else {
            continue;
        };
        let name = text(block, "domain_title").unwrap_or_default();
        let long_name = text(block, "domain_longTitle").unwrap_or_else(|| name.clone());
        let timestamp_utc = text(block, "valid_UTC")
            .or_else(|| text(block, "tsUpdated_UTC"))
            .and_then(|s| parse_utc_stamp(&s));
        let temp = f64_tag(block, "t").or_else(|| f64_tag(block, "t_degreesC"));
        let humidity = f64_tag(block, "rh");
        let dew_point = f64_tag(block, "td").or_else(|| super::dew_point_c(temp, humidity));
        let pressure = f64_tag(block, "msl");
        let visibility = f64_tag(block, "vis_value").filter(|v| *v > 0.0).map(|v| v * 1000.0);
        let wind_ms = f64_tag(block, "ff_val").or_else(|| f64_tag(block, "ff_val_kmh").map(|v| v / 3.6));
        let wind_gust_ms = f64_tag(block, "ffmax_val").or_else(|| f64_tag(block, "ffmax_val_kmh").map(|v| v / 3.6));
        let wind_dir = f64_tag(block, "dd_val");
        let icon = text(block, "nn_icon").unwrap_or_default();
        let nn_short = text(block, "nn_shortText").unwrap_or_default();
        let short = format!("{} {}", text(block, "wwsyn_shortText").unwrap_or_default(), nn_short);
        let long = text(block, "wwsyn_longText").unwrap_or_default();
        let ts_local = timestamp_utc
            .map(|t| local_stamp(t, lat, lon))
            .unwrap_or_else(|| Utc::now().to_rfc3339());
        let is_day = crate::provider::is_solar_day_ts(&ts_local, lon);
        let condition = condition_from_text(&icon, &short, &long, is_day);
        out.push(ObsStation {
            long_name,
            lat,
            lon,
            altitude: f64_tag(block, "domain_altitude"),
            timestamp_utc,
            temp,
            humidity,
            dew_point,
            pressure,
            visibility,
            wind_dir,
            wind_ms,
            wind_gust_ms,
            condition,
        });
    }
    out
}

fn fetch_obs_xml() -> ApiResult<String> {
    let bytes = cached_get_bytes(OBS_URL, &[], BODY_LIMIT, StdDuration::from_secs(300))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let xml = fetch_obs_xml()?;
    let stations = parse_obs(&xml);
    // Require at least one measurement and keep the station within 100 km.
    let capable = |s: &&ObsStation| s.temp.is_some() || s.humidity.is_some();
    let (dist, station) = stations
        .iter()
        .filter(capable)
        .map(|s| (crate::pollen::distance_km(lat, lon, s.lat, s.lon), s))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .ok_or_else(|| "no ARSO observation station nearby".to_string())?;
    if dist > 100.0 {
        return Err("ARSO station is too far away".to_string());
    }
    let timestamp = station
        .timestamp_utc
        .map(|t| local_stamp(t, lat, lon))
        .unwrap_or_else(|| Utc::now().to_rfc3339());
    let (condition, icon) = (
        Some(station.condition.0.to_string()),
        Some(station.condition.1.to_string()),
    );
    Ok(CurrentResponse {
        weather: CurrentWeather {
            timestamp,
            source_id: Some(1),
            icon,
            condition,
            temperature: station.temp,
            dew_point: station.dew_point,
            relative_humidity: station.humidity,
            pressure_msl: station.pressure,
            visibility: station.visibility,
            cloud_cover: None,
            precipitation_60: None,
            sunshine_60: None,
            solar_60: None,
            wind_speed_10: station.wind_ms.map(|v| v * 3.6),
            wind_direction_10: station.wind_dir,
            wind_gust_speed_10: station.wind_gust_ms.map(|v| v * 3.6),
        },
        sources: vec![WeatherSource {
            id: 1,
            station_name: Some(station.long_name.clone()),
            height: station.altitude,
            distance: Some(dist * 1000.0),
        }],
        fallback: false,
    })
}

// ---- forecast ----

fn parse_national_daily(xml: &str) -> Vec<DailyForecast> {
    let mut days = Vec::new();
    for (index, block) in crate::provider::xml::blocks(xml, "<metData>", "</metData>").into_iter().enumerate() {
        // Fall back to today + index when both timestamp tags are absent, so
        // the row keeps its position even from a malformed block.
        let day = text(block, "valid_UTC")
            .and_then(|s| parse_utc_stamp(&s))
            .map(|utc| utc.date_naive())
            .or_else(|| {
                text(block, "valid")
                    .and_then(|s| parse_local_stamp(&s))
                    .map(|utc| utc.date_naive())
            })
            .or_else(|| Some(Utc::now().date_naive() + Duration::days(index as i64)));
        let Some(date) = day else { continue };
        let tmin = f64_tag(block, "tn").or_else(|| f64_tag(block, "tn_degreesC"));
        let tmax = f64_tag(block, "tx").or_else(|| f64_tag(block, "tx_degreesC"));
        let icon_name = text(block, "nn_icon").unwrap_or_default();
        let nn_short = text(block, "nn_shortText").unwrap_or_default();
        let short = format!("{} {}", text(block, "wwsyn_shortText").unwrap_or_default(), nn_short);
        let long = text(block, "wwsyn_longText").unwrap_or_default();
        // Daily rows carry no day/night split; use daytime icons.
        let (condition, icon) = condition_from_text(&icon_name, &short, &long, true);
        days.push(DailyForecast {
            date: date.to_string(),
            tmin,
            tmax,
            precipitation: None,
            precipitation_q10: None,
            precipitation_q90: None,
            sunshine_min: None,
            icon: Some(icon.to_string()),
            condition: Some(condition.to_string()),
        });
    }
    days.sort_by(|a, b| a.date.cmp(&b.date));
    days
}

fn fetch_national_daily() -> ApiResult<Vec<DailyForecast>> {
    let bytes = cached_get_bytes(NATIONAL_URL, &[], BODY_LIMIT, StdDuration::from_secs(900))?;
    let xml = String::from_utf8_lossy(&bytes).into_owned();
    let days = parse_national_daily(&xml);
    if days.is_empty() {
        return Err("ARSO national forecast is empty".to_string());
    }
    Ok(days)
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let daily = fetch_national_daily()?;
    // A failed Open-Meteo hourly call must not throw away the national daily list.
    let mut resp = crate::provider::open_meteo::weather(lat, lon).unwrap_or(WeatherResponse {
        weather: Vec::new(),
        fallback: false,
        days4_10_open_meteo: false,
        daily: Vec::new(),
        hourly_open_meteo: false,
        confidence: Vec::new(),
        confidence_open_meteo: false,
    });
    // Only credit Open-Meteo hourly when it actually produced records; the
    // national daily list replaces whatever Open-Meteo returned.
    resp.hourly_open_meteo = !resp.weather.is_empty();
    resp.daily = daily;
    Ok(resp)
}

/// Append Open-Meteo's days after the five-day national horizon when the
/// user enabled the 10-day extension.
pub(crate) fn extend_horizon(mut response: WeatherResponse, _lat: f64, _lon: f64) -> WeatherResponse {
    let last_national = response
        .daily
        .iter()
        .filter_map(|d| NaiveDate::parse_from_str(&d.date, "%Y-%m-%d").ok())
        .max()
        .or_else(|| {
            response
                .weather
                .iter()
                .filter_map(|r| crate::api::parse_ts(&r.timestamp).map(|t| t.date_naive()))
                .max()
        });
    let Some(last_national) = last_national else { return response };
    let mut added = false;
    for day in crate::daily::aggregate(&response.weather) {
        if day.date <= last_national {
            continue;
        }
        let icon = day.icon.clone();
        response.daily.push(DailyForecast {
            date: day.date.to_string(),
            tmin: day.tmin,
            tmax: day.tmax,
            precipitation: day.precip_known.then_some(day.precip_sum),
            precipitation_q10: None,
            precipitation_q90: None,
            sunshine_min: day.sunshine_min,
            icon: icon.clone(),
            condition: super::condition_from_icon(icon.as_deref()),
        });
        added = true;
        if response.daily.len() >= 10 {
            break;
        }
    }
    if added {
        response.daily.sort_by(|a, b| a.date.cmp(&b.date));
        response.days4_10_open_meteo = true;
    }
    response
}

// ---- regional text report ----

pub fn region_for(lat: f64, lon: f64) -> (&'static str, &'static str, f64, f64) {
    REGIONS
        .iter()
        .map(|(key, name, r_lat, r_lon)| {
            (crate::pollen::distance_km(lat, lon, *r_lat, *r_lon), *key, *name, *r_lat, *r_lon)
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, key, name, r_lat, r_lon)| (key, name, r_lat, r_lon))
        // `REGIONS` is never empty; index 2 (central Slovenia) is the neutral fallback.
        .unwrap_or(REGIONS[2])
}

fn region_url(region: &str) -> String {
    format!("{REGION_BASE}/fcast_SI_{region}_latest.xml")
}

/// Canonicalise the Slovenian daypart names used in regional XML titles.
fn daypart_label(raw: &str) -> &'static str {
    match raw.trim().to_lowercase().as_str() {
        "zjutraj" => "zjutraj",
        "dopoldne" => "dopoldne",
        "popoldne" => "popoldne",
        "zvečer" | "zvecer" => "zvečer",
        "ponoči" | "ponoci" | "noč" | "noc" => "ponoči",
        _ => "",
    }
}

/// Regional XML report: issued time and headline come from the first block,
/// and each block becomes one day/daypart forecast row. Wind/temperature are
/// appended as short text so the shared report view needs no schema changes.
fn parse_region_report(xml: &str, region_key: &str, region_name: &str) -> Option<DwdReport> {
    let mut forecasts = Vec::new();
    let mut area_name = region_name.to_string();
    let mut issued = String::new();
    let mut headline = String::new();
    let mut synoptic = Vec::new();
    for block in crate::provider::xml::blocks(xml, "<metData>", "</metData>") {
        let long_title = text(block, "domain_longTitle")
            .or_else(|| text(block, "domain_title"))
            .unwrap_or_default();
        if !long_title.trim().is_empty() {
            area_name = long_title.clone();
        }
        if issued.is_empty()
            && let Some(raw) = text(block, "tsUpdated_UTC").or_else(|| text(block, "tsValid_issued_UTC")) {
                issued = parse_utc_stamp(&raw)
                    .map(|utc| {
                        let offset = crate::provider::local_offset(ProviderId::Arso, 46.0, 14.5, utc);
                        utc.with_timezone(&offset).to_rfc3339()
                    })
                    .unwrap_or(raw);
            }
        if headline.is_empty()
            && let Some(h) = text(block, "nn_shortText").filter(|s| !s.trim().is_empty()) {
                headline = format!("{long_title}: {}", h.trim());
            }
        let date = text(block, "valid_UTC")
            .and_then(|s| parse_utc_stamp(&s))
            .map(|t| t.date_naive())
            .or_else(|| {
                text(block, "valid")
                    .and_then(|s| parse_local_stamp(&s))
                    .map(|t| t.date_naive())
            });
        let daypart = text(block, "valid_daypart").map(|s| daypart_label(&s)).unwrap_or("");
        let title = match (date, daypart.is_empty()) {
            (Some(d), true) => d.format("%d.%m.%Y").to_string(),
            (Some(d), false) => format!("{} {}", d.format("%d.%m.%Y"), daypart),
            (None, _) => "Napoved".to_string(),
        };
        let nn = text(block, "nn_shortText").unwrap_or_default();
        let ww = text(block, "wwsyn_longText")
            .or_else(|| text(block, "wwsyn_shortText"))
            .unwrap_or_default();
        let temp = f64_tag(block, "t").or_else(|| f64_tag(block, "t_degreesC"));
        let wind = f64_tag(block, "ff_value_kmh").or_else(|| f64_tag(block, "ff_maximum_kmh"));
        let mut parts = Vec::new();
        if !nn.trim().is_empty() { parts.push(nn.trim().to_string()); }
        if !ww.trim().is_empty() && !nn.to_lowercase().contains(&ww.to_lowercase()) {
            parts.push(ww.trim().to_string());
        }
        if let Some(t) = temp {
            parts.push(format!("{} °C", t.round() as i64));
        }
        if let Some(w) = wind {
            parts.push(format!("veter {} km/h", w.round() as i64));
        }
        let description = parts.join(", ");
        if !description.is_empty() {
            forecasts.push(ReportForecast { title, text: description.clone() });
            if synoptic.is_empty() {
                synoptic.push(format!("{region_name}: {description}"));
            }
        }
    }
    if forecasts.is_empty() {
        return None;
    }
    if headline.is_empty() {
        headline = format!("Vremenska napoved – {region_name}");
    }
    Some(DwdReport {
        region: region_key.to_string(),
        area_name,
        office: "ARSO".to_string(),
        issued,
        headline,
        synoptic: synoptic.join("\n\n"),
        warn_short: String::new(),
        warn_medium: String::new(),
        forecasts,
    })
}

pub fn report(lat: f64, lon: f64) -> ApiResult<Option<DwdReport>> {
    let (key, name, _, _) = region_for(lat, lon);
    let url = region_url(key);
    let bytes = cached_get_bytes(&url, &[], BODY_LIMIT, StdDuration::from_secs(900))?;
    let xml = String::from_utf8_lossy(&bytes).into_owned();
    Ok(parse_region_report(&xml, key, name))
}

// ---- radar (SRD-3) ----

struct SrdHeader {
    nx: usize,
    ny: usize,
    offset: i32,
    start: f64,
    slope: f64,
    nodata: u8,
    time_utc: DateTime<Utc>,
}

/// SRD-3 is a small text-header binary grid: ASCII `key value` header lines
/// until `DATA`, followed by `ny` lines of `nx` one-byte codes (row 0 north).
/// `offset`, `start` and `slope` define how codes map to rain rate.
fn parse_srd(bytes: &[u8]) -> ApiResult<(SrdHeader, Vec<u8>)> {
    let mut pos = 0usize;
    let mut nx = 0usize;
    let mut ny = 0usize;
    let mut offset = 64i32;
    let mut start = -8.0f64;
    let mut slope = 2.0f64;
    let mut nodata = 126u8;
    let mut time_utc = Utc::now();
    let mut data_start = None;
    while pos < bytes.len() {
        let end = bytes[pos..].iter().position(|&b| b == b'\n').map(|i| pos + i).unwrap_or(bytes.len());
        let line = String::from_utf8_lossy(&bytes[pos..end]);
        let line = line.trim();
        if line == "DATA" {
            data_start = Some((end + 1).min(bytes.len()));
            break;
        }
        let mut parts = line.split_whitespace();
        match parts.next().unwrap_or("") {
            "ncell" => {
                nx = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                ny = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            }
            "offset" => offset = parts.next().and_then(|v| v.parse().ok()).unwrap_or(64),
            "start" => start = parts.next().and_then(|v| v.parse().ok()).unwrap_or(-8.0),
            "slope" => slope = parts.next().and_then(|v| v.parse().ok()).unwrap_or(2.0),
            "nodata" => nodata = parts.next().and_then(|v| v.parse().ok()).unwrap_or(126),
            "time" => {
                let vals: Vec<i32> = parts.filter_map(|v| v.parse().ok()).collect();
                if vals.len() >= 5
                    && let Some(naive) = NaiveDate::from_ymd_opt(vals[0], vals[1] as u32, vals[2] as u32)
                        .and_then(|d| d.and_hms_opt(vals[3] as u32, vals[4] as u32, 0))
                    {
                        time_utc = naive.and_utc();
                    }
            }
            _ => {}
        }
        pos = end + 1;
    }
    let Some(data_start) = data_start else {
        return Err("SRD-3 header has no DATA marker".to_string());
    };
    if nx == 0 || ny == 0 || nx > 1024 || ny > 1024 {
        return Err("SRD-3 header has invalid ncell".to_string());
    }
    let mut values = Vec::with_capacity(nx * ny);
    let mut count = 0usize;
    for line in bytes[data_start..].split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.len() < nx {
            continue;
        }
        for &code in &line[..nx] {
            values.push(code);
        }
        count += 1;
        if count == ny {
            break;
        }
    }
    if values.len() != nx * ny {
        return Err(format!("SRD-3 grid has {} cells, expected {}", values.len(), nx * ny));
    }
    Ok((
        SrdHeader { nx, ny, offset, start, slope, nodata, time_utc },
        values,
    ))
}

/// Decode one SRD code to the shared Regenschirm palette units (0.12 mm/h
/// steps); nodata or below-threshold codes become 0 (transparent).
fn srd_grid_value(header: &SrdHeader, code: u8) -> i16 {
    if code == header.nodata {
        return 0;
    }
    let level = code as i32 - header.offset;
    if level <= 0 {
        return 0;
    }
    let dbr = header.start + header.slope * level as f64;
    let mmh = 10f64.powf(dbr / 10.0);
    ((mmh / 0.12).round() as i16).max(1)
}

/// Resample the SRD grid onto a Web-Mercator overlay. Each output pixel is
/// converted back to WGS84 and then projected into ARSO's Lambert grid via
/// `projection::arso_lcc_km`; note that SRD rows run north to south.
fn srd_overlay(header: &SrdHeader, values: &[u8]) -> Option<RadarOverlayImage> {
    let max_dim = 512u32;
    let width = max_dim;
    let x_span = (RADAR_EAST - RADAR_WEST) / 360.0;
    let y_north = crate::radar::mercator_xy(RADAR_NORTH, 0.0).1;
    let y_south = crate::radar::mercator_xy(RADAR_SOUTH, 0.0).1;
    let y_span = y_south - y_north;
    if x_span.partial_cmp(&0.0) != Some(Ordering::Greater)
        || y_span.partial_cmp(&0.0) != Some(Ordering::Greater)
    {
        return None;
    }
    let height = ((width as f64 * y_span / x_span).round() as u32).clamp(1, max_dim);
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    for py in 0..height {
        let my = y_north + (py as f64 + 0.5) / height as f64 * y_span;
        let lat = (std::f64::consts::PI * (1.0 - 2.0 * my)).sinh().atan().to_degrees();
        for px in 0..width {
            let lon = RADAR_WEST + (px as f64 + 0.5) / width as f64 * (RADAR_EAST - RADAR_WEST);
            let (x, y) = projection::arso_lcc_km(lat, lon);
            let col = (x + (header.nx - 1) as f64 / 2.0).round() as i64;
            // SRD-3 rows run north to south (row 0 = north).
            let row = ((header.ny - 1) as f64 / 2.0 - y).round() as i64;
            if col < 0 || row < 0 || col >= header.nx as i64 || row >= header.ny as i64 {
                continue;
            }
            let code = values[row as usize * header.nx + col as usize];
            let value = srd_grid_value(header, code);
            if value > 0 {
                let off = ((py * width + px) * 4) as usize;
                rgba[off..off + 4].copy_from_slice(&color_rgba_for(value));
            }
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

pub fn radar_frames(lat: f64, lon: f64) -> ApiResult<RadarFrames> {
    // ARSO publishes only the latest composite, refreshed every 5 minutes.
    let bytes = cached_get_bytes(RADAR_URL, &[], RADAR_LIMIT, StdDuration::from_secs(60))?;
    let (header, values) = parse_srd(&bytes)?;
    let overlay = srd_overlay(&header, &values)
        .ok_or_else(|| "ARSO radar overlay could not be built".to_string())?;
    let timestamp = to_local_rfc3339(
        &header.time_utc.to_rfc3339(),
        ProviderId::Arso,
        lat,
        lon,
    );
    Ok(RadarFrames {
        frames: vec![(timestamp, RadarFrameData::Overlay(overlay))],
        has_forecast: false,
        quota: None,
    })
}

/// ARSO observation stations as map markers.
pub fn station_markers_in_bbox(_north: f64, _south: f64, _west: f64, _east: f64) -> ApiResult<Vec<crate::stations::StationMarker>> {
    let xml = fetch_obs_xml()?;
    Ok(parse_obs(&xml)
        .into_iter()
        .map(|s| crate::stations::StationMarker {
            id: format!("arso:{:.4},{:.4}", s.lat, s.lon),
            name: s.long_name,
            lat: s.lat,
            lon: s.lon,
            elevation_m: s.altitude.filter(|h| h.is_finite()),
        })
        .collect())
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["SI"],
    tz: TzRule::EuDst(60),
    base_credits: &[("ARSO (CC BY 4.0)", "https://meteo.arso.gov.si")],
    forecast_days: 5,
    horizon_extend: HorizonExtend::Custom(super::arso::extend_horizon),
    current: CurrentHandler::Native(super::arso::current_weather),
    weather: WeatherHandler::Native(super::arso::weather),
    alerts: AlertsHandler::MeteoAlarm,
    radar: RadarHandler::National {
        frames: super::arso::radar_frames,
        widget: None,
    },
    report: ReportHandler::Simple(super::arso::report),
    station_markers: StationMarkersHandler::Bbox(super::arso::station_markers_in_bbox),
    ..ProviderSpec::new(
        super::ProviderId::Arso,
        "arso",
        "Slovenian Environment Agency (ARSO)",
    )
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_observations_fixture() {
        let xml = include_str!("../../../../tests/fixtures/arso_obs.xml");
        let stations = parse_obs(xml);
        assert_eq!(stations.len(), 4);
        let nova = stations.iter().find(|s| s.long_name.contains("Bilje")).unwrap();
        assert_eq!(nova.temp, Some(8.0));
        assert_eq!(nova.humidity, Some(97.0));
        assert_eq!(nova.wind_ms, Some(0.5));
        assert_eq!(nova.condition.0, "dry");
    }

    #[test]
    fn parses_national_daily_and_region_report() {
        let xml = include_str!("../../../../tests/fixtures/arso_national.xml");
        let days = parse_national_daily(xml);
        assert_eq!(days.len(), 5);
        assert_eq!(days[0].date, "2026-12-17");
        assert_eq!(days[0].tmin, Some(2.0));
        assert_eq!(days[0].tmax, Some(8.0));
        let region = include_str!("../../../../tests/fixtures/arso_region.xml");
        let report = parse_region_report(region, "OSREDNJESLOVENSKA", "Osrednjeslovenska").unwrap();
        assert_eq!(report.office, "ARSO");
        assert!(!report.headline.is_empty());
        assert_eq!(report.forecasts.len(), 3);
        assert!(crate::api::parse_ts(&report.issued).is_some(), "{}", report.issued);
        assert_eq!(region_for(46.0569, 14.5058).0, "OSREDNJESLOVENSKA");
        assert_eq!(region_for(45.548, 13.73).0, "GORISKA");
    }

    #[test]
    fn parses_srd_header_and_builds_overlay() {
        let bytes = include_bytes!("../../../../tests/fixtures/arso_radar.srd");
        let (header, values) = parse_srd(bytes).unwrap();
        assert_eq!((header.nx, header.ny), (401, 301));
        assert_eq!(header.time_utc.to_rfc3339(), "2026-12-17T22:20:00+00:00");
        assert_eq!(srd_grid_value(&header, 64), 0);
        assert_eq!(srd_grid_value(&header, 126), 0);
        assert!(srd_grid_value(&header, 65) > 0);
        let overlay = srd_overlay(&header, &values).unwrap();
        assert!(overlay.rgba.as_chunks::<4>().0.iter().any(|p| p[3] > 0));
    }

    #[test]
    fn srd_overlay_keeps_north_at_the_top() {
        let header = SrdHeader {
            nx: 401,
            ny: 301,
            offset: 64,
            start: -8.0,
            slope: 2.0,
            nodata: 126,
            time_utc: Utc::now(),
        };
        let mut values = vec![64u8; 401 * 301];
        // Row 20 is near the northern edge (y = +130 km) in SRD-3's
        // north-to-south row order (row 0 = north).
        for row in 18..=22 {
            for col in 198..=202 {
                values[row * 401 + col] = 79;
            }
        }
        let overlay = srd_overlay(&header, &values).unwrap();
        let width = overlay.width as usize;
        let height = overlay.height as usize;
        let alpha_at = |px: usize, py: usize| overlay.rgba[(py * width + px) * 4 + 3];
        let top_has_data = (0..height / 2)
            .any(|py| (0..width).any(|px| alpha_at(px, py) > 0));
        let bottom_has_data = (height / 2..height)
            .any(|py| (0..width).any(|px| alpha_at(px, py) > 0));
        assert!(top_has_data, "northern echo must appear in the top half");
        assert!(!bottom_has_data, "northern echo must not appear in the bottom half");
    }

    #[test]
    fn parses_condition_texts() {
        assert_eq!(condition_from_text("overcast", "dež", "dežuje", true), ("rain", "rain"));
        assert_eq!(condition_from_text("overcast", "sneg", "sneži", true), ("snow", "snow"));
        assert_eq!(condition_from_text("partlyCloudy", "", "", true), ("dry", "partly-cloudy-day"));
        assert_eq!(condition_from_text("overcast", "megla", "", true), ("fog", "fog"));
        assert_eq!(condition_from_text("FG", "", "", true), ("fog", "fog"));
    }

    #[test]
    fn missing_msl_leaves_pressure_empty_instead_of_station_pressure() {
        let xml = r#"<metData><domain_title>KREDARICA</domain_title><domain_lat>46.3794</domain_lat><domain_lon>13.8539</domain_lon><valid_UTC>17.12.2026 22:00 UTC</valid_UTC><t>8</t><p>748</p></metData>"#;
        let stations = parse_obs(xml);
        assert_eq!(stations.len(), 1);
        assert_eq!(stations[0].pressure, None);
    }

    #[test]
    #[ignore = "network: live ARSO endpoints"]
    fn live_current_forecast_report_and_radar() {
        let current = current_weather(46.0569, 14.5058).expect("live current");
        assert!(current.weather.temperature.is_some());
        let weather = weather(46.0569, 14.5058).expect("live forecast");
        assert_eq!(weather.daily.len(), 5);
        assert!(weather.hourly_open_meteo);
        let extended = extend_horizon(weather, 46.0569, 14.5058);
        assert_eq!(extended.daily.len(), 10);
        assert!(extended.days4_10_open_meteo);
        assert!(report(46.0569, 14.5058).expect("live report").is_some());
        let frames = radar_frames(46.0569, 14.5058).expect("live radar");
        assert!(!frames.is_empty());
    }
}