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

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, FireDangerHandler, FloodHandler, HistoryHandler, StationMarkersHandler, WeatherHandler};
use crate::api::{
    ApiResult, CurrentResponse, CurrentWeather, DailyForecast, WeatherSource, WeatherResponse,
    get_bytes_url, get_bytes_url_optional, get_json_url_limited,
};
use crate::cache::Cache;
use crate::fire_danger::{FireDangerDay, FireDangerReport};
use crate::pollen::{PollenKind, PollenLevel, PollenReport, PollenSeries};
use crate::provider::{ProviderId, trusted_provider_url};
use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, Utc};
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
        nearby_fires: None,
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
}