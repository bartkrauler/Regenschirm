//! Road-weather stations: DWD SWSMOS (Germany) station catalog and hourly
//! forecasts from `opendata.dwd.de/weather/local_forecasts/swsmos/`, plus live
//! Fintraffic Digitraffic (Finland) observations from `tie.digitraffic.fi`.
//!
//! Both DWD feeds are bzip2-compressed CSV. The forecast has ~310k rows (~20 MB
//! uncompressed), so it is decompressed and parsed as a bounded stream and
//! only the next 48 hours per station are kept in a process-wide cache.

use crate::api::{ApiResult, get_bytes_url};
use crate::i18n::{tr, tr_fmt};
use crate::units::Units;
use bzip2_rs::DecoderReader;
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Cursor, Read};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration as StdDuration, Instant};

pub const ATTRIBUTION: &str = "DWD SWSMOS";
pub const DIGITRAFFIC_ATTRIBUTION: &str = "Fintraffic Digitraffic (CC BY 4.0)";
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
const FI_LAT: (f64, f64) = (59.5, 70.2);
const FI_LON: (f64, f64) = (18.4, 31.6);
const DIGITRAFFIC_CATALOG_URL: &str = "https://tie.digitraffic.fi/api/weather/v2/stations";
const DIGITRAFFIC_DATA_URL: &str = "https://tie.digitraffic.fi/api/weather/v2/stations/data";
const DIGITRAFFIC_CATALOG_BODY_LIMIT: u64 = 1024 * 1024;
const DIGITRAFFIC_DATA_BODY_LIMIT: u64 = 16 * 1024 * 1024;
const DIGITRAFFIC_CATALOG_TTL: StdDuration = StdDuration::from_secs(24 * 60 * 60);
const DIGITRAFFIC_DATA_TTL: StdDuration = StdDuration::from_secs(300);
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
    pub current: Option<RoadObservation>,
    pub attribution: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RoadObservation {
    pub timestamp: String,
    pub road_temp_c: Option<f64>,
    pub air_temp_c: Option<f64>,
    pub dew_point_c: Option<f64>,
    pub friction: Option<f64>,
    pub precip_rate_mm_h: Option<f64>,
    pub precip_is_snow: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RoadObservationText {
    pub time_text: String,
    pub road_temp_text: Option<String>,
    pub air_temp_text: Option<String>,
    pub dew_point_text: Option<String>,
    pub friction_text: Option<String>,
    pub precip_text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RoadClusterResult {
    pub clusters: Vec<RoadCluster>,
    pub attribution: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DigitrafficStationData {
    pub observation: RoadObservation,
    pub condition: RoadCondition,
    pub risk: IceRisk,
}

#[derive(Debug, Clone, Default)]
pub struct ForecastSnapshot {
    pub hours: HashMap<String, Vec<RoadHour>>,
}

type CatalogCache = Option<(Instant, Arc<Vec<RoadStation>>)>;
type ForecastCache = Option<(Instant, Arc<ForecastSnapshot>)>;
type DigitrafficCatalogCache = Option<(Instant, Arc<Vec<RoadStation>>)>;
type DigitrafficDataCache = Option<(Instant, Arc<HashMap<String, DigitrafficStationData>>)>;
static CATALOG_CACHE: LazyLock<Mutex<CatalogCache>> = LazyLock::new(|| Mutex::new(None));
static FORECAST_CACHE: LazyLock<Mutex<ForecastCache>> = LazyLock::new(|| Mutex::new(None));
static DIGITRAFFIC_CATALOG_CACHE: LazyLock<Mutex<DigitrafficCatalogCache>> =
    LazyLock::new(|| Mutex::new(None));
static DIGITRAFFIC_DATA_CACHE: LazyLock<Mutex<DigitrafficDataCache>> =
    LazyLock::new(|| Mutex::new(None));

fn bbox_overlaps(
    north: f64,
    south: f64,
    west: f64,
    east: f64,
    lat_range: (f64, f64),
    lon_range: (f64, f64),
) -> bool {
    if ![north, south, west, east].iter().all(|v| v.is_finite()) {
        return false;
    }
    let lat_lo = south.min(north).clamp(-90.0, 90.0);
    let lat_hi = south.max(north).clamp(-90.0, 90.0);
    if lat_hi < lat_range.0 || lat_lo > lat_range.1 {
        return false;
    }
    let overlaps_lon = |lo: f64, hi: f64| hi >= lon_range.0 && lo <= lon_range.1;
    if west <= east {
        overlaps_lon(west, east)
    } else {
        overlaps_lon(west, 180.0) || overlaps_lon(-180.0, east)
    }
}

fn overlaps_de(north: f64, south: f64, west: f64, east: f64) -> bool {
    bbox_overlaps(north, south, west, east, DE_LAT, DE_LON)
}

fn overlaps_fi(north: f64, south: f64, west: f64, east: f64) -> bool {
    bbox_overlaps(north, south, west, east, FI_LAT, FI_LON)
}

/// True when the viewport overlaps the German or Finnish road-weather box.
pub fn available_in_bbox(north: f64, south: f64, west: f64, east: f64) -> bool {
    overlaps_de(north, south, west, east) || overlaps_fi(north, south, west, east)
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

// ---- Fintraffic Digitraffic (Finland) ----

#[derive(Deserialize)]
struct DigitrafficCatalog {
    #[serde(default)]
    features: Vec<DigitrafficFeature>,
}

#[derive(Deserialize)]
struct DigitrafficFeature {
    #[serde(default)]
    id: Option<serde_json::Value>,
    #[serde(default)]
    geometry: Option<DigitrafficGeometry>,
    #[serde(default)]
    properties: Option<DigitrafficProperties>,
}

#[derive(Deserialize)]
struct DigitrafficGeometry {
    #[serde(default)]
    coordinates: Vec<Option<f64>>,
}

#[derive(Deserialize)]
struct DigitrafficProperties {
    #[serde(default)]
    id: Option<serde_json::Value>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default, rename = "collectionStatus")]
    collection_status: Option<String>,
}

#[derive(Deserialize)]
struct DigitrafficData {
    #[serde(default, rename = "dataUpdatedTime")]
    data_updated_time: Option<String>,
    #[serde(default)]
    stations: Vec<DigitrafficDataStation>,
}

#[derive(Deserialize)]
struct DigitrafficDataStation {
    #[serde(default)]
    id: Option<serde_json::Value>,
    #[serde(default, rename = "dataUpdatedTime")]
    data_updated_time: Option<String>,
    #[serde(default, rename = "sensorValues")]
    sensor_values: Vec<DigitrafficSensor>,
}

#[derive(Deserialize)]
struct DigitrafficSensor {
    #[serde(default)]
    name: Option<String>,
    #[serde(default, rename = "measuredTime")]
    measured_time: Option<String>,
    #[serde(default)]
    value: Option<f64>,
}

fn digitraffic_id(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        _ => None,
    }
}

/// Parse the Digitraffic v2 station catalog GeoJSON, keeping active
/// (`GATHERING`) stations with `fi:`-prefixed IDs.
pub fn parse_digitraffic_catalog(bytes: &[u8]) -> ApiResult<Vec<RoadStation>> {
    let catalog: DigitrafficCatalog = serde_json::from_slice(bytes)
        .map_err(|e| format!("digitraffic catalog parse: {e}"))?;
    let mut stations = Vec::new();
    for feature in catalog.features {
        let Some(props) = feature.properties else { continue };
        if props.collection_status.as_deref() != Some("GATHERING") {
            continue;
        }
        let Some(id) = feature
            .id
            .as_ref()
            .and_then(digitraffic_id)
            .or_else(|| props.id.as_ref().and_then(digitraffic_id))
        else {
            continue;
        };
        let Some(geometry) = feature.geometry else { continue };
        let Some(lon) = geometry.coordinates.first().copied().flatten() else { continue };
        let Some(lat) = geometry.coordinates.get(1).copied().flatten() else { continue };
        if !lat.is_finite() || !lon.is_finite() {
            continue;
        }
        let elevation_m = geometry
            .coordinates
            .get(2)
            .copied()
            .flatten()
            .filter(|e| e.is_finite() && *e > 0.0);
        let name = props
            .name
            .unwrap_or_default()
            .replace('_', " ")
            .trim()
            .to_string();
        stations.push(RoadStation {
            id: format!("fi:{id}"),
            name,
            road_type: None,
            surface: None,
            lat,
            lon,
            elevation_m,
        });
    }
    Ok(stations)
}

fn digitraffic_condition(code: i64) -> Option<RoadCondition> {
    match code {
        0 => None,
        1 => Some(RoadCondition::Dry),
        2 | 3 | 4 | 8 => Some(RoadCondition::Wet),
        5 => Some(RoadCondition::Hoarfrost),
        6 | 9 => Some(RoadCondition::SnowSlush),
        7 => Some(RoadCondition::Ice),
        other if (1..=255).contains(&other) => Some(RoadCondition::Unknown(other as u8)),
        _ => None,
    }
}

fn condition_rank(condition: RoadCondition) -> u8 {
    match condition {
        RoadCondition::Unknown(_) => 0,
        RoadCondition::Dry => 1,
        RoadCondition::Wet => 2,
        RoadCondition::SnowSlush => 3,
        RoadCondition::Hoarfrost => 4,
        RoadCondition::Ice => 5,
        RoadCondition::FreezingRain => 6,
    }
}

fn worse_condition(current: Option<RoadCondition>, next: RoadCondition) -> Option<RoadCondition> {
    match current {
        Some(cur) if condition_rank(cur) >= condition_rank(next) => Some(cur),
        _ => Some(next),
    }
}

/// Parse the Digitraffic v2 bulk observations into per-station live data,
/// keyed by the `fi:<id>` RoadStation ID.
pub fn parse_digitraffic_observations(
    bytes: &[u8],
) -> ApiResult<HashMap<String, DigitrafficStationData>> {
    let data: DigitrafficData = serde_json::from_slice(bytes)
        .map_err(|e| format!("digitraffic data parse: {e}"))?;
    let mut out = HashMap::new();
    for station in data.stations {
        let Some(id) = station.id.as_ref().and_then(digitraffic_id) else { continue };
        let mut latest: HashMap<&str, (&str, f64)> = HashMap::new();
        let mut latest_ts: Option<&str> = None;
        for sensor in &station.sensor_values {
            let Some(name) = sensor.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) else {
                continue;
            };
            let Some(value) = sensor.value.filter(|v| v.is_finite()) else { continue };
            let time = sensor.measured_time.as_deref().unwrap_or("");
            if let Some(ts) = sensor.measured_time.as_deref().filter(|t| !t.is_empty())
                && latest_ts.is_none_or(|cur| ts > cur)
            {
                latest_ts = Some(ts);
            }
            match latest.get(name) {
                Some((prev, _)) if *prev > time => {}
                _ => {
                    latest.insert(name, (time, value));
                }
            }
        }
        let sensor = |name: &str| latest.get(name).map(|(_, v)| *v);
        let min_valid = |names: &[&str], ok: &dyn Fn(f64) -> bool| -> Option<f64> {
            names
                .iter()
                .filter_map(|name| sensor(name))
                .filter(|v| ok(*v))
                .reduce(f64::min)
        };

        let road_temp_c = min_valid(&["TIE_1", "TIE_2", "TIE_3", "TIE_4"], &|_| true);
        let air_temp_c = sensor("ILMA");
        let dew_point_c = sensor("KASTEPISTE");
        let friction = min_valid(&["KITKA1", "KITKA2"], &|v| v > 0.0 && v <= 1.0).or_else(|| {
            min_valid(&["KITKA1_LUKU", "KITKA2_LUKU"], &|v| v > 0.0 && v <= 1.0)
        });
        let precip_rate_mm_h = sensor("SADE_INTENSITEETTI").filter(|v| *v > 0.0);
        let precip_is_snow = sensor("SADE").is_some_and(|v| (4.0..=6.0).contains(&v));

        let mut worst_condition: Option<RoadCondition> = None;
        let mut has_valid_condition = false;
        let mut embedded_salted = false;
        let mut embedded_unsalted_wet = false;
        for name in ["KELI_1", "KELI_2", "KELI_3", "KELI_4"] {
            let Some(value) = sensor(name) else { continue };
            let code = value.round() as i64;
            if code == 4 || code == 8 {
                embedded_salted = true;
            }
            if code == 2 || code == 3 {
                embedded_unsalted_wet = true;
            }
            if let Some(condition) = digitraffic_condition(code) {
                if !matches!(condition, RoadCondition::Unknown(_)) {
                    has_valid_condition = true;
                }
                worst_condition = worse_condition(worst_condition, condition);
            }
        }
        for name in ["OPTISEN_ANTURIN_KELI1", "OPTISEN_ANTURIN_KELI2"] {
            let Some(value) = sensor(name) else { continue };
            if let Some(condition) = digitraffic_condition(value.round() as i64) {
                if !matches!(condition, RoadCondition::Unknown(_)) {
                    has_valid_condition = true;
                }
                worst_condition = worse_condition(worst_condition, condition);
            }
        }
        let condition = worst_condition.unwrap_or(RoadCondition::Unknown(0));

        let mut warning_risk = IceRisk::None;
        for name in [
            "VAROITUS_1",
            "VAROITUS_2",
            "VAROITUS_3",
            "VAROITUS_4",
            "OPTISEN_ANTURIN_VAROITUS1",
            "OPTISEN_ANTURIN_VAROITUS2",
        ] {
            let Some(value) = sensor(name) else { continue };
            let escalation = match value.round() as i64 {
                1 => IceRisk::Caution,
                2 | 3 => IceRisk::High,
                _ => IceRisk::None,
            };
            warning_risk = warning_risk.max(escalation);
        }

        let salted_only_wet = condition == RoadCondition::Wet
            && embedded_salted
            && !embedded_unsalted_wet;
        let mut risk = if salted_only_wet {
            match road_temp_c {
                Some(t) if t <= 2.0 => IceRisk::Caution,
                Some(_) => IceRisk::None,
                None => IceRisk::Caution,
            }
        } else {
            IceRisk::from_condition(condition, road_temp_c)
        };
        risk = risk.max(warning_risk);
        if let Some(f) = friction {
            if f < 0.35 {
                risk = risk.max(IceRisk::High);
            } else if f < 0.60 {
                risk = risk.max(IceRisk::Caution);
            }
        }

        if !has_valid_condition
            && warning_risk == IceRisk::None
            && friction.is_none()
            && road_temp_c.is_none()
            && air_temp_c.is_none()
        {
            continue;
        }
        let timestamp = latest_ts
            .map(str::to_string)
            .or(station.data_updated_time)
            .or_else(|| data.data_updated_time.clone())
            .unwrap_or_default();
        out.insert(
            format!("fi:{id}"),
            DigitrafficStationData {
                observation: RoadObservation {
                    timestamp,
                    road_temp_c,
                    air_temp_c,
                    dew_point_c,
                    friction,
                    precip_rate_mm_h,
                    precip_is_snow,
                },
                condition,
                risk,
            },
        );
    }
    Ok(out)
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

fn digitraffic_get(url: &str, limit: u64) -> ApiResult<Vec<u8>> {
    let user_agent = crate::api::user_agent();
    let req = crate::api::http_agent()
        .get(url)
        .header("Digitraffic-User", user_agent.as_str());
    let mut resp = match crate::api::request_timeout(None) {
        Some(timeout) => req.config().timeout_global(Some(timeout)).build().call(),
        None => req.call(),
    }
    .map_err(|e| format!("request failed: {e}"))?;
    resp.body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|e| format!("request failed: {e}"))
}

fn load_digitraffic_catalog() -> ApiResult<Arc<Vec<RoadStation>>> {
    let mut guard = DIGITRAFFIC_CATALOG_CACHE
        .lock()
        .map_err(|_| "digitraffic catalog cache poisoned".to_string())?;
    if let Some((at, stations)) = guard.as_ref()
        && at.elapsed() < DIGITRAFFIC_CATALOG_TTL
    {
        return Ok(Arc::clone(stations));
    }
    let bytes = digitraffic_get(DIGITRAFFIC_CATALOG_URL, DIGITRAFFIC_CATALOG_BODY_LIMIT)?;
    let stations = Arc::new(parse_digitraffic_catalog(&bytes)?);
    *guard = Some((Instant::now(), Arc::clone(&stations)));
    Ok(stations)
}

fn load_digitraffic_observations() -> ApiResult<Arc<HashMap<String, DigitrafficStationData>>> {
    let mut guard = DIGITRAFFIC_DATA_CACHE
        .lock()
        .map_err(|_| "digitraffic data cache poisoned".to_string())?;
    if let Some((at, data)) = guard.as_ref()
        && at.elapsed() < DIGITRAFFIC_DATA_TTL
    {
        return Ok(Arc::clone(data));
    }
    let bytes = digitraffic_get(DIGITRAFFIC_DATA_URL, DIGITRAFFIC_DATA_BODY_LIMIT)?;
    let data = Arc::new(parse_digitraffic_observations(&bytes)?);
    *guard = Some((Instant::now(), Arc::clone(&data)));
    Ok(data)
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

fn digitraffic_entries_in_bbox(
    stations: &[RoadStation],
    data: &HashMap<String, DigitrafficStationData>,
    north: f64,
    south: f64,
    west: f64,
    east: f64,
) -> Vec<RiskEntry> {
    stations
        .iter()
        .filter(|station| point_in_bbox(station.lat, station.lon, north, south, west, east))
        .filter_map(|station| {
            let live = data.get(&station.id)?;
            Some(RiskEntry {
                station: station.clone(),
                risk: live.risk,
            })
        })
        .collect()
}

fn merge_provider_entries(
    sources: Vec<(&str, ApiResult<Vec<RiskEntry>>)>,
    zoom: f64,
) -> ApiResult<RoadClusterResult> {
    if sources.is_empty() {
        return Ok(RoadClusterResult {
            clusters: Vec::new(),
            attribution: String::new(),
        });
    }
    let mut entries = Vec::new();
    let mut attributions = Vec::new();
    let mut errors = Vec::new();
    let mut any_ok = false;
    for (attribution, result) in sources {
        match result {
            Ok(mut found) => {
                any_ok = true;
                if !found.is_empty() {
                    attributions.push(attribution);
                }
                entries.append(&mut found);
            }
            Err(err) => errors.push(err),
        }
    }
    if !any_ok {
        return Err(errors.join("; "));
    }
    Ok(RoadClusterResult {
        clusters: cluster_entries(&entries, zoom),
        attribution: attributions.join(" · "),
    })
}

/// Fetch and cluster road-weather markers plus the attribution of the
/// contributing providers (Germany and/or Finland).
pub fn fetch_clusters_with_attribution(
    north: f64,
    south: f64,
    west: f64,
    east: f64,
    zoom: f64,
    now: DateTime<Utc>,
) -> ApiResult<RoadClusterResult> {
    let in_de = overlaps_de(north, south, west, east);
    let in_fi = overlaps_fi(north, south, west, east);
    let mut sources = Vec::new();
    if in_de {
        let result = load_catalog().and_then(|stations| {
            let snapshot = load_forecast(now)?;
            Ok(entries_in_bbox(&stations, &snapshot, north, south, west, east, now))
        });
        sources.push((ATTRIBUTION, result));
    }
    if in_fi {
        let result = load_digitraffic_catalog().and_then(|stations| {
            let data = load_digitraffic_observations()?;
            Ok(digitraffic_entries_in_bbox(
                &stations, &data, north, south, west, east,
            ))
        });
        sources.push((DIGITRAFFIC_ATTRIBUTION, result));
    }
    merge_provider_entries(sources, zoom)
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

fn digitraffic_station_detail(id: &str) -> ApiResult<Option<RoadStationDetail>> {
    let stations = load_digitraffic_catalog()?;
    let Some(station) = stations.iter().find(|station| station.id == id).cloned() else {
        return Ok(None);
    };
    let data = load_digitraffic_observations()?;
    let live = data.get(id);
    let current = live.map(|d| {
        let mut obs = d.observation.clone();
        obs.timestamp = local_timestamp(&obs.timestamp, station.lat, station.lon);
        obs
    });
    Ok(Some(RoadStationDetail {
        current_condition: live.map(|d| d.condition).unwrap_or(RoadCondition::Unknown(0)),
        current_risk: live.map(|d| d.risk).unwrap_or(IceRisk::None),
        station,
        hours: Vec::new(),
        current,
        attribution: DIGITRAFFIC_ATTRIBUTION.to_string(),
    }))
}

/// Full detail for one catalog station: 48-hour forecast for DWD, live
/// observation for Fintraffic Digitraffic.
pub fn station_detail(id: &str, now: DateTime<Utc>) -> ApiResult<Option<RoadStationDetail>> {
    if id.starts_with("fi:") {
        return digitraffic_station_detail(id);
    }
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
        current: None,
        attribution: ATTRIBUTION.to_string(),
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

pub fn format_observation(obs: &RoadObservation, units: &Units) -> RoadObservationText {
    let time_text = crate::api::parse_ts(&obs.timestamp)
        .map(|ts| units.clock(&ts))
        .unwrap_or_else(|| obs.timestamp.clone());
    let friction_text = obs
        .friction
        .map(|f| format!("{} µ", units.number(f, 2)));
    let precip_text = match obs.precip_rate_mm_h.filter(|v| v.is_finite() && *v > 0.0) {
        Some(rate) => {
            let amount = units.precip_rate(rate);
            let key = if obs.precip_is_snow {
                "Snow {amount}"
            } else {
                "Rain {amount}"
            };
            tr_fmt(key, &[("amount", &amount)])
        }
        None => String::new(),
    };
    RoadObservationText {
        time_text,
        road_temp_text: obs.road_temp_c.map(|v| units.temperature(v)),
        air_temp_text: obs.air_temp_c.map(|v| units.temperature(v)),
        dew_point_text: obs.dew_point_c.map(|v| units.temperature(v)),
        friction_text,
        precip_text,
    }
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
    fn merge_provider_entries_handles_overlap_empty_partial_total_and_none() {
        let entry = |id: &str, lat: f64, lon: f64, risk: IceRisk| RiskEntry {
            station: RoadStation {
                id: id.into(),
                name: id.into(),
                road_type: None,
                surface: None,
                lat,
                lon,
                elevation_m: None,
            },
            risk,
        };
        let de_entry = || entry("A", 52.5, 13.4, IceRisk::High);
        let fi_entry = || entry("fi:1", 60.2, 24.8, IceRisk::Caution);

        let empty = merge_provider_entries(Vec::new(), 7.0).unwrap();
        assert!(empty.clusters.is_empty());
        assert_eq!(empty.attribution, "");

        let overlap = merge_provider_entries(
            vec![
                (ATTRIBUTION, Ok(vec![de_entry()])),
                (DIGITRAFFIC_ATTRIBUTION, Ok(vec![fi_entry()])),
            ],
            7.0,
        )
        .unwrap();
        assert_eq!(overlap.clusters.len(), 2);
        assert_eq!(
            overlap.attribution,
            "DWD SWSMOS · Fintraffic Digitraffic (CC BY 4.0)"
        );

        let one_empty = merge_provider_entries(
            vec![
                (ATTRIBUTION, Ok(vec![de_entry()])),
                (DIGITRAFFIC_ATTRIBUTION, Ok(Vec::new())),
            ],
            7.0,
        )
        .unwrap();
        assert_eq!(one_empty.clusters.len(), 1);
        assert_eq!(one_empty.attribution, ATTRIBUTION);

        let partial = merge_provider_entries(
            vec![
                (ATTRIBUTION, Err("de down".to_string())),
                (DIGITRAFFIC_ATTRIBUTION, Ok(vec![fi_entry()])),
            ],
            7.0,
        )
        .unwrap();
        assert_eq!(partial.clusters.len(), 1);
        assert_eq!(partial.attribution, DIGITRAFFIC_ATTRIBUTION);

        let total = merge_provider_entries(
            vec![
                (ATTRIBUTION, Err("de down".to_string())),
                (DIGITRAFFIC_ATTRIBUTION, Err("fi down".to_string())),
            ],
            7.0,
        )
        .unwrap_err();
        assert_eq!(total, "de down; fi down");
    }

    #[test]
    fn bbox_availability_and_details_follow_germany_and_finland_bounds() {
        assert!(available_in_bbox(55.0, 47.5, 6.0, 15.0));
        assert!(!available_in_bbox(48.0, 47.5, 2.0, 2.5));
        assert!(!available_in_bbox(f64::NAN, 47.0, 6.0, 15.0));
        assert!(available_in_bbox(55.5, 54.5, 4.0, 8.0));
        assert!(available_in_bbox(61.0, 59.8, 24.0, 26.0));
        assert!(overlaps_fi(61.0, 59.8, 24.0, 26.0) && !overlaps_de(61.0, 59.8, 24.0, 26.0));
        assert!(available_in_bbox(62.0, 54.5, 10.0, 25.0));
        assert!(overlaps_de(62.0, 54.5, 10.0, 25.0) && overlaps_fi(62.0, 54.5, 10.0, 25.0));
        assert!(!available_in_bbox(40.0, 35.0, 20.0, 25.0));
        assert!(!available_in_bbox(60.0, 59.0, f64::NAN, 25.0));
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

    #[test]
    fn digitraffic_catalog_keeps_gathering_stations_and_maps_elevation() {
        let bytes = include_bytes!("../tests/fixtures/digitraffic_stations.json");
        let stations = parse_digitraffic_catalog(bytes).unwrap();
        assert_eq!(stations.len(), 2);
        let nupuri = stations.iter().find(|s| s.id == "fi:1001").unwrap();
        assert_eq!(nupuri.name, "vt1 Espoo Nupuri");
        assert_eq!(nupuri.elevation_m, Some(50.0));
        assert_eq!(nupuri.road_type, None);
        assert!((nupuri.lat - 60.2096).abs() < 1e-9);
        assert!((nupuri.lon - 24.7985).abs() < 1e-9);
        let inland = stations.iter().find(|s| s.id == "fi:1002").unwrap();
        assert_eq!(inland.name, "kt51 Kuopio Inland");
        assert_eq!(inland.elevation_m, None);
        assert!(stations.iter().all(|s| s.id != "fi:1003"));
    }

    #[test]
    fn digitraffic_observations_apply_risk_salted_optical_and_friction_rules() {
        let bytes = include_bytes!("../tests/fixtures/digitraffic_data.json");
        let observations = parse_digitraffic_observations(bytes).unwrap();
        assert!(!observations.contains_key("fi:1005"), "fault-only station skipped");

        let dry = &observations["fi:1001"];
        assert_eq!(dry.observation.timestamp, "2026-12-28T11:55:00Z");
        assert_eq!(dry.observation.road_temp_c, Some(11.8));
        assert_eq!(dry.observation.air_temp_c, Some(13.0));
        assert_eq!(dry.observation.dew_point_c, Some(5.0));
        assert_eq!(dry.observation.friction, Some(0.78));
        assert_eq!(dry.observation.precip_rate_mm_h, None);
        assert!(!dry.observation.precip_is_snow);
        assert_eq!(dry.condition, RoadCondition::Dry);
        assert_eq!(dry.risk, IceRisk::None);

        let salted = &observations["fi:1002"];
        assert_eq!(salted.observation.road_temp_c, Some(-1.6));
        assert_eq!(salted.observation.friction, Some(0.62));
        assert_eq!(salted.observation.precip_rate_mm_h, Some(0.4));
        assert!(salted.observation.precip_is_snow);
        assert_eq!(salted.condition, RoadCondition::Wet);
        assert_eq!(salted.risk, IceRisk::Caution, "salted wet caps at caution");
        assert_eq!(
            local_timestamp("2026-12-28T11:55:00Z", 60.2096, 24.7985),
            "2026-12-28T13:55:00+02:00"
        );

        let ice = &observations["fi:1004"];
        assert_eq!(ice.observation.road_temp_c, Some(-5.0));
        assert_eq!(ice.observation.friction, Some(0.25));
        assert!(!ice.observation.precip_is_snow);
        assert_eq!(ice.condition, RoadCondition::Ice);
        assert_eq!(ice.risk, IceRisk::High);
    }

    #[test]
    fn digitraffic_warning_escalates_and_friction_luku_fallback_works() {
        let json = r#"{
          "stations": [
            {
              "id": 2001,
              "dataUpdatedTime": "2026-12-28T12:00:00Z",
              "sensorValues": [
                {"name": "KELI_1", "measuredTime": "2026-12-28T12:00:00Z", "value": 1},
                {"name": "VAROITUS_1", "measuredTime": "2026-12-28T12:00:00Z", "value": 2},
                {"name": "KITKA1_LUKU", "measuredTime": "2026-12-28T12:00:00Z", "value": 0.45}
              ]
            },
            {
              "id": 2002,
              "dataUpdatedTime": "2026-12-28T12:00:00Z",
              "sensorValues": [
                {"name": "KELI_1", "measuredTime": "2026-12-28T12:00:00Z", "value": 3},
                {"name": "KELI_2", "measuredTime": "2026-12-28T12:00:00Z", "value": 2},
                {"name": "TIE_1", "measuredTime": "2026-12-28T12:00:00Z", "value": -1.0}
              ]
            },
            {
              "id": 2003,
              "dataUpdatedTime": "2026-12-28T12:00:00Z",
              "sensorValues": [
                {"name": "KELI_1", "measuredTime": "2026-12-28T12:00:00Z", "value": 1},
                {"name": "TIE_1", "measuredTime": "2026-12-28T12:00:00Z", "value": 10.0},
                {"name": "KITKA1", "measuredTime": "2026-12-28T12:00:00Z", "value": 0.50}
              ]
            }
          ]
        }"#;
        let observations = parse_digitraffic_observations(json.as_bytes()).unwrap();
        let warned = &observations["fi:2001"];
        assert_eq!(warned.condition, RoadCondition::Dry);
        assert_eq!(warned.observation.friction, Some(0.45));
        assert_eq!(warned.risk, IceRisk::High);
        let unsalted = &observations["fi:2002"];
        assert_eq!(unsalted.condition, RoadCondition::Wet);
        assert_eq!(unsalted.risk, IceRisk::High, "unsalted wet below zero stays high");
        let dry_slippery = &observations["fi:2003"];
        assert_eq!(dry_slippery.condition, RoadCondition::Dry);
        assert_eq!(dry_slippery.risk, IceRisk::Caution, "dry road with low friction cautions");
    }

    #[test]
    fn formats_live_observation_with_units_and_comma() {
        let units = Units::from_keys("c", "kmh", "hpa", "mm", "m", true, false);
        let obs = RoadObservation {
            timestamp: "2026-12-28T12:10:00+02:00".into(),
            road_temp_c: Some(-1.6),
            air_temp_c: Some(-2.0),
            dew_point_c: Some(-3.0),
            friction: Some(0.25),
            precip_rate_mm_h: Some(0.4),
            precip_is_snow: true,
        };
        let text = format_observation(&obs, &units);
        assert_eq!(text.time_text, "12:10");
        assert_eq!(text.road_temp_text.as_deref(), Some("-1,6 °C"));
        assert_eq!(text.air_temp_text.as_deref(), Some("-2,0 °C"));
        assert_eq!(text.dew_point_text.as_deref(), Some("-3,0 °C"));
        assert_eq!(text.friction_text.as_deref(), Some("0,25 µ"));
        assert!(text.precip_text.contains("0,4 mm/h"), "{}", text.precip_text);
        assert!(text.precip_text.to_lowercase().contains("snow"), "{}", text.precip_text);

        let empty = format_observation(
            &RoadObservation {
                timestamp: "2026-12-28T12:10:00+02:00".into(),
                road_temp_c: None,
                air_temp_c: None,
                dew_point_c: None,
                friction: None,
                precip_rate_mm_h: None,
                precip_is_snow: false,
            },
            &units,
        );
        assert_eq!(empty.precip_text, "");
        assert_eq!(empty.friction_text, None);
    }
}
