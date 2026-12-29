//! DWD SWSMOS road-weather stations: station catalog and hourly forecasts
//! from `opendata.dwd.de/weather/local_forecasts/swsmos/`.
//!
//! Both feeds are bzip2-compressed CSV. The forecast has ~310k rows (~20 MB
//! uncompressed), so it is decompressed and parsed as a bounded stream and
//! only the next 48 hours per station are kept in a process-wide cache.

use crate::api::{ApiResult, get_bytes_url};
use crate::i18n::{tr, tr_fmt};
use crate::units::Units;
use bzip2_rs::DecoderReader;
use chrono::{DateTime, Duration, Utc};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Cursor, Read};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration as StdDuration, Instant};

pub const ATTRIBUTION: &str = "DWD SWSMOS";
const BASE_URL: &str = "https://opendata.dwd.de/weather/local_forecasts/swsmos/";
const CATALOG_URL: &str =
    "https://opendata.dwd.de/weather/local_forecasts/swsmos/swsKatalog.csv.bz2";
const CATALOG_BODY_LIMIT: u64 = 256 * 1024;
const FORECAST_BODY_LIMIT: u64 = 8 * 1024 * 1024;
const INDEX_BODY_LIMIT: u64 = 512 * 1024;
const CATALOG_DECOMP_LIMIT: u64 = 2 * 1024 * 1024;
const FORECAST_DECOMP_LIMIT: u64 = 48 * 1024 * 1024;
const CATALOG_TTL: StdDuration = StdDuration::from_secs(24 * 60 * 60);
const FORECAST_TTL: StdDuration = StdDuration::from_secs(60 * 60);
const DE_LAT: (f64, f64) = (47.2, 55.1);
const DE_LON: (f64, f64) = (5.8, 15.1);
const MAX_CLUSTERS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoadType {
    FreeStretch,
    Bridge,
}

impl RoadType {
    pub fn label(self) -> String {
        tr(match self {
            Self::FreeStretch => "Free stretch",
            Self::Bridge => "Bridge",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoadSurface {
    Asphalt,
    Concrete,
}

impl RoadSurface {
    pub fn label(self) -> String {
        tr(match self {
            Self::Asphalt => "Asphalt",
            Self::Concrete => "Concrete",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RoadCondition {
    Dry,
    Wet,
    SnowSlush,
    Hoarfrost,
    Ice,
    FreezingRain,
    Unknown(u8),
}

impl RoadCondition {
    pub fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Dry,
            2 => Self::Wet,
            3 => Self::SnowSlush,
            4 => Self::Hoarfrost,
            5 => Self::Ice,
            6 => Self::FreezingRain,
            other => Self::Unknown(other),
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Dry => tr("Dry"),
            Self::Wet => tr("Wet"),
            Self::SnowSlush => tr("Snow / Slush"),
            Self::Hoarfrost => tr("Hoarfrost risk"),
            Self::Ice => tr("Ice risk"),
            Self::FreezingRain => tr("Freezing rain risk"),
            Self::Unknown(_) => tr("Unknown"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum IceRisk {
    None,
    Caution,
    High,
}

impl IceRisk {
    pub fn from_condition(condition: RoadCondition, road_temp_c: Option<f64>) -> Self {
        match condition {
            RoadCondition::Dry => Self::None,
            RoadCondition::Hoarfrost | RoadCondition::Ice | RoadCondition::FreezingRain => {
                Self::High
            }
            RoadCondition::SnowSlush => {
                if road_temp_c.is_some_and(|t| t <= 0.0) {
                    Self::High
                } else {
                    Self::Caution
                }
            }
            RoadCondition::Wet => match road_temp_c {
                Some(t) if t <= 0.0 => Self::High,
                Some(t) if t <= 2.0 => Self::Caution,
                Some(_) => Self::None,
                None => Self::Caution,
            },
            RoadCondition::Unknown(_) => Self::None,
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::None => tr("Normal"),
            Self::Caution => tr("Caution"),
            Self::High => tr("Ice risk"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RoadStation {
    pub id: String,
    pub name: String,
    pub road_type: Option<RoadType>,
    pub surface: Option<RoadSurface>,
    pub lat: f64,
    pub lon: f64,
    pub elevation_m: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RoadHour {
    pub timestamp: String,
    pub air_temp_c: Option<f64>,
    pub road_temp_c: Option<f64>,
    pub dew_point_c: Option<f64>,
    pub rain_1h_mm: Option<f64>,
    pub snow_1h_mm: Option<f64>,
    pub precip_prob_liquid_6h: Option<f64>,
    pub precip_prob_solid_3h: Option<f64>,
    pub condition: RoadCondition,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RoadCluster {
    pub lat: f64,
    pub lon: f64,
    pub count: usize,
    pub risk: IceRisk,
    pub station: Option<RoadStation>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RoadStationDetail {
    pub station: RoadStation,
    pub current_risk: IceRisk,
    pub current_condition: RoadCondition,
    pub hours: Vec<RoadHour>,
}

#[derive(Debug, Clone, Default)]
pub struct ForecastSnapshot {
    pub hours: HashMap<String, Vec<RoadHour>>,
}

type CatalogCache = Option<(Instant, Arc<Vec<RoadStation>>)>;
type ForecastCache = Option<(Instant, Arc<ForecastSnapshot>)>;
static CATALOG_CACHE: LazyLock<Mutex<CatalogCache>> = LazyLock::new(|| Mutex::new(None));
static FORECAST_CACHE: LazyLock<Mutex<ForecastCache>> = LazyLock::new(|| Mutex::new(None));

/// True when the viewport overlaps the German SWSMOS coverage box.
pub fn available_in_bbox(north: f64, south: f64, west: f64, east: f64) -> bool {
    if ![north, south, west, east].iter().all(|v| v.is_finite()) {
        return false;
    }
    let lat_lo = south.min(north).clamp(-90.0, 90.0);
    let lat_hi = south.max(north).clamp(-90.0, 90.0);
    if lat_hi < DE_LAT.0 || lat_lo > DE_LAT.1 {
        return false;
    }
    let overlaps_lon = |lo: f64, hi: f64| hi >= DE_LON.0 && lo <= DE_LON.1;
    if west <= east {
        overlaps_lon(west, east)
    } else {
        overlaps_lon(west, 180.0) || overlaps_lon(-180.0, east)
    }
}

fn point_in_bbox(lat: f64, lon: f64, north: f64, south: f64, west: f64, east: f64) -> bool {
    let (lat_lo, lat_hi) = if south <= north {
        (south, north)
    } else {
        (north, south)
    };
    let in_lat = (lat_lo..=lat_hi).contains(&lat);
    let in_lon = if west <= east {
        lon >= west && lon <= east
    } else {
        lon >= west || lon <= east
    };
    in_lat && in_lon
}

/// Decode the semicolon-separated Latin-1 catalog (decimal commas).
pub fn parse_catalog_latin1(bytes: &[u8]) -> ApiResult<Vec<RoadStation>> {
    let text: String = bytes.iter().map(|&b| b as char).collect();
    let mut stations = Vec::new();
    for (index, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        if index == 0 && line.starts_with("Kennung;") {
            continue;
        }
        let fields: Vec<&str> = line.split(';').collect();
        if fields.len() < 7 {
            continue;
        }
        if fields.get(8).is_some_and(|v| !v.trim().is_empty()) {
            continue;
        }
        let id = fields[0].trim();
        if id.is_empty() {
            continue;
        }
        let Some(lat) = parse_decimal(fields[4]) else {
            continue;
        };
        let Some(lon) = parse_decimal(fields[5]) else {
            continue;
        };
        if !lat.is_finite() || !lon.is_finite() {
            continue;
        }
        stations.push(RoadStation {
            id: id.to_string(),
            name: fields[1].trim().to_string(),
            road_type: match fields[2].trim() {
                "1" => Some(RoadType::FreeStretch),
                "2" => Some(RoadType::Bridge),
                _ => None,
            },
            surface: match fields[3].trim() {
                "1" => Some(RoadSurface::Asphalt),
                "2" => Some(RoadSurface::Concrete),
                _ => None,
            },
            lat,
            lon,
            elevation_m: fields.get(6).and_then(|v| parse_decimal(v)),
        });
    }
    Ok(stations)
}

fn parse_decimal(raw: &str) -> Option<f64> {
    let value = raw.trim();
    if value.is_empty() || value == "---" {
        return None;
    }
    let normalized = value.replace(',', ".");
    normalized.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Pick the lexicographically newest `swsmos_YYYYMMDDHHMMSS_opendata.csv.bz2`
/// link from the DWD directory index.
pub fn latest_swsmos_filename(index_html: &str) -> Option<String> {
    let bytes = index_html.as_bytes();
    let marker = b"swsmos_";
    let suffix = b"_opendata.csv.bz2";
    let mut best: Option<&str> = None;
    let mut pos = 0;
    while pos + marker.len() <= bytes.len() {
        if &bytes[pos..pos + marker.len()] != marker {
            pos += 1;
            continue;
        }
        let start = pos;
        let digits_start = start + marker.len();
        let digits_end = digits_start + 14;
        let end = digits_end + suffix.len();
        if end <= bytes.len()
            && bytes[digits_start..digits_end]
                .iter()
                .all(u8::is_ascii_digit)
            && &bytes[digits_end..end] == suffix
        {
            let candidate = &index_html[start..end];
            if best.is_none_or(|current| candidate > current) {
                best = Some(candidate);
            }
            pos = end;
        } else {
            pos += 1;
        }
    }
    best.map(str::to_string)
}

fn parse_model_stamp(raw: &str) -> Option<DateTime<Utc>> {
    chrono::NaiveDateTime::parse_from_str(raw.trim(), "%Y%m%d%H%M")
        .ok()
        .map(|dt| dt.and_utc())
}

fn rfc3339_utc(ts: DateTime<Utc>) -> String {
    ts.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// Stream-parse the decompressed forecast CSV, keeping rows within
/// `now - 1 h ..= now + 48 h` and at most the 48-hour window per station.
pub fn parse_forecast_stream<R: BufRead>(
    mut reader: R,
    now: DateTime<Utc>,
) -> ApiResult<ForecastSnapshot> {
    let window_start = now - Duration::hours(1);
    let window_end = now + Duration::hours(48);
    let mut snapshot = ForecastSnapshot::default();
    let mut line = String::new();
    let mut line_no = 0usize;
    loop {
        line.clear();
        let read = reader
            .read_line(&mut line)
            .map_err(|e| format!("swsmos read: {e}"))?;
        if read == 0 {
            break;
        }
        line_no += 1;
        let text = line.trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            continue;
        }
        if line_no == 1 && text.starts_with("ID;") {
            continue;
        }
        if line_no == 2 && !text.contains(';') {
            continue;
        }
        let fields: Vec<&str> = text.split(';').collect();
        if fields.len() < 16 {
            continue;
        }
        let id = fields[0].trim();
        if id.is_empty() {
            continue;
        }
        let Some(ts) = parse_model_stamp(fields[3]) else {
            continue;
        };
        if ts < window_start || ts > window_end {
            continue;
        }
        let condition = fields[13]
            .trim()
            .parse::<u8>()
            .map(RoadCondition::from_code)
            .unwrap_or(RoadCondition::Unknown(0));
        let hour = RoadHour {
            timestamp: rfc3339_utc(ts),
            air_temp_c: parse_decimal(fields[4]),
            road_temp_c: parse_decimal(fields[14]),
            dew_point_c: parse_decimal(fields[15]),
            rain_1h_mm: parse_decimal(fields[6]),
            snow_1h_mm: parse_decimal(fields[7]),
            precip_prob_liquid_6h: parse_decimal(fields[9]),
            precip_prob_solid_3h: parse_decimal(fields[10]),
            condition,
        };
        snapshot.hours.entry(id.to_string()).or_default().push(hour);
    }
    Ok(snapshot)
}

fn load_catalog() -> ApiResult<Arc<Vec<RoadStation>>> {
    let mut guard = CATALOG_CACHE
        .lock()
        .map_err(|_| "catalog cache poisoned".to_string())?;
    if let Some((at, stations)) = guard.as_ref()
        && at.elapsed() < CATALOG_TTL {
            return Ok(Arc::clone(stations));
        }
    // Hold the lock across the download so concurrent callers wait for this
    // parse instead of each fetching and decoding the catalog.
    let bytes = get_bytes_url(CATALOG_URL, &[], CATALOG_BODY_LIMIT)?;
    let decoder = DecoderReader::new(Cursor::new(bytes));
    let mut limited = decoder.take(CATALOG_DECOMP_LIMIT);
    let mut decompressed = Vec::new();
    limited
        .read_to_end(&mut decompressed)
        .map_err(|e| format!("swsKatalog decompress: {e}"))?;
    let stations = Arc::new(parse_catalog_latin1(&decompressed)?);
    *guard = Some((Instant::now(), Arc::clone(&stations)));
    Ok(stations)
}

fn load_forecast(now: DateTime<Utc>) -> ApiResult<Arc<ForecastSnapshot>> {
    let mut guard = FORECAST_CACHE
        .lock()
        .map_err(|_| "forecast cache poisoned".to_string())?;
    if let Some((at, snapshot)) = guard.as_ref()
        && at.elapsed() < FORECAST_TTL {
            return Ok(Arc::clone(snapshot));
        }
    // Hold the lock across the download so concurrent callers wait for this
    // parse instead of each fetching and decoding the whole feed.
    let index = get_bytes_url(BASE_URL, &[], INDEX_BODY_LIMIT)?;
    let index = String::from_utf8_lossy(&index);
    let filename = latest_swsmos_filename(&index)
        .ok_or_else(|| "no SWSMOS forecast file in directory index".to_string())?;
    let bytes = get_bytes_url(&format!("{BASE_URL}{filename}"), &[], FORECAST_BODY_LIMIT)?;
    let decoder = DecoderReader::new(Cursor::new(bytes));
    let reader = BufReader::new(decoder.take(FORECAST_DECOMP_LIMIT));
    let snapshot = Arc::new(parse_forecast_stream(reader, now)?);
    *guard = Some((Instant::now(), Arc::clone(&snapshot)));
    Ok(snapshot)
}

fn hour_for_now(hours: &[RoadHour], now: DateTime<Utc>) -> Option<&RoadHour> {
    let stamp = rfc3339_utc(now);
    hours
        .iter()
        .rev()
        .find(|hour| hour.timestamp.as_str() <= stamp.as_str())
        .or_else(|| hours.first())
}

struct RiskEntry {
    station: RoadStation,
    risk: IceRisk,
}

fn cluster_entries(entries: &[RiskEntry], zoom: f64) -> Vec<RoadCluster> {
    if entries.is_empty() {
        return Vec::new();
    }
    let mut step = crate::stations::cell_size_deg(zoom);
    loop {
        let lon_cols = ((360.0 / step).ceil() as i64).max(1);
        let mut buckets: BTreeMap<(i64, i64), Vec<&RiskEntry>> = BTreeMap::new();
        for entry in entries {
            if !entry.station.lat.is_finite() || !entry.station.lon.is_finite() {
                continue;
            }
            let key = (
                ((entry.station.lat + 90.0) / step).floor() as i64,
                (((entry.station.lon + 180.0) / step).floor() as i64).rem_euclid(lon_cols),
            );
            buckets.entry(key).or_default().push(entry);
        }
        let out: Vec<RoadCluster> = buckets
            .into_values()
            .map(|group| {
                let count = group.len();
                let risk = group.iter().map(|e| e.risk).max().unwrap_or(IceRisk::None);
                if count == 1 {
                    let station = &group[0].station;
                    RoadCluster {
                        lat: station.lat,
                        lon: station.lon,
                        count: 1,
                        risk,
                        station: Some(station.clone()),
                    }
                } else {
                    let lat = group.iter().map(|e| e.station.lat).sum::<f64>() / count as f64;
                    let (sin_sum, cos_sum) =
                        group.iter().fold((0.0_f64, 0.0_f64), |(sy, cy), e| {
                            let r = e.station.lon.to_radians();
                            (sy + r.sin(), cy + r.cos())
                        });
                    let lon = if sin_sum.hypot(cos_sum) < 1e-9 {
                        group[0].station.lon
                    } else {
                        sin_sum.atan2(cos_sum).to_degrees()
                    };
                    RoadCluster {
                        lat,
                        lon,
                        count,
                        risk,
                        station: None,
                    }
                }
            })
            .collect();
        if out.len() <= MAX_CLUSTERS {
            return out;
        }
        step *= 2.0;
    }
}

fn entries_in_bbox(
    stations: &[RoadStation],
    snapshot: &ForecastSnapshot,
    north: f64,
    south: f64,
    west: f64,
    east: f64,
    now: DateTime<Utc>,
) -> Vec<RiskEntry> {
    stations
        .iter()
        .filter(|station| point_in_bbox(station.lat, station.lon, north, south, west, east))
        .filter_map(|station| {
            let hours = snapshot.hours.get(&station.id)?;
            let hour = hour_for_now(hours, now)?;
            Some(RiskEntry {
                station: station.clone(),
                risk: IceRisk::from_condition(hour.condition, hour.road_temp_c),
            })
        })
        .collect()
}

/// Fetch and cluster road-weather markers inside a viewport bounding box.
pub fn fetch_clusters_in_bbox(
    north: f64,
    south: f64,
    west: f64,
    east: f64,
    zoom: f64,
    now: DateTime<Utc>,
) -> ApiResult<Vec<RoadCluster>> {
    if !available_in_bbox(north, south, west, east) {
        return Ok(Vec::new());
    }
    let stations = load_catalog()?;
    let snapshot = load_forecast(now)?;
    let entries = entries_in_bbox(&stations, &snapshot, north, south, west, east, now);
    Ok(cluster_entries(&entries, zoom))
}

fn hours_from_current_hour(hours: &[RoadHour], now: DateTime<Utc>) -> Vec<RoadHour> {
    let start = now.format("%Y-%m-%dT%H:00:00Z").to_string();
    hours
        .iter()
        .filter(|hour| hour.timestamp.as_str() >= start.as_str())
        .cloned()
        .collect()
}

fn local_timestamp(timestamp: &str, lat: f64, lon: f64) -> String {
    let Some(ts) = crate::api::parse_ts(timestamp) else {
        return timestamp.to_string();
    };
    let offset = crate::provider::place_offset(lat, lon, ts.with_timezone(&Utc));
    ts.with_timezone(&offset).to_rfc3339()
}

struct RoadDetailHours {
    hours: Vec<RoadHour>,
    current_condition: RoadCondition,
    current_risk: IceRisk,
}

fn detail_hours(rows: &[RoadHour], lat: f64, lon: f64, now: DateTime<Utc>) -> RoadDetailHours {
    let mut hours = hours_from_current_hour(rows, now);
    let current = hour_for_now(&hours, now);
    let current_condition = current
        .map(|hour| hour.condition)
        .unwrap_or(RoadCondition::Unknown(0));
    let current_risk = current
        .map(|hour| IceRisk::from_condition(hour.condition, hour.road_temp_c))
        .unwrap_or(IceRisk::None);
    for hour in &mut hours {
        hour.timestamp = local_timestamp(&hour.timestamp, lat, lon);
    }
    RoadDetailHours {
        hours,
        current_condition,
        current_risk,
    }
}

/// Full 48-hour detail for one catalog station from the cached SWSMOS snapshot.
pub fn station_detail(id: &str, now: DateTime<Utc>) -> ApiResult<Option<RoadStationDetail>> {
    let stations = load_catalog()?;
    let Some(station) = stations.iter().find(|station| station.id == id).cloned() else {
        return Ok(None);
    };
    let snapshot = load_forecast(now)?;
    let rows = snapshot.hours.get(id).map(Vec::as_slice).unwrap_or(&[]);
    let detail = detail_hours(rows, station.lat, station.lon, now);
    Ok(Some(RoadStationDetail {
        station,
        current_risk: detail.current_risk,
        current_condition: detail.current_condition,
        hours: detail.hours,
    }))
}

/// Preformatted hour row for FFI/frontends.
#[derive(Debug, Clone, PartialEq)]
pub struct RoadHourText {
    pub time_text: String,
    pub road_temp_text: Option<String>,
    pub air_temp_text: Option<String>,
    pub dew_point_text: Option<String>,
    pub condition_label: String,
    pub risk: IceRisk,
    pub precip_text: String,
}

pub fn format_hour(hour: &RoadHour, units: &Units) -> RoadHourText {
    let time_text = crate::api::parse_ts(&hour.timestamp)
        .map(|ts| units.clock(&ts))
        .unwrap_or_else(|| hour.timestamp.clone());
    let precip_text = road_precip_text(hour, units);
    RoadHourText {
        time_text,
        road_temp_text: hour.road_temp_c.map(|v| units.temperature(v)),
        air_temp_text: hour.air_temp_c.map(|v| units.temperature(v)),
        dew_point_text: hour.dew_point_c.map(|v| units.temperature(v)),
        condition_label: hour.condition.label(),
        risk: IceRisk::from_condition(hour.condition, hour.road_temp_c),
        precip_text,
    }
}

fn road_precip_text(hour: &RoadHour, units: &Units) -> String {
    let mut parts = Vec::new();
    if let Some(rain) = hour.rain_1h_mm.filter(|v| *v > 0.0) {
        parts.push(tr_fmt("Rain {amount}", &[("amount", &units.precip(rain))]));
    }
    if let Some(snow) = hour.snow_1h_mm.filter(|v| *v > 0.0) {
        parts.push(tr_fmt("Snow {amount}", &[("amount", &units.precip(snow))]));
    }
    if parts.is_empty() {
        let max_prob = [hour.precip_prob_liquid_6h, hour.precip_prob_solid_3h]
            .into_iter()
            .flatten()
            .filter(|v| v.is_finite())
            .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |a| a.max(v))));
        if let Some(prob) = max_prob.filter(|v| *v > 0.0) {
            parts.push(units.percent(prob));
        }
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_decodes_latin1_commas_and_skips_inactive_rows() {
        let catalog = b"Kennung;Name;Streckentyp (1=freie Strecke 2=Bruecke);Streckenbelag (1=Asphalt 2=Beton);Breite;Laenge;Hoehe;Flughafen;Inaktiv\r\n\
A357;Levensauer Hochbr\xFCcke;2;1;54,368359;10,077125;50;;\r\n\
A006;Boeglum;1;1;54,889156;8,908735;2;;\r\n\
V1;Old;1;2;50,000000;10,000000;100;;X\r\n";
        let stations = parse_catalog_latin1(catalog).unwrap();
        assert_eq!(stations.len(), 2);
        assert_eq!(stations[0].id, "A357");
        assert_eq!(stations[0].name, "Levensauer Hochbrücke");
        assert_eq!(stations[0].road_type, Some(RoadType::Bridge));
        assert_eq!(stations[0].surface, Some(RoadSurface::Asphalt));
        assert!((stations[0].lat - 54.368359).abs() < 1e-9);
        assert_eq!(stations[0].elevation_m, Some(50.0));
        assert_eq!(stations[1].id, "A006");
        assert_eq!(stations[1].road_type, Some(RoadType::FreeStretch));
    }

    #[test]
    fn directory_index_picks_newest_forecast_file() {
        let html = r#"<a href="swsKatalog.csv.bz2">x</a>
<a href="swsmos_20261228110000_opendata.csv.bz2">a</a>
<a href="swsmos_20261228120000_opendata.csv.bz2">b</a>
<a href="swsmos_20261227120000_opendata.csv.bz2">c</a>
<a href="swsmos_20261228120000_opendata.csv.bz2.tmp">d</a>"#;
        assert_eq!(
            latest_swsmos_filename(html).as_deref(),
            Some("swsmos_20261228120000_opendata.csv.bz2")
        );
        assert_eq!(latest_swsmos_filename("no files"), None);
    }

    #[test]
    fn forecast_stream_filters_window_and_parses_codes() {
        let now = DateTime::parse_from_rfc3339("2026-12-28T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let csv = "\
ID;Lat;Lon;YYYYMMDDHHmm;TL;TLSTA;RRL1c;RRS1c;RR6;WWL6;WWS3;RRS3c;R650;RC;TS;TD
202612281200
A006;54.889156;8.908735;202612281100;8.2;0.4;0.0;0.0;0.2;100.0;0.0;0.0;0.0;1;7.4;5.7
A006;54.889156;8.908735;202612281300;8.2;0.4;0.5;0.0;0.2;100.0;0.0;0.0;0.0;2;1.8;0.7
A006;54.889156;8.908735;202612281400;8.2;0.4;0.0;1.5;0.2;100.0;80.0;0.0;0.0;3;-0.5;-1.2
A006;54.889156;8.908735;202612281500;8.2;0.4;0.0;0.0;0.2;100.0;0.0;0.0;0.0;4;0.0;0.0
A006;54.889156;8.908735;202612281600;8.2;0.4;0.0;0.0;0.2;100.0;0.0;0.0;0.0;5;0.0;0.0
A006;54.889156;8.908735;202612281700;8.2;0.4;0.0;0.0;0.2;100.0;0.0;0.0;0.0;6;0.0;0.0
A006;54.889156;8.908735;202612281800;8.2;0.4;0.0;0.0;0.2;100.0;0.0;0.0;0.0;7;0.0;0.0
A006;54.889156;8.908735;202612281000;8.2;0.4;0.0;0.0;0.2;100.0;0.0;0.0;0.0;1;7.4;5.7
";
        let snapshot = parse_forecast_stream(Cursor::new(csv.as_bytes()), now).unwrap();
        let hours = &snapshot.hours["A006"];
        assert_eq!(hours.len(), 7);
        assert_eq!(hours[0].timestamp, "2026-12-28T11:00:00Z");
        assert_eq!(hours[0].condition, RoadCondition::Dry);
        assert_eq!(hours[1].condition, RoadCondition::Wet);
        assert_eq!(hours[1].rain_1h_mm, Some(0.5));
        assert_eq!(hours[1].road_temp_c, Some(1.8));
        assert_eq!(hours[1].dew_point_c, Some(0.7));
        assert_eq!(hours[2].condition, RoadCondition::SnowSlush);
        assert_eq!(hours[2].snow_1h_mm, Some(1.5));
        assert_eq!(hours[2].precip_prob_solid_3h, Some(80.0));
        assert_eq!(hours[3].condition, RoadCondition::Hoarfrost);
        assert_eq!(hours[4].condition, RoadCondition::Ice);
        assert_eq!(hours[5].condition, RoadCondition::FreezingRain);
        assert_eq!(hours[6].condition, RoadCondition::Unknown(7));
        assert_eq!(
            IceRisk::from_condition(hours[0].condition, hours[0].road_temp_c),
            IceRisk::None
        );
        assert_eq!(
            IceRisk::from_condition(hours[1].condition, hours[1].road_temp_c),
            IceRisk::Caution
        );
        assert_eq!(
            IceRisk::from_condition(hours[2].condition, hours[2].road_temp_c),
            IceRisk::High
        );
        assert_eq!(
            IceRisk::from_condition(hours[5].condition, Some(5.0)),
            IceRisk::High
        );
        // Further than 48 h ahead is dropped.
        let far = csv.replace("202612281800", "202612301300");
        let parsed = parse_forecast_stream(Cursor::new(far.as_bytes()), now).unwrap();
        assert_eq!(parsed.hours["A006"].len(), 6);
    }

    #[test]
    fn detail_hours_drop_stale_rows_and_use_local_time() {
        let parsed_at = DateTime::parse_from_rfc3339("2026-12-28T12:30:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let csv = "\
ID;Lat;Lon;YYYYMMDDHHmm;TL;TLSTA;RRL1c;RRS1c;RR6;WWL6;WWS3;RRS3c;R650;RC;TS;TD
202612281200
A006;54.889156;8.908735;202612281200;8.2;0.4;0.0;0.0;0.2;100.0;0.0;0.0;0.0;1;7.4;5.7
A006;54.889156;8.908735;202612281300;8.2;0.4;0.0;0.0;0.2;100.0;0.0;0.0;0.0;2;1.8;0.7
A006;54.889156;8.908735;202612281400;8.2;0.4;0.0;0.0;0.2;100.0;0.0;0.0;0.0;3;-0.5;-1.2
";
        let snapshot = parse_forecast_stream(Cursor::new(csv.as_bytes()), parsed_at).unwrap();
        assert_eq!(snapshot.hours["A006"].len(), 3);
        let opened_at = DateTime::parse_from_rfc3339("2026-12-28T13:45:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let detail = detail_hours(&snapshot.hours["A006"], 52.52, 13.405, opened_at);
        assert_eq!(detail.hours.len(), 2);
        assert_eq!(detail.hours[0].timestamp, "2026-12-28T14:00:00+01:00");
        assert_eq!(detail.current_condition, RoadCondition::Wet);
        assert_eq!(detail.current_risk, IceRisk::Caution);
        let units = Units::from_keys("c", "kmh", "hpa", "mm", "m", false, false);
        assert_eq!(format_hour(&detail.hours[0], &units).time_text, "14:00");
    }

    #[test]
    fn bzip2_stream_roundtrip_parses_forecast() {
        // Static small bzip2 fixture embedded as hex: compressed with bzip2
        // during development; kept tiny for deterministic offline tests.
        let compressed = include_bytes!("../../../tests/fixtures/road_forecast.csv.bz2");
        let now = DateTime::parse_from_rfc3339("2026-12-28T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let decoder = DecoderReader::new(Cursor::new(&compressed[..]));
        let reader = BufReader::new(decoder.take(FORECAST_DECOMP_LIMIT));
        let snapshot = parse_forecast_stream(reader, now).unwrap();
        assert_eq!(snapshot.hours["A006"].len(), 2);
    }

    #[test]
    fn clustering_aggregates_worst_risk_in_a_cell() {
        let station = |id: &str, lat: f64, lon: f64| RoadStation {
            id: id.into(),
            name: id.into(),
            road_type: Some(RoadType::FreeStretch),
            surface: Some(RoadSurface::Asphalt),
            lat,
            lon,
            elevation_m: None,
        };
        let entries = vec![
            RiskEntry {
                station: station("A", 52.50, 13.40),
                risk: IceRisk::None,
            },
            RiskEntry {
                station: station("B", 52.51, 13.41),
                risk: IceRisk::High,
            },
            RiskEntry {
                station: station("C", 50.0, 10.0),
                risk: IceRisk::Caution,
            },
        ];
        let clusters = cluster_entries(&entries, 7.0);
        assert_eq!(clusters.len(), 2);
        let big = clusters.iter().find(|c| c.count == 2).unwrap();
        assert_eq!(big.risk, IceRisk::High);
        assert!(big.station.is_none());
        let single = clusters.iter().find(|c| c.count == 1).unwrap();
        assert_eq!(single.risk, IceRisk::Caution);
        assert_eq!(single.station.as_ref().unwrap().id, "C");
    }

    #[test]
    fn bbox_availability_and_details_follow_germany_bounds() {
        assert!(available_in_bbox(55.0, 47.5, 6.0, 15.0));
        assert!(!available_in_bbox(48.0, 47.5, 2.0, 2.5));
        assert!(!available_in_bbox(f64::NAN, 47.0, 6.0, 15.0));
        assert!(available_in_bbox(55.5, 54.5, 4.0, 8.0));
    }

    #[test]
    fn formats_hour_and_precipitation_text() {
        let units = Units::from_keys("c", "kmh", "hpa", "mm", "m", false, false);
        let hour = RoadHour {
            timestamp: "2026-12-28T13:00:00Z".into(),
            air_temp_c: Some(2.0),
            road_temp_c: Some(-1.5),
            dew_point_c: Some(0.5),
            rain_1h_mm: Some(0.4),
            snow_1h_mm: None,
            precip_prob_liquid_6h: Some(80.0),
            precip_prob_solid_3h: Some(10.0),
            condition: RoadCondition::Wet,
        };
        let text = format_hour(&hour, &units);
        assert_eq!(text.road_temp_text.as_deref(), Some("-1.5 °C"));
        assert_eq!(text.condition_label, "Wet");
        assert_eq!(text.risk, IceRisk::High);
        assert!(text.precip_text.contains("Rain"), "{}", text.precip_text);
        assert!(text.time_text.contains("13:00"), "{}", text.time_text);
    }
}
