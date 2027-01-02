//! Contextual river-level tile from national flood/water services.
//!
//! Germany (PEGELONLINE, DL-DE-Zero-2.0): no official flood report levels;
//! `stateMnwMhw` only compares the current level with the mean high-water mark,
//! so the tile appears only while the nearest gauge is above that mark.
//! USA (NOAA NWPS): only gauges in an active flood category.
//! UK (Environment Agency flood-monitoring, OGL v3): only when an active flood
//! warning is reported nearby; the nearest current level gauge is shown.
//! France (Vigicrues / Hub'Eau, Licence Ouverte): only when Vigicrues reports
//! an elevated vigilance level (>= 2) in the 50 km area; the nearest current
//! Hub'Eau water-level observation is shown.
//! Switzerland (BAFU Hydrodata): only when a nearby station reports danger
//! level >= 2; the nearest station with a fresh live observation is shown.
//! Canada (ECCC): only when an active flood warning polygon covers the place;
//! the nearest fresh hydrometric-realtime station is shown.
//! Finland (Syke Hydrologiarajapinta, CC BY 4.0): only when an active Syke CAP
//! flood warning polygon covers the place; the nearest fresh water-level gauge
//! within 60 km is shown.
//!
//! shortcut: LHMT hydro API has no flood thresholds, so Lithuania has no
//! river-level tile.

use crate::api::{ApiResult, get_json_url_limited};
use crate::provider::{ProviderId, cached_get_bytes, cached_get_bytes_if, valid_path_id};
use crate::provider::xml as xmlscan;
use crate::warning_map::{WarningPoly, point_in_polys};
use std::collections::HashSet;
use chrono::{DateTime, Duration, NaiveDateTime, Utc};
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration as StdDuration;

const PEGEL_BASE: &str = "https://www.pegelonline.wsv.de/webservices/rest-api/v2/stations.json";
const NWPS_URL: &str = "https://api.water.noaa.gov/nwps/v1/gauges";
const EA_FLOODS_URL: &str = "https://environment.data.gov.uk/flood-monitoring/id/floods";
const EA_STATIONS_URL: &str = "https://environment.data.gov.uk/flood-monitoring/id/stations";
pub const VIGICRUES_URL: &str = "https://www.vigicrues.gouv.fr/services/InfoVigiCru.geojson";
pub const HUBEAU_URL: &str = "https://hubeau.eaufrance.fr/api/v2/hydrometrie/observations_tr";
const BAFU_GEFAHREN_URL: &str =
    "https://data.geo.admin.ch/ch.bafu.hydroweb-messstationen_gefahren/ch.bafu.hydroweb-messstationen_gefahren_de.json";
const BAFU_API_URL: &str = "https://data.bafu.admin.ch/api";
const ECCC_HYDROMETRIC_URL: &str = "https://api.weather.gc.ca/collections/hydrometric-realtime/items";
const SYKE_BASE: &str = "https://rajapinnat.ymparisto.fi/api/Hydrologiarajapinta/1.1/odata";
const SYKE_CAP_URL: &str = "https://wwwi2.ymparisto.fi/i2/CAP/SYKE_CAP_current.atom";
const SYKE_CAP_BODY_LIMIT: u64 = 16 * 1024 * 1024;
const SYKE_CAP_CACHE_SECS: u64 = 30 * 60;
const SYKE_RADIUS_KM: f64 = 60.0;
const BODY_LIMIT: u64 = 4 * 1024 * 1024;
const VIGICRUES_BODY_LIMIT: u64 = 8 * 1024 * 1024;
const SEARCH_RADIUS_KM: u32 = 50;
const VIGICRUES_CACHE_SECS: u64 = 30 * 60;
const BAFU_CACHE_SECS: u64 = 15 * 60;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Station {
    shortname: String,
    latitude: f64,
    longitude: f64,
    water: Water,
    #[serde(default)]
    timeseries: Vec<Series>,
}

#[derive(Debug, Clone, Deserialize)]
struct Water {
    shortname: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Series {
    shortname: String,
    unit: String,
    #[serde(default)]
    current_measurement: Option<Measurement>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Measurement {
    value: Option<f64>,
    timestamp: String,
    #[serde(default)]
    state_mnw_mhw: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FloodReport {
    pub station: String,
    pub water: String,
    pub level: f64,
    pub unit: String,
    pub updated: String,
}

impl FloodReport {
    /// Gauge level with sensible precision for its unit (centimetres are
    /// whole numbers, feet and metres keep one decimal).
    pub fn format_level(&self, units: &crate::units::Units) -> String {
        let decimals = if self.unit == "cm" { 0 } else { 1 };
        format!("{} {}", units.number(self.level, decimals), self.unit)
    }
}

/// Attribution for the flood source actually used at this place.
pub fn attribution_for(lat: f64, lon: f64) -> Option<(&'static str, &'static str)> {
    if !crate::provider::capabilities_for(lat, lon).flood {
        return None;
    }
    match crate::provider::resolve(lat, lon) {
        ProviderId::Dwd => Some((
            "PEGELONLINE (WSV, DL-DE-Zero-2.0)",
            "https://www.pegelonline.wsv.de",
        )),
        ProviderId::Nws => Some(("NOAA NWPS (public domain)", "https://water.noaa.gov")),
        ProviderId::OpenMeteo => match crate::provider::geo::country_code(lat, lon) {
            Some("GB") => Some((
                "Environment Agency (OGL v3)",
                "https://environment.data.gov.uk/flood-monitoring",
            )),
            Some("FR") => Some((
                "Vigicrues / Hub'Eau (Licence Ouverte)",
                "https://www.vigicrues.gouv.fr",
            )),
            _ => None,
        },
        ProviderId::MeteoSwiss => Some((
            "FOEN / BAFU Hydrodata",
            "https://www.hydrodaten.admin.ch",
        )),
        ProviderId::Eccc => Some((
            "Environment and Climate Change Canada (Hydrometric)",
            "https://wateroffice.ec.gc.ca",
        )),
        ProviderId::Fmi => Some(("Syke Hydrologia (CC BY 4.0)", "https://www.syke.fi")),
        _ => None,
    }
}

pub fn report(lat: f64, lon: f64) -> ApiResult<Option<FloodReport>> {
    if !crate::provider::capabilities_for(lat, lon).flood {
        return Ok(None);
    }
    match crate::provider::resolve(lat, lon) {
        ProviderId::Dwd => report_pegel(lat, lon),
        ProviderId::Nws => report_us(lat, lon),
        ProviderId::OpenMeteo => match crate::provider::geo::country_code(lat, lon) {
            Some("GB") => report_uk(lat, lon),
            Some("FR") => report_fr(lat, lon),
            _ => Ok(None),
        },
        ProviderId::MeteoSwiss => report_ch(lat, lon),
        ProviderId::Eccc => report_ca(lat, lon),
        ProviderId::Fmi => report_fi(lat, lon),
        _ => Ok(None),
    }
}

fn report_pegel(lat: f64, lon: f64) -> ApiResult<Option<FloodReport>> {
    let params = vec![
        ("latitude", format!("{lat:.3}")),
        ("longitude", format!("{lon:.3}")),
        ("radius", SEARCH_RADIUS_KM.to_string()),
        ("includeTimeseries", "true".to_string()),
        ("includeCurrentMeasurement", "true".to_string()),
    ];
    let stations: Vec<Station> = get_json_url_limited(PEGEL_BASE, &params, BODY_LIMIT)?;
    Ok(nearest_high(stations, lat, lon, Utc::now()))
}

/// Accept readings up to 6 h old and 15 min in the future (clock-skew
/// tolerance); stale gauges must not show an old flood level as current.
fn fresh_timestamp(ts: Option<&str>, now: DateTime<Utc>) -> Option<String> {
    let ts = ts?;
    let at = crate::api::parse_ts(ts)?.with_timezone(&Utc);
    let age = now.signed_duration_since(at);
    if age > Duration::hours(6) || age < -Duration::minutes(15) {
        return None;
    }
    Some(ts.to_string())
}

fn nearest_high(stations: Vec<Station>, lat: f64, lon: f64, now: DateTime<Utc>) -> Option<FloodReport> {
    let mut candidates: Vec<(f64, FloodReport)> = stations
        .into_iter()
        .filter_map(|station| {
            let series = station.timeseries.iter().find(|s| s.shortname == "W")?;
            let measurement = series.current_measurement.as_ref()?;
            if measurement.state_mnw_mhw.as_deref() != Some("high") {
                return None;
            }
            let updated = fresh_timestamp(Some(&measurement.timestamp), now)?;
            let level = measurement.value?;
            let distance =
                crate::pollen::distance_km(lat, lon, station.latitude, station.longitude);
            Some((distance, FloodReport {
                station: station.shortname,
                water: station.water.shortname,
                level,
                unit: series.unit.clone(),
                updated,
            }))
        })
        .collect();
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    candidates.into_iter().next().map(|(_, report)| report)
}

// ---- USA: NOAA National Water Prediction Service ----

#[derive(Debug, Clone, Default, Deserialize)]
struct NwpsGauges {
    #[serde(default)]
    gauges: Vec<NwpsGauge>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct NwpsGauge {
    #[serde(default)]
    lid: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    latitude: f64,
    #[serde(default)]
    longitude: f64,
    #[serde(default)]
    status: NwpsStatus,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct NwpsStatus {
    #[serde(default)]
    observed: Option<NwpsObserved>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct NwpsObserved {
    #[serde(default)]
    primary: Option<f64>,
    #[serde(default, rename = "primaryUnit")]
    primary_unit: Option<String>,
    #[serde(default, rename = "floodCategory")]
    flood_category: Option<String>,
    #[serde(default, rename = "validTime")]
    valid_time: Option<String>,
}

fn nearest_us_high(
    gauges: &[NwpsGauge],
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> Option<FloodReport> {
    let mut candidates: Vec<(f64, FloodReport)> = gauges
        .iter()
        .filter_map(|gauge| {
            let observed = gauge.status.observed.as_ref()?;
            let category = observed.flood_category.as_deref()?;
            if !matches!(category, "action" | "minor" | "moderate" | "major") {
                return None;
            }
            let level = observed.primary.filter(|v| v.is_finite() && *v > -900.0)?;
            let updated = fresh_timestamp(observed.valid_time.as_deref(), now)?;
            let distance =
                crate::pollen::distance_km(lat, lon, gauge.latitude, gauge.longitude);
            if distance > SEARCH_RADIUS_KM as f64 {
                return None;
            }
            let station = if gauge.lid.is_empty() {
                gauge.name.clone()
            } else {
                gauge.lid.clone()
            };
            let water = if gauge.name.is_empty() {
                gauge.lid.clone()
            } else {
                gauge.name.clone()
            };
            Some((distance, FloodReport {
                station,
                water,
                level,
                unit: observed.primary_unit.clone().unwrap_or_else(|| "ft".to_string()),
                updated,
            }))
        })
        .collect();
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    candidates.into_iter().next().map(|(_, report)| report)
}

fn search_bbox(lat: f64, lon: f64) -> (f64, f64, f64, f64) {
    let dlat = SEARCH_RADIUS_KM as f64 / 111.32;
    let dlon = dlat / lat.to_radians().cos().abs().max(0.1);
    (
        (lon - dlon).max(-180.0),
        (lat - dlat).max(-90.0),
        (lon + dlon).min(180.0),
        (lat + dlat).min(90.0),
    )
}

pub fn report_us(lat: f64, lon: f64) -> ApiResult<Option<FloodReport>> {
    let (xmin, ymin, xmax, ymax) = search_bbox(lat, lon);
    let params = vec![
        ("bbox.xmin", format!("{xmin:.4}")),
        ("bbox.ymin", format!("{ymin:.4}")),
        ("bbox.xmax", format!("{xmax:.4}")),
        ("bbox.ymax", format!("{ymax:.4}")),
        ("srid", "EPSG_4326".to_string()),
    ];
    let response: NwpsGauges = get_json_url_limited(NWPS_URL, &params, BODY_LIMIT)?;
    Ok(nearest_us_high(&response.gauges, lat, lon, Utc::now()))
}

// ---- UK: Environment Agency flood-monitoring ----

#[derive(Debug, Clone, Default, Deserialize)]
struct EaFloods {
    #[serde(default)]
    items: Vec<EaFlood>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct EaFlood {
    #[serde(default, rename = "severityLevel")]
    severity_level: Option<i64>,
}

fn uk_has_active_flood(floods: &EaFloods) -> bool {
    floods
        .items
        .iter()
        .any(|item| matches!(item.severity_level, Some(1..=3)))
}

#[derive(Debug, Clone, Default, Deserialize)]
struct EaStations {
    #[serde(default)]
    items: Vec<EaStation>,
}

/// EA JSON-LD returns label fields as either a string or an array of strings;
/// take the first string and default to empty.
fn ea_string<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(match value {
        serde_json::Value::String(s) => s,
        serde_json::Value::Array(items) => items
            .into_iter()
            .find_map(|item| item.as_str().map(str::to_string))
            .unwrap_or_default(),
        _ => String::new(),
    })
}

/// Coordinates in EA station resources can be a number or an array of numbers.
fn ea_f64<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<f64>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    let number = match value {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::Array(items) => items.iter().find_map(serde_json::Value::as_f64),
        _ => None,
    };
    Ok(number.filter(|v| v.is_finite()))
}

#[derive(Debug, Clone, Default, Deserialize)]
struct EaStation {
    #[serde(default, deserialize_with = "ea_string")]
    notation: String,
    #[serde(default, deserialize_with = "ea_string")]
    label: String,
    #[serde(default, rename = "riverName", deserialize_with = "ea_string")]
    river_name: String,
    #[serde(default, deserialize_with = "ea_f64")]
    lat: Option<f64>,
    #[serde(default, deserialize_with = "ea_f64")]
    long: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct EaStationDetail {
    #[serde(default)]
    items: EaStationDetailItems,
}

/// A station with one measure returns `measures` as an object instead of an
/// array; null means no measures.
fn ea_measures<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<EaMeasure>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    match value {
        serde_json::Value::Array(items) => items
            .into_iter()
            .map(|item| serde_json::from_value(item).map_err(serde::de::Error::custom))
            .collect(),
        serde_json::Value::Object(_) => serde_json::from_value(value)
            .map(|measure| vec![measure])
            .map_err(serde::de::Error::custom),
        serde_json::Value::Null => Ok(Vec::new()),
        other => Err(serde::de::Error::custom(format!(
            "unexpected measures value: {other}"
        ))),
    }
}

/// Inactive EA measures carry a URL string instead of a reading object.
fn ea_reading<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<EaReading>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    match value {
        serde_json::Value::Object(_) => serde_json::from_value(value)
            .map(Some)
            .map_err(serde::de::Error::custom),
        _ => Ok(None),
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
struct EaStationDetailItems {
    #[serde(default, deserialize_with = "ea_measures")]
    measures: Vec<EaMeasure>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct EaMeasure {
    #[serde(default)]
    parameter: Option<String>,
    #[serde(default, rename = "unitName")]
    unit_name: Option<String>,
    #[serde(default, rename = "latestReading", deserialize_with = "ea_reading")]
    latest_reading: Option<EaReading>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct EaReading {
    #[serde(default)]
    value: Option<f64>,
    #[serde(default, rename = "dateTime")]
    date_time: Option<String>,
}

/// Normalise EA level readings to centimetres (the API mixes m and mm).
fn uk_level_in_cm(value: f64, unit_name: &str) -> (f64, String) {
    let lower = unit_name.to_ascii_lowercase();
    if lower.contains("mm") {
        (value / 10.0, "cm".to_string())
    } else if lower.starts_with('m') {
        (value * 100.0, "cm".to_string())
    } else {
        (value, unit_name.to_string())
    }
}

fn parse_uk_level(
    station: &EaStation,
    detail: &EaStationDetail,
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> Option<FloodReport> {
    let station_lat = station.lat?;
    let station_lon = station.long?;
    let distance = crate::pollen::distance_km(lat, lon, station_lat, station_lon);
    if distance > SEARCH_RADIUS_KM as f64 {
        return None;
    }
    let measures: Vec<&EaMeasure> = detail
        .items
        .measures
        .iter()
        .filter(|m| m.parameter.as_deref() == Some("level"))
        .collect();
    let mut chosen: Option<(&EaMeasure, &EaReading, f64)> = None;
    for measure in measures {
        let Some(reading) = measure.latest_reading.as_ref() else { continue };
        if let Some(value) = reading.value.filter(|v| v.is_finite())
            && fresh_timestamp(reading.date_time.as_deref(), now).is_some()
        {
            chosen = Some((measure, reading, value));
            break;
        }
    }
    let (measure, reading, value) = chosen?;
    let unit_name = measure.unit_name.as_deref().unwrap_or("m");
    let (level, unit) = uk_level_in_cm(value, unit_name);
    let station_name = if station.label.is_empty() {
        station.notation.clone()
    } else {
        station.label.clone()
    };
    let water = if station.river_name.is_empty() {
        station.notation.clone()
    } else {
        station.river_name.clone()
    };
    Some(FloodReport {
        station: station_name,
        water,
        level,
        unit,
        updated: reading.date_time.clone().unwrap_or_default(),
    })
}

fn fetch_ea_stations(lat: f64, lon: f64) -> ApiResult<Vec<EaStation>> {
    let station_params = vec![
        ("lat", format!("{lat:.3}")),
        ("long", format!("{lon:.3}")),
        ("dist", SEARCH_RADIUS_KM.to_string()),
        ("parameter", "level".to_string()),
        // The EA API does not sort by distance; fetch the full 50 km set so
        // the nearest stations are not cut off after 20 entries.
        ("_limit", "500".to_string()),
    ];
    let stations: EaStations = get_json_url_limited(EA_STATIONS_URL, &station_params, BODY_LIMIT)?;
    let mut ordered: Vec<EaStation> = stations
        .items
        .into_iter()
        .filter(|s| s.lat.is_some() && s.long.is_some())
        .collect();
    ordered.sort_by(|a, b| {
        let da = crate::pollen::distance_km(lat, lon, a.lat.unwrap_or(lat), a.long.unwrap_or(lon));
        let db = crate::pollen::distance_km(lat, lon, b.lat.unwrap_or(lat), b.long.unwrap_or(lon));
        da.total_cmp(&db)
    });
    Ok(ordered)
}

fn fetch_ea_detail(notation: &str) -> ApiResult<EaStationDetail> {
    let url = format!("{EA_STATIONS_URL}/{notation}");
    get_json_url_limited(&url, &[], BODY_LIMIT)
}

pub fn report_uk(lat: f64, lon: f64) -> ApiResult<Option<FloodReport>> {
    let params = vec![
        ("lat", format!("{lat:.3}")),
        ("long", format!("{lon:.3}")),
        ("dist", SEARCH_RADIUS_KM.to_string()),
    ];
    let floods: EaFloods = get_json_url_limited(EA_FLOODS_URL, &params, BODY_LIMIT)?;
    if !uk_has_active_flood(&floods) {
        return Ok(None);
    }
    let stations = fetch_ea_stations(lat, lon)?;
    let now = Utc::now();
    for station in stations.iter().take(5) {
        if !valid_path_id(&station.notation) {
            continue;
        }
        let Ok(detail) = fetch_ea_detail(&station.notation) else {
            continue;
        };
        if let Some(report) = parse_uk_level(station, &detail, lat, lon, now) {
            return Ok(Some(report));
        }
    }
    Ok(None)
}

/// Healthcheck probe: parse the nearest Environment Agency level station and
/// its detail without needing an active flood warning.
pub fn uk_station_probe(lat: f64, lon: f64) -> ApiResult<String> {
    let stations = fetch_ea_stations(lat, lon)?;
    let station = stations
        .iter()
        .find(|s| valid_path_id(&s.notation))
        .ok_or_else(|| "no Environment Agency level station nearby".to_string())?;
    let detail = fetch_ea_detail(&station.notation)?;
    let measures = detail.items.measures.len();
    if measures == 0 {
        return Err(format!("station {} detail has no measures", station.notation));
    }
    let state = if parse_uk_level(station, &detail, lat, lon, Utc::now()).is_some() {
        "level ready"
    } else {
        "no fresh level"
    };
    Ok(format!(
        "station {} ({measures} measures, {state})",
        station.notation
    ))
}

// ---- France: Vigicrues vigilance + Hub'Eau observations ----

#[derive(Debug, Clone, Default, Deserialize)]
struct VigiCollection {
    #[serde(default)]
    features: Vec<VigiFeature>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct VigiFeature {
    #[serde(default)]
    properties: VigiProperties,
    #[serde(default)]
    geometry: Option<VigiGeometry>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct VigiProperties {
    #[serde(default, rename = "NivInfViCr")]
    level: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct VigiGeometry {
    #[serde(default)]
    coordinates: Value,
}

/// Collect one polyline per leaf array of coordinates, never merging separate
/// branches of a MultiLineString into one long line.
fn collect_polylines(value: &Value, out: &mut Vec<Vec<(f64, f64)>>) {
    let Value::Array(items) = value else { return };
    if items.len() >= 2
        && let (Some(lon), Some(lat)) = (items[0].as_f64(), items[1].as_f64()) {
            out.push(vec![(lat, lon)]);
            return;
        }
    let points: Option<Vec<(f64, f64)>> = items
        .iter()
        .map(|item| {
            let pair = item.as_array()?;
            if pair.len() < 2 { return None; }
            Some((pair[1].as_f64()?, pair[0].as_f64()?))
        })
        .collect();
    if let Some(line) = points
        && !line.is_empty() {
            out.push(line);
            return;
        }
    for item in items {
        collect_polylines(item, out);
    }
}

/// Equirectangular local projection: accurate enough at the 50 km search radius.
fn distance_to_segment_km(
    lat: f64,
    lon: f64,
    a: (f64, f64),
    b: (f64, f64),
) -> f64 {
    let cos_lat = lat.to_radians().cos().abs().max(1e-6);
    let km_per_deg = 111.32;
    let (ax, ay) = ((a.1 - lon) * cos_lat * km_per_deg, (a.0 - lat) * km_per_deg);
    let (bx, by) = ((b.1 - lon) * cos_lat * km_per_deg, (b.0 - lat) * km_per_deg);
    let (dx, dy) = (bx - ax, by - ay);
    let denom = dx * dx + dy * dy;
    let t = if denom <= f64::EPSILON {
        0.0
    } else {
        ((-ax * dx - ay * dy) / denom).clamp(0.0, 1.0)
    };
    let (px, py) = (ax + t * dx, ay + t * dy);
    (px * px + py * py).sqrt()
}

fn geometry_near(value: &Value, lat: f64, lon: f64) -> bool {
    let mut lines = Vec::new();
    collect_polylines(value, &mut lines);
    if lines.is_empty() {
        return false;
    }
    let radius = SEARCH_RADIUS_KM as f64;
    if lines
        .iter()
        .flatten()
        .any(|p| crate::pollen::distance_km(lat, lon, p.0, p.1) <= radius)
    {
        return true;
    }
    lines.iter().any(|line| {
        line.windows(2)
            .any(|w| distance_to_segment_km(lat, lon, w[0], w[1]) <= radius)
    })
}

fn vigicrues_active_near(collection: &VigiCollection, lat: f64, lon: f64) -> bool {
    collection.features.iter().any(|feature| {
        feature.properties.level.unwrap_or(0) >= 2
            && feature
                .geometry
                .as_ref()
                .is_some_and(|geometry| geometry_near(&geometry.coordinates, lat, lon))
    })
}

#[derive(Debug, Clone, Default, Deserialize)]
struct HubeauResponse {
    #[serde(default)]
    data: Vec<HubeauObservation>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct HubeauObservation {
    #[serde(default)]
    code_site: String,
    #[serde(default)]
    code_station: String,
    #[serde(default)]
    date_obs: Option<String>,
    #[serde(default)]
    resultat_obs: Option<f64>,
    #[serde(default)]
    latitude: Option<f64>,
    #[serde(default)]
    longitude: Option<f64>,
}

/// Nearest fresh Hub'Eau station; `resultat_obs` is millimetres, converted to
/// centimetres. Equal distances prefer the newest observation.
fn nearest_fr_high(
    observations: &[HubeauObservation],
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> Option<FloodReport> {
    let mut candidates: Vec<(f64, FloodReport)> = observations
        .iter()
        .filter_map(|obs| {
            let level_mm = obs.resultat_obs.filter(|v| v.is_finite())?;
            let updated = fresh_timestamp(obs.date_obs.as_deref(), now)?;
            let obs_lat = obs.latitude?;
            let obs_lon = obs.longitude?;
            let distance = crate::pollen::distance_km(lat, lon, obs_lat, obs_lon);
            if distance > SEARCH_RADIUS_KM as f64 {
                return None;
            }
            Some((distance, FloodReport {
                station: obs.code_station.clone(),
                water: obs.code_site.clone(),
                level: level_mm / 10.0,
                unit: "cm".to_string(),
                updated,
            }))
        })
        .collect();
    candidates.sort_by(|a, b| {
        a.0.total_cmp(&b.0).then_with(|| {
            let ta = crate::api::parse_ts(&a.1.updated).map(|t| t.timestamp()).unwrap_or(i64::MIN);
            let tb = crate::api::parse_ts(&b.1.updated).map(|t| t.timestamp()).unwrap_or(i64::MIN);
            tb.cmp(&ta)
        })
    });
    candidates.into_iter().next().map(|(_, report)| report)
}

pub fn report_fr(lat: f64, lon: f64) -> ApiResult<Option<FloodReport>> {
    let bytes = cached_get_bytes(
        VIGICRUES_URL,
        &[],
        VIGICRUES_BODY_LIMIT,
        StdDuration::from_secs(VIGICRUES_CACHE_SECS),
    )?;
    let starts_with_json = bytes
        .iter()
        .copied()
        .find(|b| !b.is_ascii_whitespace())
        .is_some_and(|b| b == b'{');
    if !starts_with_json {
        // The public Vigicrues endpoint occasionally serves a maintenance page.
        return Ok(None);
    }
    let collection: VigiCollection = serde_json::from_slice(&bytes)
        .map_err(|e| format!("parse failed: {e}"))?;
    if !vigicrues_active_near(&collection, lat, lon) {
        return Ok(None);
    }
    let params = vec![
        ("longitude", format!("{lon:.3}")),
        ("latitude", format!("{lat:.3}")),
        ("distance", SEARCH_RADIUS_KM.to_string()),
        ("grandeur_hydro", "H".to_string()),
        // Hub'Eau returns observations newest first, not nearest first.
        ("size", "200".to_string()),
    ];
    let observations: HubeauResponse = get_json_url_limited(HUBEAU_URL, &params, BODY_LIMIT)?;
    Ok(nearest_fr_high(&observations.data, lat, lon, Utc::now()))
}

// ---- Switzerland: BAFU Hydrodata ----

#[derive(Debug, Clone, Default, Deserialize)]
struct BafuDangerCollection {
    #[serde(default)]
    features: Vec<BafuDangerFeature>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct BafuDangerFeature {
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    properties: BafuDangerProperties,
    #[serde(default)]
    geometry: Option<PointGeometry>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct BafuDangerProperties {
    #[serde(default)]
    name: String,
    #[serde(default, rename = "quant-class")]
    quant_class: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct PointGeometry {
    #[serde(default)]
    coordinates: Vec<f64>,
}

#[derive(Debug, Clone)]
struct BafuStation {
    id: String,
    station: String,
    water: String,
}

/// Convert Swiss LV95 (EPSG:2056) easting/northing to WGS84 with Swisstopo's
/// official approximate formula (accurate to about a metre).
fn lv95_to_wgs84(e: f64, n: f64) -> (f64, f64) {
    let y = (e - 2_600_000.0) / 1_000_000.0;
    let x = (n - 1_200_000.0) / 1_000_000.0;
    let lon = (2.6779094 + 4.728982 * y + 0.791484 * y * x + 0.1306 * y * x * x
        - 0.0436 * y * y * y)
        * 100.0
        / 36.0;
    let lat = (16.9023892 + 3.238272 * x - 0.270978 * y * y - 0.002528 * x * x
        - 0.0447 * y * y * x
        - 0.0140 * x * x * x)
        * 100.0
        / 36.0;
    (lat, lon)
}

fn bafu_station_id(value: &Value) -> Option<String> {
    let id = match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then_some(id)
}

/// Split "Aare - Bern, Schönau (2135)" into water "Aare" and station
/// "Bern, Schönau"; fall back to the trimmed name and station id.
fn bafu_name_parts(name: &str, id: &str) -> (String, String) {
    let trimmed = name.trim();
    let suffix = format!(" ({id})");
    let without = trimmed.strip_suffix(&suffix).unwrap_or(trimmed).trim();
    if let Some((water, station)) = without.split_once(" - ") {
        let (water, station) = (water.trim(), station.trim());
        if !water.is_empty() && !station.is_empty() {
            return (water.to_string(), station.to_string());
        }
    }
    (without.to_string(), id.to_string())
}

/// Valid BAFU stations within the search radius, nearest first.
fn bafu_stations(
    collection: &BafuDangerCollection,
    lat: f64,
    lon: f64,
    min_quant_class: i64,
) -> Vec<(f64, BafuStation)> {
    let mut candidates: Vec<(f64, BafuStation)> = collection
        .features
        .iter()
        .filter_map(|feature| {
            if feature.properties.quant_class.unwrap_or(0) < min_quant_class {
                return None;
            }
            let id = bafu_station_id(feature.id.as_ref()?)?;
            let coords = &feature.geometry.as_ref()?.coordinates;
            let (e, n) = (*coords.first()?, *coords.get(1)?);
            if !e.is_finite() || !n.is_finite() {
                return None;
            }
            let (station_lat, station_lon) = lv95_to_wgs84(e, n);
            let distance =
                crate::pollen::distance_km(lat, lon, station_lat, station_lon);
            if distance > SEARCH_RADIUS_KM as f64 {
                return None;
            }
            let (water, station) = bafu_name_parts(&feature.properties.name, &id);
            Some((distance, BafuStation {
                id,
                station,
                water,
            }))
        })
        .collect();
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    candidates
}

/// Elevated BAFU danger stations within the search radius, nearest first.
fn bafu_candidates(
    collection: &BafuDangerCollection,
    lat: f64,
    lon: f64,
) -> Vec<(f64, BafuStation)> {
    bafu_stations(collection, lat, lon, 2)
}

#[derive(Debug, Clone, Default, Deserialize)]
struct BafuGraphQlResponse {
    #[serde(default)]
    data: Option<BafuGraphData>,
    #[serde(default)]
    errors: Vec<Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct BafuGraphData {
    #[serde(default)]
    water: Option<BafuWater>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct BafuWater {
    #[serde(default)]
    observations: Option<BafuObservations>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct BafuObservations {
    #[serde(default)]
    data_live: Vec<BafuLiveRow>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct BafuLiveRow {
    #[serde(default, rename = "parameterName")]
    parameter_name: String,
    #[serde(default)]
    timestamp: Option<String>,
    #[serde(default)]
    value: Option<f64>,
}

fn fetch_bafu_dangers() -> ApiResult<Option<BafuDangerCollection>> {
    let Some(bytes) = cached_get_bytes_if(
        BAFU_GEFAHREN_URL,
        &[],
        BODY_LIMIT,
        StdDuration::from_secs(BAFU_CACHE_SECS),
        |bytes| bytes.iter().copied().find(|b| !b.is_ascii_whitespace()).is_some_and(|b| b == b'{'),
    )? else {
        return Ok(None);
    };
    let collection: BafuDangerCollection =
        serde_json::from_slice(&bytes).map_err(|e| format!("parse failed: {e}"))?;
    Ok(Some(collection))
}

fn validate_bafu_live(response: BafuGraphQlResponse) -> ApiResult<BafuGraphQlResponse> {
    if !response.errors.is_empty() {
        let message = response
            .errors
            .first()
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        return Err(format!("BAFU GraphQL error: {message}"));
    }
    if response.data.is_none() {
        return Err("BAFU GraphQL response missing data".to_string());
    }
    Ok(response)
}

fn fetch_bafu_live(id: &str) -> ApiResult<BafuGraphQlResponse> {
    let query = format!(
        "{{ water {{ observations {{ data_live(where: {{ stationNo: {{ _eq: \"{id}\" }} }}, limit: 20) {{ parameterName timestamp value }} }} }} }}"
    );
    let response: BafuGraphQlResponse =
        get_json_url_limited(BAFU_API_URL, &[("query", query)], BODY_LIMIT)?;
    validate_bafu_live(response)
}

/// BAFU returns `data_live` rows unsorted; pick the newest fresh finite
/// water level ("W", metres), falling back to discharge ("Q", m³/s).
fn parse_bafu_live(
    response: &BafuGraphQlResponse,
    station: &BafuStation,
    now: DateTime<Utc>,
) -> Option<FloodReport> {
    let rows = &response
        .data
        .as_ref()?
        .water
        .as_ref()?
        .observations
        .as_ref()?
        .data_live;
    let mut newest_w: Option<(DateTime<Utc>, String, f64)> = None;
    let mut newest_q: Option<(DateTime<Utc>, String, f64)> = None;
    for row in rows {
        let Some(updated) = fresh_timestamp(row.timestamp.as_deref(), now) else {
            continue;
        };
        let Some(value) = row.value.filter(|v| v.is_finite()) else {
            continue;
        };
        let Some(at) = crate::api::parse_ts(&updated).map(|t| t.with_timezone(&Utc)) else {
            continue;
        };
        let slot = match row.parameter_name.as_str() {
            "W" => &mut newest_w,
            "Q" => &mut newest_q,
            _ => continue,
        };
        if slot.as_ref().is_none_or(|(best, _, _)| at > *best) {
            *slot = Some((at, updated, value));
        }
    }
    let (unit, updated, level) = if let Some((_, updated, value)) = newest_w {
        ("m", updated, value)
    } else if let Some((_, updated, value)) = newest_q {
        ("m³/s", updated, value)
    } else {
        return None;
    };
    Some(FloodReport {
        station: station.station.clone(),
        water: station.water.clone(),
        level,
        unit: unit.to_string(),
        updated,
    })
}

fn report_ch(lat: f64, lon: f64) -> ApiResult<Option<FloodReport>> {
    let Some(collection) = fetch_bafu_dangers()? else {
        return Ok(None);
    };
    let candidates = bafu_candidates(&collection, lat, lon);
    if candidates.is_empty() {
        return Ok(None);
    }
    let now = Utc::now();
    let mut any_ok = false;
    let mut last_err = None;
    for (_, station) in candidates.into_iter().take(3) {
        match fetch_bafu_live(&station.id) {
            Ok(response) => {
                any_ok = true;
                if let Some(report) = parse_bafu_live(&response, &station, now) {
                    return Ok(Some(report));
                }
            }
            Err(err) => last_err = Some(err),
        }
    }
    match last_err {
        Some(err) if !any_ok => Err(err),
        _ => Ok(None),
    }
}

/// Healthcheck probe: parse the BAFU danger list and check the GraphQL schema
/// against the nearest station, even without elevated water.
pub fn bafu_gefahren_probe(lat: f64, lon: f64) -> ApiResult<String> {
    let collection = fetch_bafu_dangers()?
        .ok_or_else(|| "BAFU danger list returned non-JSON".to_string())?;
    let total = collection.features.len();
    if total == 0 {
        return Err("BAFU danger list is empty".to_string());
    }
    let elevated = bafu_candidates(&collection, lat, lon).len();
    let (_, station) = bafu_stations(&collection, lat, lon, i64::MIN)
        .into_iter()
        .next()
        .ok_or_else(|| "no BAFU station within 50 km".to_string())?;
    let response = fetch_bafu_live(&station.id)?;
    let state = if parse_bafu_live(&response, &station, Utc::now()).is_some() {
        "fresh reading"
    } else {
        "no fresh reading"
    };
    Ok(format!(
        "{total} danger features, {elevated} elevated within 50 km, station {} ({state})",
        station.id
    ))
}

// ---- Canada: ECCC hydrometric-realtime ----

#[derive(Debug, Clone, Default, Deserialize)]
struct EcccHydrometric {
    #[serde(default)]
    features: Vec<EcccHydrometricFeature>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct EcccHydrometricFeature {
    #[serde(default)]
    geometry: Option<PointGeometry>,
    #[serde(default)]
    properties: EcccHydrometricProperties,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct EcccHydrometricProperties {
    #[serde(default, rename = "STATION_NUMBER")]
    station_number: Option<String>,
    #[serde(default, rename = "STATION_NAME")]
    station_name: Option<String>,
    #[serde(default, rename = "DATETIME")]
    datetime: Option<String>,
    #[serde(default, rename = "LEVEL")]
    level: Option<f64>,
    #[serde(default, rename = "DISCHARGE")]
    discharge: Option<f64>,
}

/// Split "ROUGE RIVER NEAR MARKHAM" into water and station on " AT " or
/// " NEAR " (case-insensitive), falling back to the full name and number.
fn ca_name_parts(name: &str, station_number: &str) -> (String, String) {
    let trimmed = name.trim();
    let lower = trimmed.to_ascii_lowercase();
    let hit = [" at ", " near "]
        .iter()
        .filter_map(|sep| lower.find(sep).map(|idx| (idx, sep.len())))
        .min_by_key(|(idx, _)| *idx);
    if let Some((idx, len)) = hit {
        let water = trimmed[..idx].trim();
        let station = trimmed[idx + len..].trim();
        if !water.is_empty() && !station.is_empty() {
            return (water.to_string(), station.to_string());
        }
    }
    (trimmed.to_string(), station_number.trim().to_string())
}

/// Nearest fresh ECCC hydrometric station; equal distances prefer the newest
/// timestamp. `LEVEL` is metres, `DISCHARGE` (m³/s) is the fallback.
fn nearest_ca_high(
    features: &[EcccHydrometricFeature],
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> Option<FloodReport> {
    let mut candidates: Vec<(f64, FloodReport)> = features
        .iter()
        .filter_map(|feature| {
            let coords = &feature.geometry.as_ref()?.coordinates;
            let station_lon = *coords.first()?;
            let station_lat = *coords.get(1)?;
            if !station_lat.is_finite() || !station_lon.is_finite() {
                return None;
            }
            let distance =
                crate::pollen::distance_km(lat, lon, station_lat, station_lon);
            if distance > SEARCH_RADIUS_KM as f64 {
                return None;
            }
            let props = &feature.properties;
            let updated = fresh_timestamp(props.datetime.as_deref(), now)?;
            let (level, unit) = if let Some(level) = props.level.filter(|v| v.is_finite()) {
                (level, "m")
            } else {
                let discharge = props.discharge.filter(|v| v.is_finite())?;
                (discharge, "m³/s")
            };
            let (water, station) = ca_name_parts(
                props.station_name.as_deref().unwrap_or(""),
                props.station_number.as_deref().unwrap_or(""),
            );
            Some((distance, FloodReport {
                station,
                water,
                level,
                unit: unit.to_string(),
                updated,
            }))
        })
        .collect();
    candidates.sort_by(|a, b| {
        a.0.total_cmp(&b.0).then_with(|| {
            let ta = crate::api::parse_ts(&a.1.updated).map(|t| t.timestamp()).unwrap_or(i64::MIN);
            let tb = crate::api::parse_ts(&b.1.updated).map(|t| t.timestamp()).unwrap_or(i64::MIN);
            tb.cmp(&ta)
        })
    });
    candidates.into_iter().next().map(|(_, report)| report)
}

fn fetch_ca_hydrometric(lat: f64, lon: f64) -> ApiResult<EcccHydrometric> {
    let (west, south, east, north) = search_bbox(lat, lon);
    let params = vec![
        ("f", "json".to_string()),
        ("bbox", format!("{west:.4},{south:.4},{east:.4},{north:.4}")),
        ("limit", "200".to_string()),
        ("sortby", "-DATETIME".to_string()),
    ];
    get_json_url_limited(ECCC_HYDROMETRIC_URL, &params, BODY_LIMIT)
}

fn report_ca(lat: f64, lon: f64) -> ApiResult<Option<FloodReport>> {
    if !crate::provider::eccc::has_active_flood_alert(lat, lon)? {
        return Ok(None);
    }
    let response = fetch_ca_hydrometric(lat, lon)?;
    Ok(nearest_ca_high(&response.features, lat, lon, Utc::now()))
}

/// Healthcheck probe: parse the nearest hydrometric station without needing
/// an active flood warning.
pub fn ca_hydrometric_probe(lat: f64, lon: f64) -> ApiResult<String> {
    let response = fetch_ca_hydrometric(lat, lon)?;
    let station = response
        .features
        .iter()
        .find_map(|feature| {
            let coords = &feature.geometry.as_ref()?.coordinates;
            let _ = (coords.first()?, coords.get(1)?);
            let number = feature
                .properties
                .station_number
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            Some(number.to_string())
        })
        .ok_or_else(|| "no hydrometric station nearby".to_string())?;
    let state = if nearest_ca_high(&response.features, lat, lon, Utc::now()).is_some() {
        "level ready"
    } else {
        "no fresh level"
    };
    Ok(format!(
        "station {station} ({} features, {state})",
        response.features.len()
    ))
}

// ---- Finland: Syke Hydrologiarajapinta OData 1.1 ----

#[derive(Debug, Clone, Default, Deserialize)]
struct SykePlaces {
    #[serde(default, rename = "value")]
    value: Vec<SykePlace>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct SykePlace {
    #[serde(default, rename = "Paikka_Id")]
    id: i64,
    #[serde(default, rename = "Nimi")]
    nimi: String,
    #[serde(default, rename = "KuntaNimi")]
    kunta: Option<String>,
    #[serde(default, rename = "PaaVesalNimi")]
    paa_vesal: Option<String>,
    #[serde(default, rename = "JarviNimi")]
    jarvi: Option<String>,
    #[serde(default, rename = "KoordLat")]
    koord_lat: Option<String>,
    #[serde(default, rename = "KoordLong")]
    koord_long: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct SykeLevels {
    #[serde(default, rename = "value")]
    value: Vec<SykeLevel>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct SykeLevel {
    #[serde(default, rename = "Aika")]
    aika: String,
    #[serde(default, rename = "Arvo")]
    arvo: Option<f64>,
}

/// OData query endpoint: Syke rejects `$format=json` (HTTP 400) and requires
/// `Accept: application/json` instead.
fn syke_get(url: &str, filter: &str, extra: &[(&str, String)]) -> ApiResult<String> {
    let mut req = crate::api::http_agent()
        .get(url)
        .header("Accept", "application/json")
        .query("$filter", filter);
    for (key, value) in extra {
        req = req.query(key, value);
    }
    let mut resp = match crate::api::request_timeout(None) {
        Some(timeout) => req.config().timeout_global(Some(timeout)).build().call(),
        None => req.call(),
    }
    .map_err(|e| format!("request failed: {e}"))?;
    resp.body_mut()
        .with_config()
        .limit(BODY_LIMIT)
        .lossy_utf8(true)
        .read_to_string()
        .map_err(|e| format!("request failed: {e}"))
}

/// `DDMMSS` (e.g. `"602335"`) -> degrees, or `None` for malformed input.
fn parse_ddmmss(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.len() != 6 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let deg: f64 = text[0..2].parse().ok()?;
    let min: f64 = text[2..4].parse().ok()?;
    let sec: f64 = text[4..6].parse().ok()?;
    if min >= 60.0 || sec >= 60.0 {
        return None;
    }
    Some(deg + min / 60.0 + sec / 3600.0)
}

fn ddmmss(deg: f64) -> String {
    let total = (deg.abs() * 3600.0).round() as i64;
    format!("{:02}{:02}{:02}", total / 3600, (total % 3600) / 60, total % 60)
}

fn parse_syke_places(body: &str) -> ApiResult<Vec<SykePlace>> {
    let resp: SykePlaces = serde_json::from_str(body).map_err(|e| format!("parse failed: {e}"))?;
    Ok(resp.value)
}

fn parse_syke_levels(body: &str) -> ApiResult<Vec<SykeLevel>> {
    let resp: SykeLevels = serde_json::from_str(body).map_err(|e| format!("parse failed: {e}"))?;
    Ok(resp.value)
}

fn fetch_syke_places(lat: f64, lon: f64) -> ApiResult<Vec<SykePlace>> {
    let filter = format!(
        "Suure_Id eq 1 and Tila_Id eq 1 and KoordLat ge '{}' and KoordLat le '{}' and KoordLong ge '{}' and KoordLong le '{}'",
        ddmmss(lat - 0.8),
        ddmmss(lat + 0.8),
        ddmmss(lon - 1.5),
        ddmmss(lon + 1.5),
    );
    let body = syke_get(
        &format!("{SYKE_BASE}/Paikka"),
        &filter,
        &[(
            "$select",
            "Paikka_Id,Nimi,KuntaNimi,PaaVesalNimi,JarviNimi,KoordLat,KoordLong".to_string(),
        )],
    )?;
    parse_syke_places(&body)
}

fn fetch_syke_level(station_id: i64) -> ApiResult<Vec<SykeLevel>> {
    let body = syke_get(
        &format!("{SYKE_BASE}/Vedenkorkeus"),
        &format!("Paikka_Id eq {station_id}"),
        &[
            ("$orderby", "Aika desc".to_string()),
            ("$top", "1".to_string()),
        ],
    )?;
    parse_syke_levels(&body)
}

/// `Aika` is a naive Finnish wall-clock stamp; return (UTC instant, RFC 3339
/// with the place's offset).
fn syke_time(aika: &str, lat: f64, lon: f64) -> Option<(DateTime<Utc>, String)> {
    let text = aika.trim();
    if let Ok(naive) = NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S") {
        let offset = crate::provider::place_offset(lat, lon, naive.and_utc());
        let local = naive.and_local_timezone(offset).single()?;
        return Some((local.with_timezone(&Utc), local.to_rfc3339()));
    }
    let parsed = crate::api::parse_ts(text)?;
    Some((parsed.with_timezone(&Utc), parsed.to_rfc3339()))
}

fn syke_report(
    place: &SykePlace,
    level: &SykeLevel,
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> Option<FloodReport> {
    let value = level.arvo.filter(|v| v.is_finite())?;
    let (at, updated) = syke_time(&level.aika, lat, lon)?;
    let age = now.signed_duration_since(at);
    if age > Duration::hours(72) || age < -Duration::hours(24) {
        return None;
    }
    let trimmed = |s: Option<&str>| s.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let water = trimmed(place.jarvi.as_deref())
        .or_else(|| trimmed(place.paa_vesal.as_deref()))
        .or_else(|| trimmed(place.kunta.as_deref()))
        .or_else(|| trimmed(Some(place.nimi.as_str())))?;
    let station = trimmed(Some(place.nimi.as_str()))
        .or_else(|| trimmed(place.kunta.as_deref()))?;
    Some(FloodReport {
        station,
        water,
        level: value,
        unit: "cm".to_string(),
        updated,
    })
}

fn syke_candidates(places: &[SykePlace], lat: f64, lon: f64) -> Vec<(f64, &SykePlace)> {
    let mut candidates: Vec<(f64, &SykePlace)> = places
        .iter()
        .filter_map(|place| {
            let plat = parse_ddmmss(place.koord_lat.as_deref()?)?;
            let plon = parse_ddmmss(place.koord_long.as_deref()?)?;
            let distance = crate::pollen::distance_km(lat, lon, plat, plon);
            (distance <= SYKE_RADIUS_KM).then_some((distance, place))
        })
        .collect();
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    candidates
}

/// True when an active, non-cancelled Syke CAP entry with a Moderate or
/// higher flood warning polygon covers the point and has not expired. Syke
/// lifts warnings through Update entries with Minor severity that reference
/// the alerts they replace, so all referenced IDs are superseded first.
fn syke_cap_has_active_flood(xml: &str, lat: f64, lon: f64, now: DateTime<Utc>) -> bool {
    let entries = xmlscan::blocks(xml, "<entry>", "</entry>");
    let mut superseded = HashSet::new();
    for entry in &entries {
        if let Some(references) = xmlscan::text(entry, "references") {
            for token in references.split_ascii_whitespace() {
                if let Some(id) = token
                    .split(',')
                    .nth(1)
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                {
                    superseded.insert(id.to_string());
                }
            }
        }
    }
    for entry in entries {
        let Some(identifier) = xmlscan::text(entry, "identifier") else {
            continue;
        };
        let identifier = identifier.trim();
        if identifier.is_empty() || superseded.contains(identifier) {
            continue;
        }
        let status = xmlscan::text(entry, "status").unwrap_or_default();
        if !status.eq_ignore_ascii_case("Actual") {
            continue;
        }
        let msg_type = xmlscan::text(entry, "msgType").unwrap_or_default();
        if msg_type.eq_ignore_ascii_case("Cancel") {
            continue;
        }
        for info in xmlscan::blocks(entry, "<info>", "</info>") {
            let severity = xmlscan::text(info, "severity").unwrap_or_default();
            if !matches!(
                severity.to_ascii_lowercase().as_str(),
                "moderate" | "severe" | "extreme"
            ) {
                continue;
            }
            let Some(expires) = xmlscan::text(info, "expires") else {
                continue;
            };
            let Some(expires_at) = crate::api::parse_ts(&expires) else {
                continue;
            };
            if expires_at.with_timezone(&Utc) <= now {
                continue;
            }
            if let Some(event) = xmlscan::text(info, "event") {
                let lower = event.to_lowercase();
                if !["flood", "tulva", "översväm", "vesistö"]
                    .iter()
                    .any(|word| lower.contains(word))
                {
                    continue;
                }
            }
            let mut polys = Vec::new();
            for raw in xmlscan::all(info, "polygon") {
                let ring = xmlscan::polygon_ring(&raw);
                if ring.len() < 3 {
                    continue;
                }
                let (mut min_lat, mut max_lat) = (f64::INFINITY, f64::NEG_INFINITY);
                let (mut min_lon, mut max_lon) = (f64::INFINITY, f64::NEG_INFINITY);
                for &(la, lo) in &ring {
                    min_lat = min_lat.min(la);
                    max_lat = max_lat.max(la);
                    min_lon = min_lon.min(lo);
                    max_lon = max_lon.max(lo);
                }
                polys.push(WarningPoly {
                    bbox: (min_lat, max_lat, min_lon, max_lon),
                    rings: vec![ring],
                });
            }
            if point_in_polys(lat, lon, &polys) {
                return true;
            }
            // The language blocks repeat the same polygons.
            if !polys.is_empty() {
                break;
            }
        }
    }
    false
}

fn report_fi(lat: f64, lon: f64) -> ApiResult<Option<FloodReport>> {
    let bytes = cached_get_bytes(
        SYKE_CAP_URL,
        &[],
        SYKE_CAP_BODY_LIMIT,
        StdDuration::from_secs(SYKE_CAP_CACHE_SECS),
    )?;
    let feed = String::from_utf8_lossy(&bytes);
    if !syke_cap_has_active_flood(&feed, lat, lon, Utc::now()) {
        return Ok(None);
    }
    let places = fetch_syke_places(lat, lon)?;
    let now = Utc::now();
    let mut any_ok = false;
    let mut last_err = None;
    for (_, place) in syke_candidates(&places, lat, lon).into_iter().take(5) {
        match fetch_syke_level(place.id) {
            Ok(levels) => {
                any_ok = true;
                if let Some(report) = levels
                    .iter()
                    .find_map(|level| syke_report(place, level, lat, lon, now))
                {
                    return Ok(Some(report));
                }
            }
            Err(err) => last_err = Some(err),
        }
    }
    match last_err {
        Some(err) if !any_ok => Err(err),
        _ => Ok(None),
    }
}

/// Healthcheck probe: parse the nearest active Syke stations and check their
/// latest water levels without needing an active flood warning.
pub fn fi_syke_probe(lat: f64, lon: f64) -> ApiResult<String> {
    let places = fetch_syke_places(lat, lon)?;
    let candidates = syke_candidates(&places, lat, lon);
    let nearest = candidates
        .first()
        .map(|(_, place)| place.id)
        .ok_or_else(|| "no Syke station nearby".to_string())?;
    let now = Utc::now();
    for (_, place) in candidates.iter().take(5) {
        let levels = fetch_syke_level(place.id)?;
        if levels
            .iter()
            .any(|level| syke_report(place, level, lat, lon, now).is_some())
        {
            return Ok(format!(
                "station {} ({} places, level ready)",
                place.id,
                places.len()
            ));
        }
    }
    Ok(format!(
        "station {nearest} ({} places, no fresh level)",
        places.len()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_german_places_never_query_pegelonline() {
        assert!(report(48.2, 16.37).unwrap().is_none(), "Vienna (GeoSphere)");
        assert!(report(59.91, 10.75).unwrap().is_none(), "Oslo (Met.no)");
    }

    /// Fixture measurement time: 2026-12-14T22:30:00+01:00.
    fn fixture_now() -> DateTime<Utc> {
        crate::api::parse_ts("2026-12-14T22:30:00+01:00").unwrap().with_timezone(&Utc)
    }

    #[test]
    fn high_water_is_reported_for_the_nearest_gauge() {
        let stations: Vec<Station> = serde_json::from_str(include_str!(
            "../../../tests/fixtures/pegelonline_high.json"
        ))
        .unwrap();
        let report = nearest_high(stations, 51.05, 13.74, fixture_now()).expect("high water");
        assert_eq!(report.station, "DRESDEN");
        assert_eq!(report.water, "ELBE");
        assert_eq!(report.level, 480.0);
        assert_eq!(report.unit, "cm");
    }

    #[test]
    fn stale_high_water_reading_expires() {
        let stations: Vec<Station> = serde_json::from_str(include_str!(
            "../../../tests/fixtures/pegelonline_high.json"
        ))
        .unwrap();
        // Seven hours after the fixture timestamp the gauge is frozen: no tile.
        assert!(nearest_high(stations.clone(), 51.05, 13.74, fixture_now() + Duration::hours(7)).is_none());
        // Ten minutes before the reading is fine (clock skew tolerance).
        assert!(nearest_high(stations, 51.05, 13.74, fixture_now() - Duration::minutes(10)).is_some());
    }

    #[test]
    fn normal_station_never_produces_a_tile() {
        let stations: Vec<Station> = serde_json::from_str(include_str!(
            "../../../tests/fixtures/pegelonline_normal.json"
        ))
        .unwrap();
        assert!(nearest_high(stations, 51.05, 13.74, fixture_now()).is_none());
    }

    #[test]
    fn a_farther_high_gauge_wins_when_the_near_one_is_normal() {
        let stations: Vec<Station> = serde_json::from_str(include_str!(
            "../../../tests/fixtures/pegelonline_high.json"
        ))
        .unwrap();
        // 30 km east of Dresden: the nearer high gauge is still the nearest.
        let report = nearest_high(stations, 51.05, 14.1, fixture_now()).expect("high water");
        assert_eq!(report.station, "DRESDEN");
    }

    fn us_fixture() -> NwpsGauges {
        serde_json::from_str(include_str!("../../../tests/fixtures/flood_us_nwps.json")).unwrap()
    }

    fn us_now() -> DateTime<Utc> {
        crate::api::parse_ts("2026-12-16T21:00:00Z").unwrap().with_timezone(&Utc)
    }

    #[test]
    fn us_flood_category_controls_the_tile() {
        let mut response = us_fixture();
        let normal = nearest_us_high(&response.gauges, 40.75, -91.28, us_now());
        assert!(normal.is_none());
        let gauge = &mut response.gauges[0];
        let observed = gauge.status.observed.as_mut().unwrap();
        observed.flood_category = Some("minor".into());
        let active = nearest_us_high(&response.gauges, 40.75, -91.28, us_now()).expect("active");
        assert_eq!(active.station, "AGSI4");
        assert_eq!(active.water, "Skunk River at Augusta");
        assert_eq!(active.level, 4.62);
        assert_eq!(active.unit, "ft");
        // Stale observations do not show a tile.
        assert!(nearest_us_high(&response.gauges, 40.75, -91.28, us_now() + Duration::hours(7)).is_none());
        // A gauge outside the 50 km radius is ignored.
        assert!(nearest_us_high(&response.gauges, 42.0, -91.28, us_now()).is_none());
    }

    fn uk_now() -> DateTime<Utc> {
        crate::api::parse_ts("2026-12-17T20:00:00Z").unwrap().with_timezone(&Utc)
    }

    #[test]
    fn uk_requires_an_active_warning_and_fresh_level() {
        let floods: EaFloods =
            serde_json::from_str(include_str!("../../../tests/fixtures/flood_uk_floods.json")).unwrap();
        assert!(uk_has_active_flood(&floods));
        let mut normal = floods.clone();
        normal.items[0].severity_level = Some(4);
        assert!(!uk_has_active_flood(&normal));

        let station: EaStation =
            serde_json::from_str(include_str!("../../../tests/fixtures/flood_uk_station.json")).unwrap();
        let detail: EaStationDetail =
            serde_json::from_str(include_str!("../../../tests/fixtures/flood_uk_station_detail.json")).unwrap();
        let active = parse_uk_level(&station, &detail, 51.5, -0.12, uk_now()).expect("active");
        assert_eq!(active.station, "Pinner, Eastcote Road");
        assert_eq!(active.water, "River Pinn");
        assert!((active.level - 43.3).abs() < 0.01);
        assert_eq!(active.unit, "cm");
        assert!(parse_uk_level(&station, &detail, 51.5, -0.12, uk_now() + Duration::hours(7)).is_none());
        assert!(parse_uk_level(&station, &detail, 54.0, -0.12, uk_now()).is_none());

        // Live EA stations with one measure return `measures` as an object,
        // not an array; inactive measures carry a URL string instead of an object.
        // Merged JSON-LD station resources carry arrays for label fields.
        let merged: EaStation = serde_json::from_str(
            r#"{"notation":"0018","label":["Erith Deep Wharf","Erith Deep Wharf TL"],"riverName":"Thames Tideway","lat":51.48,"long":0.18}"#,
        )
        .unwrap();
        assert_eq!(merged.label, "Erith Deep Wharf");
        let merged_coords: EaStation = serde_json::from_str(
            r#"{"notation":"L2105","label":["Knaresborough","Knaresborough Temporary"],"lat":[54.008443,54.009303],"long":[-1.47066,-1.476127]}"#,
        )
        .unwrap();
        assert_eq!(merged_coords.lat, Some(54.008443));
        assert_eq!(merged_coords.long, Some(-1.47066));

        let single_measure: EaStationDetail = serde_json::from_str(
            r#"{"items":{"measures":{"parameter":"level","unitName":"m","latestReading":{"dateTime":"2026-12-17T19:30:00Z","value":0.433}}}}"#,
        )
        .unwrap();
        assert_eq!(single_measure.items.measures.len(), 1);
        let single = parse_uk_level(&station, &single_measure, 51.5, -0.12, uk_now()).expect("single measure");
        assert!((single.level - 43.3).abs() < 0.01);

        let linked_reading: EaStationDetail = serde_json::from_str(
            r#"{"items":{"measures":[{"parameter":"level","unitName":"m","latestReading":{"dateTime":"2026-12-17T19:30:00Z","value":0.433}},{"parameter":"level","unitName":"m","latestReading":"https://example.test/reading"}]}}"#,
        )
        .unwrap();
        assert_eq!(linked_reading.items.measures.len(), 2);
        assert!(linked_reading.items.measures[1].latest_reading.is_none());
        assert!(parse_uk_level(&station, &linked_reading, 51.5, -0.12, uk_now()).is_some());
    }

    fn fr_now() -> DateTime<Utc> {
        crate::api::parse_ts("2026-12-17T20:00:00Z").unwrap().with_timezone(&Utc)
    }

    #[test]
    fn fr_geometry_does_not_bridge_disconnected_branches() {
        let geometry = serde_json::json!([
            [[2.0, 48.0], [2.0, 48.1]],
            [[4.0, 48.0], [4.0, 48.1]],
        ]);
        // Midway between the branches is ~74 km from each: outside 50 km.
        assert!(!vigicrues_active_near(
            &VigiCollection { features: vec![VigiFeature {
                properties: VigiProperties { level: Some(2) },
                geometry: Some(VigiGeometry { coordinates: geometry }),
            }] },
            48.05,
            3.0,
        ));
    }

    #[test]
    fn search_bbox_covers_the_full_radius_at_high_latitudes_and_clamps() {
        let (xmin, _, xmax, _) = search_bbox(47.6062, -122.3321);
        assert!(xmax - xmin > 1.2, "{xmin}..{xmax}");
        let (_, _, xmax, _) = search_bbox(0.0, 179.9);
        assert_eq!(xmax, 180.0);
        let (_, _, _, ymax) = search_bbox(89.9, 0.0);
        assert_eq!(ymax, 90.0);
    }

    #[test]
    fn flood_level_keeps_feet_precision() {
        let units = crate::units::Units::from_keys("c", "kmh", "hpa", "mm", "m", false, false);
        let mut report = FloodReport {
            station: "AGSI4".into(),
            water: "Skunk River".into(),
            level: 4.62,
            unit: "ft".into(),
            updated: String::new(),
        };
        assert_eq!(report.format_level(&units), "4.6 ft");
        report.level = 480.0;
        report.unit = "cm".into();
        assert_eq!(report.format_level(&units), "480 cm");
    }

    #[test]
    fn fr_requires_vigilance_near_the_place_and_fresh_observations() {
        let collection: VigiCollection =
            serde_json::from_str(include_str!("../../../tests/fixtures/flood_fr_vigicrues.json")).unwrap();
        assert!(vigicrues_active_near(&collection, 48.85, 2.35));
        assert!(!vigicrues_active_near(&collection, 45.0, 2.35));
        let mut calm = collection.clone();
        calm.features[0].properties.level = Some(1);
        assert!(!vigicrues_active_near(&calm, 48.85, 2.35));

        let observations: HubeauResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/flood_fr_hubeau.json")).unwrap();
        let active = nearest_fr_high(&observations.data, 48.85, 2.35, fr_now()).expect("active");
        assert_eq!(active.station, "F700000101");
        assert_eq!(active.water, "F7000001");
        assert!((active.level - 36.2).abs() < 0.01);
        assert_eq!(active.unit, "cm");
        assert!(nearest_fr_high(&observations.data, 48.85, 2.35, fr_now() + Duration::hours(7)).is_none());
        assert!(nearest_fr_high(&observations.data, 45.0, 2.35, fr_now()).is_none());

        // Repeated rows for the same station keep the newest measurement.
        let mut duplicate = observations.clone();
        duplicate.data.push(HubeauObservation {
            code_site: "F7000001".into(),
            code_station: "F700000101".into(),
            date_obs: Some("2026-12-17T19:50:00Z".into()),
            resultat_obs: Some(380.0),
            latitude: Some(48.85),
            longitude: Some(2.35),
        });
        let latest = nearest_fr_high(&duplicate.data, 48.85, 2.35, fr_now()).expect("newest row");
        assert_eq!(latest.updated, "2026-12-17T19:50:00Z");
        assert!((latest.level - 38.0).abs() < 0.01);
    }

    #[test]
    fn lv95_converts_bern_schoenau_to_wgs84() {
        let (lat, lon) = lv95_to_wgs84(2_600_710.0, 1_198_000.0);
        assert!((lat - 46.933).abs() < 0.002, "{lat}");
        assert!((lon - 7.448).abs() < 0.002, "{lon}");
    }

    #[test]
    fn bafu_danger_gate_filters_quant_class_radius_and_ids() {
        let collection: BafuDangerCollection = serde_json::from_str(
            r#"{"features":[
                {"id":"2135","properties":{"name":"Aare - Bern, Schönau (2135)","quant-class":2},"geometry":{"type":"Point","coordinates":[2600710,1198000]}},
                {"id":"9999","properties":{"name":"Aare - Bern (9999)","quant-class":3},"geometry":{"type":"Point","coordinates":[2600000,1200000]}},
                {"id":"1111","properties":{"name":"Aare - Low (1111)","quant-class":1},"geometry":{"type":"Point","coordinates":[2600000,1200000]}},
                {"id":"2222","properties":{"name":"Aare - None (2222)","quant-class":0},"geometry":{"type":"Point","coordinates":[2600000,1200000]}},
                {"id":"bad-id","properties":{"name":"Aare - Bad (bad-id)","quant-class":5},"geometry":{"type":"Point","coordinates":[2600000,1200000]}},
                {"id":"3333","properties":{"name":"Rhein - Far (3333)","quant-class":4},"geometry":{"type":"Point","coordinates":[2900000,1300000]}}
            ]}"#,
        )
        .unwrap();
        let candidates = bafu_candidates(&collection, 46.948, 7.4474);
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].1.id, "9999");
        assert_eq!(candidates[1].1.id, "2135");
        assert_eq!(candidates[1].1.water, "Aare");
        assert_eq!(candidates[1].1.station, "Bern, Schönau");
        assert!(bafu_candidates(&collection, 40.0, 7.4474).is_empty());
        let all = bafu_stations(&collection, 46.948, 7.4474, i64::MIN);
        assert_eq!(all.len(), 4);
        assert_eq!(all[0].1.id, "9999");

        assert_eq!(
            bafu_name_parts("Aare - Bern, Schönau (2135)", "2135"),
            ("Aare".to_string(), "Bern, Schönau".to_string()),
        );
        assert_eq!(
            bafu_name_parts("Rhein (4444)", "4444"),
            ("Rhein".to_string(), "4444".to_string()),
        );
    }

    #[test]
    fn bafu_live_rows_pick_newest_fresh_water_level_then_discharge() {
        let station = BafuStation {
            id: "2135".into(),
            station: "Bern, Schönau".into(),
            water: "Aare".into(),
        };
        let now = crate::api::parse_ts("2027-01-02T08:00:00Z").unwrap().with_timezone(&Utc);
        let response: BafuGraphQlResponse = serde_json::from_str(
            r#"{"data":{"water":{"observations":{"data_live":[
                {"parameterName":"W","timestamp":"2027-01-02T07:40:00Z","value":501.855},
                {"parameterName":"W","timestamp":"2027-01-02T07:50:00Z","value":501.856},
                {"parameterName":"W","timestamp":"2027-01-02T07:30:00Z","value":501.85},
                {"parameterName":"Q","timestamp":"2027-01-02T07:55:00Z","value":71.0},
                {"parameterName":"WT","timestamp":"2027-01-02T07:59:00Z","value":6.7}
            ]}}}}"#,
        )
        .unwrap();
        let report = parse_bafu_live(&response, &station, now).expect("water level");
        assert_eq!(report.level, 501.856);
        assert_eq!(report.unit, "m");
        assert_eq!(report.updated, "2027-01-02T07:50:00Z");
        assert_eq!(report.water, "Aare");
        assert_eq!(report.station, "Bern, Schönau");
        assert!(parse_bafu_live(&response, &station, now + Duration::hours(7)).is_none());

        let discharge: BafuGraphQlResponse = serde_json::from_str(
            r#"{"data":{"water":{"observations":{"data_live":[
                {"parameterName":"Q","timestamp":"2027-01-02T07:30:00Z","value":70.0},
                {"parameterName":"Q","timestamp":"2027-01-02T07:50:00Z","value":71.5}
            ]}}}}"#,
        )
        .unwrap();
        let report = parse_bafu_live(&discharge, &station, now).expect("discharge");
        assert_eq!(report.level, 71.5);
        assert_eq!(report.unit, "m³/s");
        assert_eq!(report.updated, "2027-01-02T07:50:00Z");
    }

    #[test]
    fn validate_bafu_live_rejects_errors_and_missing_data() {
        let with_error: BafuGraphQlResponse =
            serde_json::from_str(r#"{"data":null,"errors":[{"message":"field not found"}]}"#).unwrap();
        let err = validate_bafu_live(with_error).unwrap_err();
        assert!(err.contains("field not found"), "{err}");

        let no_data: BafuGraphQlResponse = serde_json::from_str(r#"{"data":null}"#).unwrap();
        assert_eq!(
            validate_bafu_live(no_data).unwrap_err(),
            "BAFU GraphQL response missing data"
        );

        let valid: BafuGraphQlResponse =
            serde_json::from_str(r#"{"data":{"water":{"observations":{"data_live":[]}}}}"#).unwrap();
        assert!(validate_bafu_live(valid).is_ok());
    }

    #[test]
    fn eccc_hydrometric_prefers_nearest_and_newest_with_level() {
        let response: EcccHydrometric = serde_json::from_str(
            r#"{"features":[
                {"geometry":{"type":"Point","coordinates":[-79.3832,43.6532]},
                 "properties":{"STATION_NUMBER":"02HC022","STATION_NAME":"ROUGE RIVER NEAR MARKHAM","DATETIME":"2027-01-02T07:25:00Z","LEVEL":3.368,"DISCHARGE":null}},
                {"geometry":{"type":"Point","coordinates":[-79.3832,43.6532]},
                 "properties":{"STATION_NUMBER":"02HB008","STATION_NAME":"CREDIT RIVER WEST BRANCH AT NORVAL","DATETIME":"2027-01-02T07:50:00Z","LEVEL":2.201,"DISCHARGE":0.71}},
                {"geometry":{"type":"Point","coordinates":[-79.6,43.8]},
                 "properties":{"STATION_NUMBER":"02FAR001","STATION_NAME":"FAR RIVER AT FAR","DATETIME":"2027-01-02T07:59:00Z","LEVEL":99.0,"DISCHARGE":null}},
                {"geometry":{"type":"Point","coordinates":[-81.0,44.5]},
                 "properties":{"STATION_NUMBER":"02OUT001","STATION_NAME":"OUT RIVER AT OUT","DATETIME":"2027-01-02T07:59:00Z","LEVEL":100.0,"DISCHARGE":null}},
                {"geometry":{"type":"Point","coordinates":[-79.3832,43.6532]},
                 "properties":{"STATION_NUMBER":"02OLD001","STATION_NAME":"OLD RIVER AT OLD","DATETIME":"2027-01-01T20:00:00Z","LEVEL":88.0,"DISCHARGE":null}}
            ]}"#,
        )
        .unwrap();
        let now = crate::api::parse_ts("2027-01-02T08:00:00Z").unwrap().with_timezone(&Utc);
        let report = nearest_ca_high(&response.features, 43.6532, -79.3832, now).expect("station");
        assert_eq!(report.station, "NORVAL");
        assert_eq!(report.water, "CREDIT RIVER WEST BRANCH");
        assert_eq!(report.level, 2.201);
        assert_eq!(report.unit, "m");
        assert_eq!(report.updated, "2027-01-02T07:50:00Z");
        assert!(nearest_ca_high(&response.features, 43.6532, -79.3832, now + Duration::hours(7)).is_none());
    }

    #[test]
    fn eccc_hydrometric_falls_back_to_discharge_and_skips_null_or_stale() {
        let response: EcccHydrometric = serde_json::from_str(
            r#"{"features":[
                {"geometry":{"type":"Point","coordinates":[-79.3832,43.6532]},
                 "properties":{"STATION_NUMBER":"02NULL01","STATION_NAME":"NULL RIVER NEAR NULL","DATETIME":"2027-01-02T07:55:00Z","LEVEL":null,"DISCHARGE":null}},
                {"geometry":{"type":"Point","coordinates":[-79.5,43.8]},
                 "properties":{"STATION_NUMBER":"02Q001","STATION_NAME":"THAMES RIVER near LONDON","DATETIME":"2027-01-02T07:50:00Z","LEVEL":null,"DISCHARGE":71.026}},
                {"geometry":{"type":"Point","coordinates":[-79.3832,43.6532]},
                 "properties":{"STATION_NUMBER":"02STALE1","STATION_NAME":"STALE RIVER AT STALE","DATETIME":"2027-01-01T20:00:00Z","LEVEL":50.0,"DISCHARGE":null}}
            ]}"#,
        )
        .unwrap();
        let now = crate::api::parse_ts("2027-01-02T08:00:00Z").unwrap().with_timezone(&Utc);
        let report = nearest_ca_high(&response.features, 43.6532, -79.3832, now).expect("discharge");
        assert_eq!(report.station, "LONDON");
        assert_eq!(report.water, "THAMES RIVER");
        assert_eq!(report.level, 71.026);
        assert_eq!(report.unit, "m³/s");

        assert_eq!(
            ca_name_parts("ROUGE RIVER NEAR MARKHAM", "02HC022"),
            ("ROUGE RIVER".to_string(), "MARKHAM".to_string()),
        );
        assert_eq!(
            ca_name_parts("THAMES RIVER at LONDON", "02AB001"),
            ("THAMES RIVER".to_string(), "LONDON".to_string()),
        );
        assert_eq!(
            ca_name_parts("THAMES RIVER", "02AB001"),
            ("THAMES RIVER".to_string(), "02AB001".to_string()),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn syke_entry(
        id: &str,
        status: &str,
        msg_type: &str,
        references: Option<&str>,
        severity: &str,
        event: &str,
        expires: &str,
        polygon: &str,
    ) -> String {
        let references = references
            .map(|refs| format!("<references>\n{refs}\n</references>"))
            .unwrap_or_default();
        format!(
            r#"<entry><identifier>{id}</identifier><status>{status}</status><msgType>{msg_type}</msgType>{references}<info><language>fi-FI</language><event>{event}</event><severity>{severity}</severity><expires>{expires}</expires><area><polygon>{polygon}</polygon></area></info></entry>"#
        )
    }

    fn syke_feed(entries: &[String]) -> String {
        format!("<feed>{}</feed>", entries.join(""))
    }

    #[test]
    fn syke_cap_requires_active_moderate_alert_covering_point() {
        let now = crate::api::parse_ts("2027-01-02T00:00:00Z").unwrap().with_timezone(&Utc);
        let polygon = "60,22 61,22 61,23 60,23 60,22";
        let alert = syke_entry(
            "alert-1",
            "Actual",
            "Alert",
            None,
            "Moderate",
            "Tulva",
            "2099-01-02T00:00:00+02:00",
            polygon,
        );
        let feed = syke_feed(std::slice::from_ref(&alert));
        assert!(syke_cap_has_active_flood(&feed, 60.5, 22.5, now));
        assert!(!syke_cap_has_active_flood(&feed, 50.0, 10.0, now));

        let wind = syke_entry(
            "wind-1",
            "Actual",
            "Alert",
            None,
            "Severe",
            "Tuuli",
            "2099-01-02T00:00:00+02:00",
            polygon,
        );
        assert!(!syke_cap_has_active_flood(&syke_feed(&[wind]), 60.5, 22.5, now));
    }

    #[test]
    fn syke_cap_update_minor_and_multiline_references_supersede_alerts() {
        let now = crate::api::parse_ts("2027-01-02T00:00:00Z").unwrap().with_timezone(&Utc);
        let polygon = "60,22 61,22 61,23 60,23 60,22";
        let earlier_a = syke_entry(
            "alert-a",
            "Actual",
            "Alert",
            None,
            "Moderate",
            "Tulva",
            "2099-01-02T00:00:00+02:00",
            polygon,
        );
        let earlier_b = syke_entry(
            "alert-b",
            "Actual",
            "Update",
            None,
            "Moderate",
            "Vesistötulva",
            "2099-01-02T00:00:00+02:00",
            polygon,
        );
        let lift = syke_entry(
            "update-minor",
            "Actual",
            "Update",
            Some(
                "vesistomallit@ymparisto.fi,alert-a,2026-12-31T14:09:04+02:00\n                 vesistomallit@ymparisto.fi,alert-b,2026-12-28T20:00:54+02:00",
            ),
            "Minor",
            "Tulva",
            "2099-01-02T00:00:00+02:00",
            polygon,
        );
        let feed = syke_feed(&[earlier_a, earlier_b, lift]);
        assert!(!syke_cap_has_active_flood(&feed, 60.5, 22.5, now));
    }

    #[test]
    fn syke_cap_update_moderate_replaces_earlier_alert() {
        let now = crate::api::parse_ts("2027-01-02T00:00:00Z").unwrap().with_timezone(&Utc);
        let polygon = "60,22 61,22 61,23 60,23 60,22";
        let elsewhere = "50,10 51,10 51,11 50,11 50,10";
        let earlier = syke_entry(
            "alert-1",
            "Actual",
            "Alert",
            None,
            "Moderate",
            "Tulva",
            "2099-01-02T00:00:00+02:00",
            polygon,
        );
        let update_far = syke_entry(
            "update-1",
            "Actual",
            "Update",
            Some("vesistomallit@ymparisto.fi,alert-1,2027-01-01T00:00:00+02:00"),
            "Moderate",
            "Tulva",
            "2099-01-02T00:00:00+02:00",
            elsewhere,
        );
        assert!(!syke_cap_has_active_flood(
            &syke_feed(&[earlier, update_far]),
            60.5,
            22.5,
            now,
        ));

        let earlier = syke_entry(
            "alert-1",
            "Actual",
            "Alert",
            None,
            "Moderate",
            "Tulva",
            "2099-01-02T00:00:00+02:00",
            polygon,
        );
        let update_near = syke_entry(
            "update-1",
            "Actual",
            "Update",
            Some("vesistomallit@ymparisto.fi,alert-1,2027-01-01T00:00:00+02:00"),
            "Moderate",
            "Tulva",
            "2099-01-02T00:00:00+02:00",
            polygon,
        );
        assert!(syke_cap_has_active_flood(
            &syke_feed(&[earlier, update_near]),
            60.5,
            22.5,
            now,
        ));
    }

    #[test]
    fn syke_cap_cancel_expired_and_test_entries_are_ignored() {
        let now = crate::api::parse_ts("2027-01-02T00:00:00Z").unwrap().with_timezone(&Utc);
        let polygon = "60,22 61,22 61,23 60,23 60,22";
        let alert = syke_entry(
            "alert-1",
            "Actual",
            "Alert",
            None,
            "Moderate",
            "Tulva",
            "2099-01-02T00:00:00+02:00",
            polygon,
        );
        let cancel = syke_entry(
            "cancel-1",
            "Actual",
            "Cancel",
            Some("vesistomallit@ymparisto.fi,alert-1,2027-01-01T00:00:00+02:00"),
            "Moderate",
            "Tulva",
            "2099-01-02T00:00:00+02:00",
            polygon,
        );
        assert!(!syke_cap_has_active_flood(
            &syke_feed(&[alert.clone(), cancel]),
            60.5,
            22.5,
            now,
        ));

        let expired = syke_entry(
            "expired-1",
            "Actual",
            "Alert",
            None,
            "Moderate",
            "Tulva",
            "2000-01-02T00:00:00+02:00",
            polygon,
        );
        assert!(!syke_cap_has_active_flood(
            &syke_feed(&[expired]),
            60.5,
            22.5,
            now,
        ));

        let test = syke_entry(
            "test-1",
            "Test",
            "Alert",
            None,
            "Moderate",
            "Tulva",
            "2099-01-02T00:00:00+02:00",
            polygon,
        );
        assert!(!syke_cap_has_active_flood(
            &syke_feed(&[test]),
            60.5,
            22.5,
            now,
        ));
    }

    #[test]
    fn flood_capabilities_and_attribution_cover_new_countries() {
        assert!(crate::provider::capabilities_for(40.7128, -74.0060).flood);
        assert!(crate::provider::capabilities_for(51.5074, -0.1278).flood);
        assert!(crate::provider::capabilities_for(48.8566, 2.3522).flood);
        assert!(crate::provider::capabilities_for(46.948, 7.4474).flood);
        assert!(crate::provider::capabilities_for(43.6532, -79.3832).flood);
        assert!(!crate::provider::capabilities_for(48.2082, 16.3738).flood);
        assert!(attribution_for(40.7128, -74.0060).is_some_and(|(n, _)| n.contains("NOAA NWPS")));
        assert!(attribution_for(51.5074, -0.1278).is_some_and(|(n, _)| n.contains("Environment Agency")));
        assert!(attribution_for(48.8566, 2.3522).is_some_and(|(n, _)| n.contains("Vigicrues")));
        assert_eq!(
            attribution_for(46.948, 7.4474),
            Some(("FOEN / BAFU Hydrodata", "https://www.hydrodaten.admin.ch")),
        );
        assert_eq!(
            attribution_for(43.6532, -79.3832),
            Some((
                "Environment and Climate Change Canada (Hydrometric)",
                "https://wateroffice.ec.gc.ca",
            )),
        );
        assert_eq!(attribution_for(48.2082, 16.3738), None);
        let used = crate::provider::UsedSources {
            flood: true,
            flood_source: attribution_for(40.7128, -74.0060),
            ..crate::provider::UsedSources::default()
        };
        let names: Vec<&str> = crate::provider::active_attribution(
            Some(ProviderId::Nws), used,
        ).into_iter().map(|(name, _)| name).collect();
        assert!(names.iter().any(|n| n.contains("NOAA NWPS")), "{names:?}");
    }

    #[test]
    fn syke_coordinates_and_reports_parse() {
        let lat = parse_ddmmss("602335").unwrap();
        let lon = parse_ddmmss("252552").unwrap();
        assert!((lat - 60.393_056).abs() < 1e-5, "lat={lat}");
        assert!((lon - 25.431_111).abs() < 1e-5, "lon={lon}");
        assert_eq!(parse_ddmmss("606035"), None);
        assert_eq!(parse_ddmmss("bad"), None);

        let places = parse_syke_places(
            r#"{"value":[{"Paikka_Id":2123,"Nimi":"Vekkoski","KuntaNimi":"Porvoo","PaaVesalNimi":"Mustijoki","JarviNimi":null,"KoordLat":"602335","KoordLong":"252552"}]}"#,
        )
        .unwrap();
        assert_eq!(places.len(), 1);
        assert_eq!(places[0].id, 2123);
        let levels = parse_syke_levels(
            r#"{"value":[{"Paikka_Id":2123,"Aika":"2027-01-02T00:00:00","Arvo":206,"Lippu_id":115}]}"#,
        )
        .unwrap();
        let now = crate::api::parse_ts("2027-01-02T08:00:00Z").unwrap().with_timezone(&Utc);
        let report = syke_report(&places[0], &levels[0], 60.17, 24.94, now).expect("fresh");
        assert_eq!(report.station, "Vekkoski");
        assert_eq!(report.water, "Mustijoki");
        assert_eq!(report.level, 206.0);
        assert_eq!(report.unit, "cm");
        assert!(report.updated.ends_with("+02:00"), "{}", report.updated);

        let mut with_lake = places[0].clone();
        with_lake.jarvi = Some("  Kevätjärvi ".to_string());
        let lake = syke_report(&with_lake, &levels[0], 60.17, 24.94, now).expect("lake");
        assert_eq!(lake.water, "Kevätjärvi");

        let stale = crate::api::parse_ts("2027-01-05T00:00:00Z").unwrap().with_timezone(&Utc);
        assert!(syke_report(&places[0], &levels[0], 60.17, 24.94, stale).is_none());
        // A reading more than a day in the future is rejected too.
        let early = crate::api::parse_ts("2026-12-31T00:00:00Z").unwrap().with_timezone(&Utc);
        assert!(syke_report(&places[0], &levels[0], 60.17, 24.94, early).is_none());
    }

    #[test]
    fn syke_candidates_order_by_distance_and_enforce_radius() {
        let place = |id: i64, lat: Option<f64>, lon: Option<f64>| SykePlace {
            id,
            nimi: format!("Station {id}"),
            koord_lat: lat.map(ddmmss),
            koord_long: lon.map(ddmmss),
            ..SykePlace::default()
        };
        let places = vec![
            place(4, Some(61.5), Some(25.0)), // > 60 km away
            place(3, Some(60.30), Some(25.0)),
            place(2, Some(60.17), Some(24.94)),
            place(5, None, Some(24.94)),
        ];
        let candidates = syke_candidates(&places, 60.17, 24.94);
        let ids: Vec<i64> = candidates.iter().map(|(_, p)| p.id).collect();
        assert_eq!(ids, vec![2, 3]);
        assert!(candidates.iter().all(|(d, _)| *d <= SYKE_RADIUS_KM));
        assert!(candidates[0].0 < candidates[1].0);
    }

    #[test]
    fn syke_capability_and_attribution_cover_finland() {
        assert!(crate::provider::capabilities_for(60.17, 24.94).flood);
        assert_eq!(
            attribution_for(60.17, 24.94),
            Some(("Syke Hydrologia (CC BY 4.0)", "https://www.syke.fi")),
        );
    }
}
