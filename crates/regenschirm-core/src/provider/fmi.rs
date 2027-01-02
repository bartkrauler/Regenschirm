//! Finnish Meteorological Institute (FMI) client.
//!
//! Supplies HARMONIE (56 h window) + ECMWF (10 d) forecasts via OGC EDR
//! CoverageJSON, WFS station observations + lightning (simple GML parsed
//! with a targeted scanner — no XML dependency), CAP weather warnings
//! from the Atom feed (Finnish or English selected by UI language), and the
//! 5-minute FMI rain-radar composite from the public S3 GeoTIFF bucket
//! (ETRS-TM35FIN, decoded with the shared GeoTIFF decoder; the evaluation-only
//! WMS is not used).

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, FloodHandler, HistoryHandler, RadarHandler, StationMarkersHandler, WarningMapHandler, WeatherHandler};
use crate::api::{
    ApiResult, CurrentResponse, CurrentWeather, WeatherRecord, WeatherResponse,
    WeatherSource, get_bytes_url, get_json_url_limited,
};
use crate::pollen::distance_km;
use crate::provider::{CovResp, ProviderId, cov_at, cov_series, forecast_icon_from_metrics};
use crate::provider::xml as xmlscan;
use crate::storms::{StormCell, StormData};
use crate::warning_map::{WarningArea, WarningMap, WarningPoly};
use chrono::{DateTime, Duration, Timelike, Utc};
use std::collections::{BTreeMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration as StdDuration, Instant};

const EDR: &str = "https://opendata.fmi.fi/edr/collections";
const WFS: &str = "https://opendata.fmi.fi/wfs";
const BODY_LIMIT: u64 = 12 * 1024 * 1024;

// ---- tiny XML scanners (BsWfs simple + CAP Atom) ----

#[derive(Debug, Clone)]
struct ObsElement {
    lat: f64,
    lon: f64,
    time: String,
    name: String,
    value: Option<f64>,
}

/// Scan FMI's simple WFS (`BsWfsElement`) GML without an XML parser. `pos` is
/// "lat lon" (unusual GML order, matches FMI's stored query).
fn parse_bswfs(xml: &str) -> Vec<ObsElement> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<BsWfs:BsWfsElement") {
        let full = &rest[start..];
        let Some(end) = full.find("</BsWfs:BsWfsElement>") else { break };
        let after = &full[end..];
        let block = &full[..end];
        if let (Some(pos), Some(time), Some(name)) = (
            xmlscan::text(block, "pos"),
            xmlscan::text(block, "Time"),
            xmlscan::text(block, "ParameterName"),
        ) {
            let mut parts = pos.split_whitespace();
            if let (Some(lat), Some(lon)) = (parts.next(), parts.next())
                && let (Ok(lat), Ok(lon)) = (lat.parse(), lon.parse()) {
                    out.push(ObsElement {
                        lat,
                        lon,
                        time,
                        name,
                        value: xmlscan::f64(block, "ParameterValue"),
                    });
                }
        }
        rest = after;
    }
    out
}

type ObsGroup = BTreeMap<String, f64>;

/// Merge one element per parameter into one map per (station, timestamp).
/// Coordinates are rounded to 5 decimals (~1 m) for the grouping key.
fn group_observations(elements: &[ObsElement]) -> Vec<(f64, f64, String, ObsGroup)> {
    let mut map: BTreeMap<(String, String, String), (f64, f64, ObsGroup)> = BTreeMap::new();
    for e in elements {
        let key = (
            format!("{:.5}", e.lat),
            format!("{:.5}", e.lon),
            e.time.clone(),
        );
        let entry = map.entry(key).or_insert_with(|| (e.lat, e.lon, BTreeMap::new()));
        if let Some(v) = e.value {
            entry.2.insert(e.name.clone(), v);
        }
    }
    map.into_iter()
        .map(|((_, _, time), (lat, lon, params))| (lat, lon, time, params))
        .collect()
}

// ---- EDR forecasts ----

fn edr_position(collection: &str, lat: f64, lon: f64, start: DateTime<Utc>, end: DateTime<Utc>, params: &[&str])
    -> ApiResult<CovResp>
{
    let fmt = |t: DateTime<Utc>| t.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    get_json_url_limited(
        &format!("{EDR}/{collection}/position"),
        &[
            ("coords", format!("POINT({lon:.4} {lat:.4})")),
            ("datetime", format!("{}/{}", fmt(start), fmt(end))),
            ("parameter-name", params.join(",")),
            ("f", "CoverageJSON".to_string()),
        ],
        BODY_LIMIT,
    )
}

/// HARMONIE CoverageJSON rows: temperatures/precip are already metric, wind
/// is m/s -> km/h, and global radiation W/m² is scaled to kW/m². If humidity
/// is missing, derive it from temperature and dew point with Magnus.
fn harmonie_records(resp: &CovResp, lat: f64, lon: f64) -> Vec<WeatherRecord> {
    let times = &resp.domain.axes.t.values;
    let temp = cov_series(resp, "temperature");
    let dew = cov_series(resp, "dewpoint");
    let rh = cov_series(resp, "humidity");
    let wind = cov_series(resp, "windspeedms");
    let dir = cov_series(resp, "winddirection");
    let gust = cov_series(resp, "windgust");
    let precip = cov_series(resp, "precipitation1h");
    let cloud = cov_series(resp, "totalcloudcover");
    let rad = cov_series(resp, "radiationglobal");
    times.iter().enumerate().map(|(i, ts)| {
        let (condition, icon) = forecast_icon_from_metrics(
            cov_at(temp, i), cov_at(precip, i), cov_at(cloud, i), ts, lon,
        );
        WeatherRecord {
            timestamp: crate::provider::to_local_rfc3339(ts, ProviderId::Fmi, lat, lon),
            temperature: cov_at(temp, i),
            precipitation: cov_at(precip, i),
            precipitation_probability: None,
            relative_humidity: cov_at(rh, i).or_else(|| match (cov_at(temp, i), cov_at(dew, i)) {
                (Some(t), Some(d)) => Some(rh_from_dew(t, d)),
                _ => None,
            }),
            condition: Some(condition),
            icon: Some(icon),
            solar: cov_at(rad, i).map(|w| w / 1000.0),
            sunshine: None,
            wind_speed: cov_at(wind, i).map(|w| w * 3.6),
            wind_direction: cov_at(dir, i),
            wind_gust_speed: cov_at(gust, i).map(|w| w * 3.6),
        }
    }).collect()
}

fn rh_from_dew(temp_c: f64, dew_c: f64) -> f64 {
    // Magnus approximation purely to fill the humidity tile when RH is absent.
    let es = |t: f64| ((17.625 * t) / (243.04 + t)).exp();
    (100.0 * es(dew_c) / es(temp_c)).clamp(0.0, 100.0)
}

/// ECMWF fallback rows carry u/v wind components instead of speed/direction:
/// compute speed (m/s -> km/h) and meteorological direction (where the wind
/// comes from). No cloud cover is available, so the icon uses precip only.
fn ecmwf_records(resp: &CovResp, lat: f64, lon: f64) -> Vec<WeatherRecord> {
    let times = &resp.domain.axes.t.values;
    let temp = cov_series(resp, "temperature");
    let rh = cov_series(resp, "humidity");
    let precip = cov_series(resp, "precipitation1h");
    let u = cov_series(resp, "windums");
    let v = cov_series(resp, "windvms");
    times.iter().enumerate().map(|(i, ts)| {
        let (wind_speed, wind_dir) = match (cov_at(u, i), cov_at(v, i)) {
            (Some(uu), Some(vv)) => {
                let speed = (uu * uu + vv * vv).sqrt() * 3.6;
                let dir = ((-uu).atan2(-vv)).to_degrees().rem_euclid(360.0);
                (Some(speed), Some(dir))
            }
            _ => (None, None),
        };
        let (condition, icon) = forecast_icon_from_metrics(cov_at(temp, i), cov_at(precip, i), None, ts, lon);
        WeatherRecord {
            timestamp: crate::provider::to_local_rfc3339(ts, ProviderId::Fmi, lat, lon),
            temperature: cov_at(temp, i),
            precipitation: cov_at(precip, i),
            precipitation_probability: None,
            relative_humidity: cov_at(rh, i),
            condition: Some(condition),
            icon: Some(icon),
            solar: None,
            sunshine: None,
            wind_speed,
            wind_direction: wind_dir,
            wind_gust_speed: None,
        }
    }).collect()
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    // Stitch HARMONIE (first ~56 h) with ECMWF (next 10 days): a failed
    // HARMONIE call still leaves the ECMWF series usable.
    let now = Utc::now();
    let start = now - Duration::hours(2);
    let harm_end = start + Duration::hours(56);
    let mut records: Vec<WeatherRecord> = Vec::new();
    let mut last_err: Option<String> = None;
    match edr_position(
        "harmonie_scandinavia_surface", lat, lon, start, harm_end,
        &["temperature", "dewpoint", "humidity", "windspeedms", "winddirection", "windgust", "totalcloudcover", "precipitation1h", "radiationglobal"],
    ) {
        Ok(resp) => records = harmonie_records(&resp, lat, lon),
        Err(e) => last_err = Some(e),
    }
    let last_ts = records.last().and_then(|r| crate::api::parse_ts(&r.timestamp)).map(|t| t.with_timezone(&Utc));
    // Start after the last HARMONIE step so the boundary hour is not doubled.
    let ecmwf_start = last_ts.map(|t| t + Duration::hours(1)).unwrap_or(start);
    match edr_position(
        "ecmwf", lat, lon, ecmwf_start, ecmwf_start + Duration::days(10),
        &["temperature", "humidity", "precipitation1h", "windums", "windvms"],
    ) {
        Ok(resp) => records.extend(ecmwf_records(&resp, lat, lon)),
        Err(e) => last_err = Some(e),
    }
    // Local-time strings sort wrong across the DST fall-back hour; sort real times.
    records.sort_by_cached_key(|r| crate::api::parse_ts(&r.timestamp).map(|t| t.timestamp()));
    if records.is_empty() {
        return Err(last_err.unwrap_or_else(|| "no FMI forecast data".into()));
    }
    Ok(WeatherResponse { weather: records, fallback: false, days4_10_open_meteo: false, daily: Vec::new(), hourly_open_meteo: false, confidence: Vec::new(), confidence_open_meteo: false, })
}

// ---- WFS station observations (current + history) ----

const OBS_PARAMS: &str = "temperature,dewpoint,humidity,pressure,windspeedms,winddirection,windgust,visibility,precipitation1h";

/// WFS weather observation query for a ±0.5° box; `timestep=60` yields hourly
/// groups. Returns grouped (lat, lon, time, parameters) rows.
fn fetch_observations(lat: f64, lon: f64, start: DateTime<Utc>, end: DateTime<Utc>) -> ApiResult<Vec<(f64, f64, String, ObsGroup)>> {
    let fmt = |t: DateTime<Utc>| t.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let body = get_bytes_url(
        WFS,
        &[
            ("request", "getFeature".to_string()),
            ("storedquery_id", "fmi::observations::weather::simple".to_string()),
            ("bbox", format!("{},{},{},{}", lon - 0.5, lat - 0.5, lon + 0.5, lat + 0.5)),
            ("parameters", OBS_PARAMS.to_string()),
            ("starttime", fmt(start)),
            ("endtime", fmt(end)),
            ("timestep", "60".to_string()),
        ],
        BODY_LIMIT,
    )?;
    let xml = String::from_utf8_lossy(&body).into_owned();
    Ok(group_observations(&parse_bswfs(&xml)))
}

fn same_station(a: (f64, f64), b: (f64, f64)) -> bool {
    (a.0 - b.0).abs() < 1e-5 && (a.1 - b.1).abs() < 1e-5
}

/// Pick the nearest station (optionally requiring a temperature) and return
/// its latest timestamped group at the same coordinates.
fn nearest_group(
    groups: &[(f64, f64, String, ObsGroup)],
    lat: f64,
    lon: f64,
    need_temp: bool,
) -> Option<&(f64, f64, String, ObsGroup)> {
    groups.iter()
        .filter(|(_, _, _, m)| !need_temp || m.contains_key("temperature"))
        .min_by_key(|(slat, slon, _, _)| (distance_km(lat, lon, *slat, *slon) * 1000.0) as i64)
        .and_then(|nearest| {
            // Latest group of that station (same coords).
            groups.iter()
                .filter(|(slat, slon, _, _)| same_station((*slat, *slon), (nearest.0, nearest.1)))
                .max_by(|a, b| a.2.cmp(&b.2))
        })
}

#[derive(Debug, Clone)]
struct FmiStation {
    name: String,
    lat: f64,
    lon: f64,
}

const STATION_TIMEOUT: StdDuration = StdDuration::from_secs(10);

type StationNameCache = Option<(Instant, Option<Vec<FmiStation>>)>;
static STATION_NAME_CACHE: OnceLock<Mutex<StationNameCache>> = OnceLock::new();

/// Extract names/coordinates from the FMI AWS metadata GML. Names live in a
/// `gml:name` with `codeSpace` ending in `locationcode/name`; positions are
/// `<gml:pos>lat lon</gml:pos>`.
fn parse_station_list(xml: &str) -> Vec<FmiStation> {
    let mut out = Vec::new();
    const NAME_TAG: &str = "locationcode/name\">";
    for block in xml.split("<ef:EnvironmentalMonitoringFacility ").skip(1) {
        let Some(name_at) = block.find(NAME_TAG) else { continue };
        let name_rest = &block[name_at + NAME_TAG.len()..];
        let Some(name_end) = name_rest.find('<') else { continue };
        let Some(pos_at) = block.find("<gml:pos>") else { continue };
        let pos_rest = &block[pos_at + "<gml:pos>".len()..];
        let Some(pos_end) = pos_rest.find('<') else { continue };
        let mut parts = pos_rest[..pos_end].split_whitespace();
        let (Some(lat), Some(lon)) = (
            parts.next().and_then(|v| v.parse().ok()),
            parts.next().and_then(|v| v.parse().ok()),
        ) else { continue };
        out.push(FmiStation { name: name_rest[..name_end].to_string(), lat, lon });
    }
    out
}

/// Station names from the FMI AWS network metadata, cached for a day; a
/// failed fetch is remembered for a minute so repeated pans fail fast.
fn station_list() -> Option<Vec<FmiStation>> {
    let fetch_started = Instant::now();
    let cell = STATION_NAME_CACHE.get_or_init(|| Mutex::new(None));
    if let Some((at, cached)) = cell.lock().unwrap().as_ref()
        && crate::provider::station_cache_fresh(cached.is_some(), at.elapsed()) {
            return cached.clone();
        }
    let stations = crate::api::get_bytes_url_timeout(
        WFS,
        &[
            ("service", "WFS".to_string()),
            ("version", "2.0.0".to_string()),
            ("request", "getFeature".to_string()),
            ("storedquery_id", "fmi::ef::stations".to_string()),
            ("networkid", "121".to_string()),
        ],
        2 * 1024 * 1024,
        STATION_TIMEOUT,
    )
    .ok()
    .map(|body| parse_station_list(&String::from_utf8_lossy(&body)))
    .filter(|stations| !stations.is_empty());
    let mut guard = cell.lock().unwrap();
    let existing = guard.as_ref().map(|(at, cached)| (*at, cached.is_some()));
    if crate::provider::station_cache_store_ok(stations.is_some(), fetch_started, existing) {
        *guard = Some((Instant::now(), stations.clone()));
    }
    drop(guard);
    stations
}

/// Cached FMI AWS station markers for the map overlay. Errs when the
/// station list is unavailable instead of pretending there are no stations.
pub fn station_markers() -> ApiResult<Vec<crate::stations::StationMarker>> {
    let stations =
        station_list().ok_or_else(|| "FMI station list unavailable".to_string())?;
    Ok(stations
        .into_iter()
        .map(|s| crate::stations::StationMarker {
            id: format!("fmi:{:.3},{:.3}", s.lat, s.lon),
            name: s.name,
            lat: s.lat,
            lon: s.lon,
            elevation_m: None,
        })
        .collect())
}

/// Real station name for the observation coordinates; falls back to the
/// coordinate label only when the metadata does not match.
fn station_name(lat: f64, lon: f64) -> String {
    station_list()
        .and_then(|stations| {
            stations.iter()
                .map(|s| (distance_km(lat, lon, s.lat, s.lon), s.name.clone()))
                .filter(|(distance, _)| *distance <= 2.0)
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, name)| name)
        })
        .unwrap_or_else(|| format!("{lat:.2}°N, {lon:.2}°E"))
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let now = Utc::now();
    let groups = fetch_observations(lat, lon, now - Duration::hours(2), now + Duration::minutes(15))?;
    let (slat, slon, time, m) = nearest_group(&groups, lat, lon, true)
        .ok_or("no FMI observation station nearby")?;
    let (condition, icon) = crate::provider::current_icon(
        m.get("temperature").copied(),
        m.get("precipitation1h").copied(),
        m.get("visibility").copied(),
        None,
        lon,
    );
    Ok(CurrentResponse {
        weather: CurrentWeather {
            timestamp: crate::provider::to_local_rfc3339(time, ProviderId::Fmi, lat, lon),
            source_id: None,
            icon,
            condition,
            temperature: m.get("temperature").copied(),
            dew_point: m.get("dewpoint").copied(),
            relative_humidity: m.get("humidity").copied(),
            pressure_msl: m.get("pressure").copied(),
            visibility: m.get("visibility").copied(),
            cloud_cover: None,
            precipitation_60: m.get("precipitation1h").copied(),
            sunshine_60: None,
            solar_60: None,
            wind_speed_10: m.get("windspeedms").copied().map(|w| w * 3.6),
            wind_direction_10: m.get("winddirection").copied(),
            wind_gust_speed_10: m.get("windgust").copied().map(|w| w * 3.6),
        },
        sources: vec![WeatherSource {
            id: -1,
            station_name: Some(station_name(*slat, *slon)),
            height: None,
            distance: Some(distance_km(lat, lon, *slat, *slon) * 1000.0),
        }],
        fallback: false,
    })
}

pub fn history_day(lat: f64, lon: f64, date: &str) -> ApiResult<Option<WeatherResponse>> {
    let day = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .map_err(|e| format!("bad date: {e}"))?;
    // The requested calendar date is a Finnish wall-clock date, so the UTC
    // window starts at local midnight.
    let off = crate::provider::local_date_offset(ProviderId::Fmi, lat, lon, date);
    let local_midnight = day.and_hms_opt(0, 0, 0).expect("midnight");
    let start = local_midnight - Duration::seconds(off.local_minus_utc() as i64);
    let groups = fetch_observations(lat, lon, start.and_utc(), start.and_utc() + Duration::days(1))?;
    // Nearest station with temperature data that day.
    let station = groups.iter()
        .filter(|(_, _, _, m)| m.contains_key("temperature"))
        .min_by_key(|(slat, slon, _, _)| (distance_km(lat, lon, *slat, *slon) * 1000.0) as i64)
        .map(|(slat, slon, _, _)| (*slat, *slon));
    let Some((slat, slon)) = station else { return Ok(None) };
    let records: Vec<WeatherRecord> = groups.iter()
        .filter(|(la, lo, _, _)| same_station((*la, *lo), (slat, slon)))
        .map(|(_, _, time, m)| WeatherRecord {
            timestamp: crate::provider::to_local_rfc3339(time, ProviderId::Fmi, lat, lon),
            temperature: m.get("temperature").copied(),
            precipitation: m.get("precipitation1h").copied(),
            precipitation_probability: None,
            relative_humidity: m.get("humidity").copied(),
            condition: None,
            icon: None,
            solar: None,
            sunshine: None,
            wind_speed: m.get("windspeedms").copied().map(|w| w * 3.6),
            wind_direction: m.get("winddirection").copied(),
            wind_gust_speed: None,
        })
        .collect();
    if records.is_empty() {
        Ok(None)
    } else {
        Ok(Some(WeatherResponse { weather: records, fallback: false, days4_10_open_meteo: false, daily: Vec::new(), hourly_open_meteo: false, confidence: Vec::new(), confidence_open_meteo: false, }))
    }
}

// ---- lightning (WFS simple, one element per strike parameter) ----

/// Lightning WFS may return separate elements per strike parameter
/// (multiplicity, peak_current); dedupe by (time, lat, lon) so each strike is
/// counted once.
fn parse_lightning_xml(xml: &str, now: DateTime<Utc>) -> StormData {
    let elements = parse_bswfs(xml);
    let mut seen: HashSet<(String, String, String)> = HashSet::new();
    let mut cells: BTreeMap<i64, Vec<StormCell>> = BTreeMap::new();
    for e in elements {
        if e.name != "multiplicity" && e.name != "peak_current" {
            continue;
        }
        let key = (e.time.clone(), format!("{:.5}", e.lat), format!("{:.5}", e.lon));
        if !seen.insert(key) {
            continue;
        }
        let Some(ts) = crate::api::parse_ts(&e.time) else { continue };
        let ts_utc = ts.with_timezone(&Utc);
        if ts_utc >= now - Duration::minutes(130) && ts_utc <= now + Duration::minutes(5) {
            let bucket = crate::storms::bucket_epoch(ts_utc.timestamp());
            cells.entry(bucket).or_default().push(StormCell::point(e.lat, e.lon));
        }
    }
    StormData::from_parts(cells, BTreeMap::new())
}

fn fetch_lightning(lat: f64, lon: f64, now: DateTime<Utc>, radius_deg: f64) -> ApiResult<StormData> {
    let fmt = |t: DateTime<Utc>| t.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let body = get_bytes_url(
        WFS,
        &[
            ("request", "getFeature".to_string()),
            ("storedquery_id", "fmi::observations::lightning::simple".to_string()),
            ("bbox", format!("{},{},{},{}", lon - radius_deg, lat - radius_deg, lon + radius_deg, lat + radius_deg)),
            ("parameters", "multiplicity".to_string()),
            ("starttime", fmt(now - Duration::minutes(130))),
            ("endtime", fmt(now)),
            ("timestep", "1".to_string()),
        ],
        8 * 1024 * 1024,
    )?;
    Ok(parse_lightning_xml(&String::from_utf8_lossy(&body), now))
}

pub fn storms(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<StormData> {
    fetch_lightning(lat, lon, now, 2.5)
}

pub fn storms_local(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<StormData> {
    fetch_lightning(lat, lon, now, 0.3)
}

// ---- CAP warnings (Atom feed with embedded CAP XML) ----

fn cap_entries(xml: &str) -> Vec<&str> {
    xmlscan::blocks(xml, "<entry>", "</entry>")
}

/// Read an entry-level tag with a first-match scan. CAP Atom puts identifier,
/// msgType and references before `<info>`, so a simple scan is sufficient.
fn entry_tag(entry: &str, tag: &str) -> Option<String> {
    xmlscan::text(entry, tag)
}

#[derive(Debug, Clone)]
struct CapInfo {
    language: String,
    event: Option<String>,
    headline: Option<String>,
    description: Option<String>,
    instruction: Option<String>,
    severity: Option<String>,
    onset: Option<String>,
    expires: Option<String>,
    area_desc: Option<String>,
    polygons: Vec<Vec<(f64, f64)>>,
}

/// Returns (identifier, msgType, is_cancel, infos). An entry may carry one
/// `<info>` per language; polygon rings are read from each info block.
fn parse_cap_entry(entry: &str) -> Option<(String, String, bool, Vec<CapInfo>)> {
    let identifier = entry_tag(entry, "identifier")?;
    let msg_type = entry_tag(entry, "msgType").unwrap_or_default();
    let is_cancel = msg_type.eq_ignore_ascii_case("Cancel");
    let mut infos = Vec::new();
    let mut rest = entry;
    while let Some(i) = rest.find("<info>") {
        let seg = &rest[i..];
        let Some(j) = seg.find("</info>") else { break };
        let block = &seg[..j];
        let mut polygons = Vec::new();
        let mut area_rest = block;
        while let Some(k) = area_rest.find("<polygon>") {
            let after = &area_rest[k + "<polygon>".len()..];
            let Some(e) = after.find("</polygon>") else { break };
            let text = &after[..e];
            let ring = xmlscan::polygon_ring(text);
            if ring.len() >= 3 {
                polygons.push(ring);
            }
            area_rest = &after[e..];
        }
        infos.push(CapInfo {
            language: xmlscan::text(block, "language").unwrap_or_default(),
            event: xmlscan::text(block, "event"),
            headline: xmlscan::text(block, "headline"),
            description: xmlscan::text(block, "description"),
            instruction: xmlscan::text(block, "instruction"),
            severity: xmlscan::text(block, "severity"),
            onset: xmlscan::text(block, "effective").or_else(|| xmlscan::text(block, "onset")),
            expires: xmlscan::text(block, "expires"),
            area_desc: xmlscan::text(block, "areaDesc"),
            polygons,
        });
        rest = &seg[j..];
    }
    Some((identifier, msg_type, is_cancel, infos))
}

fn cap_polys(infos: &[CapInfo]) -> Vec<WarningPoly> {
    let mut polys = Vec::new();
    for info in infos {
        for ring in &info.polygons {
            let (mut min_lat, mut max_lat) = (f64::INFINITY, f64::NEG_INFINITY);
            let (mut min_lon, mut max_lon) = (f64::INFINITY, f64::NEG_INFINITY);
            for &(la, lo) in ring {
                min_lat = min_lat.min(la);
                max_lat = max_lat.max(la);
                min_lon = min_lon.min(lo);
                max_lon = max_lon.max(lo);
            }
            polys.push(WarningPoly {
                bbox: (min_lat, max_lat, min_lon, max_lon),
                rings: vec![ring.clone()],
            });
        }
    }
    polys
}

/// Parse the Atom feed and drop Cancel messages plus alerts they reference
/// (`references` is `sender,identifier,sent` in CAP). Returns (id, false,
/// infos) for the still-active entries.
fn parse_cap_feed(xml: &str) -> Vec<(String, bool, Vec<CapInfo>)> {
    let mut cancelled: HashSet<String> = HashSet::new();
    let mut parsed: Vec<(String, bool, Vec<CapInfo>, String)> = Vec::new();
    for entry in cap_entries(xml) {
        let references = entry_tag(entry, "references").unwrap_or_default();
        let Some((identifier, _msg, is_cancel, infos)) = parse_cap_entry(entry) else {
            continue;
        };
        if is_cancel {
            if let Some(id) = references.split(',').nth(1) {
                cancelled.insert(id.trim().to_string());
            }
            cancelled.insert(identifier.clone());
        }
        parsed.push((identifier, is_cancel, infos, references));
    }
    parsed.into_iter()
        .filter(|(id, is_cancel, _, _)| !is_cancel && !cancelled.contains(id))
        .map(|(id, _, infos, _)| (id, false, infos))
        .collect()
}

/// Pick one CAP `<info>` block, preferring English or the first entry.
fn pick_info(infos: &[CapInfo], prefer_en: bool) -> Option<&CapInfo> {
    let en = infos.iter().find(|i| i.language.to_ascii_lowercase().starts_with("en"));
    let first = infos.first();
    if prefer_en { en.or(first) } else { first.or(en) }
}

/// Finnish UI gets the Finnish CAP feed; all other languages use English.
fn cap_feed_url_for(lang: crate::i18n::Lang) -> &'static str {
    match lang {
        crate::i18n::Lang::Fi => "https://alerts.fmi.fi/cap/feed/atom_fi-FI.xml",
        _ => "https://alerts.fmi.fi/cap/feed/atom_en-GB.xml",
    }
}

fn cap_prefer_for(lang: crate::i18n::Lang) -> &'static str {
    match lang {
        crate::i18n::Lang::Fi => "fi",
        _ => "en",
    }
}

fn fetch_cap() -> ApiResult<String> {
    let body = crate::provider::cached_get_bytes(
        cap_feed_url_for(crate::i18n::lang()),
        &[],
        4 * 1024 * 1024,
        std::time::Duration::from_secs(60),
    )?;
    Ok(String::from_utf8_lossy(&body).into_owned())
}

fn alerts_from_cap_lang(feed: &str, lat: f64, lon: f64, prefer: &str) -> Vec<crate::api::Alert> {
    let entries = parse_cap_feed(feed);
    let mut out = Vec::new();
    for (identifier, _, infos) in &entries {
        let polys = cap_polys(infos);
        // No polygon means no verifiable area; skip rather than showing a
        // national alert for every location.
        if polys.is_empty() || !crate::warning_map::point_in_polys(lat, lon, &polys) {
            continue;
        }
        let chosen = infos.iter().find(|i| i.language.to_ascii_lowercase().starts_with(prefer))
            .or_else(|| infos.iter().find(|i| i.language.to_ascii_lowercase().starts_with("en")));
        let any = pick_info(infos, true);
        let severity = any.and_then(|i| i.severity.clone())
            .map(|s| match s.to_ascii_lowercase().as_str() {
                "extreme" => "extreme".to_string(),
                "severe" => "severe".to_string(),
                "moderate" => "moderate".to_string(),
                _ => "minor".to_string(),
            });
        out.push(crate::api::Alert {
            id: crate::provider::fnv1a_id(identifier),
            severity,
            onset: any.and_then(|i| i.onset.as_deref())
                .map(|ts| crate::provider::to_local_rfc3339(ts, ProviderId::Fmi, lat, lon))
                .unwrap_or_default(),
            expires: any.and_then(|i| i.expires.as_deref())
                .map(|ts| crate::provider::to_local_rfc3339(ts, ProviderId::Fmi, lat, lon)),
            event_de: None,
            event_en: chosen.and_then(|i| i.event.clone()).or_else(|| any.and_then(|i| i.event.clone())),
            headline_de: None,
            headline_en: chosen.and_then(|i| i.headline.clone()).or_else(|| any.and_then(|i| i.headline.clone())),
            description_de: None,
            description_en: chosen.and_then(|i| i.description.clone()).or_else(|| any.and_then(|i| i.description.clone())),
            instruction_de: None,
            instruction_en: chosen.and_then(|i| i.instruction.clone()).or_else(|| any.and_then(|i| i.instruction.clone())),
            source: crate::api::AlertSource::Dwd,
            is_civil: Some(false),
            alert_source_label: Some("FMI".to_string()),
            external_id: Some(identifier.clone()),
            area_desc: any.and_then(|i| i.area_desc.clone()),
            sender_name: Some("FMI".to_string()),
            url: None,
            is_cancel: false,
            scope: crate::api::WarningScope::Commune,
        });
    }
    out
}

fn alerts_from_cap(feed: &str, lat: f64, lon: f64) -> Vec<crate::api::Alert> {
    alerts_from_cap_lang(feed, lat, lon, cap_prefer_for(crate::i18n::lang()))
}

pub fn alerts(lat: f64, lon: f64) -> ApiResult<crate::api::AlertsResponse> {
    let feed = fetch_cap()?;
    Ok(crate::api::AlertsResponse {
        alerts: alerts_from_cap(&feed, lat, lon),
        location: None,
        civil_failed: false,
        civil_fetched_at: None,
    })
}

pub fn warning_map(lat: f64, lon: f64) -> ApiResult<WarningMap> {
    let feed = fetch_cap()?;
    let entries = parse_cap_feed(&feed);
    let mut areas = Vec::new();
    for (_id, _, infos) in &entries {
        let polys = cap_polys(infos);
        if polys.is_empty() {
            continue;
        }
        let any = pick_info(infos, true);
        let severity = any.and_then(|i| i.severity.clone())
            .map(|s| match s.to_ascii_lowercase().as_str() {
                "extreme" => "extreme".to_string(),
                "severe" => "severe".to_string(),
                "moderate" => "moderate".to_string(),
                _ => "minor".to_string(),
            })
            .unwrap_or_else(|| "minor".to_string());
        let (r, g, b) = crate::alerts::severity_color(Some(&severity));
        areas.push(WarningArea {
            event: any.and_then(|i| i.event.clone()).unwrap_or_default(),
            severity,
            color: (r, g, b),
            headline: any.and_then(|i| i.headline.clone()).unwrap_or_default(),
            description: any.and_then(|i| i.description.clone()).unwrap_or_default(),
            instruction: any.and_then(|i| i.instruction.clone()),
            onset: None,
            expires: any.and_then(|i| i.expires.as_deref())
                .map(|ts| crate::provider::to_local_rfc3339(ts, ProviderId::Fmi, lat, lon)),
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

// ---- Air quality (SILAM WFS, CC BY 4.0) ----
// Pollen: SILAM has no pollen parameters and serves NetCDF-4 only; Finland uses Open-Meteo/CAMS.

fn parse_silam_air_quality(xml: &str) -> ApiResult<crate::air::AirResponse> {
    let elements = parse_bswfs(xml);
    let latest = |param: &str| -> Option<f64> {
        elements
            .iter()
            .filter(|e| e.name == param)
            .filter_map(|e| {
                let v = e.value.filter(|v| v.is_finite() && *v >= 0.0)?;
                Some((e.time.as_str(), v))
            })
            .min_by(|a, b| a.0.cmp(b.0))
            .map(|(_, v)| v)
    };
    let pm2_5 = latest("PM25Concentration");
    let pm10 = latest("PM10Concentration");
    let ozone = latest("O3Concentration");
    let no2 = latest("NO2Concentration");
    let european_aqi = crate::air::european_aqi_from_pollutants(pm2_5, pm10, ozone, no2);
    if european_aqi.is_none() && pm2_5.is_none() && pm10.is_none() {
        return Err("FMI SILAM AQ missing pollutant readings".to_string());
    }
    Ok(crate::air::AirResponse {
        current: crate::air::AirCurrent {
            european_aqi,
            pm2_5,
            pm10,
            ozone,
            nitrogen_dioxide: no2,
            uv_index: None,
        },
        hourly: None,
        source: Some("fmi".to_string()),
    })
}

/// Round down to the full hour so repeated fetches within the cache window
/// reuse the same WFS URL (and therefore the same in-process cache entry).
fn silam_start(now: DateTime<Utc>) -> DateTime<Utc> {
    now - Duration::minutes(now.minute() as i64)
        - Duration::seconds(now.second() as i64)
        - Duration::nanoseconds(now.nanosecond() as i64)
}

/// Official Finnish SILAM air-quality forecast (WFS simple, CC BY 4.0).
pub fn air_quality(lat: f64, lon: f64) -> ApiResult<crate::air::AirResponse> {
    let now = silam_start(Utc::now());
    let end = now + Duration::hours(2);
    let fmt = |t: DateTime<Utc>| t.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let bytes = crate::provider::cached_get_bytes(
        WFS,
        &[
            ("service", "WFS".to_string()),
            ("version", "2.0.0".to_string()),
            ("request", "getFeature".to_string()),
            (
                "storedquery_id",
                "fmi::forecast::silam::airquality::surface::point::simple".to_string(),
            ),
            ("latlon", format!("{lat:.4},{lon:.4}")),
            ("starttime", fmt(now)),
            ("endtime", fmt(end)),
            (
                "parameters",
                "PM25Concentration,PM10Concentration,O3Concentration,NO2Concentration".to_string(),
            ),
        ],
        2 * 1024 * 1024,
        std::time::Duration::from_secs(1800),
    )?;
    let xml = String::from_utf8(bytes).map_err(|e| format!("FMI SILAM UTF-8: {e}"))?;
    parse_silam_air_quality(&xml)
}

// ---- Rain radar: FMI public S3 GeoTIFF composite (CC BY 4.0) ----

const S3_RADAR: &str = "https://fmi-opendata-radar-geotiff.s3.eu-west-1.amazonaws.com";
const FMI_RADAR_SUFFIX: &str = "_composite_cappi_600_rate_finradfast_qc.tif";
const FMI_RADAR_FRAMES: usize = 12;
const MAX_GEOTIFF_PIXELS: u64 = 4096 * 4096;

#[derive(Debug, Clone)]
struct FmiRadarGeoTiff {
    width: u32,
    height: u32,
    e0: f64,
    e1: f64,
    n0: f64,
    n1: f64,
    rates: Vec<i32>,
}

fn parse_fmi_radar_geotiff(bytes: &[u8]) -> Option<FmiRadarGeoTiff> {
    let grid = crate::geotiff::decode_i32_geotiff(bytes, MAX_GEOTIFF_PIXELS).ok()?;
    Some(FmiRadarGeoTiff {
        width: grid.width as u32,
        height: grid.height as u32,
        e0: grid.west,
        e1: grid.east,
        n0: grid.south,
        n1: grid.north,
        rates: grid.values,
    })
}

/// S3 ListObjectsV2 XML -> chronologically sorted `(YYYYMMDDHHMM, key)` pairs
/// for the 5-minute composite rain-rate GeoTIFFs only.
fn parse_s3_radar_keys(xml: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = xmlscan::all(xml, "Key")
        .into_iter()
        .filter_map(|key| {
            let key = key.trim().to_string();
            if key.contains("..")
                || !key.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'.')
                })
                || !key.contains("/finradfast/")
            {
                return None;
            }
            let stem = key.strip_suffix(FMI_RADAR_SUFFIX)?;
            let stamp = stem.rsplit('/').next()?;
            if stamp.len() != 12 || !stamp.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            Some((stamp.to_string(), key))
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.dedup_by(|a, b| a.0 == b.0);
    out
}

fn radar_stamp_iso(stamp: &str) -> Option<String> {
    if stamp.len() != 12 || !stamp.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(format!(
        "{}-{}-{}T{}:{}:00Z",
        &stamp[0..4],
        &stamp[4..6],
        &stamp[6..8],
        &stamp[8..10],
        &stamp[10..12],
    ))
}

fn fetch_s3_radar_day(now: DateTime<Utc>, days_back: i64) -> Option<Vec<(String, String)>> {
    let day = (now - Duration::days(days_back)).date_naive();
    let prefix = format!("{}/finradfast/", day.format("%Y/%m/%d"));
    let bytes = crate::provider::cached_get_bytes(
        &format!("{S3_RADAR}/"),
        &[
            ("list-type", "2".to_string()),
            ("prefix", prefix),
        ],
        2 * 1024 * 1024,
        StdDuration::from_secs(60),
    )
    .ok()?;
    Some(parse_s3_radar_keys(&String::from_utf8_lossy(&bytes)))
}

fn fmi_radar_keys(now: DateTime<Utc>) -> ApiResult<Vec<(String, String)>> {
    let mut listed = false;
    let mut keys: Vec<(String, String)> = Vec::new();
    if let Some(today) = fetch_s3_radar_day(now, 0) {
        listed = true;
        keys.extend(today);
    }
    if keys.len() < FMI_RADAR_FRAMES
        && let Some(yesterday) = fetch_s3_radar_day(now, 1)
    {
        listed = true;
        keys.extend(yesterday);
    }
    if !listed {
        return Err("FMI radar listing unavailable".into());
    }
    keys.sort_by(|a, b| a.0.cmp(&b.0));
    keys.dedup_by(|a, b| a.0 == b.0);
    let skip = keys.len().saturating_sub(FMI_RADAR_FRAMES);
    Ok(keys.into_iter().skip(skip).collect())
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

fn radar_frames_limited(
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
    widget: Option<crate::radar::WidgetRadarRequest>,
) -> ApiResult<crate::radar::RadarFrames> {
    let mut links = fmi_radar_keys(now)?;
    if links.is_empty() {
        return Err("FMI radar listing has no GeoTIFF frames".into());
    }
    let link_ts = |stamp: &str| {
        let iso = radar_stamp_iso(stamp).unwrap_or_default();
        crate::provider::to_local_rfc3339(&iso, ProviderId::Fmi, lat, lon)
    };
    if widget.is_some() {
        let timestamps: Vec<String> = links.iter().map(|(stamp, _)| link_ts(stamp)).collect();
        links = crate::provider::limit_radar_frames(
            links,
            &timestamps,
            now,
            widget,
            crate::radar::WIDGET_FALLBACK_5MIN,
        );
    }
    let frames: Vec<(String, crate::radar::RadarFrameData)> =
        crate::provider::map_ordered(&links, 4, |(stamp, key)| {
            let ts = link_ts(stamp);
            let url = format!("{S3_RADAR}/{key}");
            let bytes = crate::provider::cached_get_bytes(
                &url,
                &[],
                8 * 1024 * 1024,
                StdDuration::from_secs(300),
            )
            .ok()?;
            let tiff = parse_fmi_radar_geotiff(&bytes)?;
            let img = crate::radar::fmi_tm35_to_mercator(
                &tiff.rates,
                tiff.width,
                tiff.height,
                tiff.e0,
                tiff.e1,
                tiff.n0,
                tiff.n1,
                896,
            )?;
            Some((ts, crate::radar::RadarFrameData::Overlay(img)))
        })
        .into_iter()
        .flatten()
        .collect();
    if frames.is_empty() {
        return Err("FMI radar frames unavailable".into());
    }
    Ok(crate::radar::RadarFrames {
        frames,
        has_forecast: false,
        quota: None,
    })
}

/// Healthcheck probe: decode and reproject only the newest S3 GeoTIFF frame.
pub fn radar_geotiff_probe() -> ApiResult<String> {
    let keys = fmi_radar_keys(Utc::now())?;
    let (_, key) = keys
        .last()
        .ok_or_else(|| "FMI radar listing has no GeoTIFF frames".to_string())?;
    let url = format!("{S3_RADAR}/{key}");
    let bytes = crate::provider::cached_get_bytes(
        &url,
        &[],
        8 * 1024 * 1024,
        StdDuration::from_secs(300),
    )?;
    let tiff = parse_fmi_radar_geotiff(&bytes)
        .ok_or_else(|| "FMI radar GeoTIFF decode failed".to_string())?;
    crate::radar::fmi_tm35_to_mercator(
        &tiff.rates,
        tiff.width,
        tiff.height,
        tiff.e0,
        tiff.e1,
        tiff.n0,
        tiff.n1,
        896,
    )
    .ok_or_else(|| "FMI radar TM35FIN reprojection failed".to_string())?;
    Ok(format!("{}x{}, {} frames", tiff.width, tiff.height, keys.len()))
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["FI"],
    tz: TzRule::EuDst(120),
    base_credits: &[("FMI (CC BY 4.0)", "https://opendata.fmi.fi")],
    history_source_label: Some("FMI"),
    forecast_days: 10,
    current: CurrentHandler::Native(super::fmi::current_weather),
    weather: WeatherHandler::Native(super::fmi::weather),
    history: HistoryHandler::Native(super::fmi::history_day),
    alerts: AlertsHandler::Native(super::fmi::alerts),
    warning_map: Some(WarningMapHandler::Coords(super::fmi::warning_map)),
    radar: RadarHandler::National {
        frames: super::fmi::radar_frames,
        widget: Some(super::fmi::widget_radar_frames),
    },
    storms: Some((super::fmi::storms, super::fmi::storms_local)),
    air_quality: Some(super::fmi::air_quality),
    flood: FloodHandler::SharedFlood,
    station_markers: StationMarkersHandler::National(super::fmi::station_markers),
    road_weather: true,
    ..ProviderSpec::new(
        super::ProviderId::Fmi,
        "fmi",
        "Finnish Meteorological Institute (FMI)",
    )
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_observations_fixture() {
        let xml = include_str!("../../../../tests/fixtures/fmi_observations.xml");
        let elements = parse_bswfs(xml);
        assert!(!elements.is_empty());
        let groups = group_observations(&elements);
        assert!(!groups.is_empty());
        assert!(groups.iter().any(|(_, _, _, m)| m.contains_key("temperature")));
    }

    #[test]
    fn station_metadata_parser_matches_the_aws_shape() {
        let xml = r#"<wfs:FeatureCollection>
  <wfs:member>
    <ef:EnvironmentalMonitoringFacility gml:id="x">
      <gml:identifier codeSpace="http://xml.fmi.fi/namespace/stationcode/fmisid">101799</gml:identifier>
      <gml:name codeSpace="http://xml.fmi.fi/namespace/locationcode/name">Helsinki Kaisaniemi</gml:name>
      <gml:name codeSpace="http://xml.fmi.fi/namespace/location/region">Helsinki</gml:name>
      <ef:representativePoint>
        <gml:Point><gml:pos>60.17523 24.94459</gml:pos></gml:Point>
      </ef:representativePoint>
    </ef:EnvironmentalMonitoringFacility>
  </wfs:member>
</wfs:FeatureCollection>"#;
        let stations = parse_station_list(xml);
        assert_eq!(stations.len(), 1);
        assert_eq!(stations[0].name, "Helsinki Kaisaniemi");
        assert!(same_station((stations[0].lat, stations[0].lon), (60.17523, 24.94459)));
    }

    #[test]
    fn parses_harmonie_and_ecmwf_fixtures() {
        let harm: CovResp = serde_json::from_str(include_str!("../../../../tests/fixtures/fmi_harmonie.json")).unwrap();
        let recs = harmonie_records(&harm, 60.17, 24.94);
        assert!(!recs.is_empty());
        assert!(recs.iter().any(|r| r.temperature.is_some()));
        assert!(recs[0].timestamp.ends_with("+02:00"), "{}", recs[0].timestamp);
        let ecmwf: CovResp = serde_json::from_str(include_str!("../../../../tests/fixtures/fmi_ecmwf.json")).unwrap();
        let recs2 = ecmwf_records(&ecmwf, 60.17, 24.94);
        assert!(!recs2.is_empty());
        assert!(recs2.iter().any(|r| r.wind_speed.is_some()));
    }

    #[test]
    fn parses_lightning_fixture() {
        let xml = include_str!("../../../../tests/fixtures/fmi_lightning.xml");
        let now = crate::api::parse_ts("2026-07-15T12:10:00Z").unwrap().with_timezone(&Utc);
        let data = parse_lightning_xml(xml, now);
        // Two distinct strikes (dedupe multiplicity+peak_current elements).
        let total: usize = data.total_cells();
        assert_eq!(total, 2, "strikes={total}");
    }

    #[test]
    fn parses_cap_feed() {
        let xml = include_str!("../../../../tests/fixtures/fmi_cap_atom.xml");
        let entries = parse_cap_feed(xml);
        // Fixture: one Cancel (dropped) + one Update (kept, en-GB info present).
        assert_eq!(entries.len(), 1, "entries={entries:?}");
        assert!(entries[0].2.iter().any(|i| i.language == "en-GB"));
        assert_eq!(cap_entries(xml).len(), 2);
        let polys = cap_polys(&entries[0].2);
        let ring = &polys[0].rings[0];
        let lat = ring.iter().map(|p| p.0).sum::<f64>() / ring.len() as f64;
        let lon = ring.iter().map(|p| p.1).sum::<f64>() / ring.len() as f64;
        let alerts = alerts_from_cap(xml, lat, lon);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].alert_source_label.as_deref(), Some("FMI"));
        assert!(alerts[0].event_de.is_none() && alerts[0].headline_de.is_none());
        assert!(alerts[0].onset.ends_with("+02:00") || alerts[0].onset.ends_with("+03:00"), "{}", alerts[0].onset);
        // Finnish UI selects the Finnish feed and Finnish CAP info.
        assert_eq!(cap_feed_url_for(crate::i18n::Lang::Fi), "https://alerts.fmi.fi/cap/feed/atom_fi-FI.xml");
        assert_eq!(cap_feed_url_for(crate::i18n::Lang::De), "https://alerts.fmi.fi/cap/feed/atom_en-GB.xml");
        let fi_alerts = alerts_from_cap_lang(xml, lat, lon, "fi");
        assert_eq!(fi_alerts[0].event_en.as_deref(), Some("Liikennesää"));
        assert!(fi_alerts[0].headline_en.as_deref().is_some_and(|t| t.contains("Keltainen liikennesää")));
    }

    #[test]
    fn polygonless_cap_alerts_are_skipped() {
        let xml = r#"<feed><entry>
<identifier>no-poly-1</identifier>
<msgType>Alert</msgType>
<info>
<language>en-GB</language>
<event>Wind</event>
<severity>Moderate</severity>
<area><areaDesc>Whole country</areaDesc></area>
</info>
</entry></feed>"#;
        assert!(alerts_from_cap_lang(xml, 60.17, 24.94, "en").is_empty());
    }

    #[test]
    fn silam_air_quality_parses_bswfs() {
        let xml = r#"<wfs:FeatureCollection>
            <BsWfs:BsWfsElement><BsWfs:Location><gml:Point><gml:pos>60.17 24.94</gml:pos></gml:Point></BsWfs:Location><BsWfs:Time>2026-12-21T13:00:00Z</BsWfs:Time><BsWfs:ParameterName>PM25Concentration</BsWfs:ParameterName><BsWfs:ParameterValue>10.0</BsWfs:ParameterValue></BsWfs:BsWfsElement>
            <BsWfs:BsWfsElement><BsWfs:Location><gml:Point><gml:pos>60.17 24.94</gml:pos></gml:Point></BsWfs:Location><BsWfs:Time>2026-12-21T13:00:00Z</BsWfs:Time><BsWfs:ParameterName>PM10Concentration</BsWfs:ParameterName><BsWfs:ParameterValue>20.0</BsWfs:ParameterValue></BsWfs:BsWfsElement>
        </wfs:FeatureCollection>"#;
        let aq = parse_silam_air_quality(xml).expect("SILAM AQ");
        assert_eq!(aq.source.as_deref(), Some("fmi"));
        assert_eq!(aq.current.pm2_5, Some(10.0));
        assert_eq!(aq.current.pm10, Some(20.0));
        assert!((aq.current.european_aqi.unwrap() - 20.0).abs() < 1e-6);
    }

    #[test]
    fn silam_window_truncates_to_full_hour() {
        let now = crate::api::parse_ts("2026-12-21T13:02:25Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(
            silam_start(now).format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            "2026-12-21T13:00:00Z"
        );
    }

    #[test]
    fn s3_listing_filters_and_sorts_geotiff_radar_keys() {
        let xml = r#"<ListBucketResult>
<Contents><Key>2027/01/02/finradfast/202701020005_composite_cappi_600_rate_finradfast_qc.tif</Key></Contents>
<Contents><Key>2027/01/02/finradfast/202701020005_composite_cappi_600_rate_finradfast_qc_acrr1h.tif</Key></Contents>
<Contents><Key>2027/01/02/finradfast/202701020000_composite_cappi_600_rate_finradfast_qc.tif</Key></Contents>
<Contents><Key>2027/01/02/finradfast/202701020005_acrr6h.tif</Key></Contents>
<Contents><Key>2027/01/02/finradfast/202701020005_rate_finradfast_qc.tif</Key></Contents>
</ListBucketResult>"#;
        let keys = parse_s3_radar_keys(xml);
        assert_eq!(keys.len(), 2, "{keys:?}");
        assert_eq!(keys[0].0, "202701020000");
        assert!(keys[0].1.ends_with("202701020000_composite_cappi_600_rate_finradfast_qc.tif"));
        assert_eq!(keys[1].0, "202701020005");
        assert_eq!(
            radar_stamp_iso("202701020005").as_deref(),
            Some("2027-01-02T00:05:00Z"),
        );
        assert_eq!(radar_stamp_iso("bad"), None);
    }

    fn le_u16(buf: &[u8], pos: usize) -> Option<u16> {
        let bytes = buf.get(pos..pos.checked_add(2)?)?;
        Some(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn le_u32(buf: &[u8], pos: usize) -> Option<u32> {
        let bytes = buf.get(pos..pos.checked_add(4)?)?;
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn tiff_type_size(typ: u16) -> Option<usize> {
        match typ {
            1 | 2 | 6 | 7 => Some(1),
            3 | 8 => Some(2),
            4 | 9 | 11 | 13 => Some(4),
            5 | 10 | 12 => Some(8),
            _ => None,
        }
    }

    fn tiff_tag(tag: u16, typ: u16, payload: Vec<u8>) -> (u16, u16, u32, Vec<u8>) {
        let unit = tiff_type_size(typ).unwrap();
        (tag, typ, (payload.len() / unit) as u32, payload)
    }

    fn build_fmi_tiff(
        width: u32,
        height: u32,
        rates: &[i32],
        tiled: bool,
        lzw: bool,
    ) -> Vec<u8> {
        let mut offsets = Vec::new();
        let mut counts = Vec::new();
        let mut data = Vec::new();
        if tiled {
            let (tile_w, tile_h) = (2u32, 2u32);
            let across = width.div_ceil(tile_w);
            let down = height.div_ceil(tile_h);
            for ty in 0..down {
                for tx in 0..across {
                    let mut raw = Vec::new();
                    for row in 0..tile_h {
                        for col in 0..tile_w {
                            let x = tx * tile_w + col;
                            let y = ty * tile_h + row;
                            let value = if x < width && y < height {
                                rates[(y * width + x) as usize]
                            } else {
                                -1
                            };
                            raw.extend_from_slice(&value.to_le_bytes());
                        }
                    }
                    let chunk = if lzw { crate::geotiff::encode_tiff_lzw(&raw, None) } else { raw };
                    offsets.push((8 + data.len()) as u32);
                    counts.push(chunk.len() as u32);
                    data.extend_from_slice(&chunk);
                }
            }
        } else {
            let raw: Vec<u8> = rates.iter().flat_map(|v| v.to_le_bytes()).collect();
            let chunk = if lzw { crate::geotiff::encode_tiff_lzw(&raw, None) } else { raw };
            offsets.push(8);
            counts.push(chunk.len() as u32);
            data.extend_from_slice(&chunk);
        }
        let short = |v: u16| v.to_le_bytes().to_vec();
        let long = |v: u32| v.to_le_bytes().to_vec();
        let mut tags = vec![
            tiff_tag(256, 4, long(width)),
            tiff_tag(257, 4, long(height)),
            tiff_tag(258, 3, short(32)),
            tiff_tag(259, 3, short(if lzw { 5 } else { 1 })),
            tiff_tag(262, 3, short(1)),
            tiff_tag(277, 3, short(1)),
            tiff_tag(284, 3, short(1)),
            tiff_tag(317, 3, short(1)),
            tiff_tag(339, 3, short(2)),
            tiff_tag(
                33550,
                12,
                [1000.0f64, 1000.0, 0.0]
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
                    .collect(),
            ),
            tiff_tag(
                33922,
                12,
                [0.0f64, 0.0, 0.0, 500_000.0, 6_700_000.0, 0.0]
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
                    .collect(),
            ),
        ];
        if tiled {
            tags.push(tiff_tag(322, 4, long(2)));
            tags.push(tiff_tag(323, 4, long(2)));
            tags.push(tiff_tag(
                324,
                4,
                offsets.iter().flat_map(|v| v.to_le_bytes()).collect(),
            ));
            tags.push(tiff_tag(
                325,
                4,
                counts.iter().flat_map(|v| v.to_le_bytes()).collect(),
            ));
        } else {
            tags.push(tiff_tag(
                273,
                4,
                offsets.iter().flat_map(|v| v.to_le_bytes()).collect(),
            ));
            tags.push(tiff_tag(278, 4, long(height)));
            tags.push(tiff_tag(
                279,
                4,
                counts.iter().flat_map(|v| v.to_le_bytes()).collect(),
            ));
        }
        tags.sort_by_key(|t| t.0);
        let ifd_start = 8 + data.len();
        let ifd_size = 2 + tags.len() * 12 + 4;
        let mut entries = Vec::with_capacity(ifd_size);
        entries.extend_from_slice(&(tags.len() as u16).to_le_bytes());
        let mut extra = Vec::new();
        for (tag, typ, count, payload) in &tags {
            entries.extend_from_slice(&tag.to_le_bytes());
            entries.extend_from_slice(&typ.to_le_bytes());
            entries.extend_from_slice(&count.to_le_bytes());
            if payload.len() <= 4 {
                let mut value = [0u8; 4];
                value[..payload.len()].copy_from_slice(payload);
                entries.extend_from_slice(&value);
            } else {
                let offset = (ifd_start + ifd_size + extra.len()) as u32;
                entries.extend_from_slice(&offset.to_le_bytes());
                extra.extend_from_slice(payload);
            }
        }
        entries.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(entries.len(), ifd_size);
        let mut out = Vec::new();
        out.extend_from_slice(b"II");
        out.extend_from_slice(&42u16.to_le_bytes());
        out.extend_from_slice(&(ifd_start as u32).to_le_bytes());
        out.extend_from_slice(&data);
        out.extend_from_slice(&entries);
        out.extend_from_slice(&extra);
        out
    }

    fn patch_tiff_long(bytes: &mut [u8], tag: u16, value: u32) {
        let ifd = le_u32(bytes, 4).unwrap() as usize;
        let count = le_u16(bytes, ifd).unwrap() as usize;
        for i in 0..count {
            let off = ifd + 2 + i * 12;
            if le_u16(bytes, off) == Some(tag) {
                bytes[off + 8..off + 12].copy_from_slice(&value.to_le_bytes());
            }
        }
    }

    #[test]
    fn parses_fmi_geotiff_tiled_lzw_and_striped_uncompressed() {
        let tiled_rates = vec![0, -1, 5000, 12000, 300, 0];
        let tiled = build_fmi_tiff(3, 2, &tiled_rates, true, true);
        let parsed = parse_fmi_radar_geotiff(&tiled).expect("tiled LZW");
        assert_eq!((parsed.width, parsed.height), (3, 2));
        assert_eq!(parsed.rates, tiled_rates);
        assert_eq!(parsed.e0, 500_000.0);
        assert_eq!(parsed.e1, 503_000.0);
        assert_eq!(parsed.n1, 6_700_000.0);
        assert_eq!(parsed.n0, 6_698_000.0);

        let striped_rates = vec![10, -1, 20, 0, 500, 600];
        let striped = build_fmi_tiff(3, 2, &striped_rates, false, false);
        let parsed = parse_fmi_radar_geotiff(&striped).expect("striped raw");
        assert_eq!(parsed.rates, striped_rates);

        assert!(parse_fmi_radar_geotiff(&[]).is_none());
        assert!(parse_fmi_radar_geotiff(b"NOPE").is_none());
        assert!(parse_fmi_radar_geotiff(&tiled[..tiled.len() / 2]).is_none());
        let mut oversized = tiled.clone();
        patch_tiff_long(&mut oversized, 256, 100_000);
        patch_tiff_long(&mut oversized, 257, 100_000);
        assert!(parse_fmi_radar_geotiff(&oversized).is_none());
    }
}