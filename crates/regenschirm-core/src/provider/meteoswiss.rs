//! MeteoSwiss open data (data.geo.admin.ch OGD/STAC).
//!
//! Supplies localised 9-day daily forecasts from the FSDI STAC API,
//! SwissMetNet 10-minute station observations and daily history, and pollen
//! station measurements. Warnings come from the shared MeteoAlarm CH feed.
//! OGD CSV files are Latin-1, semicolon-separated; STAC items are ordered by
//! id (timestamp-like) to pick the newest complete six-parameter run.
//!
//! The hourly local-forecast CSVs are ~33 MB per parameter, so the hourly
//! chart uses Open-Meteo's MeteoSwiss ICON-CH1 model instead (credited as an
//! optional source); the daily outlook comes from MeteoSwiss itself, including
//! its native 10 %/90 % precipitation quantiles.
//!
//! shortcut: pollen load classes map measured concentrations with fixed,
//! species-independent thresholds; upgrade if MeteoSwiss publishes official
//! thresholds for the automatic measurements.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, FireDangerHandler, FloodHandler, HistoryHandler, RadarHandler, StationMarkersHandler, WeatherHandler};
use crate::api::{
    ApiResult, CurrentResponse, CurrentWeather, DailyForecast, WeatherSource, WeatherResponse,
    get_bytes_url, get_bytes_url_optional, get_json_url_limited,
};
use crate::cache::Cache;
use crate::fire_danger::{FireDangerDay, FireDangerReport};
use crate::pollen::{PollenKind, PollenLevel, PollenReport, PollenSeries};
use crate::provider::{ProviderId, trusted_provider_url};
use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const STAC_ITEMS: &str =
    "https://data.geo.admin.ch/api/stac/v1/collections/ch.meteoschweiz.ogd-local-forecasting/items?limit=5";
const LF_BASE: &str = "https://data.geo.admin.ch/ch.meteoschweiz.ogd-local-forecasting";
const SMN_BASE: &str = "https://data.geo.admin.ch/ch.meteoschweiz.ogd-smn";
const POLLEN_BASE: &str = "https://data.geo.admin.ch/ch.meteoschweiz.ogd-pollen";
const BAFU_FIRE_URL: &str = "https://data.geo.admin.ch/ch.bafu.gefahren-waldbrand_warnung/gefahren-waldbrand_warnung/gefahren-waldbrand_warnung_2056.geojson";
const RADAR_PRECIP_COLLECTION: &str =
    "https://data.geo.admin.ch/api/stac/v1/collections/ch.meteoschweiz.ogd-radar-precip";
const RADAR_PRECIP_BASE: &str =
    "https://data.geo.admin.ch/ch.meteoschweiz.ogd-radar-precip";
const RADAR_HAIL_COLLECTION: &str =
    "https://data.geo.admin.ch/api/stac/v1/collections/ch.meteoschweiz.ogd-radar-hail";
const RADAR_HAIL_BASE: &str =
    "https://data.geo.admin.ch/ch.meteoschweiz.ogd-radar-hail";
const RADAR_META_LIMIT: u64 = 2 * 1024 * 1024;
const RADAR_BODY_LIMIT: u64 = 2 * 1024 * 1024;
const RADAR_STAC_TTL: Duration = Duration::from_secs(60);
const RADAR_CACHE_TTL: Duration = Duration::from_secs(300);
const BODY_LIMIT: u64 = 4 * 1024 * 1024;
/// The historical SwissMetNet daily file is ~3.8 MB.
const BIG_BODY_LIMIT: u64 = 8 * 1024 * 1024;
const FORECAST_TTL_SECS: i64 = 3 * 3600;
const META_TTL: Duration = Duration::from_secs(24 * 3600);
const FORECAST_PARAMS: [&str; 6] = [
    "tre200pn", "tre200px", "rka150p0", "rreq10p0", "rreq90p0", "jp2000d0",
];
const HOURLY_MODEL: &str = "meteoswiss_icon_ch1";
const HOURLY_DAYS: u8 = 3;

/// OGD CSV files are ISO-8859-1 (not UTF-8); a byte-to-char mapping preserves
/// umlauts like `Zürich` without a decoding dependency.
fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| b as char).collect()
}

fn fields(line: &str) -> Vec<&str> {
    line.split(';').map(|s| s.trim().trim_matches('"')).collect()
}

fn col(header: &[String], name: &str) -> Option<usize> {
    header.iter().position(|h| h == name)
}

fn num(row: &[&str], idx: Option<usize>) -> Option<f64> {
    row.get(idx?).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite())
}

fn parse_date_time(text: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(text.trim(), "%d.%m.%Y %H:%M").ok()
}

// ---- station metadata (cached in process for 24 h) ----

#[derive(Clone)]
struct Station {
    abbr: String,
    name: String,
    lat: f64,
    lon: f64,
    height: Option<f64>,
}

fn nearest_station(stations: &[Station], lat: f64, lon: f64) -> Option<(f64, Station)> {
    stations
        .iter()
        .map(|s| (crate::pollen::distance_km(lat, lon, s.lat, s.lon), s.clone()))
        .min_by(|a, b| a.0.total_cmp(&b.0))
}

fn parse_stations(bytes: &[u8]) -> Vec<Station> {
    let text = latin1(bytes);
    let mut lines = text.lines();
    let Some(head) = lines.next() else { return Vec::new() };
    let header: Vec<String> = fields(head).iter().map(|s| s.to_string()).collect();
    let (i_abbr, i_name, i_lat, i_lon) = (
        col(&header, "station_abbr"),
        col(&header, "station_name"),
        col(&header, "station_coordinates_wgs84_lat"),
        col(&header, "station_coordinates_wgs84_lon"),
    );
    let i_height = col(&header, "station_height_masl");
    let mut out = Vec::new();
    for line in lines {
        let f = fields(line);
        let (abbr, name, lat, lon) = (
            i_abbr.and_then(|i| f.get(i)).copied().unwrap_or(""),
            i_name.and_then(|i| f.get(i)).copied().unwrap_or(""),
            num(&f, i_lat),
            num(&f, i_lon),
        );
        if abbr.is_empty() || name.is_empty() {
            continue;
        }
        let (Some(lat), Some(lon)) = (lat, lon) else { continue };
        out.push(Station {
            abbr: abbr.to_string(),
            name: name.to_string(),
            lat,
            lon,
            height: num(&f, i_height),
        });
    }
    out
}

type StationsCache = Option<(Instant, Vec<Station>)>;
static SMN_STATIONS: OnceLock<Mutex<StationsCache>> = OnceLock::new();
static POLLEN_STATIONS: OnceLock<Mutex<StationsCache>> = OnceLock::new();

fn cached_stations(
    slot: &'static OnceLock<Mutex<StationsCache>>,
    url: &str,
) -> ApiResult<Vec<Station>> {
    let cell = slot.get_or_init(|| Mutex::new(None));
    if let Some((at, list)) = cell.lock().unwrap().as_ref()
        && at.elapsed() < META_TTL {
            return Ok(list.clone());
        }
    let bytes = get_bytes_url(url, &[], BODY_LIMIT)?;
    let stations = parse_stations(&bytes);
    if stations.is_empty() {
        return Err(format!("no stations in {url}"));
    }
    *cell.lock().unwrap() = Some((Instant::now(), stations.clone()));
    Ok(stations)
}

fn smn_stations() -> ApiResult<Vec<Station>> {
    cached_stations(
        &SMN_STATIONS,
        &format!("{SMN_BASE}/ogd-smn_meta_stations.csv"),
    )
}

fn pollen_stations() -> ApiResult<Vec<Station>> {
    cached_stations(
        &POLLEN_STATIONS,
        &format!("{POLLEN_BASE}/ogd-pollen_meta_stations.csv"),
    )
}

// ---- localised daily forecast ----

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Point {
    id: u32,
    ptype: u8,
    lat: f64,
    lon: f64,
}

fn parse_points(bytes: &[u8]) -> Vec<Point> {
    let text = latin1(bytes);
    let mut lines = text.lines();
    let Some(head) = lines.next() else { return Vec::new() };
    let header: Vec<String> = fields(head).iter().map(|s| s.to_string()).collect();
    let (i_id, i_type, i_lat, i_lon) = (
        col(&header, "point_id"),
        col(&header, "point_type_id"),
        col(&header, "point_coordinates_wgs84_lat"),
        col(&header, "point_coordinates_wgs84_lon"),
    );
    let mut out = Vec::new();
    for line in lines {
        let f = fields(line);
        let (Some(id), Some(ptype)) = (
            num(&f, i_id).map(|v| v as u32),
            num(&f, i_type).map(|v| v as u8),
        ) else { continue };
        let (Some(lat), Some(lon)) = (num(&f, i_lat), num(&f, i_lon)) else { continue };
        out.push(Point { id, ptype, lat, lon });
    }
    out
}

/// Forecast point metadata is stable; keep the parsed list in the disk cache
/// for a week instead of re-downloading the CSV.
fn forecast_points(cache: &Cache) -> ApiResult<Vec<Point>> {
    if let Some((points, _)) = cache.load::<Vec<Point>>("history_ch-lf-points", 0.0, 0.0, 7 * 24 * 3600)
        && !points.is_empty() {
            return Ok(points);
        }
    let bytes = get_bytes_url(
        &format!("{LF_BASE}/ogd-local-forecasting_meta_point.csv"),
        &[],
        BODY_LIMIT,
    )?;
    let points = parse_points(&bytes);
    if points.is_empty() {
        return Err("no MeteoSwiss forecast points".to_string());
    }
    cache.save("history_ch-lf-points", 0.0, 0.0, &points);
    Ok(points)
}

#[derive(Deserialize)]
struct StacItems {
    #[serde(default)]
    features: Vec<StacFeature>,
}

#[derive(Clone, Deserialize)]
struct StacFeature {
    id: String,
    #[serde(default)]
    assets: BTreeMap<String, StacAsset>,
}

#[derive(Clone, Deserialize)]
struct StacAsset {
    href: String,
}

/// Latest hourly run of the localised forecast that has all six daily files.
/// A run during publication can have files for some parameters only; an
/// item without a complete run is skipped instead of mixing runs.
fn select_latest_run(mut features: Vec<StacFeature>) -> Option<BTreeMap<String, String>> {
    // STAC item ids are timestamp-prefixed (e.g. `20261215-ch`); newest first.
    features.sort_by(|a, b| b.id.cmp(&a.id));
    for feature in features {
        let mut by_param: BTreeMap<&str, BTreeMap<String, String>> = BTreeMap::new();
        // Asset names look like `vnut12.lssw.<run>.<param>.csv`.
        for (name, asset) in &feature.assets {
            let parts: Vec<&str> = name.split('.').collect();
            if parts.len() != 5 || parts[0] != "vnut12" || parts[4] != "csv" {
                continue;
            }
            let (run, param) = (parts[2], parts[3]);
            if let Some(known) = FORECAST_PARAMS.iter().find(|p| **p == param) {
                if !trusted_provider_url(LF_BASE, &asset.href) {
                    continue;
                }
                by_param.entry(known).or_default().insert(run.to_string(), asset.href.clone());
            }
        }
        let mut runs: Option<BTreeSet<String>> = None;
        for param in FORECAST_PARAMS {
            let Some(found) = by_param.get(param) else { runs = None; break };
            let current: BTreeSet<String> = found.keys().cloned().collect();
            runs = Some(match runs {
                None => current,
                Some(prev) => prev.intersection(&current).cloned().collect(),
            });
            if runs.as_ref().is_some_and(|set| set.is_empty()) {
                runs = None;
                break;
            }
        }
        let Some(runs) = runs else { continue };
        let Some(run) = runs.into_iter().max() else { continue };
        let mut out = BTreeMap::new();
        for param in FORECAST_PARAMS {
            out.insert(param.to_string(), by_param[param][&run].clone());
        }
        return Some(out);
    }
    None
}

fn latest_run() -> ApiResult<BTreeMap<String, String>> {
    let items: StacItems = get_json_url_limited(STAC_ITEMS, &[], BODY_LIMIT)?;
    select_latest_run(items.features)
        .ok_or_else(|| "no MeteoSwiss local forecast run available".to_string())
}

/// Parameter CSV timestamps start with `YYYYMMDD` (followed by hour/run);
/// keep only the calendar date for daily aggregation.
fn iso_date(stamp: &str) -> Option<String> {
    let day = stamp.get(..8)?;
    let date = NaiveDate::parse_from_str(day, "%Y%m%d").ok()?;
    Some(date.format("%Y-%m-%d").to_string())
}

/// One national CSV holds rows for every forecast point; column 3 is the
/// date-run stamp and column 4 the value. Filter by both point id and point
/// type because a numeric id can exist for different point types (e.g. town
/// vs ZIP code).
fn parse_param_csv(text: &str, pid: u32, ptype: u8) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    let mut lines = text.lines();
    let Some(header_line) = lines.next() else { return out };
    let header = fields(header_line);
    if header.len() < 4 { return out; }
    let want_id = pid.to_string();
    let want_type = ptype.to_string();
    for line in lines {
        let mut parts = line.split(';');
        let (Some(id), Some(ptype_s), Some(date), Some(value)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else { continue };
        if id.trim() != want_id || ptype_s.trim() != want_type {
            continue;
        }
        let Some(date) = iso_date(date.trim()) else { continue };
        if let Ok(v) = value.trim().parse::<f64>()
            && v.is_finite() {
                out.insert(date, v);
            }
    }
    out
}

/// MeteoSwiss pictogram number -> (condition, icon).
fn pictogram(code: u32) -> (&'static str, &'static str) {
    match code {
        1 => ("dry", "clear-day"),
        2 | 3 => ("dry", "partly-cloudy-day"),
        4 | 5 | 26 | 27 | 35 => ("dry", "cloudy"),
        28 => ("fog", "fog"),
        12 | 13 | 23 | 24 | 25 | 36..=42 => ("thunderstorm", "thunderstorm"),
        7 | 10 | 15 | 18 | 21 | 31 => ("sleet", "sleet"),
        8 | 11 | 16 | 19 | 22 | 30 | 34 => ("snow", "snow"),
        6 | 9 | 14 | 17 | 20 | 29 | 32 | 33 => ("rain", "rain"),
        _ => ("dry", "cloudy"),
    }
}

/// Build daily rows for one point from the six parameter CSVs. Dates come
/// from precipitation plus the temperature/pictogram series; a date without
/// any temperature or precipitation is skipped. Native q10/q90 are kept.
fn build_days(
    texts: &BTreeMap<&'static str, String>,
    pid: u32,
    ptype: u8,
) -> Vec<DailyForecast> {
    let mut cols: BTreeMap<&str, BTreeMap<String, f64>> = BTreeMap::new();
    for param in FORECAST_PARAMS {
        let map = texts
            .get(param)
            .map(|text| parse_param_csv(text, pid, ptype))
            .unwrap_or_default();
        cols.insert(param, map);
    }
    let mut dates: BTreeSet<String> = cols["rka150p0"].keys().cloned().collect();
    for param in ["tre200pn", "tre200px", "jp2000d0"] {
        dates.extend(cols[param].keys().cloned());
    }
    dates
        .into_iter()
        .filter_map(|date| {
            let tmin = cols["tre200pn"].get(&date).copied();
            let tmax = cols["tre200px"].get(&date).copied();
            let precipitation = cols["rka150p0"].get(&date).copied();
            if tmin.is_none() && tmax.is_none() && precipitation.is_none() {
                return None;
            }
            let (icon, condition) = match cols["jp2000d0"].get(&date).copied() {
                Some(code) if code >= 0.0 => {
                    let (condition, icon) = pictogram(code as u32);
                    (Some(icon.to_string()), Some(condition.to_string()))
                }
                _ => (None, None),
            };
            let q10 = cols["rreq10p0"].get(&date).copied();
            let q90 = cols["rreq90p0"].get(&date).copied();
            Some(DailyForecast {
                date,
                tmin,
                tmax,
                precipitation,
                precipitation_q10: q10,
                precipitation_q90: q90,
                sunshine_min: None,
                icon,
                condition,
            })
        })
        .collect()
}

/// National forecast CSVs are immutable per STAC asset URL. Cache the body by
/// asset href so switching Swiss towns does not re-download ~8 MB of identical
/// files for every forecast point.
const ASSET_TTL_SECS: i64 = 6 * 3600;

/// Cache keys must be filename-safe, so hash the long STAC href (FNV-1a)
/// and prefix it with the parameter name.
fn asset_cache_key(param: &str, href: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in href.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("ch-asset-{param}-{hash:016x}")
}

fn cached_asset_text(cache: &Cache, param: &str, href: &str) -> Result<String, String> {
    let key = asset_cache_key(param, href);
    if let Some((text, _)) = cache.load::<String>(&key, 0.0, 0.0, ASSET_TTL_SECS) {
        return Ok(text);
    }
    let bytes = get_bytes_url(href, &[], BODY_LIMIT)?;
    let text = latin1(&bytes);
    cache.save(&key, 0.0, 0.0, &text);
    Ok(text)
}

fn fetch_days(
    cache: &Cache,
    run_files: &BTreeMap<String, String>,
    pid: u32,
    ptype: u8,
) -> ApiResult<Vec<DailyForecast>> {
    let hrefs: Vec<(&'static str, &str)> = FORECAST_PARAMS.iter()
        .map(|param| {
            run_files.get(*param)
                .map(|href| (*param, href.as_str()))
                .ok_or_else(|| format!("missing MeteoSwiss forecast file {param}"))
        })
        .collect::<ApiResult<_>>()?;
    // The six national files are independent: fetch them in parallel.
    let results: Vec<Result<(&'static str, String), String>> = std::thread::scope(|scope| {
        let handles: Vec<_> = hrefs.iter()
            .map(|(param, href)| {
                scope.spawn(move || {
                    cached_asset_text(cache, param, href).map(|text| (*param, text))
                })
            })
            .collect();
        handles.into_iter()
            .map(|h| h.join().unwrap_or_else(|_| Err("MeteoSwiss forecast worker failed".to_string())))
            .collect()
    });
    let mut texts: BTreeMap<&'static str, String> = BTreeMap::new();
    for result in results {
        let (param, text) = result?;
        texts.insert(param, text);
    }
    let days = build_days(&texts, pid, ptype);
    if days.is_empty() {
        return Err("MeteoSwiss forecast had no data for the nearest point".to_string());
    }
    Ok(days)
}

#[derive(Serialize, Deserialize)]
struct CachedForecast {
    ptype: u8,
    pid: u32,
    days: Vec<DailyForecast>,
}

pub fn weather(cache: &Cache, lat: f64, lon: f64, _tz: &str) -> ApiResult<WeatherResponse> {
    let points = forecast_points(cache)?;
    let point = points
        .iter()
        .map(|p| (crate::pollen::distance_km(lat, lon, p.lat, p.lon), p))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, p)| p.clone())
        .ok_or("no MeteoSwiss forecast point")?;
    // The cached forecast is keyed by coarse location; only reuse it when it
    // was built for the same nearest point id/type (the grid may change).
    let days = match cache.load::<CachedForecast>("ch-forecast", lat, lon, FORECAST_TTL_SECS) {
        Some((cached, _)) if cached.ptype == point.ptype && cached.pid == point.id => cached.days,
        _ => {
            let files = latest_run()?;
            let days = fetch_days(cache, &files, point.id, point.ptype)?;
            cache.save(
                "ch-forecast",
                lat,
                lon,
                &CachedForecast { ptype: point.ptype, pid: point.id, days: days.clone() },
            );
            days
        }
    };
    // Hourly chart uses Open-Meteo's MeteoSwiss ICON-CH1 model (3 days), but a
    // failure there must not discard MeteoSwiss's own daily forecast.
    let (hourly, hourly_open_meteo) =
        match crate::provider::open_meteo::weather_with_model(lat, lon, HOURLY_MODEL, HOURLY_DAYS) {
            Ok(resp) if !resp.weather.is_empty() => (resp.weather, true),
            _ => (Vec::new(), false),
        };
    Ok(WeatherResponse {
        weather: hourly,
        fallback: false,
        days4_10_open_meteo: false,
        daily: days,
        hourly_open_meteo,
        confidence: Vec::new(),
        confidence_open_meteo: false,
    })
}

// ---- SwissMetNet current weather + history ----

/// SwissMetNet station CSVs live under the lowercase station abbreviation.
fn smn_csv_url(abbr: &str, kind: &str) -> String {
    let lower = abbr.to_ascii_lowercase();
    format!("{SMN_BASE}/{lower}/ogd-smn_{lower}_{kind}.csv")
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let stations = smn_stations()?;
    let (dist, station) =
        nearest_station(&stations, lat, lon).ok_or("no SwissMetNet station")?;
    let bytes = get_bytes_url(&smn_csv_url(&station.abbr, "t_now"), &[], BODY_LIMIT)?;
    parse_current(&latin1(&bytes), &station, dist, lat, lon)
        .ok_or_else(|| "no current SwissMetNet data".to_string())
}

fn parse_current(
    text: &str,
    station: &Station,
    dist_km: f64,
    lat: f64,
    lon: f64,
) -> Option<CurrentResponse> {
    let mut lines = text.lines();
    let header: Vec<String> = fields(lines.next()?).iter().map(|s| s.to_string()).collect();
    let i_ts = col(&header, "reference_timestamp")?;
    let i_temp = col(&header, "tre200s0");
    let i_hum = col(&header, "ure200s0");
    let i_dew = col(&header, "tde200s0");
    let i_rh = col(&header, "pp0qffs0");
    let i_wind = col(&header, "fu3010z0");
    let i_gust = col(&header, "fu3010z1");
    let i_dir = col(&header, "dkl010z0");
    let i_precip = col(&header, "rre150z0");
    let i_rad = col(&header, "gre000z0");
    let i_sun = col(&header, "sre000z0");
    let mut last: Option<Vec<&str>> = None;
    // Rows are in chronological order; keep the newest complete timestamp.
    let mut best_ts: Option<NaiveDateTime> = None;
    for line in lines {
        let f = fields(line);
        let Some(ts) = f.get(i_ts).and_then(|t| parse_date_time(t)) else { continue };
        if best_ts.is_none_or(|cur| ts >= cur) {
            best_ts = Some(ts);
            last = Some(f.into_iter().collect());
        }
    }
    let last = last?;
    let ts = best_ts?;
    let utc: DateTime<Utc> = ts.and_utc();
    let timestamp = crate::provider::to_local_dt(utc, ProviderId::MeteoSwiss, lat, lon).to_rfc3339();
    let temperature = num(&last, i_temp);
    let humidity = num(&last, i_hum);
    let dew_point = num(&last, i_dew).or_else(|| super::dew_point_c(temperature, humidity));
    // 10-minute sums/durations scaled to hourly rates: precipitation and
    // sunshine minutes in the last 10 min are both ×6.
    let precip_60 = num(&last, i_precip).map(|v| v * 6.0);
    let solar_60 = num(&last, i_rad).map(|v| v / 1000.0);
    let sunshine_60 = num(&last, i_sun).map(|v| v * 6.0);
    // Radiation > 50 W/m² counts as sunny for the condition icon.
    let sunny = num(&last, i_rad).map(|v| v > 50.0);
    let (condition, icon) =
        crate::provider::current_icon(temperature, precip_60, None, sunny, lon);
    Some(CurrentResponse {
        weather: CurrentWeather {
            timestamp,
            source_id: Some(1),
            icon,
            condition,
            temperature,
            dew_point,
            relative_humidity: humidity,
            // pp0qffs0 is QFF (pressure reduced to sea level).
            pressure_msl: num(&last, i_rh),
            visibility: None,
            cloud_cover: None,
            precipitation_60: precip_60,
            sunshine_60,
            solar_60,
            wind_speed_10: num(&last, i_wind),
            wind_direction_10: num(&last, i_dir),
            wind_gust_speed_10: num(&last, i_gust),
        },
        sources: vec![WeatherSource {
            id: 1,
            station_name: Some(station.name.clone()),
            height: station.height,
            distance: Some(dist_km * 1000.0),
        }],
        fallback: false,
    })
}

pub fn history_day(
    cache: &Cache,
    lat: f64,
    lon: f64,
    day: &str,
) -> ApiResult<Option<WeatherResponse>> {
    let date = NaiveDate::parse_from_str(day, "%Y-%m-%d")
        .map_err(|e| format!("invalid date {day}: {e}"))?;
    let stations = smn_stations()?;
    let (_, station) = nearest_station(&stations, lat, lon).ok_or("no SwissMetNet station")?;
    // The current year's CSV grows daily and is small (`d_recent`), so fetch
    // it fresh. Past years are immutable huge files (`d_historical`, ~3.8 MB),
    // cached parsed per station-year in the disk cache.
    let recent = date.year() >= chrono::Local::now().year();
    let rows: Vec<DailyForecast> = if recent {
        // The current year's file changes daily, so it is fetched fresh (~58 KB).
        let Some(bytes) =
            get_bytes_url_optional(&smn_csv_url(&station.abbr, "d_recent"), &[], BODY_LIMIT)?
        else {
            return Ok(None);
        };
        parse_daily_history(&latin1(&bytes))
    } else {
        // Past years are immutable: cache the parsed station-year (~3.8 MB
        // CSV parsed once) instead of downloading it per requested day.
        let key = format!("history_ch-{}", date.year());
        if let Some((rows, _)) = cache.load::<Vec<DailyForecast>>(
            &key, station.lat, station.lon, crate::cache::HISTORY_MAX_AGE_SECS,
        ) {
            rows
        } else {
            let Some(bytes) = get_bytes_url_optional(
                &smn_csv_url(&station.abbr, "d_historical"), &[], BIG_BODY_LIMIT,
            )? else {
                return Ok(None);
            };
            let rows = parse_daily_history(&latin1(&bytes));
            if !rows.is_empty() {
                cache.save(&key, station.lat, station.lon, &rows);
            }
            rows
        }
    };
    let Some(daily) = rows.into_iter().find(|d| d.date == day) else { return Ok(None) };
    Ok(Some(WeatherResponse {
        weather: Vec::new(),
        fallback: false,
        days4_10_open_meteo: false,
        daily: vec![daily],
        hourly_open_meteo: false, confidence: Vec::new(), confidence_open_meteo: false,
    }))
}

fn parse_daily_history(text: &str) -> Vec<DailyForecast> {
    let mut rows = Vec::new();
    let mut lines = text.lines();
    let Some(head) = lines.next() else { return rows };
    let header: Vec<String> = fields(head).iter().map(|s| s.to_string()).collect();
    let Some(i_ts) = col(&header, "reference_timestamp") else { return rows };
    let i_tmin = col(&header, "tre200dn");
    let i_tmax = col(&header, "tre200dx");
    let i_precip = col(&header, "rka150d0");
    let i_sun = col(&header, "sre000d0");
    for line in lines {
        let f = fields(line);
        let Some(date) = f.get(i_ts).and_then(|t| parse_date_time(t)).map(|t| t.date()) else {
            continue;
        };
        let daily = DailyForecast {
            date: date.format("%Y-%m-%d").to_string(),
            tmin: num(&f, i_tmin),
            tmax: num(&f, i_tmax),
            precipitation: num(&f, i_precip),
            precipitation_q10: None,
            precipitation_q90: None,
            sunshine_min: num(&f, i_sun),
            icon: None,
            condition: None,
        };
        if daily.tmin.is_some() || daily.tmax.is_some() || daily.precipitation.is_some() {
            rows.push(daily);
        }
    }
    rows
}

// ---- pollen (measured concentrations) ----

/// Measured daily pollen concentration (No/m³) -> load class. The thresholds
/// are a generic orientation because MeteoSwiss publishes concentrations, not
/// official load classes, for the automatic measurements.
fn pollen_level(count: f64) -> PollenLevel {
    if count <= 0.0 {
        PollenLevel::None
    } else if count <= 5.0 {
        PollenLevel::NoneToLow
    } else if count <= 20.0 {
        PollenLevel::Low
    } else if count <= 50.0 {
        PollenLevel::LowToModerate
    } else if count <= 100.0 {
        PollenLevel::Moderate
    } else if count <= 250.0 {
        PollenLevel::ModerateToHigh
    } else {
        PollenLevel::High
    }
}

/// (OGD species group, (preferred, fallback) column ids, app species).
const POLLEN_COLUMNS: [(&str, (&str, &str), PollenKind); 7] = [
    ("kaalnu", ("kaalnud1", "kaalnud0"), PollenKind::Erle),
    ("kabetu", ("kabetud1", "kabetud0"), PollenKind::Birke),
    ("kacory", ("kacoryd1", "kacoryd0"), PollenKind::Hasel),
    ("kafagu", ("kafagud1", "kafagud0"), PollenKind::Buche),
    ("kafrax", ("kafraxd1", "kafraxd0"), PollenKind::Esche),
    ("kaquer", ("kaquerd1", "kaquerd0"), PollenKind::Eiche),
    ("khpoac", ("khpoacd1", "khpoacd0"), PollenKind::Graeser),
];

/// Parse the newest row of a pollen station's `d_recent.csv`. Values are
/// daily mean concentrations (No/m³); prefer the `d1` column and fall back to
/// `d0` when it is missing.
fn parse_pollen_daily(text: &str, station: &str, today: NaiveDate) -> Option<PollenReport> {
    let mut lines = text.lines();
    let header: Vec<String> = fields(lines.next()?).iter().map(|s| s.to_string()).collect();
    let i_ts = col(&header, "reference_timestamp")?;
    let cols: Vec<(Option<usize>, Option<usize>, PollenKind)> = POLLEN_COLUMNS
        .iter()
        .map(|(_, (d1, d0), kind)| (col(&header, d1), col(&header, d0), *kind))
        .collect();
    let mut newest: Option<(NaiveDate, Vec<&str>)> = None;
    for line in lines {
        let f = fields(line);
        let Some(date) = f.get(i_ts).and_then(|t| parse_date_time(t)).map(|t| t.date()) else {
            continue;
        };
        if newest.as_ref().is_none_or(|(cur, _)| date >= *cur) {
            newest = Some((date, f.into_iter().collect()));
        }
    }
    let (date, row) = newest?;
    // The daily average is complete after midnight; allow yesterday's value,
    // but hide stale off-season rows instead of presenting them as today.
    if date < today - chrono::Duration::days(1) {
        return None;
    }
    let mut series = Vec::new();
    for (d1, d0, kind) in cols {
        let count = num(&row, d1).or_else(|| num(&row, d0));
        if let Some(count) = count {
            series.push((
                kind,
                PollenSeries { today: Some(pollen_level(count)), tomorrow: None, dayafter: None },
            ));
        }
    }
    if series.is_empty() {
        return None;
    }
    Some(PollenReport {
        last_update: date.format("%Y-%m-%d").to_string(),
        region: station.to_string(),
        partregion: String::new(),
        series,
        source: Some("meteoswiss".to_string()),
    })
}

pub fn pollen(lat: f64, lon: f64) -> ApiResult<Option<PollenReport>> {
    let stations = pollen_stations()?;
    let mut ordered = stations;
    ordered.sort_by(|a, b| {
        crate::pollen::distance_km(lat, lon, a.lat, a.lon)
            .total_cmp(&crate::pollen::distance_km(lat, lon, b.lat, b.lon))
    });
    let today = chrono::Local::now().date_naive();
    // Not every pollen station publishes recent data; try the three nearest.
    for station in ordered.into_iter().take(3) {
        let lower = station.abbr.to_ascii_lowercase();
        let url = format!("{POLLEN_BASE}/{lower}/ogd-pollen_{lower}_d_recent.csv");
        let Some(bytes) = get_bytes_url_optional(&url, &[], BODY_LIMIT)? else { continue };
        if let Some(report) = parse_pollen_daily(&latin1(&bytes), &station.name, today) {
            return Ok(Some(report));
        }
    }
    Ok(None)
}

// ---- BAFU forest fire danger (LV95 GeoJSON polygons) ----

fn bafu_level(v: &serde_json::Value) -> Option<u8> {
    let n = match v {
        serde_json::Value::Number(n) => n.as_u64()?,
        serde_json::Value::String(s) => s.trim().parse::<u64>().ok()?,
        _ => return None,
    };
    (1..=5).contains(&n).then_some(n as u8)
}

fn bafu_region_name(p: &serde_json::Value, lang: crate::i18n::Lang) -> String {
    use crate::i18n::Lang;
    let name = |key: &str| p.get(key).and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty());
    let preferred = match lang {
        Lang::De => "name_de",
        Lang::Fr => "name_fr",
        _ => "name_en",
    };
    name(preferred)
        .or_else(|| name("name_en"))
        .or_else(|| name("name_de"))
        .unwrap_or("BAFU")
        .to_string()
}

fn parse_bafu_fire_danger(
    bytes: &[u8],
    lat: f64,
    lon: f64,
    today: NaiveDate,
    lang: crate::i18n::Lang,
) -> ApiResult<Option<FireDangerReport>> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| format!("BAFU fire danger parse: {e}"))?;
    let features = value
        .get("features")
        .and_then(|f| f.as_array())
        .ok_or("BAFU fire danger missing features")?;
    let (e, n) = super::projection::wgs84_to_lv95(lat, lon);
    let mut best: Option<(u8, String, String)> = None;
    for feature in features {
        let Some(p) = feature.get("properties") else { continue };
        let Some(level) = p.get("level").and_then(bafu_level) else { continue };
        if best.as_ref().is_some_and(|(current, _, _)| level <= *current) {
            continue;
        }
        let polys = crate::warning_map::geojson_polygons_projected(feature);
        if polys.is_empty() || !crate::warning_map::point_in_polys(n, e, &polys) {
            continue;
        }
        let station_name = bafu_region_name(p, lang);
        let issued_date = p
            .get("valid_from")
            .and_then(|v| v.as_str())
            .and_then(|s| s.get(..10))
            .filter(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok())
            .map(str::to_string)
            .unwrap_or_else(|| today.to_string());
        best = Some((level, station_name, issued_date));
    }
    Ok(best.map(|(level, station_name, issued_date)| FireDangerReport {
        station_name,
        distance_km: 0.0,
        issued_date,
        days: vec![FireDangerDay { date: today.to_string(), level }],
        grassland: None,
    }))
}

pub fn fire_danger(lat: f64, lon: f64) -> ApiResult<Option<FireDangerReport>> {
    let bytes = super::cached_get_bytes_if(
        BAFU_FIRE_URL,
        &[],
        BODY_LIMIT,
        Duration::from_secs(30 * 60),
        |b| b.iter().find(|c| !c.is_ascii_whitespace()) == Some(&b'{'),
    )?
    .ok_or_else(|| "BAFU fire danger response is not JSON".to_string())?;
    let today = crate::provider::local_date(lat, lon, Utc::now());
    parse_bafu_fire_danger(&bytes, lat, lon, today, crate::i18n::lang())
}

/// SwissMetNet stations as map markers.
pub fn station_markers_in_bbox(_north: f64, _south: f64, _west: f64, _east: f64) -> ApiResult<Vec<crate::stations::StationMarker>> {
    Ok(smn_stations()?
        .into_iter()
        .map(|s| crate::stations::StationMarker {
            id: format!("meteoswiss:{}", s.abbr),
            name: s.name,
            lat: s.lat,
            lon: s.lon,
            elevation_m: s.height.filter(|h| h.is_finite()),
        })
        .collect())
}


// ---- MeteoSwiss OGD ODIM_H5 radar (precipitation + hail) ----

#[derive(Debug)]
struct OdimGrid {
    values: Vec<f64>,
    width: u32,
    height: u32,
}

fn slice_at(buf: &[u8], off: usize, len: usize) -> Option<&[u8]> {
    buf.get(off..off.checked_add(len)?)
}

fn u16_at(buf: &[u8], off: usize) -> Option<u16> {
    let b = slice_at(buf, off, 2)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(buf: &[u8], off: usize) -> Option<u32> {
    let b = slice_at(buf, off, 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn u64_at(buf: &[u8], off: usize) -> Option<u64> {
    let b = slice_at(buf, off, 8)?;
    Some(u64::from_le_bytes(b.try_into().ok()?))
}

/// Read an object header's messages, following v1 continuation blocks.
fn hdf5_messages(buf: &[u8], addr: u64) -> Result<Vec<(u16, &[u8])>, String> {
    let start = usize::try_from(addr).map_err(|_| "HDF5 address overflow".to_string())?;
    if buf.get(start) != Some(&1) {
        return Err("HDF5 object header version".into());
    }
    let hdr_size = u32_at(buf, start.checked_add(8).ok_or("HDF5 address overflow")?)
        .ok_or("HDF5 truncated object header")? as usize;
    let mut out = Vec::new();
    let mut chunks = vec![(start.checked_add(16).ok_or("HDF5 address overflow")?, hdr_size)];
    let mut next_chunk = 0usize;
    let mut hops = 0usize;
    while next_chunk < chunks.len() {
        let (mut off, len) = chunks[next_chunk];
        next_chunk += 1;
        let end = off.checked_add(len).ok_or("HDF5 chunk overflow")?;
        if end > buf.len() {
            return Err("HDF5 truncated object header chunk".into());
        }
        while off < end {
            if off.checked_add(8).is_none_or(|e| e > end) {
                return Err("HDF5 truncated message header".into());
            }
            let mtype = u16_at(buf, off).ok_or("HDF5 truncated message header")?;
            let msize = u16_at(buf, off + 2).ok_or("HDF5 truncated message header")? as usize;
            let data_start = off + 8;
            let data_end = data_start.checked_add(msize).ok_or("HDF5 message overflow")?;
            if data_end > end {
                return Err("HDF5 truncated message".into());
            }
            let data = &buf[data_start..data_end];
            if mtype == 0x0010 {
                if data.len() < 16 {
                    return Err("HDF5 truncated continuation message".into());
                }
                let c_off = u64_at(data, 0).ok_or("HDF5 truncated continuation message")?;
                let c_len = u64_at(data, 8).ok_or("HDF5 truncated continuation message")?;
                hops += 1;
                if hops > 64 {
                    return Err("HDF5 continuation cycle".into());
                }
                let c_off = usize::try_from(c_off)
                    .map_err(|_| "HDF5 continuation address overflow".to_string())?;
                let c_len = usize::try_from(c_len)
                    .map_err(|_| "HDF5 continuation length overflow".to_string())?;
                if c_off.checked_add(c_len).is_none_or(|e| e > buf.len()) {
                    return Err("HDF5 truncated continuation chunk".into());
                }
                chunks.push((c_off, c_len));
            } else {
                out.push((mtype, data));
            }
            off = data_end;
        }
    }
    Ok(out)
}

fn hdf5_find_message<'a>(msgs: &[(u16, &'a [u8])], mtype: u16) -> Option<&'a [u8]> {
    msgs.iter().find(|(t, _)| *t == mtype).map(|(_, data)| *data)
}

fn hdf5_symbol_table(buf: &[u8], group_addr: u64) -> Result<(u64, u64), String> {
    let msgs = hdf5_messages(buf, group_addr)?;
    let data = hdf5_find_message(&msgs, 0x0011)
        .ok_or("HDF5 group missing symbol table message")?;
    if data.len() < 16 {
        return Err("HDF5 truncated symbol table message".into());
    }
    Ok((
        u64_at(data, 0).ok_or("HDF5 truncated symbol table message")?,
        u64_at(data, 8).ok_or("HDF5 truncated symbol table message")?,
    ))
}

fn hdf5_heap_data_addr(buf: &[u8], heap_addr: u64) -> Result<usize, String> {
    let h = usize::try_from(heap_addr).map_err(|_| "HDF5 heap address overflow".to_string())?;
    if slice_at(buf, h, 4) != Some(b"HEAP") {
        return Err("HDF5 local heap magic".into());
    }
    let data = u64_at(buf, h.checked_add(24).ok_or("HDF5 heap overflow")?)
        .ok_or("HDF5 truncated local heap")?;
    usize::try_from(data).map_err(|_| "HDF5 heap data address overflow".into())
}

fn hdf5_snod_lookup(
    buf: &[u8],
    addr: u64,
    heap_data: usize,
    want: &str,
) -> Result<Option<u64>, String> {
    let a = usize::try_from(addr).map_err(|_| "HDF5 SNOD address overflow".to_string())?;
    if slice_at(buf, a, 4) != Some(b"SNOD") {
        return Err("HDF5 SNOD magic".into());
    }
    let count = u16_at(buf, a.checked_add(6).ok_or("HDF5 SNOD overflow")?)
        .ok_or("HDF5 truncated SNOD")? as usize;
    let start = a.checked_add(8).ok_or("HDF5 SNOD overflow")?;
    let size = count.checked_mul(40).ok_or("HDF5 SNOD overflow")?;
    if start.checked_add(size).is_none_or(|e| e > buf.len()) {
        return Err("HDF5 truncated SNOD".into());
    }
    for i in 0..count {
        let entry = start + i * 40;
        let name_off = u64_at(buf, entry).ok_or("HDF5 truncated SNOD entry")?;
        let obj_addr = u64_at(buf, entry + 8).ok_or("HDF5 truncated SNOD entry")?;
        let name_start = usize::try_from(name_off)
            .ok()
            .and_then(|off| heap_data.checked_add(off))
            .ok_or("HDF5 symbol name address overflow")?;
        let rest = buf.get(name_start..).ok_or("HDF5 symbol name out of range")?;
        let len = rest
            .iter()
            .position(|&b| b == 0)
            .ok_or("HDF5 unterminated symbol name")?;
        if &rest[..len] == want.as_bytes() {
            return Ok(Some(obj_addr));
        }
    }
    Ok(None)
}

fn hdf5_group_btree(
    buf: &[u8],
    addr: u64,
    depth: usize,
    visited: &mut usize,
    heap_data: usize,
    want: &str,
) -> Result<Option<u64>, String> {
    if depth > 16 {
        return Err("HDF5 group B-tree depth limit exceeded".into());
    }
    *visited += 1;
    if *visited > 4096 {
        return Err("HDF5 group B-tree node limit exceeded".into());
    }
    let a = usize::try_from(addr).map_err(|_| "HDF5 B-tree address overflow".to_string())?;
    if slice_at(buf, a, 4) != Some(b"TREE") {
        return Err("HDF5 group B-tree magic".into());
    }
    if buf.get(a.checked_add(4).ok_or("HDF5 B-tree overflow")?) != Some(&0) {
        return Err("HDF5 group B-tree type".into());
    }
    let level = *buf.get(a + 5).ok_or("HDF5 truncated group B-tree")?;
    let entries = u16_at(buf, a.checked_add(6).ok_or("HDF5 B-tree overflow")?)
        .ok_or("HDF5 truncated group B-tree")? as usize;
    let start = a.checked_add(24).ok_or("HDF5 B-tree overflow")?;
    let size = entries.checked_mul(16).ok_or("HDF5 B-tree overflow")?;
    if start.checked_add(size).is_none_or(|e| e > buf.len()) {
        return Err("HDF5 truncated group B-tree".into());
    }
    for i in 0..entries {
        let entry = start + i * 16;
        let child = u64_at(buf, entry + 8).ok_or("HDF5 truncated group B-tree entry")?;
        if level == 0 {
            *visited += 1;
            if *visited > 4096 {
                return Err("HDF5 group B-tree node limit exceeded".into());
            }
            if let Some(found) = hdf5_snod_lookup(buf, child, heap_data, want)? {
                return Ok(Some(found));
            }
        } else if let Some(found) =
            hdf5_group_btree(buf, child, depth + 1, visited, heap_data, want)?
        {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

fn hdf5_group_child(buf: &[u8], group_addr: u64, want: &str) -> Result<Option<u64>, String> {
    let (btree, heap) = hdf5_symbol_table(buf, group_addr)?;
    let heap_data = hdf5_heap_data_addr(buf, heap)?;
    let mut visited = 0usize;
    hdf5_group_btree(buf, btree, 0, &mut visited, heap_data, want)
}

fn hdf5_attr_f64(data: &[u8], want: &str) -> Option<f64> {
    if data.len() < 8 || data[0] != 1 {
        return None;
    }
    let name_size = u16_at(data, 2)? as usize;
    let dt_size = u16_at(data, 4)? as usize;
    let ds_size = u16_at(data, 6)? as usize;
    let name = data.get(8..8 + name_size)?;
    let name = &name[..name.iter().position(|&b| b == 0).unwrap_or(name.len())];
    if name != want.as_bytes() {
        return None;
    }
    let name_pad = (name_size + 7) & !7;
    let dt_start = 8 + name_pad;
    let dt = data.get(dt_start..dt_start + dt_size)?;
    if dt.len() < 8 || (dt[0] & 0x0F) != 1 {
        return None;
    }
    let big_endian = (dt[1] & 1) != 0;
    if u32_at(dt, 4)? as usize != 8 {
        return None;
    }
    let dt_pad = (dt_size + 7) & !7;
    let ds_pad = (ds_size + 7) & !7;
    let data_start = dt_start + dt_pad + ds_pad;
    let bytes = data.get(data_start..data_start + 8)?;
    let arr: [u8; 8] = bytes.try_into().ok()?;
    let value = if big_endian {
        f64::from_be_bytes(arr)
    } else {
        f64::from_le_bytes(arr)
    };
    value.is_finite().then_some(value)
}

fn hdf5_what_attr(buf: &[u8], data1_addr: u64, want: &str) -> Option<f64> {
    let what = hdf5_group_child(buf, data1_addr, "what").ok().flatten()?;
    let msgs = hdf5_messages(buf, what).ok()?;
    msgs.iter()
        .filter(|(mtype, _)| *mtype == 0x000C)
        .find_map(|(_, data)| hdf5_attr_f64(data, want))
}

fn hdf5_has_deflate_filter(data: &[u8]) -> bool {
    if data.len() < 2 {
        return false;
    }
    let version = data[0];
    let count = data[1] as usize;
    if version == 1 {
        let mut off = 8usize;
        for _ in 0..count {
            let Some(header) = data.get(off..off + 8) else {
                return false;
            };
            let id = u16::from_le_bytes([header[0], header[1]]);
            if id == 1 {
                return true;
            }
            let name_len = u16::from_le_bytes([header[2], header[3]]) as usize;
            let cd_nvals = u16::from_le_bytes([header[6], header[7]]) as usize;
            let name_pad = (name_len + 7) & !7;
            let Some(next) = off
                .checked_add(8)
                .and_then(|o| o.checked_add(name_pad))
                .and_then(|o| o.checked_add(cd_nvals.checked_mul(4)?))
            else {
                return false;
            };
            off = next;
        }
    } else if version == 2 {
        let mut off = 2usize;
        for _ in 0..count {
            let Some(header) = data.get(off..off + 6) else {
                return false;
            };
            let id = u16::from_le_bytes([header[0], header[1]]);
            if id == 1 {
                return true;
            }
            let cd_nvals = u16::from_le_bytes([header[4], header[5]]) as usize;
            let Some(next) = off
                .checked_add(6)
                .and_then(|o| o.checked_add(cd_nvals.checked_mul(4)?))
            else {
                return false;
            };
            off = next;
        }
    }
    false
}

fn hdf5_read_float(bytes: &[u8], elem_size: usize, big_endian: bool) -> Option<f64> {
    if elem_size == 8 {
        let arr: [u8; 8] = bytes.get(..8)?.try_into().ok()?;
        Some(if big_endian {
            f64::from_be_bytes(arr)
        } else {
            f64::from_le_bytes(arr)
        })
    } else {
        let arr: [u8; 4] = bytes.get(..4)?.try_into().ok()?;
        Some(if big_endian {
            f32::from_be_bytes(arr) as f64
        } else {
            f32::from_le_bytes(arr) as f64
        })
    }
}

fn hdf5_scale(value: f64, gain: f64, offset: f64) -> f64 {
    if value.is_finite() {
        value * gain + offset
    } else {
        value
    }
}

#[allow(clippy::too_many_arguments)]
fn hdf5_chunk_btree(
    buf: &[u8],
    addr: u64,
    depth: usize,
    visited: &mut usize,
    ndims: usize,
    chunk_h: usize,
    chunk_w: usize,
    elem_size: usize,
    big_endian: bool,
    has_deflate: bool,
    grid_w: usize,
    grid_h: usize,
    expected_chunk: usize,
    gain: f64,
    offset: f64,
    values: &mut [f64],
) -> Result<(), String> {
    if depth > 16 {
        return Err("HDF5 chunk B-tree depth limit exceeded".into());
    }
    *visited += 1;
    if *visited > 4096 {
        return Err("HDF5 chunk B-tree node limit exceeded".into());
    }
    let a = usize::try_from(addr).map_err(|_| "HDF5 chunk B-tree address overflow".to_string())?;
    if slice_at(buf, a, 4) != Some(b"TREE") {
        return Err("HDF5 chunk B-tree magic".into());
    }
    if buf.get(a.checked_add(4).ok_or("HDF5 chunk B-tree overflow")?) != Some(&1) {
        return Err("HDF5 chunk B-tree type".into());
    }
    let level = *buf.get(a + 5).ok_or("HDF5 truncated chunk B-tree")?;
    let entries = u16_at(buf, a.checked_add(6).ok_or("HDF5 chunk B-tree overflow")?)
        .ok_or("HDF5 truncated chunk B-tree")? as usize;
    let key_sz = 8usize
        .checked_add(ndims.checked_mul(8).ok_or("HDF5 chunk key overflow")?)
        .ok_or("HDF5 chunk key overflow")?;
    let entry_sz = key_sz.checked_add(8).ok_or("HDF5 chunk key overflow")?;
    let start = a.checked_add(24).ok_or("HDF5 chunk B-tree overflow")?;
    let size = entries.checked_mul(entry_sz).ok_or("HDF5 chunk B-tree overflow")?;
    if start.checked_add(size).is_none_or(|e| e > buf.len()) {
        return Err("HDF5 truncated chunk B-tree".into());
    }
    for i in 0..entries {
        let entry = start + i * entry_sz;
        let child = u64_at(buf, entry + key_sz).ok_or("HDF5 truncated chunk B-tree entry")?;
        if level == 0 {
            let chunk_size = u32_at(buf, entry).ok_or("HDF5 truncated chunk key")? as usize;
            let filter_mask = u32_at(buf, entry + 4).ok_or("HDF5 truncated chunk key")?;
            let chunk_y = u64_at(buf, entry + 8).ok_or("HDF5 truncated chunk key")?;
            let chunk_x = u64_at(buf, entry + 16).ok_or("HDF5 truncated chunk key")?;
            let caddr = usize::try_from(child)
                .map_err(|_| "HDF5 chunk address overflow".to_string())?;
            let cend = caddr.checked_add(chunk_size).ok_or("HDF5 chunk overflow")?;
            if cend > buf.len() {
                return Err("HDF5 truncated chunk data".into());
            }
            let decompressed = if has_deflate && filter_mask == 0 {
                use std::io::Read;
                let mut out = Vec::new();
                flate2::read::ZlibDecoder::new(&buf[caddr..cend])
                    .take((expected_chunk as u64).saturating_add(1))
                    .read_to_end(&mut out)
                    .map_err(|e| format!("HDF5 deflate: {e}"))?;
                if out.len() != expected_chunk {
                    return Err("HDF5 chunk size mismatch".into());
                }
                Some(out)
            } else {
                if chunk_size != expected_chunk {
                    return Err("HDF5 chunk size mismatch".into());
                }
                None
            };
            let data = match &decompressed {
                Some(out) => out.as_slice(),
                None => &buf[caddr..cend],
            };
            let y0 = usize::try_from(chunk_y).map_err(|_| "HDF5 chunk offset overflow")?;
            let x0 = usize::try_from(chunk_x).map_err(|_| "HDF5 chunk offset overflow")?;
            if y0 >= grid_h || x0 >= grid_w {
                continue;
            }
            for ry in 0..chunk_h {
                let Some(gy) = y0.checked_add(ry) else { break };
                if gy >= grid_h {
                    break;
                }
                for rx in 0..chunk_w {
                    let Some(gx) = x0.checked_add(rx) else { break };
                    if gx >= grid_w {
                        break;
                    }
                    let local = (ry * chunk_w + rx) * elem_size;
                    let bytes = data
                        .get(local..local + elem_size)
                        .ok_or("HDF5 truncated chunk sample")?;
                    let value = hdf5_read_float(bytes, elem_size, big_endian)
                        .ok_or("HDF5 truncated chunk sample")?;
                    values[gy * grid_w + gx] = hdf5_scale(value, gain, offset);
                }
            }
        } else {
            hdf5_chunk_btree(
                buf, child, depth + 1, visited, ndims, chunk_h, chunk_w, elem_size,
                big_endian, has_deflate, grid_w, grid_h, expected_chunk, gain, offset,
                values,
            )?;
        }
    }
    Ok(())
}

fn decode_odim_h5_f64(buf: &[u8]) -> ApiResult<OdimGrid> {
    if slice_at(buf, 0, 8) != Some(b"\x89HDF\r\n\x1a\n") {
        return Err("HDF5 bad magic".into());
    }
    if buf.get(8) != Some(&0) || buf.get(13) != Some(&8) || buf.get(14) != Some(&8) {
        return Err("HDF5 unsupported superblock layout".into());
    }
    let root = u64_at(buf, 64).ok_or("HDF5 truncated superblock")?;
    let dataset1 = hdf5_group_child(buf, root, "dataset1")?
        .ok_or("HDF5 missing /dataset1")?;
    let data1 = hdf5_group_child(buf, dataset1, "data1")?
        .ok_or("HDF5 missing /dataset1/data1")?;
    let data_addr = hdf5_group_child(buf, data1, "data")?
        .ok_or("HDF5 missing /dataset1/data1/data")?;
    let gain = hdf5_what_attr(buf, data1, "gain").unwrap_or(1.0);
    let offset = hdf5_what_attr(buf, data1, "offset").unwrap_or(0.0);
    let msgs = hdf5_messages(buf, data_addr)?;
    let dataspace = hdf5_find_message(&msgs, 0x0001)
        .ok_or("HDF5 dataset missing dataspace")?;
    if dataspace.len() < 24 || dataspace[1] != 2 {
        return Err("HDF5 datatype is not a 2-D grid".into());
    }
    let height = u64_at(dataspace, 8).ok_or("HDF5 truncated dataspace")?;
    let width = u64_at(dataspace, 16).ok_or("HDF5 truncated dataspace")?;
    if width == 0 || height == 0 {
        return Err("HDF5 empty dataset".into());
    }
    let cells = width.checked_mul(height).ok_or("HDF5 dataset dimensions overflow")?;
    if cells > 4096 * 4096 {
        return Err("HDF5 dataset too large".into());
    }
    let grid_w = usize::try_from(width).map_err(|_| "HDF5 width overflow")?;
    let grid_h = usize::try_from(height).map_err(|_| "HDF5 height overflow")?;
    let width_u32 = u32::try_from(width).map_err(|_| "HDF5 width overflow")?;
    let height_u32 = u32::try_from(height).map_err(|_| "HDF5 height overflow")?;
    let datatype = hdf5_find_message(&msgs, 0x0003)
        .ok_or("HDF5 dataset missing datatype")?;
    if datatype.len() < 8 || (datatype[0] & 0x0F) != 1 {
        return Err("HDF5 dataset datatype is not IEEE float".into());
    }
    let big_endian = (datatype[1] & 1) != 0;
    let elem_size = u32_at(datatype, 4).ok_or("HDF5 truncated datatype")? as usize;
    if elem_size != 4 && elem_size != 8 {
        return Err("HDF5 unsupported float width".into());
    }
    let has_deflate = hdf5_find_message(&msgs, 0x000B)
        .is_some_and(hdf5_has_deflate_filter);
    let layout = hdf5_find_message(&msgs, 0x0008)
        .ok_or("HDF5 dataset missing layout")?;
    if layout.len() < 2 || layout[0] != 3 {
        return Err("HDF5 unsupported dataset layout version".into());
    }
    match layout[1] {
        1 => {
            if layout.len() < 18 {
                return Err("HDF5 truncated contiguous layout".into());
            }
            let data_addr = u64_at(layout, 2).ok_or("HDF5 truncated contiguous layout")?;
            let data_size = u64_at(layout, 10).ok_or("HDF5 truncated contiguous layout")?;
            let expected = grid_w
                .checked_mul(grid_h)
                .and_then(|n| n.checked_mul(elem_size))
                .ok_or("HDF5 contiguous size overflow")?;
            if data_size < expected as u64 {
                return Err("HDF5 contiguous data truncated".into());
            }
            let start = usize::try_from(data_addr)
                .map_err(|_| "HDF5 contiguous address overflow".to_string())?;
            let size = usize::try_from(data_size)
                .map_err(|_| "HDF5 contiguous size overflow".to_string())?;
            let end = start.checked_add(size).ok_or("HDF5 contiguous overflow")?;
            if end > buf.len() {
                return Err("HDF5 truncated contiguous data".into());
            }
            let raw = &buf[start..start + expected];
            let mut values = Vec::with_capacity(grid_w * grid_h);
            for sample in raw.chunks_exact(elem_size) {
                let value = hdf5_read_float(sample, elem_size, big_endian)
                    .ok_or("HDF5 truncated contiguous sample")?;
                values.push(hdf5_scale(value, gain, offset));
            }
            Ok(OdimGrid { values, width: width_u32, height: height_u32 })
        }
        2 => {
            if layout.len() < 19 {
                return Err("HDF5 truncated chunked layout".into());
            }
            let ndims = layout[2] as usize;
            if ndims < 2 {
                return Err("HDF5 chunked layout dimensions".into());
            }
            let btree = u64_at(layout, 3).ok_or("HDF5 truncated chunked layout")?;
            let chunk_h = u32_at(layout, 11).ok_or("HDF5 truncated chunked layout")? as usize;
            let chunk_w = u32_at(layout, 15).ok_or("HDF5 truncated chunked layout")? as usize;
            if chunk_h == 0 || chunk_w == 0 {
                return Err("HDF5 empty chunk".into());
            }
            let expected_chunk = chunk_h
                .checked_mul(chunk_w)
                .and_then(|n| n.checked_mul(elem_size))
                .ok_or("HDF5 chunk size overflow")?;
            if expected_chunk > 4096 * 4096 * 8 {
                return Err("HDF5 chunk too large".into());
            }
            let mut values = vec![f64::NAN; grid_w * grid_h];
            let mut visited = 0usize;
            hdf5_chunk_btree(
                buf, btree, 0, &mut visited, ndims, chunk_h, chunk_w, elem_size,
                big_endian, has_deflate, grid_w, grid_h, expected_chunk, gain, offset,
                &mut values,
            )?;
            Ok(OdimGrid { values, width: width_u32, height: height_u32 })
        }
        _ => Err("HDF5 unsupported dataset layout class".into()),
    }
}

fn parse_radar_asset_timestamp(name: &str, prefix: &str) -> Option<DateTime<Utc>> {
    if !name.ends_with(".h5") {
        return None;
    }
    let rest = name.strip_prefix(prefix)?;
    let digits = |start: usize, end: usize| -> Option<u32> {
        let text = rest.get(start..end)?;
        if !text.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        text.parse().ok()
    };
    let yy = digits(0, 2)?;
    let ddd = digits(2, 5)?;
    let hh = digits(5, 7)?;
    let mm = digits(7, 9)?;
    let date = NaiveDate::from_yo_opt(2000 + yy as i32, ddd)?;
    let time = NaiveTime::from_hms_opt(hh, mm, 0)?;
    Some(DateTime::from_naive_utc_and_offset(date.and_time(time), Utc))
}

fn parse_radar_assets(
    feature: &StacFeature,
    prefix: &str,
    base: &str,
) -> Vec<(DateTime<Utc>, String)> {
    let mut out = Vec::new();
    for (name, asset) in &feature.assets {
        if !trusted_provider_url(base, &asset.href) {
            continue;
        }
        let Some(timestamp) = parse_radar_asset_timestamp(name, prefix) else {
            continue;
        };
        out.push((timestamp, asset.href.clone()));
    }
    out.sort_by_key(|(timestamp, _)| *timestamp);
    out.dedup_by_key(|(timestamp, _)| *timestamp);
    out
}

fn radar_item_assets(
    collection: &str,
    base: &str,
    prefix: &str,
    date: NaiveDate,
) -> ApiResult<Vec<(DateTime<Utc>, String)>> {
    let url = format!("{collection}/items/{}-ch", date.format("%Y%m%d"));
    let bytes = crate::provider::cached_get_bytes(&url, &[], RADAR_META_LIMIT, RADAR_STAC_TTL)?;
    let item: StacFeature = serde_json::from_slice(&bytes)
        .map_err(|e| format!("MeteoSwiss radar STAC parse: {e}"))?;
    Ok(parse_radar_assets(&item, prefix, base))
}

fn radar_assets(
    collection: &str,
    base: &str,
    prefix: &str,
    today: NaiveDate,
    needed: usize,
) -> ApiResult<Vec<(DateTime<Utc>, String)>> {
    let yesterday = today - chrono::Duration::days(1);
    let mut assets = match radar_item_assets(collection, base, prefix, today) {
        Ok(assets) => assets,
        Err(err) => match radar_item_assets(collection, base, prefix, yesterday) {
            Ok(assets) => return Ok(assets),
            Err(_) => return Err(err),
        },
    };
    if assets.len() < needed
        && let Ok(mut older) = radar_item_assets(collection, base, prefix, yesterday)
    {
        assets.append(&mut older);
        assets.sort_by_key(|(timestamp, _)| *timestamp);
        assets.dedup_by_key(|(timestamp, _)| *timestamp);
    }
    Ok(assets)
}

fn radar_timestamp(ts: DateTime<Utc>, lat: f64, lon: f64) -> String {
    crate::provider::to_local_rfc3339(
        &ts.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        ProviderId::MeteoSwiss,
        lat,
        lon,
    )
}

fn radar_precip_color(rate: f64) -> Option<[u8; 4]> {
    (rate > 0.0).then(|| {
        crate::radar::color_rgba_for(
            (rate / 0.12).round().clamp(1.0, i16::MAX as f64) as i16,
        )
    })
}

fn radar_frames_limited(
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
    widget: Option<crate::radar::WidgetRadarRequest>,
) -> ApiResult<crate::radar::RadarFrames> {
    let assets = radar_assets(
        RADAR_PRECIP_COLLECTION,
        RADAR_PRECIP_BASE,
        "rzc",
        now.date_naive(),
        12,
    )?;
    if assets.is_empty() {
        return Err("MeteoSwiss radar listing has no frames".into());
    }
    let start = assets.len().saturating_sub(12);
    let mut items: Vec<(String, String)> = assets
        .into_iter()
        .skip(start)
        .map(|(ts, href)| (radar_timestamp(ts, lat, lon), href))
        .collect();
    if widget.is_some() {
        let timestamps: Vec<String> = items.iter().map(|(ts, _)| ts.clone()).collect();
        items = crate::provider::limit_radar_frames(
            items,
            &timestamps,
            now,
            widget,
            crate::radar::WIDGET_FALLBACK_5MIN,
        );
    }
    let frames: Vec<(String, crate::radar::RadarFrameData)> =
        crate::provider::map_ordered(&items, 4, |(ts, href)| {
            let bytes = crate::provider::cached_get_bytes(
                href,
                &[],
                RADAR_BODY_LIMIT,
                RADAR_CACHE_TTL,
            )
            .ok()?;
            let grid = decode_odim_h5_f64(&bytes).ok()?;
            let overlay = crate::radar::meteoswiss_lv95_to_mercator(
                &grid.values,
                grid.width,
                grid.height,
                896,
                radar_precip_color,
            )?;
            Some((ts.clone(), crate::radar::RadarFrameData::Overlay(overlay)))
        })
        .into_iter()
        .flatten()
        .collect();
    if frames.is_empty() {
        return Err("MeteoSwiss radar frames unavailable".into());
    }
    Ok(crate::radar::RadarFrames { frames, has_forecast: false, quota: None })
}

pub fn radar_frames(lat: f64, lon: f64) -> ApiResult<crate::radar::RadarFrames> {
    radar_frames_limited(lat, lon, Utc::now(), None)
}

pub(crate) fn widget_radar_frames(
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
    request: crate::radar::WidgetRadarRequest,
) -> ApiResult<crate::radar::RadarFrames> {
    radar_frames_limited(lat, lon, now, Some(request))
}

pub fn radar_probe() -> ApiResult<String> {
    let now = Utc::now();
    let assets = radar_assets(
        RADAR_PRECIP_COLLECTION,
        RADAR_PRECIP_BASE,
        "rzc",
        now.date_naive(),
        12,
    )?;
    let count = assets.len();
    let (_, href) = assets
        .last()
        .ok_or_else(|| "MeteoSwiss radar listing has no frames".to_string())?;
    let bytes = crate::provider::cached_get_bytes(href, &[], RADAR_BODY_LIMIT, RADAR_CACHE_TTL)?;
    let grid = decode_odim_h5_f64(&bytes)?;
    let overlay = crate::radar::meteoswiss_lv95_to_mercator(
        &grid.values,
        grid.width,
        grid.height,
        896,
        radar_precip_color,
    )
    .ok_or_else(|| "MeteoSwiss radar overlay could not be built".to_string())?;
    Ok(format!("{}x{}, {count} frames", overlay.width, overlay.height))
}

pub(crate) fn fetch_hail_overlay(
    prefix: &str,
    color: fn(f64) -> Option<[u8; 4]>,
) -> ApiResult<crate::map_layers::MapLayerImage> {
    let now = Utc::now();
    let assets = radar_assets(
        RADAR_HAIL_COLLECTION,
        RADAR_HAIL_BASE,
        prefix,
        now.date_naive(),
        1,
    )?;
    let (_, href) = assets
        .last()
        .ok_or_else(|| "MeteoSwiss hail radar listing has no frames".to_string())?;
    let bytes = crate::provider::cached_get_bytes(href, &[], RADAR_BODY_LIMIT, RADAR_CACHE_TTL)?;
    let grid = decode_odim_h5_f64(&bytes)?;
    let overlay = crate::radar::meteoswiss_lv95_to_mercator(
        &grid.values,
        grid.width,
        grid.height,
        768,
        color,
    )
    .ok_or_else(|| "MeteoSwiss hail overlay could not be built".to_string())?;
    let png = crate::radar::encode_png_rgba(overlay.width, overlay.height, &overlay.rgba)?;
    Ok(crate::map_layers::MapLayerImage {
        png,
        north: overlay.north,
        south: overlay.south,
        west: overlay.west,
        east: overlay.east,
    })
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["CH"],
    tz: TzRule::EuDst(60),
    base_credits: &[(
        "MeteoSwiss Open Data",
        "https://www.meteoswiss.admin.ch",
    )],
    history_source_label: Some("MeteoSwiss"),
    forecast_days: 9,
    current: CurrentHandler::Native(super::meteoswiss::current_weather),
    weather: WeatherHandler::MeteoSwiss,
    history: HistoryHandler::MeteoSwiss,
    alerts: AlertsHandler::MeteoAlarm,
    fire_danger: FireDangerHandler::Simple(super::meteoswiss::fire_danger),
    flood: FloodHandler::SharedFlood,
    pollen: Some(super::meteoswiss::pollen),
    radar: RadarHandler::National {
        frames: super::meteoswiss::radar_frames,
        widget: Some(super::meteoswiss::widget_radar_frames),
    },
    map_layers: true,
    station_markers: StationMarkersHandler::Bbox(super::meteoswiss::station_markers_in_bbox),
    ..ProviderSpec::new(super::ProviderId::MeteoSwiss, "meteoswiss", "MeteoSwiss")
};

#[cfg(test)]
mod tests {
    use super::*;

    fn texts() -> BTreeMap<&'static str, String> {
        let mut map = BTreeMap::new();
        map.insert("tre200pn", latin1(include_bytes!("../../../../tests/fixtures/ch_lf_tre200pn.csv")));
        map.insert("tre200px", latin1(include_bytes!("../../../../tests/fixtures/ch_lf_tre200px.csv")));
        map.insert("rka150p0", latin1(include_bytes!("../../../../tests/fixtures/ch_lf_rka150p0.csv")));
        map.insert("rreq10p0", latin1(include_bytes!("../../../../tests/fixtures/ch_lf_rreq10p0.csv")));
        map.insert("rreq90p0", latin1(include_bytes!("../../../../tests/fixtures/ch_lf_rreq90p0.csv")));
        map.insert("jp2000d0", latin1(include_bytes!("../../../../tests/fixtures/ch_lf_jp2000d0.csv")));
        map
    }

    #[test]
    fn daily_forecast_carries_native_uncertainty() {
        let days = build_days(&texts(), 1, 1);
        assert_eq!(days.len(), 3);
        assert_eq!(days[0].date, "2026-12-13");
        assert_eq!(days[0].tmin, Some(-7.2));
        assert_eq!(days[0].tmax, Some(-0.8));
        assert_eq!(days[0].precipitation, Some(7.3));
        assert_eq!(days[0].precipitation_q10, Some(2.7));
        assert_eq!(days[0].precipitation_q90, Some(13.0));
        // Pictogram 19: very cloudy, intermittent snow.
        assert_eq!(days[0].icon.as_deref(), Some("snow"));
        assert!(days[0].precipitation_q10.unwrap() <= days[0].precipitation.unwrap());
        assert!(days[0].precipitation_q90.unwrap() >= days[0].precipitation.unwrap());
    }

    #[test]
    fn forecast_rows_are_filtered_by_point_type_and_id() {
        // Point (1, 2) exists in the same files for the ZIP code with id 1;
        // the fixture only carries a precipitation row for it.
        let zip = build_days(&texts(), 1, 2);
        assert_eq!(zip.len(), 1);
        assert_eq!(zip[0].date, "2026-12-13");
        assert_eq!(zip[0].precipitation, Some(99.9));
        assert!(build_days(&texts(), 99, 1).is_empty());
    }

    fn feature(id: &str, per_param: &[(&str, &[&str])]) -> StacFeature {
        let mut assets = BTreeMap::new();
        for (param, runs) in per_param {
            for run in *runs {
                let name = format!("vnut12.lssw.{run}.{param}.csv");
                assets.insert(name, StacAsset { href: format!("{LF_BASE}/{id}/{run}/{param}") });
            }
        }
        StacFeature { id: id.to_string(), assets }
    }

    #[test]
    fn partial_runs_are_skipped_instead_of_mixing_runs() {
        use FORECAST_PARAMS as P;
        // Newest item is mid-publish: the early parameters only have 21:00,
        // the later ones only 22:00 -> no complete run, must be skipped
        // (previously this indexed a missing key and panicked).
        let partial = feature("20261215-ch", &[
            (P[0], &["202612142100"]),
            (P[1], &["202612142100"]),
            (P[2], &["202612142200"]),
            (P[3], &["202612142200"]),
            (P[4], &["202612142200"]),
            (P[5], &["202612142200"]),
        ]);
        let complete = feature("20261214-ch", &[
            (P[0], &["202612142100", "202612142200"]),
            (P[1], &["202612142100", "202612142200"]),
            (P[2], &["202612142100", "202612142200"]),
            (P[3], &["202612142100", "202612142200"]),
            (P[4], &["202612142100", "202612142200"]),
            (P[5], &["202612142100", "202612142200"]),
        ]);
        let run = select_latest_run(vec![complete.clone(), partial]).expect("a complete run");
        assert!(run[P[0]].ends_with("/202612142200/tre200pn"));
        assert!(run[P[5]].ends_with("/202612142200/jp2000d0"));
        // The newest item wins when it has a complete run.
        let newer = feature("20261216-ch", &[
            (P[0], &["202612152300"]), (P[1], &["202612152300"]), (P[2], &["202612152300"]),
            (P[3], &["202612152300"]), (P[4], &["202612152300"]), (P[5], &["202612152300"]),
        ]);
        let run = select_latest_run(vec![complete, newer]).expect("newest complete");
        assert!(run[P[2]].contains("202612152300"));
        assert!(select_latest_run(vec![]).is_none());
    }

    #[test]
    fn pictogram_numbers_map_to_conditions() {
        assert_eq!(pictogram(1), ("dry", "clear-day"));
        assert_eq!(pictogram(5), ("dry", "cloudy"));
        assert_eq!(pictogram(14), ("rain", "rain"));
        assert_eq!(pictogram(22), ("snow", "snow"));
        assert_eq!(pictogram(24), ("thunderstorm", "thunderstorm"));
        assert_eq!(pictogram(28), ("fog", "fog"));
        assert_eq!(pictogram(35), ("dry", "cloudy"));
        // Codes 36..=42 are thunderstorm variants (some with snow/rain showers).
        assert_eq!(pictogram(37), ("thunderstorm", "thunderstorm"));
        assert_eq!(pictogram(38), ("thunderstorm", "thunderstorm"));
        assert_eq!(pictogram(39), ("thunderstorm", "thunderstorm"));
    }

    #[test]
    fn stations_and_points_metadata_parse() {
        let stations = parse_stations(include_bytes!("../../../../tests/fixtures/ch_smn_stations.csv"));
        assert_eq!(stations.len(), 3);
        assert!(stations.iter().any(|s| s.name.contains("Adelboden")));
        let points = parse_points(include_bytes!("../../../../tests/fixtures/ch_lf_points.csv"));
        assert_eq!(points.len(), 3);
        assert_eq!(points[0].id, 1);
        assert_eq!(points[0].ptype, 1);
    }

    #[test]
    fn current_weather_uses_the_newest_swissmetnet_row() {
        let stations = parse_stations(include_bytes!("../../../../tests/fixtures/ch_smn_stations.csv"));
        let station = stations[0].clone();
        let resp = parse_current(
            &latin1(include_bytes!("../../../../tests/fixtures/ch_smn_t_now.csv")),
            &station, 3.2, 47.48, 8.54,
        )
        .expect("current weather");
        assert_eq!(resp.weather.temperature, Some(6.1));
        assert_eq!(resp.weather.relative_humidity, Some(83.3));
        assert_eq!(resp.weather.wind_speed_10, Some(9.0));
        assert!(resp.weather.precipitation_60.is_some());
        assert!(resp.weather.timestamp.contains("2026-12-14"));
        assert_eq!(resp.sources[0].station_name.as_deref(), Some(station.name.as_str()));
    }

    #[test]
    fn station_history_reads_the_requested_day() {
        let text = latin1(include_bytes!("../../../../tests/fixtures/ch_smn_d_recent.csv"));
        let rows = parse_daily_history(&text);
        let day = rows.iter().find(|d| d.date == "2026-01-01").expect("history day");
        assert!(day.tmin.is_some() && day.tmax.is_some());
        assert!(!rows.iter().any(|d| d.date == "2026-07-01"));
    }

    #[test]
    fn pollen_concentrations_map_to_load_classes() {
        assert_eq!(pollen_level(0.0), PollenLevel::None);
        assert_eq!(pollen_level(5.0), PollenLevel::NoneToLow);
        assert_eq!(pollen_level(20.0), PollenLevel::Low);
        assert_eq!(pollen_level(51.0), PollenLevel::Moderate);
        assert_eq!(pollen_level(250.0), PollenLevel::ModerateToHigh);
        assert_eq!(pollen_level(400.0), PollenLevel::High);
    }

    #[test]
    #[ignore = "network: live MeteoSwiss endpoints"]
    fn live_forecast_current_history_and_pollen() {
        let cache = Cache::new(std::env::temp_dir().join("regenschirm-live-ch"));
        let resp = weather(&cache, 47.377, 8.542, "Europe/Zurich").expect("live weather");
        assert_eq!(resp.daily.len(), 9, "9-day local forecast: {:?}", resp.daily);
        assert!(resp.daily[0].tmin.is_some() && resp.daily[0].tmax.is_some());
        assert!(resp.daily[0].precipitation.is_some());
        assert!(resp.daily[0].precipitation_q10.is_some());
        assert!(resp.daily[0].precipitation_q90.is_some());
        assert!(resp.hourly_open_meteo, "hourly via Open-Meteo ICON-CH1");
        assert!(resp.weather.len() >= 48, "hourly records: {}", resp.weather.len());
        let cur = current_weather(47.377, 8.542).expect("live current");
        assert!(cur.weather.temperature.is_some());
        assert!(cur.sources.first().and_then(|s| s.station_name.as_ref()).is_some());
        let hist = history_day(&cache, 47.377, 8.542, "2026-12-10").expect("live history");
        assert!(hist.is_some_and(|h| !h.daily.is_empty()));
        let _ = pollen(47.377, 8.542).expect("live pollen");
    }

    #[test]
    fn pollen_daily_rows_produce_a_report_for_recent_data() {
        let text = latin1(include_bytes!("../../../../tests/fixtures/ch_pollen_daily.csv"));
        let fresh = parse_pollen_daily(&text, "Bern", NaiveDate::from_ymd_opt(2025, 5, 14).unwrap())
            .expect("pollen report");
        assert_eq!(fresh.last_update, "2025-05-13");
        let level = |kind: PollenKind| {
            fresh.series.iter().find(|(k, _)| *k == kind).unwrap().1.clone()
        };
        // 13 May: grass 25 No/m3, birch 0, oak 6.
        let grass = level(PollenKind::Graeser);
        assert_eq!(grass.today, Some(PollenLevel::LowToModerate));
        assert!(grass.tomorrow.is_none());
        assert_eq!(level(PollenKind::Birke).today, Some(PollenLevel::None));
        assert_eq!(level(PollenKind::Eiche).today, Some(PollenLevel::Low));
        assert!(fresh.series.iter().any(|(k, _)| *k == PollenKind::Buche));
        // Off-season stale rows are hidden rather than shown as today.
        assert!(parse_pollen_daily(&text, "Bern", NaiveDate::from_ymd_opt(2025, 12, 14).unwrap()).is_none());
    }

    fn bafu_feature(
        center_lat: f64,
        center_lon: f64,
        half_m: f64,
        level: u64,
        names: (&str, &str, &str),
        valid_from: Option<&str>,
    ) -> serde_json::Value {
        let (e, n) = crate::provider::projection::wgs84_to_lv95(center_lat, center_lon);
        let ring = vec![
            serde_json::json!([e - half_m, n - half_m]),
            serde_json::json!([e + half_m, n - half_m]),
            serde_json::json!([e + half_m, n + half_m]),
            serde_json::json!([e - half_m, n + half_m]),
            serde_json::json!([e - half_m, n - half_m]),
        ];
        let mut props = serde_json::json!({
            "level": level,
            "name_de": names.0,
            "name_fr": names.1,
            "name_en": names.2,
        });
        if let Some(v) = valid_from {
            props["valid_from"] = serde_json::json!(v);
        }
        serde_json::json!({
            "type": "Feature",
            "geometry": { "type": "Polygon", "coordinates": [ring] },
            "properties": props,
        })
    }

    #[test]
    fn bafu_geojson_polygon_hit_picks_highest_and_localizes() {
        let today = NaiveDate::from_ymd_opt(2026, 7, 10).unwrap();
        let (lat, lon) = (46.9480, 7.4474);
        let low = bafu_feature(lat, lon, 500.0, 2, ("Low-DE", "Low-FR", "Low-EN"), Some("2026-07-09T12:00:00+02:00"));
        let high = bafu_feature(lat, lon, 500.0, 4, ("High-DE", "High-FR", "High-EN"), Some("2026-07-09T12:00:00+02:00"));
        let json = serde_json::json!({ "features": [low, high] }).to_string();
        let report = parse_bafu_fire_danger(json.as_bytes(), lat, lon, today, crate::i18n::Lang::De)
            .unwrap()
            .expect("report");
        assert_eq!(report.station_name, "High-DE");
        assert_eq!(report.issued_date, "2026-07-09");
        assert_eq!(report.days, vec![FireDangerDay { date: "2026-07-10".into(), level: 4 }]);

        let feature = bafu_feature(lat, lon, 500.0, 3, ("Name-DE", "Nom-FR", "Name-EN"), None);
        let json = serde_json::json!({ "features": [feature] }).to_string();
        let fr = parse_bafu_fire_danger(json.as_bytes(), lat, lon, today, crate::i18n::Lang::Fr)
            .unwrap()
            .expect("report");
        assert_eq!(fr.station_name, "Nom-FR");
        assert_eq!(fr.issued_date, "2026-07-10");
        let en = parse_bafu_fire_danger(json.as_bytes(), lat, lon, today, crate::i18n::Lang::En)
            .unwrap()
            .expect("report");
        assert_eq!(en.station_name, "Name-EN");
    }

    #[test]
    fn bafu_geojson_ignores_invalid_levels_and_outside_points() {
        let today = NaiveDate::from_ymd_opt(2026, 7, 10).unwrap();
        let (lat, lon) = (46.9480, 7.4474);
        let zero = bafu_feature(lat, lon, 500.0, 0, ("x", "x", "x"), None);
        let six = bafu_feature(lat, lon, 500.0, 6, ("x", "x", "x"), None);
        let json = serde_json::json!({ "features": [zero, six] }).to_string();
        assert!(parse_bafu_fire_danger(json.as_bytes(), lat, lon, today, crate::i18n::Lang::En)
            .unwrap()
            .is_none());

        let feature = bafu_feature(lat, lon, 500.0, 3, ("x", "x", "x"), None);
        let json = serde_json::json!({ "features": [feature] }).to_string();
        assert!(parse_bafu_fire_danger(json.as_bytes(), 47.3769, 8.5417, today, crate::i18n::Lang::En)
            .unwrap()
            .is_none());

        assert!(parse_bafu_fire_danger(b"<html>maintenance</html>", lat, lon, today, crate::i18n::Lang::En)
            .is_err());
        assert!(parse_bafu_fire_danger(b"{}", lat, lon, today, crate::i18n::Lang::En).is_err());
    }

    struct H5Fixture {
        values: Vec<f64>,
        width: usize,
        height: usize,
        deflate: bool,
        big_endian: bool,
        elem_size: usize,
        gain: Option<f64>,
        offset: Option<f64>,
    }

    struct H5Writer {
        buf: Vec<u8>,
    }

    impl H5Writer {
        fn new() -> Self {
            let mut buf = vec![0u8; 96];
            buf[..8].copy_from_slice(b"\x89HDF\r\n\x1a\n");
            buf[13] = 8;
            buf[14] = 8;
            Self { buf }
        }

        fn alloc(&mut self, size: usize) -> usize {
            let off = self.buf.len();
            self.buf.resize(off + size, 0);
            off
        }

        fn put(&mut self, off: usize, bytes: &[u8]) {
            self.buf[off..off + bytes.len()].copy_from_slice(bytes);
        }

        fn put_u16(&mut self, off: usize, value: u16) {
            self.put(off, &value.to_le_bytes());
        }

        fn put_u32(&mut self, off: usize, value: u32) {
            self.put(off, &value.to_le_bytes());
        }

        fn put_u64(&mut self, off: usize, value: u64) {
            self.put(off, &value.to_le_bytes());
        }

        fn write_oh(&mut self, addr: usize, messages: &[(u16, Vec<u8>)]) {
            self.buf[addr] = 1;
            let size: usize = messages.iter().map(|(_, data)| 8 + data.len()).sum();
            self.put_u32(addr + 8, size as u32);
            let mut pos = addr + 16;
            for (mtype, data) in messages {
                self.put_u16(pos, *mtype);
                self.put_u16(pos + 2, data.len() as u16);
                pos += 8;
                self.put(pos, data);
                pos += data.len();
            }
        }

        fn write_group(&mut self, oh_addr: usize, entries: &[(&str, u64)]) {
            let heap = self.alloc(32);
            self.put(heap, b"HEAP");
            let mut names = Vec::new();
            let mut offsets = Vec::new();
            for (name, obj) in entries {
                offsets.push((names.len() as u64, *obj));
                names.extend_from_slice(name.as_bytes());
                names.push(0);
            }
            let data_seg = self.alloc(names.len());
            self.put(data_seg, &names);
            self.put_u64(heap + 24, data_seg as u64);
            let btree = self.alloc(24 + 16);
            self.put(btree, b"TREE");
            self.buf[btree + 4] = 0;
            self.buf[btree + 5] = 0;
            self.put_u16(btree + 6, 1);
            let snod = self.alloc(8 + entries.len() * 40);
            self.put(snod, b"SNOD");
            self.put_u16(snod + 6, entries.len() as u16);
            for (i, (name_off, obj_addr)) in offsets.iter().enumerate() {
                let entry = snod + 8 + i * 40;
                self.put_u64(entry, *name_off);
                self.put_u64(entry + 8, *obj_addr);
            }
            self.put_u64(btree + 24, 0);
            self.put_u64(btree + 32, snod as u64);
            let mut msg = Vec::with_capacity(16);
            msg.extend_from_slice(&(btree as u64).to_le_bytes());
            msg.extend_from_slice(&(heap as u64).to_le_bytes());
            self.write_oh(oh_addr, &[(0x0011, msg)]);
        }

        fn f64_attr(&mut self, name: &str, value: f64, big_endian: bool) -> Vec<u8> {
            let name_size = name.len() + 1;
            let mut name_bytes = name.as_bytes().to_vec();
            name_bytes.push(0);
            while !name_bytes.len().is_multiple_of(8) {
                name_bytes.push(0);
            }
            let mut dt = vec![0u8; 8];
            dt[0] = 0x11;
            dt[1] = if big_endian { 0x21 } else { 0x20 };
            dt[4..8].copy_from_slice(&8u32.to_le_bytes());
            let ds = [0u8, 0, 0, 0, 1, 0, 0, 0];
            let mut data = Vec::new();
            data.extend_from_slice(&[1, 0]);
            data.extend_from_slice(&(name_size as u16).to_le_bytes());
            data.extend_from_slice(&(dt.len() as u16).to_le_bytes());
            data.extend_from_slice(&(ds.len() as u16).to_le_bytes());
            data.extend_from_slice(&name_bytes);
            data.extend_from_slice(&dt);
            data.extend_from_slice(&ds);
            if big_endian {
                data.extend_from_slice(&value.to_be_bytes());
            } else {
                data.extend_from_slice(&value.to_le_bytes());
            }
            data
        }
    }

    fn build_h5(f: &H5Fixture) -> Vec<u8> {
        assert_eq!(f.values.len(), f.width * f.height);
        let mut w = H5Writer::new();
        let root = w.alloc(256);
        let dataset1 = w.alloc(256);
        let data1 = w.alloc(256);
        let data = w.alloc(256);
        let what = (f.gain.is_some() || f.offset.is_some()).then(|| w.alloc(256));
        w.put_u64(64, root as u64);

        let mut raw = Vec::new();
        for value in &f.values {
            if f.elem_size == 8 {
                if f.big_endian {
                    raw.extend_from_slice(&value.to_be_bytes());
                } else {
                    raw.extend_from_slice(&value.to_le_bytes());
                }
            } else {
                let value = *value as f32;
                if f.big_endian {
                    raw.extend_from_slice(&value.to_be_bytes());
                } else {
                    raw.extend_from_slice(&value.to_le_bytes());
                }
            }
        }

        let layout = if f.deflate {
            use flate2::write::ZlibEncoder;
            use std::io::Write;
            let mut encoder = ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
            encoder.write_all(&raw).unwrap();
            let compressed = encoder.finish().unwrap();
            let chunk = w.alloc(compressed.len());
            w.put(chunk, &compressed);
            let btree = w.alloc(24 + 32 + 8);
            w.put(btree, b"TREE");
            w.buf[btree + 4] = 1;
            w.buf[btree + 5] = 0;
            w.put_u16(btree + 6, 1);
            let entry = btree + 24;
            w.put_u32(entry, compressed.len() as u32);
            w.put_u32(entry + 4, 0);
            w.put_u64(entry + 8, 0);
            w.put_u64(entry + 16, 0);
            w.put_u64(entry + 24, 0);
            w.put_u64(entry + 32, chunk as u64);
            let mut layout = vec![3u8, 2, 3];
            layout.extend_from_slice(&(btree as u64).to_le_bytes());
            layout.extend_from_slice(&(f.height as u32).to_le_bytes());
            layout.extend_from_slice(&(f.width as u32).to_le_bytes());
            layout.extend_from_slice(&(f.elem_size as u32).to_le_bytes());
            layout
        } else {
            let data_addr = w.alloc(raw.len());
            w.put(data_addr, &raw);
            let mut layout = vec![3u8, 1];
            layout.extend_from_slice(&(data_addr as u64).to_le_bytes());
            layout.extend_from_slice(&(raw.len() as u64).to_le_bytes());
            layout
        };

        let mut dataspace = vec![1u8, 2, 1, 0, 0, 0, 0, 0];
        dataspace.extend_from_slice(&(f.height as u64).to_le_bytes());
        dataspace.extend_from_slice(&(f.width as u64).to_le_bytes());
        let mut datatype = vec![0u8; 8];
        datatype[0] = 0x11;
        datatype[1] = if f.big_endian { 0x21 } else { 0x20 };
        datatype[4..8].copy_from_slice(&(f.elem_size as u32).to_le_bytes());
        let mut messages = vec![(0x0001, dataspace), (0x0003, datatype)];
        if f.deflate {
            let mut filter = vec![1u8, 1, 0, 0, 0, 0, 0, 0];
            filter.extend_from_slice(&[1, 0, 8, 0, 1, 0, 1, 0]);
            filter.extend_from_slice(b"deflate\0");
            filter.extend_from_slice(&6u32.to_le_bytes());
            filter.extend_from_slice(&0u32.to_le_bytes());
            messages.push((0x000B, filter));
        }
        messages.push((0x0008, layout));
        w.write_oh(data, &messages);

        if let Some(what_addr) = what {
            let mut attrs = Vec::new();
            if let Some(gain) = f.gain {
                let data = w.f64_attr("gain", gain, f.big_endian);
                attrs.push((0x000C, data));
            }
            if let Some(offset) = f.offset {
                let data = w.f64_attr("offset", offset, f.big_endian);
                attrs.push((0x000C, data));
            }
            w.write_oh(what_addr, &attrs);
        }
        let mut data1_entries = vec![("data", data as u64)];
        if let Some(what_addr) = what {
            data1_entries.push(("what", what_addr as u64));
        }
        w.write_group(data1, &data1_entries);
        w.write_group(dataset1, &[("data1", data1 as u64)]);
        w.write_group(root, &[("dataset1", dataset1 as u64)]);
        w.buf
    }

    #[test]
    fn odim_h5_decodes_deflate_big_endian_f64_with_nan_and_scale() {
        let values = vec![0.0, 2.5, f64::NAN, -1.0, 4.0, 100.0];
        let buf = build_h5(&H5Fixture {
            values: values.clone(),
            width: 3,
            height: 2,
            deflate: true,
            big_endian: true,
            elem_size: 8,
            gain: Some(2.0),
            offset: Some(1.0),
        });
        let grid = decode_odim_h5_f64(&buf).expect("decode chunked HDF5");
        assert_eq!((grid.width, grid.height), (3, 2));
        assert_eq!(grid.values.len(), 6);
        for (got, raw) in grid.values.iter().zip(values) {
            if raw.is_nan() {
                assert!(got.is_nan());
            } else {
                assert!((got - (raw * 2.0 + 1.0)).abs() < 1e-12, "{got} vs {raw}");
            }
        }
        // NaN nodata stays NaN even with scaling attributes.
        assert!(grid.values[2].is_nan());
    }

    #[test]
    fn odim_h5_decodes_contiguous_little_endian_f32() {
        let values = vec![1.5, -2.25, 0.0, 3.5];
        let buf = build_h5(&H5Fixture {
            values: values.clone(),
            width: 2,
            height: 2,
            deflate: false,
            big_endian: false,
            elem_size: 4,
            gain: None,
            offset: None,
        });
        let grid = decode_odim_h5_f64(&buf).expect("decode contiguous HDF5");
        assert_eq!((grid.width, grid.height), (2, 2));
        for (got, raw) in grid.values.iter().zip(values) {
            let expected = raw as f32 as f64;
            assert!((got - expected).abs() < 1e-6, "{got} vs {expected}");
        }
    }

    #[test]
    fn odim_h5_rejects_corrupt_and_oversized_inputs() {
        let valid = build_h5(&H5Fixture {
            values: vec![1.0, 2.0, 3.0, 4.0],
            width: 2,
            height: 2,
            deflate: true,
            big_endian: true,
            elem_size: 8,
            gain: None,
            offset: None,
        });
        let mut bad_magic = valid.clone();
        bad_magic[0] = 0;
        assert!(decode_odim_h5_f64(&bad_magic).is_err());
        for cut in [20usize, 64, 100, valid.len() / 2, valid.len() - 1] {
            assert!(decode_odim_h5_f64(&valid[..cut]).is_err(), "cut {cut}");
        }

        let mut oversized = valid.clone();
        let pos = oversized
            .windows(24)
            .position(|w| {
                w[0] == 1
                    && w[1] == 2
                    && w[2] == 1
                    && w[3..8] == [0; 5]
                    && w[8..16] == 2u64.to_le_bytes()
                    && w[16..24] == 2u64.to_le_bytes()
            })
            .expect("dataspace message");
        oversized[pos + 8..pos + 16].copy_from_slice(&5000u64.to_le_bytes());
        oversized[pos + 16..pos + 24].copy_from_slice(&5000u64.to_le_bytes());
        assert!(decode_odim_h5_f64(&oversized).is_err());

        let mut cyclic = vec![0u8; 96 + 64];
        cyclic[..8].copy_from_slice(b"\x89HDF\r\n\x1a\n");
        cyclic[13] = 8;
        cyclic[14] = 8;
        cyclic[64..72].copy_from_slice(&96u64.to_le_bytes());
        cyclic[96] = 1;
        cyclic[104..108].copy_from_slice(&24u32.to_le_bytes());
        cyclic[112..114].copy_from_slice(&0x0010u16.to_le_bytes());
        cyclic[114..116].copy_from_slice(&16u16.to_le_bytes());
        cyclic[120..128].copy_from_slice(&112u64.to_le_bytes());
        cyclic[128..136].copy_from_slice(&24u64.to_le_bytes());
        let err = decode_odim_h5_f64(&cyclic).expect_err("continuation cycle");
        assert!(err.contains("continuation"), "{err}");
    }

    fn stac_feature(assets: Vec<(&str, String)>) -> StacFeature {
        StacFeature {
            id: "20270102-ch".into(),
            assets: assets
                .into_iter()
                .map(|(name, href)| (name.to_string(), StacAsset { href }))
                .collect(),
        }
    }

    #[test]
    fn radar_assets_parse_prefix_timestamps_sort_dedup_and_reject_untrusted() {
        let rzc = |name: &str| format!("{RADAR_PRECIP_BASE}/20270102-ch/{name}");
        let feature = stac_feature(vec![
            ("rzc270021805vl.001.h5", rzc("rzc270021805vl.001.h5")),
            ("rzc240600000vl.001.h5", rzc("rzc240600000vl.001.h5")),
            ("rzc270020000vl.001.h5", rzc("rzc270020000vl.001.h5")),
            ("rzc270020000vl.002.h5", rzc("rzc270020000vl.002.h5")),
            (
                "rzc270020005vl.001.h5",
                "https://evil.example/rzc270020005vl.001.h5".to_string(),
            ),
            ("bzc270021805vl.845.h5", rzc("bzc270021805vl.845.h5")),
            ("rzc270022400vl.001.h5", rzc("rzc270022400vl.001.h5")),
        ]);
        let assets = parse_radar_assets(&feature, "rzc", RADAR_PRECIP_BASE);
        let times: Vec<String> = assets
            .iter()
            .map(|(ts, _)| ts.format("%Y-%m-%dT%H:%M:%SZ").to_string())
            .collect();
        assert_eq!(
            times,
            vec![
                "2024-02-29T00:00:00Z",
                "2027-01-02T00:00:00Z",
                "2027-01-02T18:05:00Z",
            ]
        );

        let hail = stac_feature(vec![
            (
                "bzc270021805vl.845.h5",
                format!("{RADAR_HAIL_BASE}/20270102-ch/bzc270021805vl.845.h5"),
            ),
            (
                "mzc270021805vl.850.h5",
                format!("{RADAR_HAIL_BASE}/20270102-ch/mzc270021805vl.850.h5"),
            ),
            (
                "bzc270020000vl.845.json",
                format!("{RADAR_HAIL_BASE}/20270102-ch/bzc270020000vl.845.json"),
            ),
            (
                "bzc270020000vl.845.h5",
                "https://data.geo.admin.ch/other/bzc270020000vl.845.h5".to_string(),
            ),
        ]);
        let bzc = parse_radar_assets(&hail, "bzc", RADAR_HAIL_BASE);
        assert_eq!(bzc.len(), 1);
        assert_eq!(bzc[0].0.format("%Y-%m-%dT%H:%M:%SZ").to_string(), "2027-01-02T18:05:00Z");
        let mzc = parse_radar_assets(&hail, "mzc", RADAR_HAIL_BASE);
        assert_eq!(mzc.len(), 1);
        assert_eq!(mzc[0].0.format("%Y-%m-%dT%H:%M:%SZ").to_string(), "2027-01-02T18:05:00Z");
    }
}