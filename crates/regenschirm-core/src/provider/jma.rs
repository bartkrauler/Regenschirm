//! Japan Meteorological Agency (JMA) high-resolution precipitation nowcast,
//! AMeDAS station observations, 7-day forecasts, text overview and warnings.
//!
//! Radar uses JMA's public nowcast tiles (`surf/hrpns`): 5-minute analyses
//! (N1) plus 5..60-minute forecasts (N2) stitched 2x2 from even slippy zooms.
//! Observations (`bosai/amedas`), weekly forecasts (`bosai/forecast`),
//! overview text and warnings (`bosai/warning`) are published under Japan's
//! Public Data License 1.0 (`出典：気象庁`). Hourly curves and ERA5 history
//! come from Open-Meteo.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, HistoryHandler, RadarHandler, RainNowcastHandler, ReportHandler, StationMarkersHandler, WeatherHandler};
use crate::api::{
    Alert, AlertSource, AlertsResponse, ApiResult, CurrentResponse, CurrentWeather, DailyForecast,
    WeatherResponse, WeatherSource,
};
use crate::provider::{cached_get_bytes, finite_f64, limit_radar_frames, map_ordered, ProviderId};
use crate::radar::{
    Nowcast, RadarFrameData, RadarFrames, RadarOverlayImage, WIDGET_FALLBACK_5MIN,
    WidgetRadarRequest, color_rgba_for, decode_png_rgba,
};
use crate::report::DwdReport;
use chrono::{DateTime, FixedOffset, NaiveDateTime, Utc};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration as StdDuration, Instant};

const BASE: &str = "https://www.jma.go.jp/bosai/jmatile/data/nowc";
const BOSAI: &str = "https://www.jma.go.jp/bosai";
const INDEX_TTL: StdDuration = StdDuration::from_secs(120);
const TILE_TTL: StdDuration = StdDuration::from_secs(600);
/// JMA stamps are UTC; Japan local time is a fixed UTC+9 (no DST).
const JST: i32 = 9 * 3600;

/// Offline fallback when the dynamic office index cannot be fetched.
const FALLBACK_OFFICES: &[(&str, &str, &str, f64, f64)] = &[
    ("016000", "Sapporo", "016010", 43.0621, 141.3544),
    ("040000", "Sendai", "040010", 38.2682, 140.8694),
    ("130000", "Tokyo", "130010", 35.6762, 139.6503),
    ("140000", "Yokohama", "140010", 35.4437, 139.6380),
    ("150000", "Niigata", "150010", 37.9162, 139.0364),
    ("170000", "Kanazawa", "170010", 36.5613, 136.6562),
    ("230000", "Nagoya", "230010", 35.1815, 136.9066),
    ("260000", "Kyoto", "260010", 35.0116, 135.7681),
    ("270000", "Osaka", "270000", 34.6937, 135.5023),
    ("280000", "Kobe", "280010", 34.6901, 135.1955),
    ("340000", "Hiroshima", "340010", 34.3853, 132.4553),
    ("390000", "Kochi", "390010", 33.5597, 133.5311),
    ("400000", "Fukuoka", "400010", 33.5902, 130.4017),
    ("460100", "Kagoshima", "460010", 31.5966, 130.5571),
    ("471000", "Naha", "471010", 26.2124, 127.6809),
];

#[derive(Clone, Debug, PartialEq)]
struct JmaOfficeArea {
    office_code: String,
    forecast_code: String,
    name: String,
    class10: String,
    amedas: Vec<String>,
    points: Vec<(f64, f64)>,
}

fn forecast_office_code(office_code: &str) -> &str {
    match office_code {
        "014030" => "014100",
        "460040" => "460100",
        other => other,
    }
}

#[derive(Deserialize)]
struct JmaAreaRoot {
    #[serde(default)]
    offices: HashMap<String, JmaOfficeMeta>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JmaOfficeMeta {
    #[serde(default)]
    en_name: String,
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct JmaForecastAreaEntry {
    #[serde(default)]
    class10: String,
    #[serde(default)]
    amedas: Vec<String>,
}

fn is_ascii_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn amedas_coords(station: &AmedasStation) -> Option<(f64, f64)> {
    if station.lat.len() != 2 || station.lon.len() != 2 {
        return None;
    }
    let lat = station.lat[0] + station.lat[1] / 60.0;
    let lon = station.lon[0] + station.lon[1] / 60.0;
    (lat.is_finite() && lon.is_finite()).then_some((lat, lon))
}

fn parse_office_areas(
    area_json: &[u8],
    forecast_area_json: &[u8],
    stations: &HashMap<String, AmedasStation>,
) -> Option<Vec<JmaOfficeArea>> {
    let area: JmaAreaRoot = serde_json::from_slice(area_json).ok()?;
    let forecast_areas: HashMap<String, Vec<JmaForecastAreaEntry>> =
        serde_json::from_slice(forecast_area_json).ok()?;
    let mut out = Vec::new();
    for (office_code, entries) in forecast_areas {
        if !is_ascii_digits(&office_code) {
            continue;
        }
        let meta = area.offices.get(&office_code);
        let name = meta
            .and_then(|m| {
                let en = m.en_name.trim();
                (!en.is_empty()).then(|| en.to_string()).or_else(|| {
                    let ja = m.name.trim();
                    (!ja.is_empty()).then(|| ja.to_string())
                })
            })
            .unwrap_or_else(|| office_code.clone());
        for entry in entries {
            if !is_ascii_digits(&entry.class10) {
                continue;
            }
            let stations_with_coords: Vec<(String, (f64, f64))> = entry
                .amedas
                .iter()
                .filter_map(|id| {
                    let coords = amedas_coords(stations.get(id)?)?;
                    Some((id.clone(), coords))
                })
                .collect();
            if stations_with_coords.is_empty() {
                continue;
            }
            let amedas = stations_with_coords.iter().map(|(id, _)| id.clone()).collect();
            let points = stations_with_coords.into_iter().map(|(_, c)| c).collect();
            out.push(JmaOfficeArea {
                office_code: office_code.clone(),
                forecast_code: forecast_office_code(&office_code).to_string(),
                name: name.clone(),
                class10: entry.class10,
                amedas,
                points,
            });
        }
    }
    out.sort_by(|a, b| {
        a.office_code.cmp(&b.office_code).then_with(|| a.class10.cmp(&b.class10))
    });
    (!out.is_empty()).then_some(out)
}

type OfficeAreaCache = Option<(Instant, StdDuration, Vec<JmaOfficeArea>)>;
static OFFICE_AREAS: OnceLock<Mutex<OfficeAreaCache>> = OnceLock::new();
const OFFICE_CACHE_TTL: StdDuration = StdDuration::from_secs(24 * 3600);
const OFFICE_RETRY_TTL: StdDuration = StdDuration::from_secs(600);

fn fetch_office_areas() -> Option<Vec<JmaOfficeArea>> {
    let area = cached_get_bytes(
        &format!("{BOSAI}/common/const/area.json"),
        &[],
        1024 * 1024,
        OFFICE_CACHE_TTL,
    ).ok()?;
    let forecast_area = cached_get_bytes(
        &format!("{BOSAI}/forecast/const/forecast_area.json"),
        &[],
        256 * 1024,
        OFFICE_CACHE_TTL,
    ).ok()?;
    let stations = amedas_stations().ok()?;
    parse_office_areas(&area, &forecast_area, &stations)
}

fn office_areas() -> Vec<JmaOfficeArea> {
    refresh_office_areas(OFFICE_AREAS.get_or_init(|| Mutex::new(None)), fetch_office_areas)
}

fn refresh_office_areas(
    cell: &Mutex<OfficeAreaCache>,
    fetch: impl FnOnce() -> Option<Vec<JmaOfficeArea>>,
) -> Vec<JmaOfficeArea> {
    if let Some((at, ttl, areas)) = cell.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && at.elapsed() < *ttl {
            return areas.clone();
        }
    let (areas, ttl) = match fetch() {
        Some(areas) => (areas, OFFICE_CACHE_TTL),
        None => {
            let prev = cell
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .map(|(_, _, areas)| areas.clone());
            (prev.unwrap_or_else(fallback_areas), OFFICE_RETRY_TTL)
        }
    };
    *cell.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), ttl, areas.clone()));
    areas
}

fn nearest_in(areas: &[JmaOfficeArea], lat: f64, lon: f64) -> Option<JmaOfficeArea> {
    // shortcut: nearest AMeDAS station can cross prefecture borders (e.g. Kitakyushu -> Shimonoseki/Yamaguchi); upgrade to JMA area polygons or the reverse-geocoded prefecture if that matters.
    areas
        .iter()
        .map(|area| {
            let dist = area
                .points
                .iter()
                .map(|&(pt_lat, pt_lon)| crate::pollen::distance_km(lat, lon, pt_lat, pt_lon))
                .fold(f64::INFINITY, f64::min);
            (dist, area)
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, area)| area.clone())
}

fn fallback_areas() -> Vec<JmaOfficeArea> {
    FALLBACK_OFFICES
        .iter()
        .map(|&(office_code, name, class10, lat, lon)| JmaOfficeArea {
            office_code: office_code.to_string(),
            forecast_code: forecast_office_code(office_code).to_string(),
            name: name.to_string(),
            class10: class10.to_string(),
            amedas: Vec::new(),
            points: vec![(lat, lon)],
        })
        .collect()
}

fn nearest_office(lat: f64, lon: f64) -> JmaOfficeArea {
    nearest_in(&office_areas(), lat, lon).unwrap_or_else(|| fallback_areas().remove(0))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AmedasStation {
    #[serde(default)]
    en_name: String,
    #[serde(default)]
    lat: Vec<f64>,
    #[serde(default)]
    lon: Vec<f64>,
}

fn amedas_stations() -> ApiResult<HashMap<String, AmedasStation>> {
    let bytes = cached_get_bytes(
        &format!("{BOSAI}/amedas/const/amedastable.json"),
        &[],
        2 * 1024 * 1024,
        StdDuration::from_secs(24 * 3600),
    )?;
    serde_json::from_slice(&bytes).map_err(|e| format!("JMA amedastable: {e}"))
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AmedasReading {
    #[serde(default)]
    temp: Option<Vec<serde_json::Value>>,
    #[serde(default)]
    humidity: Option<Vec<serde_json::Value>>,
    #[serde(default)]
    normal_pressure: Option<Vec<serde_json::Value>>,
    #[serde(default)]
    pressure: Option<Vec<serde_json::Value>>,
    #[serde(default)]
    precipitation1h: Option<Vec<serde_json::Value>>,
    #[serde(default)]
    wind: Option<Vec<serde_json::Value>>,
    #[serde(default)]
    wind_direction: Option<Vec<serde_json::Value>>,
    #[serde(default)]
    sun1h: Option<Vec<serde_json::Value>>,
}

fn amedas_num(field: &Option<Vec<serde_json::Value>>) -> Option<f64> {
    field.as_ref()?.first()?.as_f64().filter(|v| v.is_finite())
}

fn amedas_wind_deg(raw: Option<f64>) -> Option<f64> {
    raw.filter(|d| (1.0..=16.0).contains(d))
        .map(|d| (d * 22.5) % 360.0)
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let fetch = || -> ApiResult<CurrentResponse> {
        let stations = amedas_stations()?;
        let mut ordered: Vec<(f64, String, String)> = stations
            .into_iter()
            .filter_map(|(id, s)| {
                let (sla, slo) = amedas_coords(&s)?;
                Some((crate::pollen::distance_km(lat, lon, sla, slo), id, s.en_name))
            })
            .filter(|(d, _, _)| *d <= 80.0)
            .collect();
        ordered.sort_by(|a, b| a.0.total_cmp(&b.0));

        let t_bytes = cached_get_bytes(
            &format!("{BOSAI}/amedas/data/latest_time.txt"),
            &[],
            1024,
            StdDuration::from_secs(300),
        )?;
        let iso = String::from_utf8_lossy(&t_bytes).trim().to_string();
        let dt = DateTime::parse_from_rfc3339(&iso).map_err(|e| format!("JMA latest_time: {e}"))?;
        let stamp = dt.format("%Y%m%d%H%M%S").to_string();
        let map_bytes = cached_get_bytes(
            &format!("{BOSAI}/amedas/data/map/{stamp}.json"),
            &[],
            4 * 1024 * 1024,
            StdDuration::from_secs(300),
        )?;
        let map: HashMap<String, AmedasReading> =
            serde_json::from_slice(&map_bytes).map_err(|e| format!("JMA amedas map: {e}"))?;

        for (_, id, name) in ordered.into_iter().take(10) {
            let Some(r) = map.get(&id) else { continue };
            let temp = amedas_num(&r.temp);
            if temp.is_none() {
                continue;
            }
            let precip = amedas_num(&r.precipitation1h);
            let wind_ms = amedas_num(&r.wind);
            let wind_dir = amedas_wind_deg(amedas_num(&r.wind_direction));
            let sun = amedas_num(&r.sun1h).map(|h| h * 60.0);
            let (condition, icon) = crate::provider::current_icon(temp, precip, None, None, lon);
            return Ok(CurrentResponse {
                weather: CurrentWeather {
                    timestamp: iso,
                    source_id: None,
                    temperature: temp,
                    dew_point: None,
                    relative_humidity: amedas_num(&r.humidity),
                    pressure_msl: amedas_num(&r.normal_pressure).or_else(|| amedas_num(&r.pressure)),
                    visibility: None,
                    cloud_cover: None,
                    precipitation_60: precip,
                    wind_speed_10: wind_ms.map(|v| v * 3.6),
                    wind_direction_10: wind_dir,
                    wind_gust_speed_10: None,
                    condition,
                    icon,
                    sunshine_60: sun,
                    solar_60: None,
                },
                sources: vec![WeatherSource {
                    id: 0,
                    station_name: Some(name),
                    height: None,
                    distance: None,
                }],
                fallback: false,
            });
        }
        Err("no nearby JMA AMeDAS reading".to_string())
    };
    fetch()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JmaForecastBlock {
    #[serde(default)]
    time_series: Vec<JmaTimeSeries>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JmaTimeSeries {
    #[serde(default)]
    time_defines: Vec<String>,
    #[serde(default)]
    areas: Vec<JmaAreaSeries>,
}

#[derive(Deserialize, Default)]
struct JmaAreaRef {
    #[serde(default)]
    code: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JmaAreaSeries {
    #[serde(default)]
    area: JmaAreaRef,
    #[serde(default)]
    weather_codes: Vec<String>,
    #[serde(default)]
    temps_min: Vec<String>,
    #[serde(default)]
    temps_max: Vec<String>,
    #[serde(default)]
    temps: Vec<String>,
}

fn jma_code_icon(code: &str) -> (&'static str, &'static str) {
    match code.chars().next() {
        Some('1') => ("dry", "clear-day"),
        Some('2') => ("dry", "cloudy"),
        Some('3') => ("rain", "rain"),
        Some('4') => ("snow", "snow"),
        _ => ("dry", "partly-cloudy-day"),
    }
}

fn station_index(
    series: &JmaTimeSeries,
    office: &JmaOfficeArea,
    coords: &HashMap<String, (f64, f64)>,
) -> Option<usize> {
    if let Some(pos) = office.amedas.iter().find_map(|id| {
        series.areas.iter().position(|a| &a.area.code == id)
    }) {
        return Some(pos);
    }
    if office.points.is_empty() {
        return None;
    }
    series
        .areas
        .iter()
        .enumerate()
        .filter_map(|(i, area)| {
            let &(lat, lon) = coords.get(&area.area.code)?;
            let dist = office
                .points
                .iter()
                .map(|&(pt_lat, pt_lon)| crate::pollen::distance_km(lat, lon, pt_lat, pt_lon))
                .fold(f64::INFINITY, f64::min);
            Some((dist, i))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, i)| i)
}

fn parse_jma_daily(
    blocks: &[JmaForecastBlock],
    office: &JmaOfficeArea,
    coords: &HashMap<String, (f64, f64)>,
) -> Vec<DailyForecast> {
    let Some(week) = blocks.get(1) else { return Vec::new() };
    let Some(ts_wx) = week.time_series.first() else { return Vec::new() };
    let week_idx = ts_wx
        .areas
        .iter()
        .position(|a| a.area.code == office.class10)
        .or_else(|| week.time_series.get(1).and_then(|ts| station_index(ts, office, coords)))
        .unwrap_or(0);
    let Some(area_wx) = ts_wx.areas.get(week_idx) else { return Vec::new() };
    let area_t = week.time_series.get(1).and_then(|s| s.areas.get(week_idx));
    // Block 0 carries today's / tomorrow's short temps (`temps`), which fills
    // the first weekly row when JMA leaves it blank.
    let mut short_temps: HashMap<String, (Option<f64>, Option<f64>)> = HashMap::new();
    if let Some(short) = blocks.first() {
        for ts in &short.time_series {
            if !ts.areas.iter().any(|a| !a.temps.is_empty()) {
                continue;
            }
            let short_idx = station_index(ts, office, coords).unwrap_or(0);
            let Some(area) = ts.areas.get(short_idx) else { continue };
            if area.temps.is_empty() {
                continue;
            }
            for (i, td) in ts.time_defines.iter().enumerate() {
                let Some(date) = td.get(..10) else { continue };
                let Some(hour) = td.get(11..13) else { continue };
                let Some(val) = area.temps.get(i).and_then(|s| finite_f64(s)) else {
                    continue;
                };
                let slot = short_temps.entry(date.to_string()).or_insert((None, None));
                match hour {
                    "00" => slot.0 = Some(slot.0.map_or(val, |old| old.min(val))),
                    "09" => slot.1 = Some(slot.1.map_or(val, |old| old.max(val))),
                    _ => {}
                }
            }
        }
    }
    let mut out = Vec::new();
    for (i, td) in ts_wx.time_defines.iter().enumerate() {
        let Some(date) = td.get(..10) else { continue };
        let (cond, icon) = area_wx
            .weather_codes
            .get(i)
            .map(|c| jma_code_icon(c))
            .unwrap_or(("dry", "partly-cloudy-day"));
        let short = short_temps.get(date).copied();
        let t_min = area_t
            .and_then(|a| a.temps_min.get(i))
            .and_then(|s| finite_f64(s))
            .or(short.and_then(|(lo, _)| lo));
        let t_max = area_t
            .and_then(|a| a.temps_max.get(i))
            .and_then(|s| finite_f64(s))
            .or(short.and_then(|(_, hi)| hi));
        out.push(DailyForecast {
            date: date.to_string(),
            tmin: t_min,
            tmax: t_max,
            precipitation: None,
            precipitation_q10: None,
            precipitation_q90: None,
            sunshine_min: None,
            condition: Some(cond.to_string()),
            icon: Some(icon.to_string()),
        });
    }
    out
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let mut resp = crate::provider::open_meteo::weather(lat, lon)?;
    resp.hourly_open_meteo = true;
    let office = nearest_office(lat, lon);
    let coords: HashMap<String, (f64, f64)> = amedas_stations()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(id, s)| Some((id, amedas_coords(&s)?)))
        .collect();
    let url = format!("{BOSAI}/forecast/data/forecast/{}.json", office.forecast_code);
    if let Ok(bytes) = cached_get_bytes(&url, &[], 1024 * 1024, StdDuration::from_secs(1800))
        && let Ok(blocks) = serde_json::from_slice::<Vec<JmaForecastBlock>>(&bytes) {
            let daily = parse_jma_daily(&blocks, &office, &coords);
            if !daily.is_empty() {
                resp.daily = crate::provider::ensure_today_daily(
                    daily,
                    &resp.weather,
                    lat,
                    lon,
                    Utc::now(),
                );
            }
        }
    Ok(resp)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JmaOverview {
    #[serde(default)]
    report_datetime: String,
    #[serde(default)]
    publishing_office: String,
    #[serde(default)]
    target_area: String,
    #[serde(default)]
    headline_text: String,
    #[serde(default)]
    text: String,
}

pub fn report(lat: f64, lon: f64) -> ApiResult<Option<DwdReport>> {
    let office = nearest_office(lat, lon);
    let bytes = cached_get_bytes(
        &format!("{BOSAI}/forecast/data/overview_forecast/{}.json", office.forecast_code),
        &[],
        256 * 1024,
        StdDuration::from_secs(1800),
    )?;
    let ov: JmaOverview = serde_json::from_slice(&bytes).map_err(|e| format!("JMA overview: {e}"))?;
    if ov.text.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(DwdReport {
        region: office.office_code.clone(),
        area_name: if ov.target_area.is_empty() { office.name.clone() } else { ov.target_area },
        office: if ov.publishing_office.is_empty() { "JMA".to_string() } else { ov.publishing_office },
        issued: ov.report_datetime,
        headline: ov.headline_text,
        synoptic: ov.text.trim().to_string(),
        warn_short: String::new(),
        warn_medium: String::new(),
        forecasts: Vec::new(),
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JmaWarningResp {
    #[serde(default)]
    report_datetime: String,
    #[serde(default)]
    publishing_office: String,
    #[serde(default)]
    headline_text: String,
    #[serde(default)]
    area_types: Vec<JmaWarnAreaType>,
}

#[derive(Deserialize)]
struct JmaWarnAreaType {
    #[serde(default)]
    areas: Vec<JmaWarnArea>,
}

#[derive(Deserialize)]
struct JmaWarnArea {
    #[serde(default)]
    code: String,
    #[serde(default)]
    warnings: Vec<JmaWarnEntry>,
}

#[derive(Deserialize)]
struct JmaWarnEntry {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    status: String,
}

fn jma_warn_label(code: &str) -> (&'static str, &'static str) {
    match code {
        "32" => ("Emergency Warning: Heavy Rain", "extreme"),
        "33" => ("Emergency Warning: Storm", "extreme"),
        "35" => ("Emergency Warning: High Waves", "extreme"),
        "36" => ("Emergency Warning: Storm Surge", "extreme"),
        "37" => ("Emergency Warning: Heavy Snow", "extreme"),
        "38" => ("Emergency Warning: Blizzard", "extreme"),
        "03" => ("Heavy Rain Warning", "severe"),
        "04" => ("Flood Warning", "severe"),
        "05" => ("Storm Warning", "severe"),
        "06" => ("Heavy Snow Warning", "severe"),
        "07" => ("High Waves Warning", "severe"),
        "08" => ("Storm Surge Warning", "severe"),
        "02" => ("Blizzard Warning", "severe"),
        "10" => ("Heavy Rain Advisory", "moderate"),
        "12" => ("Heavy Snow Advisory", "moderate"),
        "13" => ("Gale & Snow Advisory", "moderate"),
        "14" => ("Thunderstorm Advisory", "moderate"),
        "15" => ("Strong Wind Advisory", "moderate"),
        "16" => ("High Waves Advisory", "moderate"),
        "17" => ("Snowmelt Advisory", "moderate"),
        "18" => ("Flood Advisory", "moderate"),
        "19" => ("Storm Surge Advisory", "moderate"),
        "20" => ("Dense Fog Advisory", "minor"),
        "21" => ("Dry Air Advisory", "minor"),
        "22" => ("Avalanche Advisory", "moderate"),
        "23" => ("Low Temperature Advisory", "minor"),
        "24" => ("Frost Advisory", "minor"),
        "25" => ("Ice Accretion Advisory", "minor"),
        "26" => ("Snow Accretion Advisory", "minor"),
        _ => ("Weather Warning", "moderate"),
    }
}

fn parse_jma_warnings(resp: JmaWarningResp, office_name: &str, main_area: &str) -> Vec<Alert> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for at in resp.area_types.into_iter().take(1) {
        for area in at.areas {
            if area.code != main_area {
                continue;
            }
            for w in area.warnings {
                if w.status == "解除" || w.status == "発表警報・注意報はなし" {
                    continue;
                }
                let Some(code) = w.code.as_deref() else { continue };
                if !seen.insert(code.to_string()) {
                    continue;
                }
                let (label, severity) = jma_warn_label(code);
                let id = crate::provider::fnv1a_id(&format!("jma:{main_area}:{code}:{}", resp.report_datetime));
                out.push(Alert {
                    id,
                    severity: Some(severity.to_string()),
                    onset: resp.report_datetime.clone(),
                    expires: None,
                    event_de: None,
                    event_en: Some(label.to_string()),
                    headline_de: None,
                    headline_en: Some(if resp.headline_text.is_empty() {
                        label.to_string()
                    } else {
                        resp.headline_text.clone()
                    }),
                    description_de: None,
                    description_en: Some(resp.headline_text.clone()).filter(|s| !s.is_empty()),
                    instruction_de: None,
                    instruction_en: None,
                    source: AlertSource::Dwd,
                    is_civil: Some(false),
                    alert_source_label: Some("JMA".to_string()),
                    external_id: Some(format!("{main_area}:{code}")),
                    area_desc: Some(format!("{office_name} ({})", area.code)),
                    sender_name: Some(if resp.publishing_office.is_empty() {
                        "JMA".to_string()
                    } else {
                        resp.publishing_office.clone()
                    }),
                    url: None,
                    is_cancel: false,
                    scope: crate::api::WarningScope::Commune,
                });
            }
        }
    }
    out
}

pub fn alerts(lat: f64, lon: f64) -> ApiResult<AlertsResponse> {
    let office = nearest_office(lat, lon);
    let bytes = cached_get_bytes(
        &format!("{BOSAI}/warning/data/warning/{}.json", office.office_code),
        &[],
        512 * 1024,
        StdDuration::from_secs(600),
    )?;
    let resp: JmaWarningResp = serde_json::from_slice(&bytes).map_err(|e| format!("JMA warnings: {e}"))?;
    Ok(AlertsResponse {
        alerts: parse_jma_warnings(resp, &office.name, &office.class10),
        location: None,
        civil_failed: false,
        civil_fetched_at: None,
    })
}


#[derive(Default, Deserialize)]
struct TargetTime {
    #[serde(default)]
    basetime: String,
    #[serde(default)]
    validtime: String,
}

/// Parse a JMA stamp (`YYYYMMDDHHMMSS`, UTC) into a JST wall-clock string.
fn jst_stamp(stamp: &str) -> Option<String> {
    let naive = NaiveDateTime::parse_from_str(stamp.trim(), "%Y%m%d%H%M%S").ok()?;
    let utc = naive.and_utc();
    let offset = FixedOffset::east_opt(JST)?;
    Some(utc.with_timezone(&offset).to_rfc3339())
}

fn parse_index(bytes: &[u8]) -> Vec<TargetTime> {
    serde_json::from_slice(bytes).unwrap_or_default()
}

fn fetch_index(file: &str) -> ApiResult<Vec<TargetTime>> {
    let url = format!("{BASE}/{file}");
    let bytes = cached_get_bytes(&url, &[], 256 * 1024, INDEX_TTL)?;
    Ok(parse_index(&bytes))
}

/// Newest `count` analyses (ascending) plus the forecast run sharing the
/// newest analysis' basetime (ascending). Forecast entries from older runs
/// are dropped so the timeline never jumps between basetimes.
fn timeline(n1: &[TargetTime], n2: &[TargetTime]) -> Vec<(String, String)> {
    let mut past: Vec<&TargetTime> = n1.iter().filter(|e| !e.validtime.is_empty()).collect();
    past.sort_by(|a, b| a.validtime.cmp(&b.validtime));
    let past: Vec<&TargetTime> = past.into_iter().rev().take(12).collect::<Vec<_>>().into_iter().rev().collect();
    let Some(anchor) = past.last().map(|e| e.basetime.clone()).filter(|s| !s.is_empty()) else {
        return past.iter().map(|e| (e.basetime.clone(), e.validtime.clone())).collect();
    };
    let mut frames: Vec<(String, String)> =
        past.iter().map(|e| (e.basetime.clone(), e.validtime.clone())).collect();
    let mut forecast: Vec<&TargetTime> =
        n2.iter().filter(|e| e.basetime == anchor && !e.validtime.is_empty()).collect();
    forecast.sort_by(|a, b| a.validtime.cmp(&b.validtime));
    frames.extend(forecast.into_iter().map(|e| (e.basetime.clone(), e.validtime.clone())));
    frames.sort_by(|a, b| a.1.cmp(&b.1));
    frames.dedup();
    frames
}

/// Even zoom for the requested coverage radius.
fn zoom_for(coverage: &str) -> u32 {
    match coverage {
        "100km" | "150km" => 8,
        _ => 6,
    }
}

/// Fractional slippy tile coordinates of a point at zoom `z`.
fn tile_frac(lat: f64, lon: f64, z: u32) -> (f64, f64) {
    let n = 2f64.powi(z as i32);
    let x = (lon + 180.0) / 360.0 * n;
    let rad = lat.clamp(-85.0, 85.0).to_radians();
    let y = (1.0 - (rad.tan() + 1.0 / rad.cos()).ln() / std::f64::consts::PI) / 2.0 * n;
    (x, y)
}

/// 2x2 tile block centred (as closely as tiles allow) on the point; the
/// block origin clamps to the valid tile range.
fn tile_block(lat: f64, lon: f64, z: u32) -> (i64, i64) {
    let (fx, fy) = tile_frac(lat, lon, z);
    let max = (1i64 << z) - 2;
    // Origin one tile up when the point sits in the lower half of its tile,
    // so the point lands near the centre of the 2x2 block.
    let origin = |f: f64| {
        let base = f.floor() as i64;
        if f.fract() < 0.5 { base - 1 } else { base }.clamp(0, max.max(0))
    };
    (origin(fx), origin(fy))
}

/// Latitude of the north edge of fractional tile row `fy` at zoom `z`.
fn lat_of_tile_y(fy: f64, z: u32) -> f64 {
    let n = 2f64.powi(z as i32);
    (std::f64::consts::PI * (1.0 - 2.0 * fy / n)).sinh().atan().to_degrees()
}

/// JMA `hrpns` palette stops (RGB -> shared-palette value). The two leading
/// white palette entries are transparent (alpha 0) and never reach here.
const STOPS: [((u8, u8, u8), i16); 8] = [
    ((242, 242, 255), 4),
    ((160, 210, 255), 10),
    ((33, 140, 255), 20),
    ((0, 65, 255), 40),
    ((250, 245, 0), 60),
    ((255, 153, 0), 100),
    ((255, 40, 0), 150),
    ((180, 0, 104), 200),
];

fn jma_value(r: u8, g: u8, b: u8, alpha: u8) -> Option<i16> {
    if alpha == 0 {
        return None;
    }
    if let Some((_, v)) = STOPS.iter().find(|(rgb, _)| *rgb == (r, g, b)) {
        return Some(*v);
    }
    crate::provider::nearest_palette_value((r, g, b), &STOPS, 3 * 40 * 40)
}

fn tile_url(basetime: &str, validtime: &str, z: u32, x: i64, y: i64) -> String {
    format!("{BASE}/{basetime}/none/{validtime}/surf/hrpns/{z}/{x}/{y}.png")
}

/// JMA returns HTTP 404 for completely dry tiles; distinguish that from a
/// network failure so `rain_nowcast` keeps dry slots in its timeline.
enum Tile {
    Wet((u32, u32, Vec<u8>)),
    Dry,
    Failed,
}

fn fetch_tiles(z: u32, jobs: &[(String, String, i64, i64)]) -> Vec<Tile> {
    map_ordered(jobs, 8, |(base, valid, x, y)| {
        let url = tile_url(base, valid, z, *x, *y);
        match crate::provider::http_cache::cached_get_bytes_optional(&url, &[], 1024 * 1024, TILE_TTL) {
            Ok(Some(bytes)) => match decode_png_rgba(&bytes) {
                Ok(decoded) => Tile::Wet(decoded),
                Err(_) => Tile::Failed,
            },
            Ok(None) => Tile::Dry,
            Err(_) => Tile::Failed,
        }
    })
}

/// Build the stitched overlay for one slot from its four tiles.
fn overlay_from_tiles(
    lat: f64,
    lon: f64,
    z: u32,
    tiles: &[Tile],
) -> Option<RadarOverlayImage> {
    // All four tiles failing means a download outage, not a dry sky.
    if tiles.iter().all(|t| matches!(t, Tile::Failed)) {
        return None;
    }
    let (bx, by) = tile_block(lat, lon, z);
    let n = 2f64.powi(z as i32);
    let west = bx as f64 / n * 360.0 - 180.0;
    let east = (bx + 2) as f64 / n * 360.0 - 180.0;
    let north = lat_of_tile_y(by as f64, z);
    let south = lat_of_tile_y((by + 2) as f64, z);
    let mut rgba = vec![0u8; 512 * 512 * 4];
    for (i, tile) in tiles.iter().enumerate() {
        let Tile::Wet((tw, th, pixels)) = tile else { continue };
        let ox = (i % 2) * 256;
        let oy = (i / 2) * 256;
        for row in 0..(*th as usize).min(256) {
            for col in 0..(*tw as usize).min(256) {
                let si = (row * *tw as usize + col) * 4;
                let (r, g, b, a) = (pixels[si], pixels[si + 1], pixels[si + 2], pixels[si + 3]);
                if let Some(v) = jma_value(r, g, b, a) {
                    let di = (((oy + row) * 512) + ox + col) * 4;
                    rgba[di..di + 4].copy_from_slice(&color_rgba_for(v));
                }
            }
        }
    }
    Some(RadarOverlayImage { width: 512, height: 512, north, south, west, east, rgba })
}

fn slot_jobs(slots: &[(String, String)], lat: f64, lon: f64, z: u32, block: bool) -> Vec<(String, String, i64, i64)> {
    let (bx, by) = if block {
        tile_block(lat, lon, z)
    } else {
        let (fx, fy) = tile_frac(lat, lon, z);
        let max = (1i64 << z) - 1;
        ((fx.floor() as i64).clamp(0, max), (fy.floor() as i64).clamp(0, max))
    };
    let offsets: &[(i64, i64)] = if block { &[(0, 0), (1, 0), (0, 1), (1, 1)] } else { &[(0, 0)] };
    let mut jobs = Vec::new();
    for (base, valid) in slots {
        for (dx, dy) in offsets {
            jobs.push((base.clone(), valid.clone(), bx + dx, by + dy));
        }
    }
    jobs
}

fn load_timeline() -> ApiResult<Vec<(String, String)>> {
    let n1 = fetch_index("targetTimes_N1.json").unwrap_or_default();
    let n2 = fetch_index("targetTimes_N2.json").unwrap_or_default();
    let frames = timeline(&n1, &n2);
    if frames.is_empty() {
        return Err("JMA radar index had no usable times".to_string());
    }
    Ok(frames)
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
    let mut slots = load_timeline()?;
    if widget.is_some() {
        let timestamps: Vec<String> = slots.iter()
            .map(|(_, valid)| jst_stamp(valid).unwrap_or_else(|| valid.clone()))
            .collect();
        slots = limit_radar_frames(slots, &timestamps, now, widget, WIDGET_FALLBACK_5MIN);
    }
    let z = zoom_for(coverage);
    let jobs = slot_jobs(&slots, lat, lon, z, true);
    let tiles = fetch_tiles(z, &jobs);
    let mut frames = Vec::new();
    for (i, (_, valid)) in slots.iter().enumerate() {
        let quad = &tiles[i * 4..(i + 1) * 4];
        let Some(img) = overlay_from_tiles(lat, lon, z, quad) else { continue };
        let local = jst_stamp(valid).unwrap_or_else(|| valid.clone());
        frames.push((local, RadarFrameData::Overlay(img)));
    }
    if frames.is_empty() {
        return Err("JMA radar frames unavailable".to_string());
    }
    let has_forecast = slots.iter().any(|(b, v)| v > b);
    Ok(RadarFrames { frames, has_forecast, quota: None })
}

fn nowcast_from_tiles(
    slots: &[(String, String)],
    tiles: &[Tile],
    lat: f64,
    lon: f64,
    z: u32,
    now: DateTime<Utc>,
) -> Option<Nowcast> {
    let (fx, fy) = tile_frac(lat, lon, z);
    let mut samples: Vec<(DateTime<FixedOffset>, i16)> = Vec::new();
    for (i, (_, valid)) in slots.iter().enumerate() {
        let wet = match &tiles[i] {
            Tile::Wet((tw, th, pixels)) => {
                let px = ((fx - fx.floor()) * *tw as f64) as usize;
                let py = ((fy - fy.floor()) * *th as f64) as usize;
                let si = (py.min(*th as usize - 1) * *tw as usize + px.min(*tw as usize - 1)) * 4;
                if si + 4 > pixels.len() { continue; }
                jma_value(pixels[si], pixels[si + 1], pixels[si + 2], pixels[si + 3]).is_some()
            }
            Tile::Dry => false,
            Tile::Failed => continue,
        };
        let Some(naive) = NaiveDateTime::parse_from_str(valid, "%Y%m%d%H%M%S").ok() else { continue };
        let utc = DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc);
        let ts = crate::provider::to_local_dt(utc, ProviderId::Jma, lat, lon);
        samples.push((ts, if wet { 10 } else { 0 }));
    }
    if samples.is_empty() {
        return None;
    }
    match crate::radar::nowcast_from_samples(samples, now) {
        Some(Nowcast::Raining { ends_at }) => Some(Nowcast::Raining { ends_at }),
        Some(Nowcast::Starting { starts_in_min, ends_at }) => {
            Some(Nowcast::Starting { starts_in_min, ends_at })
        }
        _ => None,
    }
}

pub fn rain_nowcast(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<Option<Nowcast>> {
    let slots = load_timeline()?;
    let z = 8;
    let jobs = slot_jobs(&slots, lat, lon, z, false);
    let tiles = fetch_tiles(z, &jobs);
    Ok(nowcast_from_tiles(&slots, &tiles, lat, lon, z, now))
}

/// AMeDAS stations as map markers (coordinates are degrees/minutes arrays).
pub fn station_markers_in_bbox(_north: f64, _south: f64, _west: f64, _east: f64) -> ApiResult<Vec<crate::stations::StationMarker>> {
    let stations = amedas_stations()?;
    Ok(stations
        .into_iter()
        .filter_map(|(id, s)| {
            let (lat, lon) = amedas_coords(&s)?;
            if s.en_name.trim().is_empty() {
                return None;
            }
            Some(crate::stations::StationMarker {
                id: format!("jma:{id}"),
                name: s.en_name,
                lat,
                lon,
                elevation_m: None,
            })
        })
        .collect())
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["JP"],
    tz: TzRule::Fixed(540),
    base_credits: &[
        (
            "Japan Meteorological Agency (JMA)",
            "https://www.jma.go.jp",
        ),
        (
            "NASA GIBS (Himawari-9 imagery)",
            "https://nasa-gibs.github.io/gibs-api-docs/",
        ),
    ],
    forecast_days: 8,
    map_layers: true,
    current: CurrentHandler::Native(super::jma::current_weather),
    weather: WeatherHandler::OpenMeteoHourlyByDesign(super::jma::weather),
    history: HistoryHandler::OpenMeteoByDesign,
    alerts: AlertsHandler::Native(super::jma::alerts),
    report: ReportHandler::Simple(super::jma::report),
    rain_nowcast: RainNowcastHandler::Simple(super::jma::rain_nowcast),
    radar: RadarHandler::Coverage {
        frames: super::jma::radar_frames,
        widget: super::jma::widget_radar_frames,
    },
    station_markers: StationMarkersHandler::Bbox(super::jma::station_markers_in_bbox),
    ..ProviderSpec::new(
        super::ProviderId::Jma,
        "jma",
        "Japan Meteorological Agency (JMA)",
    )
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_stamp_maps_to_jst_wall_clock() {
        // 15:00 UTC is midnight JST the next day.
        assert_eq!(jst_stamp("20261221150000").unwrap(), "2026-12-22T00:00:00+09:00");
        assert_eq!(jst_stamp("20261221030000").unwrap(), "2026-12-21T12:00:00+09:00");
        // ...and through the shared provider wall clock (UTC+9 fixed).
        let local = crate::provider::to_local_rfc3339(
            "2026-12-21T15:00:00Z",
            ProviderId::Jma,
            35.68,
            139.69,
        );
        assert_eq!(local, "2026-12-22T00:00:00+09:00");
    }

    #[test]
    fn office_cache_keeps_last_good_list_on_failed_refresh() {
        let cell = Mutex::new(None);
        let a = JmaOfficeArea {
            office_code: "130000".to_string(),
            forecast_code: "130010".to_string(),
            name: "Tokyo".to_string(),
            class10: "130010".to_string(),
            amedas: vec!["44132".to_string()],
            points: vec![(35.6762, 139.6503)],
        };

        // Cold start failure falls back and uses the retry TTL.
        assert_eq!(refresh_office_areas(&cell, || None), fallback_areas());
        assert_eq!(cell.lock().unwrap().as_ref().unwrap().1, OFFICE_RETRY_TTL);

        // Expired entry refreshes successfully and uses the full cache TTL.
        cell.lock().unwrap().as_mut().unwrap().1 = StdDuration::ZERO;
        assert_eq!(refresh_office_areas(&cell, || Some(vec![a.clone()])), vec![a.clone()]);
        assert_eq!(cell.lock().unwrap().as_ref().unwrap().1, OFFICE_CACHE_TTL);

        // Expired entry with failed refresh keeps the last good list.
        cell.lock().unwrap().as_mut().unwrap().1 = StdDuration::ZERO;
        assert_eq!(refresh_office_areas(&cell, || None), vec![a.clone()]);
        assert_eq!(cell.lock().unwrap().as_ref().unwrap().1, OFFICE_RETRY_TTL);

        // Fresh entry returns cached list without calling fetch.
        assert_eq!(
            refresh_office_areas(&cell, || panic!("must not fetch")),
            vec![a]
        );
    }

    #[test]
    fn dynamic_office_areas_resolve_nearest_class10_and_remaps() {
        let area = r#"{
            "offices": {
                "130000": {"name": " 東京都 ", "enName": " Tokyo "},
                "200000": {"name": "長野県", "enName": "Nagano"},
                "230000": {"name": "愛知県", "enName": "Aichi"},
                "014030": {"name": "十勝地方", "enName": "Tokachi"},
                "460040": {"name": "奄美地方", "enName": "Amami"},
                "999999": {"name": " 日本語名 ", "enName": "   "},
                "13000X": {"name": "Invalid", "enName": "Invalid"}
            }
        }"#;
        let forecast_area = r#"{
            "130000": [
                {"class10": "130010", "amedas": ["44132"]},
                {"class10": "130040", "amedas": ["44301"]},
                {"class10": "1300X1", "amedas": ["44132"]},
                {"class10": "130099", "amedas": ["missing"]}
            ],
            "200000": [
                {"class10": "200010", "amedas": ["48156", "48157"]}
            ],
            "230000": [
                {"class10": "230010", "amedas": ["51106"]}
            ],
            "014030": [
                {"class10": "014030", "amedas": ["20432"]}
            ],
            "460040": [
                {"class10": "460040", "amedas": ["88837", "88851"]}
            ],
            "999999": [
                {"class10": "999010", "amedas": ["s9"]}
            ],
            "13000X": [
                {"class10": "130099", "amedas": ["44132"]}
            ]
        }"#;
        let amedas = r#"{
            "44132": {"enName": "Tokyo", "lat": [35, 41.5], "lon": [139, 45.6]},
            "44301": {"enName": "Chichijima", "lat": [27, 5.5], "lon": [142, 11.7]},
            "48156": {"enName": "Nagano A", "lat": [36, 0], "lon": [138, 0]},
            "48157": {"enName": "Nagano B", "lat": [36, 30], "lon": [139, 0]},
            "51106": {"enName": "Nagoya", "lat": [35, 10.8], "lon": [136, 58.2]},
            "20432": {"enName": "Obihiro", "lat": [42, 55], "lon": [143, 12]},
            "88837": {"enName": "Amami A", "lat": [28, 20], "lon": [129, 25]},
            "88851": {"enName": "Amami B", "lat": [28, 24], "lon": [129, 33]},
            "s9": {"enName": "Native", "lat": [43, 0], "lon": [141, 0]}
        }"#;
        let stations: HashMap<String, AmedasStation> = serde_json::from_str(amedas).unwrap();
        let areas = parse_office_areas(
            area.as_bytes(),
            forecast_area.as_bytes(),
            &stations,
        ).expect("parsed offices");
        assert_eq!(areas.len(), 7);
        assert!(areas.windows(2).all(|w| {
            (&w[0].office_code, &w[0].class10) <= (&w[1].office_code, &w[1].class10)
        }));

        let tokyo = nearest_in(&areas, 35.68, 139.69).unwrap();
        assert_eq!(tokyo.office_code, "130000");
        assert_eq!(tokyo.class10, "130010");
        assert_eq!(tokyo.name, "Tokyo");

        let ogasawara = nearest_in(&areas, 27.09, 142.19).unwrap();
        assert_eq!(ogasawara.office_code, "130000");
        assert_eq!(ogasawara.class10, "130040");

        let nagano = nearest_in(&areas, 36.25, 138.5).unwrap();
        assert_eq!(nagano.office_code, "200000");
        assert_eq!(nagano.class10, "200010");
        assert_eq!(nagano.name, "Nagano");
        assert_eq!(nagano.amedas, vec!["48156", "48157"]);
        assert_eq!(nagano.points, vec![(36.0, 138.0), (36.5, 139.0)]);

        let tokachi = areas.iter().find(|a| a.office_code == "014030").unwrap();
        assert_eq!(tokachi.forecast_code, "014100");
        assert_eq!(tokachi.class10, "014030");
        let amami = areas.iter().find(|a| a.office_code == "460040").unwrap();
        assert_eq!(amami.forecast_code, "460100");
        assert_eq!(amami.class10, "460040");
        let japanese = areas.iter().find(|a| a.office_code == "999999").unwrap();
        assert_eq!(japanese.name, "日本語名");
        assert!(!areas.iter().any(|a| {
            a.office_code == "13000X" || a.class10 == "1300X1" || a.class10 == "130099"
        }));
        assert!(parse_office_areas(b"{}", b"{}", &HashMap::new()).is_none());
        assert!(parse_office_areas(b"not json", b"{}", &HashMap::new()).is_none());
    }

    #[test]
    fn timeline_uses_shared_basetime_and_even_zoom() {
        let n1: Vec<TargetTime> = serde_json::from_slice(include_bytes!("../../../../tests/fixtures/jma_target_times_n1.json")).unwrap();
        let n2: Vec<TargetTime> = serde_json::from_slice(include_bytes!("../../../../tests/fixtures/jma_target_times_n2.json")).unwrap();
        let frames = timeline(&n1, &n2);
        assert_eq!(n1.len(), 12);
        assert_eq!(n2.len(), 12);
        let anchor = n1.iter().map(|e| e.basetime.clone()).max().unwrap();
        assert!(frames.iter().all(|(b, _)| b == &anchor || n1.iter().any(|e| &e.basetime == b)));
        assert!(frames.windows(2).all(|w| w[0].1 <= w[1].1), "ascending validtime");
        assert!(frames.iter().any(|(b, v)| v > b), "forecast frames present");
        assert_eq!(zoom_for("100km"), 8);
        assert_eq!(zoom_for("150km"), 8);
        assert_eq!(zoom_for("200km"), 6);
        assert_eq!(zoom_for("500km"), 6);
    }

    #[test]
    fn parses_jma_daily_and_warnings() {
        let blocks: Vec<JmaForecastBlock> = serde_json::from_str(
            r#"[{},{"timeSeries":[{"timeDefines":["2026-12-22T00:00:00+09:00"],"areas":[{"weatherCodes":["101"]}]},{"areas":[{"tempsMin":["5"],"tempsMax":["12"]}]}]}]"#,
        ).unwrap();
        let daily = parse_jma_daily(&blocks, &fallback_areas()[0], &HashMap::new());
        assert_eq!(daily.len(), 1);
        assert_eq!(daily[0].tmin, Some(5.0));
        assert_eq!(daily[0].tmax, Some(12.0));
        assert_eq!(daily[0].icon.as_deref(), Some("clear-day"));
        let w: JmaWarningResp = serde_json::from_str(
            r#"{"reportDatetime":"2026-12-21T10:00:00+09:00","publishingOffice":"JMA","headlineText":"Strong winds","areaTypes":[{"areas":[{"code":"130010","warnings":[{"code":"15","status":"発表"},{"code":"03","status":"解除"}]},{"code":"130020","warnings":[{"code":"14","status":"発表"}]}]}]}"#,
        ).unwrap();
        let alerts = parse_jma_warnings(w, "Tokyo", "130010");
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].event_en.as_deref(), Some("Strong Wind Advisory"));
        let w2: JmaWarningResp = serde_json::from_str(
            r#"{"reportDatetime":"2026-12-21T10:00:00+09:00","publishingOffice":"JMA","headlineText":"Strong winds","areaTypes":[{"areas":[{"code":"130010","warnings":[{"code":"15","status":"発表"},{"code":"03","status":"解除"}]},{"code":"130020","warnings":[{"code":"14","status":"発表"}]}]}]}"#,
        ).unwrap();
        let alerts2 = parse_jma_warnings(w2, "Aichi", "130010");
        assert_eq!(alerts[0].id, alerts2[0].id);
        assert_eq!(alerts[0].external_id, alerts2[0].external_id);
        assert!(alerts[0].area_desc.as_deref().unwrap().contains("Tokyo"));
        assert!(alerts2[0].area_desc.as_deref().unwrap().contains("Aichi"));
    }

    #[test]
    fn daily_forecast_picks_area_matching_class10() {
        let blocks: Vec<JmaForecastBlock> = serde_json::from_str(
            r#"[
                {"timeSeries":[
                    {"timeDefines":["2026-12-22T09:00:00+09:00"],"areas":[
                        {"area":{"code":"460010"},"weatherCodes":["101"]},
                        {"area":{"code":"460020"},"weatherCodes":["101"]},
                        {"area":{"code":"460030"},"weatherCodes":["101"]},
                        {"area":{"code":"460040"},"weatherCodes":["101"]}
                    ]},
                    {"timeDefines":["2026-12-22T09:00:00+09:00"],"areas":[
                        {"area":{"code":"460010"},"pops":["0"]},
                        {"area":{"code":"460020"},"pops":["0"]},
                        {"area":{"code":"460030"},"pops":["0"]},
                        {"area":{"code":"460040"},"pops":["0"]}
                    ]},
                    {"timeDefines":["2026-12-22T00:00:00+09:00","2026-12-23T00:00:00+09:00","2026-12-23T09:00:00+09:00"],"areas":[
                        {"area":{"code":"88317"},"temps":["1","1","1"]},
                        {"area":{"code":"88061"},"temps":["1","1","1"]},
                        {"area":{"code":"88466"},"temps":["1","1","1"]},
                        {"area":{"code":"88442"},"temps":["99","88","99"]},
                        {"area":{"code":"88612"},"temps":["1","1","1"]},
                        {"area":{"code":"88837"},"temps":["8","8","16"]},
                        {"area":{"code":"88971"},"temps":["1","1","1"]}
                    ]}
                ]},
                {"timeSeries":[
                    {"timeDefines":["2026-12-22T00:00:00+09:00","2026-12-23T00:00:00+09:00"],"areas":[
                        {"area":{"code":"460100"},"weatherCodes":["101","101"]},
                        {"area":{"code":"460040"},"weatherCodes":["301","301"]}
                    ]},
                    {"areas":[
                        {"area":{"code":"88317"},"tempsMin":["1","1"],"tempsMax":["2","2"]},
                        {"area":{"code":"88837"},"tempsMin":["20",""],"tempsMax":["30",""]}
                    ]}
                ]}
            ]"#,
        )
        .unwrap();
        let office = JmaOfficeArea {
            office_code: "460040".to_string(),
            forecast_code: "460100".to_string(),
            name: "Amami".to_string(),
            class10: "460040".to_string(),
            amedas: vec!["88837".to_string(), "88971".to_string()],
            points: vec![(28.33, 129.42)],
        };
        let daily = parse_jma_daily(&blocks, &office, &HashMap::new());
        assert_eq!(daily.len(), 2);
        assert_eq!(daily[0].tmin, Some(20.0));
        assert_eq!(daily[0].tmax, Some(30.0));
        assert_eq!(daily[0].icon.as_deref(), Some("rain"));
        assert_eq!(daily[1].tmin, Some(8.0));
        assert_eq!(daily[1].tmax, Some(16.0));
        assert_eq!(daily[1].icon.as_deref(), Some("rain"));
    }

    #[test]
    fn daily_forecast_uses_amedas_ids_or_nearest_station() {
        let blocks: Vec<JmaForecastBlock> = serde_json::from_str(
            r#"[
                {"timeSeries":[
                    {"timeDefines":["2026-12-22T09:00:00+09:00"],"areas":[
                        {"area":{"code":"200010"},"weatherCodes":["101"]},
                        {"area":{"code":"200020"},"weatherCodes":["101"]},
                        {"area":{"code":"200030"},"weatherCodes":["101"]}
                    ]},
                    {"timeDefines":["2026-12-22T09:00:00+09:00"],"areas":[
                        {"area":{"code":"200010"},"pops":["0"]},
                        {"area":{"code":"200020"},"pops":["0"]},
                        {"area":{"code":"200030"},"pops":["0"]}
                    ]},
                    {"timeDefines":["2026-12-22T00:00:00+09:00"],"areas":[
                        {"area":{"code":"48156"},"temps":["1"]},
                        {"area":{"code":"48361"},"temps":["2"]},
                        {"area":{"code":"48491"},"temps":["3"]},
                        {"area":{"code":"48767"},"temps":["4"]},
                        {"area":{"code":"48331"},"temps":["5"]}
                    ]}
                ]},
                {"timeSeries":[
                    {"timeDefines":["2026-12-22T00:00:00+09:00"],"areas":[
                        {"area":{"code":"200010"},"weatherCodes":["101"]},
                        {"area":{"code":"200100"},"weatherCodes":["301"]}
                    ]},
                    {"areas":[
                        {"area":{"code":"48156"},"tempsMin":["1"],"tempsMax":["2"]},
                        {"area":{"code":"48361"},"tempsMin":["33"],"tempsMax":["44"]}
                    ]}
                ]}
            ]"#,
        )
        .unwrap();
        let mut coords = HashMap::new();
        coords.insert("48156".to_string(), (36.66, 138.19));
        coords.insert("48361".to_string(), (36.245, 137.97));

        let office = |code: &str, amedas: Vec<&str>, points: Vec<(f64, f64)>| JmaOfficeArea {
            office_code: "200000".to_string(),
            forecast_code: "200000".to_string(),
            name: "Nagano".to_string(),
            class10: code.to_string(),
            amedas: amedas.into_iter().map(str::to_string).collect(),
            points,
        };

        let central = office("200020", vec!["48361", "48491", "48331"], vec![(36.2, 137.9)]);
        let daily = parse_jma_daily(&blocks, &central, &coords);
        assert_eq!(daily[0].tmin, Some(33.0));
        assert_eq!(daily[0].tmax, Some(44.0));
        assert_eq!(daily[0].icon.as_deref(), Some("rain"));

        let south = office("200030", vec!["48767"], vec![(35.52, 137.82)]);
        let daily = parse_jma_daily(&blocks, &south, &coords);
        assert_eq!(daily[0].tmin, Some(33.0));
        assert_eq!(daily[0].tmax, Some(44.0));
        assert_eq!(daily[0].icon.as_deref(), Some("rain"));
    }

    #[test]
    fn short_temps_fill_min_and_max_only_from_matching_hours() {
        let single: Vec<JmaForecastBlock> = serde_json::from_str(
            r#"[{"timeSeries":[{"timeDefines":["2026-12-22T09:00:00+09:00"],"areas":[{"temps":["11"]}]}]},{"timeSeries":[{"timeDefines":["2026-12-22T00:00:00+09:00"],"areas":[{"weatherCodes":["100"]}]},{"areas":[{"tempsMin":[""],"tempsMax":[""]}]}]}]"#,
        )
        .unwrap();
        let daily = parse_jma_daily(&single, &fallback_areas()[0], &HashMap::new());
        assert_eq!(daily[0].tmin, None);
        assert_eq!(daily[0].tmax, Some(11.0));
        let both: Vec<JmaForecastBlock> = serde_json::from_str(
            r#"[{"timeSeries":[{"timeDefines":["2026-12-22T00:00:00+09:00","2026-12-22T09:00:00+09:00"],"areas":[{"temps":["1","11"]}]}]},{"timeSeries":[{"timeDefines":["2026-12-22T00:00:00+09:00"],"areas":[{"weatherCodes":["100"]}]},{"areas":[{"tempsMin":[""],"tempsMax":[""]}]}]}]"#,
        )
        .unwrap();
        let daily = parse_jma_daily(&both, &fallback_areas()[0], &HashMap::new());
        assert_eq!(daily[0].tmin, Some(1.0));
        assert_eq!(daily[0].tmax, Some(11.0));
        assert_eq!(amedas_wind_deg(Some(0.0)), None);
        assert_eq!(amedas_wind_deg(Some(16.0)), Some(0.0));
        assert_eq!(amedas_wind_deg(Some(8.0)), Some(180.0));
        assert_eq!(amedas_wind_deg(Some(17.0)), None);
    }

    #[test]
    fn palette_maps_monotonically_and_skips_transparency() {
        assert_eq!(jma_value(242, 242, 255, 255), Some(4));
        assert_eq!(jma_value(160, 210, 255, 255), Some(10));
        assert_eq!(jma_value(33, 140, 255, 255), Some(20));
        assert_eq!(jma_value(0, 65, 255, 255), Some(40));
        assert_eq!(jma_value(250, 245, 0, 255), Some(60));
        assert_eq!(jma_value(255, 153, 0, 255), Some(100));
        assert_eq!(jma_value(255, 40, 0, 255), Some(150));
        assert_eq!(jma_value(180, 0, 104, 255), Some(200));
        assert_eq!(jma_value(255, 255, 255, 0), None);
    }

    #[test]
    fn four_bit_tile_fixture_decodes_and_stitches() {
        let bytes = include_bytes!("../../../../tests/fixtures/jma_tile_z8_4bit.png");
        let (w, h, rgba) = decode_png_rgba(bytes).expect("4-bit palette tile");
        assert_eq!((w, h), (256, 256));
        assert!(rgba.as_chunks::<4>().0.iter().any(|p| p[3] == 255), "some opaque rain pixels");
        let img = overlay_from_tiles(35.68, 139.69, 8, &[
            Tile::Wet((w, h, rgba.clone())),
            Tile::Dry,
            Tile::Dry,
            Tile::Failed,
        ])
        .expect("stitched overlay");
        assert_eq!((img.width, img.height), (512, 512));
        assert!(img.west < 139.69 && img.east > 139.69);
        assert!(img.south < 35.68 && img.north > 35.68);
        assert!(
            overlay_from_tiles(35.68, 139.69, 8, &[Tile::Failed, Tile::Failed, Tile::Failed, Tile::Failed]).is_none(),
            "all-failed slot must not look like a dry frame"
        );
        assert!(
            overlay_from_tiles(35.68, 139.69, 8, &[Tile::Dry, Tile::Dry, Tile::Dry, Tile::Dry]).is_some(),
            "dry 404 slot stays a valid blank frame"
        );
        // Single-tile nowcast jobs must pick the exact tile containing the point,
        // even when it lies in the upper/left half of the tile (fract < 0.5).
        let (fx, fy) = tile_frac(35.68, 139.69, 8);
        let jobs = slot_jobs(&[("b".into(), "v".into())], 35.68, 139.69, 8, false);
        assert_eq!(jobs.len(), 1);
        assert_eq!((jobs[0].2, jobs[0].3), (fx.floor() as i64, fy.floor() as i64));
    }

    #[test]
    fn nowcast_keeps_dry_404_slots_and_skips_errors() {
        let wet = || Tile::Wet((1, 1, vec![160, 210, 255, 255]));
        let now = crate::api::parse_ts("2026-12-21T11:00:00Z").unwrap().with_timezone(&Utc);
        let slots = vec![
            ("20261221110000".into(), "20261221110000".into()),
            ("20261221110000".into(), "20261221111500".into()),
            ("20261221110000".into(), "20261221113000".into()),
        ];
        // Dry (404) now, wet at +15, dry (404) at +30 -> Starting with end time.
        let starting = nowcast_from_tiles(&slots, &[Tile::Dry, wet(), Tile::Dry], 35.68, 139.69, 8, now);
        assert!(
            matches!(starting, Some(Nowcast::Starting { starts_in_min: 15, ends_at: Some(_) })),
            "{starting:?}"
        );
        // Wet now, dry (404) at +15 -> Raining with end time.
        let raining = nowcast_from_tiles(&slots, &[wet(), Tile::Dry, Tile::Dry], 35.68, 139.69, 8, now);
        assert!(matches!(raining, Some(Nowcast::Raining { ends_at: Some(_) })), "{raining:?}");
        // Failed tile at +15 is skipped, not turned into a fake dry end time.
        let failed = nowcast_from_tiles(&slots, &[wet(), Tile::Failed, Tile::Failed], 35.68, 139.69, 8, now);
        assert!(matches!(failed, Some(Nowcast::Raining { ends_at: None })), "{failed:?}");
    }

    #[test]
    #[ignore = "network: live JMA, Open-Meteo"]
    fn live_jma_radar_and_open_meteo() {
        let _ = current_weather(35.68, 139.69).expect("live current");
        let forecast = weather(35.68, 139.69).expect("live forecast");
        assert!(forecast.hourly_open_meteo && !forecast.weather.is_empty());
        let frames = radar_frames(35.68, 139.69, "150km").expect("live radar");
        assert!(!frames.is_empty() && frames.has_forecast);
        let _ = rain_nowcast(35.68, 139.69, Utc::now()).expect("live nowcast");
    }
}