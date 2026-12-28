//! Thunderstorm cells and lightning nowcast polygons from the DWD GeoServer
//! (open WFS GeoJSON, no API key).
//!
//! - Past (`-2 h` to now): `dwd:Gewitterzellen` (NowCastMIX convective cells)
//! - Now to `+2 h`: `dwd:NCEW_EU` (NowCastELEC lightning polygons, as used in
//!   the DWD WarnWetter app)

use crate::api::{parse_ts, ApiResult};
use crate::pollen::distance_km;
use chrono::{DateTime, Duration, FixedOffset, Utc};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration as StdDuration;

pub const WFS_URL: &str = "https://maps.dwd.de/geoserver/dwd/wfs";

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StormCell {
    pub lat: f64,
    pub lon: f64,
    /// Cell movement speed in km/h (DWD `Gewitterzellen` only).
    pub speed_kmh: Option<f64>,
    /// Direction the cell is moving toward, clockwise degrees from north (0..=360).
    pub bearing_deg: Option<f64>,
}

impl StormCell {
    /// Projected `(lat, lon)` position after `minutes` along the motion vector.
    pub fn motion_endpoint(&self, minutes: f64) -> Option<(f64, f64)> {
        let speed = self.speed_kmh.filter(|v| v.is_finite() && *v > 0.0)?;
        let bearing = self.bearing_deg.filter(|d| d.is_finite())?.to_radians();
        let dist_km = speed * (minutes / 60.0);
        let dlat = (dist_km * bearing.cos()) / 111.32;
        let cos_lat = self.lat.to_radians().cos().abs().max(0.1);
        let dlon = (dist_km * bearing.sin()) / (111.32 * cos_lat);
        Some((self.lat + dlat, self.lon + dlon))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LightningArea {
    /// Rings of `(lat, lon)` coordinates; the first ring is the exterior.
    pub rings: Vec<Vec<(f64, f64)>>,
}

#[derive(Debug, Clone, Default)]
pub struct StormData {
    cells: BTreeMap<i64, Vec<StormCell>>,
    areas: BTreeMap<i64, Vec<LightningArea>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StormNowcast {
    Active { ends_at: Option<DateTime<FixedOffset>> },
    Approaching { starts_in_min: i64, ends_at: Option<DateTime<FixedOffset>> },
}

/// Ray-casting point-in-polygon check for `(lat, lon)` rings.
pub fn point_in_ring(lat: f64, lon: f64, ring: &[(f64, f64)]) -> bool {
    if ring.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = ring.len() - 1;
    for i in 0..ring.len() {
        let (yi, xi) = ring[i];
        let (yj, xj) = ring[j];
        let crosses = (yi > lat) != (yj > lat);
        if crosses {
            let x_int = (xj - xi) * (lat - yi) / (yj - yi) + xi;
            if lon < x_int {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

/// Exterior ring minus interior holes (`rings[0]` outer, `rings[1..]` holes).
pub fn point_in_rings(lat: f64, lon: f64, rings: &[Vec<(f64, f64)>]) -> bool {
    let Some(outer) = rings.first() else {
        return false;
    };
    if !point_in_ring(lat, lon, outer) {
        return false;
    }
    !rings.iter().skip(1).any(|hole| point_in_ring(lat, lon, hole))
}

/// 5-minute UTC bucket (`epoch_seconds / 300`).
pub fn bucket_epoch(secs: i64) -> i64 {
    secs.div_euclid(300)
}

pub fn bucket_ts(ts: &str) -> Option<i64> {
    parse_ts(ts).map(|t| bucket_epoch(t.timestamp()))
}

impl StormData {
    /// Build from parsed parts (non-DWD providers with point strikes).
    pub fn from_parts(
        cells: BTreeMap<i64, Vec<StormCell>>,
        areas: BTreeMap<i64, Vec<LightningArea>>,
    ) -> Self {
        Self { cells, areas }
    }

    pub fn is_empty(&self) -> bool {
        self.cells.is_empty() && self.areas.is_empty()
    }

    /// Total storm cells across all buckets (tests/diagnostics).
    #[cfg(test)]
    pub fn total_cells(&self) -> usize {
        self.cells.values().map(|v| v.len()).sum()
    }

    /// All cells across every bucket. Maps without a radar timeline (DMI/FMI
    /// lightning strikes from the past two hours) draw these directly.
    pub fn all_cells(&self) -> Vec<StormCell> {
        self.cells.values().flatten().copied().collect()
    }

    /// True when the data carries lightning forecast areas (DWD only); DMI and
    /// FMI deliver strike points, so their map legend hides the area entry.
    pub fn has_areas(&self) -> bool {
        !self.areas.is_empty()
    }

    /// Features for a 5-minute bucket.
    ///
    /// DWD occasionally skips one 5-minute `AUTOWARN_RUNTIME` slot, and the
    /// handoff from `Gewitterzellen` to `NCEW_EU` around "now" can sit one
    /// step apart; a one-slot fallback keeps playback free of single-frame
    /// dropouts without leaking forecasts into the past.
    pub fn at_bucket(&self, bucket: i64) -> (&[StormCell], &[LightningArea]) {
        let cells = self
            .cells
            .get(&bucket)
            .or_else(|| self.cells.get(&(bucket - 1)))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let first_area = self.areas.keys().next().copied();
        let areas = self
            .areas
            .get(&bucket)
            .or_else(|| {
                if first_area == Some(bucket + 1) {
                    self.areas.get(&(bucket + 1))
                } else {
                    None
                }
            })
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        (cells, areas)
    }

    /// Thunderstorm / lightning nowcast at `(lat, lon)` within the next 2 hours.
    pub fn nowcast(
        &self,
        lat: f64,
        lon: f64,
        now: DateTime<Utc>,
        tz: FixedOffset,
    ) -> Option<StormNowcast> {
        if self.is_empty() {
            return None;
        }
        let current = bucket_epoch(now.timestamp());
        let (cells_now, _) = self.at_bucket(current);
        let has_area_at = |b: i64| {
            self.areas
                .get(&b)
                .is_some_and(|v| v.iter().any(|a| point_in_rings(lat, lon, &a.rings)))
        };
        let active_area = has_area_at(current);
        let nearby_cell = cells_now
            .iter()
            .any(|c| distance_km(lat, lon, c.lat, c.lon) <= 15.0);
        let to_ts = |b: i64| DateTime::from_timestamp(b * 300, 0).map(|dt| dt.with_timezone(&tz));

        if active_area || nearby_cell {
            let ends_at = if active_area {
                // NCEW_EU omits empty buckets once a storm dissipates; if it is
                // still active near the +2 h horizon, the end time is unknown.
                (current + 1..=current + 21)
                    .find(|&b| !has_area_at(b))
                    .and_then(to_ts)
            } else {
                None
            };
            return Some(StormNowcast::Active { ends_at });
        }

        let start = (current + 1..=current + 24).find(|&b| has_area_at(b))?;
        let starts_in_min = (start * 300 - now.timestamp()).div_euclid(60).max(0);
        let ends_at = (start + 1..=current + 21)
            .find(|&b| !has_area_at(b))
            .and_then(to_ts);
        Some(StormNowcast::Approaching {
            starts_in_min,
            ends_at,
        })
    }
}

/// Fetch storm cells (`-2 h..now`) and lightning forecast areas (`now..+2 h`)
/// within ~350 km of `(lat, lon)`.
pub fn fetch(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<StormData> {
    fetch_window(lat, lon, now, 3.2, 130)
}

/// Lightweight fetch around `(lat, lon)` for background thunderstorm notifications.
pub fn fetch_local(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<StormData> {
    fetch_window(lat, lon, now, 0.3, 15)
}

/// Shared WFS query: `radius_deg` bounds the requested area and
/// `cell_past_min` controls how much past cell history is downloaded.
fn fetch_window(
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
    radius_deg: f64,
    cell_past_min: i64,
) -> ApiResult<StormData> {
    // Both DWD layers cover Europe / the North Atlantic region only.
    if !(30.0..=69.0).contains(&lat) || !(-16.0..=36.0).contains(&lon) {
        return Ok(StormData::default());
    }

    let dlat = radius_deg;
    let dlon = (radius_deg / lat.to_radians().cos().abs().max(0.2)).min(12.0);
    let bbox = format!(
        "{:.4},{:.4},{:.4},{:.4}",
        (lon - dlon).max(-180.0),
        (lat - dlat).max(-85.0),
        (lon + dlon).min(180.0),
        (lat + dlat).min(85.0),
    );
    let since = (now - Duration::minutes(cell_past_min)).format("%Y-%m-%dT%H:%M:%SZ").to_string();
    // Start one bucket before "now" so the current 5-minute bucket is included.
    let area_since = (now - Duration::minutes(5)).format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let until = (now + Duration::minutes(130)).format("%Y-%m-%dT%H:%M:%SZ").to_string();

    let cells_cql = format!(
        "AUTOWARN_RUNTIME >= {since} AND (LIGHTNING_RATE > 0 OR CELL_CATEGORY_KON > 0) \
         AND BBOX(LATLON,{bbox},'EPSG:4326')"
    );
    let areas_cql = areas_cql(&bbox, &area_since, &until);

    // Independent WFS layers: fetch both at once so a slow GeoServer does not
    // double the wait.
    let (cells_res, areas_res) = std::thread::scope(|scope| {
        let cells = scope.spawn(|| {
            get_wfs_with_retry::<CellProps>(
                "dwd:Gewitterzellen",
                "LATLON,AUTOWARN_RUNTIME,LIGHTNING_RATE,CELL_CATEGORY_KON,\
                 VELOCITY_ZVF,DIRECTION_ZVF,VELOCITY_KON,DIRECTION_KON,VELOCITY_ARSW,DIRECTION_ARSW",
                &cells_cql,
            )
        });
        let areas = scope.spawn(|| {
            get_wfs_with_retry::<AreaProps>(
                "dwd:NCEW_EU",
                "POLYGON_GEOOBJECT,VALID_DATE,OBJECT_TYPE_ID",
                &areas_cql,
            )
        });
        (
            cells.join().unwrap_or_else(|_| Err("storms cells worker failed".into())),
            areas.join().unwrap_or_else(|_| Err("storms areas worker failed".into())),
        )
    });

    assemble(
        cells_res.map(cells_from_fc),
        areas_res.map(areas_from_fc),
    )
}

/// One layer failing (network, or an answer that is not GeoJSON) must not hide
/// the other one: only both failing is an error.
fn assemble(
    cells: ApiResult<BTreeMap<i64, Vec<StormCell>>>,
    areas: ApiResult<BTreeMap<i64, Vec<LightningArea>>>,
) -> ApiResult<StormData> {
    match (cells, areas) {
        (Err(error), Err(_)) => Err(error),
        (cells, areas) => {
            if let Err(error) = &cells {
                eprintln!("regenschirm: storm cells layer failed: {error}");
            }
            if let Err(error) = &areas {
                eprintln!("regenschirm: lightning areas layer failed: {error}");
            }
            Ok(StormData {
                cells: cells.unwrap_or_default(),
                areas: areas.unwrap_or_default(),
            })
        }
    }
}

fn areas_cql(bbox: &str, since: &str, until: &str) -> String {
    format!(
        "OBJECT_TYPE_ID = 2 AND VALID_DATE >= {since} AND VALID_DATE <= {until} \
         AND BBOX(POLYGON_GEOOBJECT,{bbox},'EPSG:4326')"
    )
}

/// Fetch one layer and retry once with the reported match count when the
/// GeoServer `count` cap truncated the answer (same guard as the warning map).
fn get_wfs_with_retry<P: serde::de::DeserializeOwned + Default>(
    type_name: &str,
    properties: &str,
    cql: &str,
) -> ApiResult<FeatureCollection<P>> {
    let body = get_wfs(type_name, properties, cql, 2000)?;
    let mut fc: FeatureCollection<P> = serde_json::from_str(&body)
        .map_err(|e| format!("storms parse: {e}"))?;
    if let Some(matched) = fc.truncated_count() {
        eprintln!("DWD {type_name} truncated at 2000 of {matched}; refetching");
        match get_wfs(type_name, properties, cql, matched.min(10_000) as u32)
            .and_then(|full| serde_json::from_str::<FeatureCollection<P>>(&full)
                .map_err(|e| format!("storms parse: {e}")))
        {
            Ok(full) => fc = full,
            Err(error) => eprintln!("DWD {type_name} refetch failed: {error}"),
        }
    }
    Ok(fc)
}

fn get_wfs(type_name: &str, properties: &str, cql: &str, count: u32) -> ApiResult<String> {
    let mut resp = crate::api::http_agent()
        .get(WFS_URL)
        .config()
        .timeout_global(Some(StdDuration::from_secs(15)))
        .build()
        .query("service", "WFS")
        .query("version", "2.0.0")
        .query("request", "GetFeature")
        .query("typeNames", type_name)
        .query("outputFormat", "application/json")
        .query("propertyName", properties)
        .query("count", count.to_string())
        .query("CQL_FILTER", cql)
        .call()
        .map_err(|e| format!("storms request failed: {e}"))?;
    // Explicit cap above ureq's 10 MiB default: a severe-day answer with up to
    // 2000 polygon features must not silently drop a whole layer.
    resp.body_mut()
        .with_config()
        .limit(32 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| format!("storms read failed: {e}"))
}

#[derive(Deserialize)]
pub(crate) struct FeatureCollection<P> {
    #[serde(default)]
    pub(crate) features: Vec<Feature<P>>,
    /// GeoServer reports the full match count; a lower feature count means
    /// the request's `count` cap truncated the answer.
    #[serde(default, rename = "numberMatched")]
    pub(crate) number_matched: Option<u64>,
}

impl<P> FeatureCollection<P> {
    /// Number of matching features when the answer hit the `count` cap.
    pub(crate) fn truncated_count(&self) -> Option<u64> {
        self.number_matched.filter(|&matched| matched > self.features.len() as u64)
    }
}

#[derive(Deserialize)]
pub(crate) struct Feature<P> {
    pub(crate) geometry: Option<Geometry>,
    pub(crate) properties: P,
}

#[derive(Deserialize)]
pub(crate) struct Geometry {
    #[serde(rename = "type")]
    pub(crate) kind: String,
    pub(crate) coordinates: Value,
}

#[derive(Default, Deserialize)]
struct CellProps {
    #[serde(rename = "AUTOWARN_RUNTIME")]
    runtime: Option<String>,
    #[serde(rename = "LIGHTNING_RATE", default)]
    lightning_rate: Option<f64>,
    #[serde(rename = "CELL_CATEGORY_KON", default)]
    cell_category: Option<i64>,
    #[serde(rename = "VELOCITY_ZVF", default)]
    velocity_zvf: Option<f64>,
    #[serde(rename = "DIRECTION_ZVF", default)]
    direction_zvf: Option<f64>,
    #[serde(rename = "VELOCITY_KON", default)]
    velocity_kon: Option<f64>,
    #[serde(rename = "DIRECTION_KON", default)]
    direction_kon: Option<f64>,
    #[serde(rename = "VELOCITY_ARSW", default)]
    velocity_arsw: Option<f64>,
    #[serde(rename = "DIRECTION_ARSW", default)]
    direction_arsw: Option<f64>,
}

/// DWD stores meteorological "from" directions (verified via GeoServer
/// GetLegendGraphic: downward arrow rotated by `DIRECTION_ZVF`) and uses `-9`
/// as a missing-value sentinel. Convert to a "moving toward" compass bearing.
fn extract_motion(p: &CellProps) -> (Option<f64>, Option<f64>) {
    let candidates = [
        (p.velocity_zvf, p.direction_zvf),
        (p.velocity_kon, p.direction_kon),
        (p.velocity_arsw, p.direction_arsw),
    ];
    for (vel, dir) in candidates {
        if let (Some(v), Some(d)) = (vel, dir) {
            if v.is_finite() && v > 0.0 && d.is_finite() && (0.0..=360.0).contains(&d) {
                return (Some(v), Some((d + 180.0).rem_euclid(360.0)));
            }
        }
    }
    (None, None)
}

#[derive(Default, Deserialize)]
struct AreaProps {
    #[serde(rename = "VALID_DATE")]
    valid_date: Option<String>,
    #[serde(rename = "OBJECT_TYPE_ID", default)]
    object_type_id: Option<i64>,
}

pub fn parse_cells(json: &str) -> ApiResult<BTreeMap<i64, Vec<StormCell>>> {
    let fc: FeatureCollection<CellProps> =
        serde_json::from_str(json).map_err(|e| format!("storms cells parse: {e}"))?;
    Ok(cells_from_fc(fc))
}

fn cells_from_fc(fc: FeatureCollection<CellProps>) -> BTreeMap<i64, Vec<StormCell>> {
    let mut map: BTreeMap<i64, Vec<StormCell>> = BTreeMap::new();
    for f in fc.features {
        let active = f.properties.lightning_rate.unwrap_or(0.0) > 0.0
            || f.properties.cell_category.unwrap_or(0) > 0;
        if !active {
            continue;
        }
        let Some(bucket) = f.properties.runtime.as_deref().and_then(bucket_ts) else {
            continue;
        };
        let Some(geom) = f.geometry else { continue };
        if geom.kind != "Point" {
            continue;
        }
        let Some((lat, lon)) = parse_coord(&geom.coordinates) else {
            continue;
        };
        // DWD writes a [0, 0] placeholder row when a run has no convective cells.
        if lat.abs() < 1e-4 && lon.abs() < 1e-4 {
            continue;
        }
        let (speed_kmh, bearing_deg) = extract_motion(&f.properties);
        map.entry(bucket).or_default().push(StormCell { lat, lon, speed_kmh, bearing_deg });
    }
    map
}

pub fn parse_areas(json: &str) -> ApiResult<BTreeMap<i64, Vec<LightningArea>>> {
    let fc: FeatureCollection<AreaProps> =
        serde_json::from_str(json).map_err(|e| format!("storms areas parse: {e}"))?;
    Ok(areas_from_fc(fc))
}

fn areas_from_fc(fc: FeatureCollection<AreaProps>) -> BTreeMap<i64, Vec<LightningArea>> {
    let mut map: BTreeMap<i64, Vec<LightningArea>> = BTreeMap::new();
    for f in fc.features {
        // OBJECT_TYPE_ID = 1 is the outer European domain border, not a storm.
        if f.properties.object_type_id != Some(2) {
            continue;
        }
        let Some(bucket) = f.properties.valid_date.as_deref().and_then(bucket_ts) else {
            continue;
        };
        let Some(geom) = f.geometry else { continue };
        let entry = map.entry(bucket).or_default();
        match geom.kind.as_str() {
            "Polygon" => {
                if let Some(area) = parse_polygon(&geom.coordinates) {
                    entry.push(area);
                }
            }
            "MultiPolygon" => {
                if let Some(polys) = geom.coordinates.as_array() {
                    for poly in polys {
                        if let Some(area) = parse_polygon(poly) {
                            entry.push(area);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    map.retain(|_, v| !v.is_empty());
    map
}

/// Parse a GeoJSON position `[lon, lat]` and return validated `(lat, lon)`;
/// the rest of the storms/flood code stores coordinates as `(lat, lon)`.
pub(crate) fn parse_coord(v: &Value) -> Option<(f64, f64)> {
    let arr = v.as_array()?;
    let lon = arr.first()?.as_f64()?;
    let lat = arr.get(1)?.as_f64()?;
    if lat.is_finite() && lon.is_finite() && (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) {
        Some((lat, lon))
    } else {
        None
    }
}

/// Parse GeoJSON polygon rings (exterior first, then holes), dropping
/// degenerate rings with fewer than three points.
pub(crate) fn parse_rings(v: &Value) -> Option<Vec<Vec<(f64, f64)>>> {
    let rings_raw = v.as_array()?;
    let mut rings = Vec::with_capacity(rings_raw.len());
    for ring_val in rings_raw {
        let pts: Vec<(f64, f64)> = ring_val
            .as_array()?
            .iter()
            .filter_map(parse_coord)
            .collect();
        if pts.len() >= 3 {
            rings.push(pts);
        }
    }
    (!rings.is_empty()).then_some(rings)
}

fn parse_polygon(v: &Value) -> Option<LightningArea> {
    parse_rings(v).map(|rings| LightningArea { rings })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn area_query_has_both_time_bounds() {
        let query = areas_cql("1,2,3,4", "2026-11-29T13:00:00Z", "2026-11-29T17:00:00Z");
        assert!(query.contains("OBJECT_TYPE_ID = 2"));
        assert!(query.contains("VALID_DATE >= 2026-11-29T13:00:00Z"));
        assert!(query.contains("VALID_DATE <= 2026-11-29T17:00:00Z"));
        assert!(query.contains("BBOX(POLYGON_GEOOBJECT,1,2,3,4,'EPSG:4326')"));
    }

    #[test]
    fn buckets_align_across_timezones() {
        let utc = bucket_ts("2026-11-29T13:35:00Z").unwrap();
        let ms = bucket_ts("2026-11-29T13:35:00.000Z").unwrap();
        let cet = bucket_ts("2026-11-29T14:35:00+01:00").unwrap();
        assert_eq!(utc, ms);
        assert_eq!(utc, cet);
    }

    #[test]
    fn filters_placeholder_cells_and_parses_valid_ones() {
        let json = r#"{
            "type": "FeatureCollection",
            "features": [
                {
                    "type": "Feature",
                    "geometry": { "type": "Point", "coordinates": [0.0, 0.0] },
                    "properties": { "AUTOWARN_RUNTIME": "2026-11-29T13:00:00Z", "LIGHTNING_RATE": 0, "CELL_CATEGORY_KON": 0 }
                },
                {
                    "type": "Feature",
                    "geometry": { "type": "Point", "coordinates": [0.0, 0.0] },
                    "properties": { "AUTOWARN_RUNTIME": "2026-11-29T13:00:00Z", "LIGHTNING_RATE": 1.2, "CELL_CATEGORY_KON": 80 }
                },
                {
                    "type": "Feature",
                    "geometry": { "type": "Point", "coordinates": [8.53, 52.02] },
                    "properties": { "AUTOWARN_RUNTIME": "2026-11-29T13:05:00Z", "LIGHTNING_RATE": 0.4, "CELL_CATEGORY_KON": 0 }
                }
            ]
        }"#;
        let cells = parse_cells(json).unwrap();
        assert_eq!(cells.len(), 1);
        let b = bucket_ts("2026-11-29T13:05:00Z").unwrap();
        assert_eq!(
            cells[&b],
            vec![StormCell { lat: 52.02, lon: 8.53, speed_kmh: None, bearing_deg: None }]
        );
    }

    #[test]
    fn parses_motion_vectors_and_skips_minus_nine_sentinels() {
        let json = r#"{
            "type": "FeatureCollection",
            "features": [
                {
                    "type": "Feature",
                    "geometry": { "type": "Point", "coordinates": [5.17, 52.56] },
                    "properties": {
                        "AUTOWARN_RUNTIME": "2026-12-19T17:50:00Z",
                        "LIGHTNING_RATE": 1.01,
                        "VELOCITY_ZVF": 55, "DIRECTION_ZVF": 210,
                        "VELOCITY_KON": 57, "DIRECTION_KON": 201,
                        "VELOCITY_ARSW": -9, "DIRECTION_ARSW": -9
                    }
                },
                {
                    "type": "Feature",
                    "geometry": { "type": "Point", "coordinates": [6.48, 53.92] },
                    "properties": {
                        "AUTOWARN_RUNTIME": "2026-12-19T17:50:00Z",
                        "LIGHTNING_RATE": 0.5,
                        "VELOCITY_ZVF": -9, "DIRECTION_ZVF": -9,
                        "VELOCITY_KON": 40, "DIRECTION_KON": 270,
                        "VELOCITY_ARSW": -9, "DIRECTION_ARSW": -9
                    }
                }
            ]
        }"#;
        let b = bucket_ts("2026-12-19T17:50:00Z").unwrap();
        let cells = &parse_cells(json).unwrap()[&b];
        assert_eq!(cells[0].speed_kmh, Some(55.0));
        assert_eq!(cells[0].bearing_deg, Some(30.0)); // from 210° (SSW) -> toward 30° (NNE)
        assert_eq!(cells[1].speed_kmh, Some(40.0));
        assert_eq!(cells[1].bearing_deg, Some(90.0)); // from 270° (W) -> toward 90° (E)

        let (end_lat, end_lon) = cells[1].motion_endpoint(30.0).unwrap();
        assert!((end_lat - 53.92).abs() < 1e-6);
        let exp_lon = 6.48 + 20.0 / (111.32 * 53.92_f64.to_radians().cos());
        assert!((end_lon - exp_lon).abs() < 1e-6);

        let data = StormData::from_parts(parse_cells(json).unwrap(), BTreeMap::new());
        let (_, points) = to_geojson(&data, Some(b));
        let pts: serde_json::Value = serde_json::from_str(&points).unwrap();
        assert_eq!(pts["features"][0]["properties"]["speed_kmh"], 55.0);
        assert_eq!(pts["features"][0]["properties"]["bearing_deg"], 30.0);
    }

    #[test]
    fn skips_domain_border_and_parses_polygons() {
        let json = r#"{
            "type": "FeatureCollection",
            "features": [
                {
                    "type": "Feature",
                    "geometry": { "type": "Polygon", "coordinates": [[[-12.0, 33.0], [32.0, 33.0], [32.0, 66.0], [-12.0, 33.0]]] },
                    "properties": { "VALID_DATE": "2026-11-29T14:30:00Z", "OBJECT_TYPE_ID": 1 }
                },
                {
                    "type": "Feature",
                    "geometry": { "type": "Polygon", "coordinates": [[[8.4, 52.0], [8.6, 52.0], [8.6, 52.1], [8.4, 52.0]]] },
                    "properties": { "VALID_DATE": "2026-11-29T14:30:00Z", "OBJECT_TYPE_ID": 2 }
                },
                {
                    "type": "Feature",
                    "geometry": { "type": "MultiPolygon", "coordinates": [[[[9.0, 51.5], [9.2, 51.5], [9.1, 51.7], [9.0, 51.5]]]] },
                    "properties": { "VALID_DATE": "2026-11-29T14:35:00Z", "OBJECT_TYPE_ID": 2 }
                }
            ]
        }"#;
        let areas = parse_areas(json).unwrap();
        assert_eq!(areas.len(), 2);
        let b1 = bucket_ts("2026-11-29T14:30:00Z").unwrap();
        let b2 = bucket_ts("2026-11-29T14:35:00Z").unwrap();
        assert_eq!(areas[&b1][0].rings[0][0], (52.0, 8.4));
        assert_eq!(areas[&b2][0].rings[0].len(), 4);
    }

    #[test]
    fn one_unreadable_layer_does_not_hide_the_other() {
        let cells = parse_cells(
            r#"{"features":[{"geometry":{"type":"Point","coordinates":[8.53,52.02]},
                "properties":{"AUTOWARN_RUNTIME":"2026-11-29T13:05:00Z","LIGHTNING_RATE":0.4}}]}"#,
        );
        let broken_areas = parse_areas("<ows:ExceptionReport/>");
        assert!(cells.is_ok() && broken_areas.is_err());

        let data = assemble(cells, broken_areas).unwrap();
        let bucket = bucket_ts("2026-11-29T13:05:00Z").unwrap();
        assert_eq!(
            data.at_bucket(bucket).0,
            [StormCell { lat: 52.02, lon: 8.53, speed_kmh: None, bearing_deg: None }]
        );

        // Only both layers failing is an error.
        assert!(assemble(parse_cells("x"), parse_areas("y")).is_err());
    }

    #[test]
    fn single_slot_fallback_bridges_gaps_without_leaking_forecasts_into_past() {
        let b10 = bucket_ts("2026-11-29T14:10:00Z").unwrap();
        let b15 = b10 + 1;
        let b20 = b10 + 2;
        let b25 = b10 + 3;
        let b30 = b10 + 4;

        let mut data = StormData::default();
        data.cells.insert(b10, vec![StormCell { lat: 52.0, lon: 8.5, speed_kmh: None, bearing_deg: None }]);
        data.areas.insert(b30, vec![LightningArea {
            rings: vec![vec![(52.0, 8.4), (52.0, 8.6), (52.1, 8.5)]],
        }]);

        // Skipped 5-min cell slot at b15 uses b10, but b20 does not hold stale b10.
        assert_eq!(data.at_bucket(b15).0.len(), 1);
        assert!(data.at_bucket(b20).0.is_empty());

        // Past frame b20 does NOT show forecast b30, while handoff frame b25 bridges to b30.
        assert!(data.at_bucket(b20).1.is_empty());
        assert_eq!(data.at_bucket(b25).1.len(), 1);
        assert_eq!(data.at_bucket(b30).1.len(), 1);
    }

    #[test]
    fn point_in_rings_respects_holes() {
        let outer = vec![(52.0, 13.0), (52.0, 14.0), (53.0, 14.0), (53.0, 13.0)];
        let hole = vec![(52.3, 13.3), (52.3, 13.7), (52.7, 13.7), (52.7, 13.3)];
        let rings = vec![outer, hole];
        assert!(point_in_rings(52.1, 13.1, &rings));
        assert!(!point_in_rings(52.5, 13.5, &rings));
        assert!(!point_in_rings(51.5, 13.5, &rings));
    }

    #[test]
    fn storm_nowcast_detects_approaching_and_active() {
        let now = parse_ts("2026-11-29T14:00:00+01:00").unwrap();
        let tz = *now.offset();
        let b0 = bucket_epoch(now.timestamp());
        let area = LightningArea {
            rings: vec![vec![(52.4, 13.3), (52.4, 13.5), (52.6, 13.5), (52.6, 13.3)]],
        };

        let mut data = StormData::default();
        data.areas.insert(b0 + 1, vec![area.clone()]);
        assert_eq!(
            data.nowcast(52.52, 13.4, now.with_timezone(&Utc), tz),
            Some(StormNowcast::Approaching {
                starts_in_min: 5,
                ends_at: Some(now + Duration::minutes(10)),
            })
        );

        let mut data = StormData::default();
        data.areas.insert(b0 + 4, vec![area.clone()]);
        data.areas.insert(b0 + 5, vec![area.clone()]);
        assert_eq!(
            data.nowcast(52.52, 13.4, now.with_timezone(&Utc), tz),
            Some(StormNowcast::Approaching {
                starts_in_min: 20,
                ends_at: Some(now + Duration::minutes(30)),
            })
        );
        assert_eq!(data.nowcast(51.0, 10.0, now.with_timezone(&Utc), tz), None);

        data.areas.insert(b0, vec![area.clone()]);
        data.areas.insert(b0 + 1, vec![area]);
        assert_eq!(
            data.nowcast(52.52, 13.4, now.with_timezone(&Utc), tz),
            Some(StormNowcast::Active {
                ends_at: Some(now + Duration::minutes(10)),
            })
        );
    }
}

/// Bucket a map draws, given the radar frame's own bucket.
///
/// Without a radar timeline the first frames are still downloading; a
/// radar-capable provider keeps the old "current bucket" fallback there.
/// Only maps without any radar timeline (DMI/FMI lightning) return `None`,
/// which makes the renderer draw the whole recent window.
pub fn display_bucket(radar_available: bool, bucket: Option<i64>, now_bucket: i64) -> Option<i64> {
    bucket.or_else(|| radar_available.then_some(now_bucket))
}

/// GeoJSON for a 5-minute bucket: (lightning polygons, storm cells as points).
/// `None` means there is no radar timeline (DMI/FMI lightning map): every cell
/// across all buckets is drawn as a point and no forecast polygons are added.
/// Coordinates are `[lon, lat]` as GeoJSON requires.
pub fn to_geojson(data: &StormData, bucket: Option<i64>) -> (String, String) {
    let all_cells;
    let (cells, areas): (&[StormCell], &[LightningArea]) = match bucket {
        Some(b) => data.at_bucket(b),
        None => {
            all_cells = data.all_cells();
            (&all_cells, &[])
        }
    };
    let polygon_features: Vec<serde_json::Value> = areas.iter().map(|area| {
        let rings: Vec<Vec<[f64; 2]>> = area.rings.iter()
            .map(|ring| ring.iter().map(|&(lat, lon)| [lon, lat]).collect()).collect();
        serde_json::json!({
            "type": "Feature",
            "geometry": { "type": "Polygon", "coordinates": rings },
            "properties": { "bucket": bucket },
        })
    }).collect();
    let point_features: Vec<serde_json::Value> = cells.iter().map(|cell| {
        let mut props = serde_json::json!({ "bucket": bucket });
        if let (Some(speed), Some(bearing)) = (cell.speed_kmh, cell.bearing_deg) {
            props["speed_kmh"] = serde_json::json!(speed);
            props["bearing_deg"] = serde_json::json!(bearing);
        }
        serde_json::json!({
            "type": "Feature",
            "geometry": { "type": "Point", "coordinates": [cell.lon, cell.lat] },
            "properties": props,
        })
    }).collect();
    (
        serde_json::json!({ "type": "FeatureCollection", "features": polygon_features }).to_string(),
        serde_json::json!({ "type": "FeatureCollection", "features": point_features }).to_string(),
    )
}

/// GeoJSON LineString features for 30-minute storm-cell motion arrows.
///
/// Each arrow consists of a shaft plus two wing segments (three LineStrings)
/// so MapLibre line layers get an arrowhead without a separate icon. Cells
/// without a valid speed/bearing pair produce no features.
pub fn motion_arrows_geojson(data: &StormData, bucket: Option<i64>) -> String {
    let all_cells;
    let cells: &[StormCell] = match bucket {
        Some(b) => data.at_bucket(b).0,
        None => {
            all_cells = data.all_cells();
            &all_cells
        }
    };
    let mut features: Vec<serde_json::Value> = Vec::new();
    for cell in cells {
        let Some((elat, elon)) = cell.motion_endpoint(30.0) else { continue };
        let cos_lat = cell.lat.to_radians().cos().abs().max(0.1);
        let east = (elon - cell.lon) * cos_lat;
        let north = elat - cell.lat;
        let len = (east * east + north * north).sqrt();
        if !len.is_finite() || len < 1e-9 {
            continue;
        }
        let (ux, uy) = (east / len, north / len);
        let wing = len * 0.32;
        let (back_e, back_n) = (-ux, -uy);
        let (sin_a, cos_a) = 0.42_f64.sin_cos();
        let left_e = back_e * cos_a - back_n * sin_a;
        let left_n = back_e * sin_a + back_n * cos_a;
        let right_e = back_e * cos_a + back_n * sin_a;
        let right_n = -back_e * sin_a + back_n * cos_a;
        let left = [elon + left_e * wing / cos_lat, elat + left_n * wing];
        let right = [elon + right_e * wing / cos_lat, elat + right_n * wing];
        let start = [cell.lon, cell.lat];
        let end = [elon, elat];
        for (kind, coords) in [
            ("shaft", vec![start, end]),
            ("wing", vec![end, left]),
            ("wing", vec![end, right]),
        ] {
            features.push(serde_json::json!({
                "type": "Feature",
                "geometry": { "type": "LineString", "coordinates": coords },
                "properties": { "bucket": bucket, "kind": kind },
            }));
        }
    }
    serde_json::json!({ "type": "FeatureCollection", "features": features }).to_string()
}

#[cfg(test)]
mod geojson_tests {
    use super::*;

    #[test]
    fn geojson_uses_lon_lat_order() {
        let mut cells = BTreeMap::new();
        cells.insert(10, vec![StormCell { lat: 52.52, lon: 13.405, speed_kmh: None, bearing_deg: None }]);
        let mut areas = BTreeMap::new();
        areas.insert(10, vec![LightningArea { rings: vec![vec![(50.0, 8.0), (50.0, 9.0), (51.0, 9.0), (50.0, 8.0)]] }]);
        let mut data = StormData { cells, areas };
        let (polys, points) = to_geojson(&data, Some(10));
        let p: serde_json::Value = serde_json::from_str(&polys).unwrap();
        assert_eq!(p["features"][0]["geometry"]["coordinates"][0][0], serde_json::json!([8.0, 50.0]));
        let pts: serde_json::Value = serde_json::from_str(&points).unwrap();
        assert_eq!(pts["features"][0]["geometry"]["coordinates"], serde_json::json!([13.405, 52.52]));
        // Unknown bucket still yields valid empty collections.
        let (empty_p, empty_pts) = to_geojson(&data, Some(999));
        assert_eq!(serde_json::from_str::<serde_json::Value>(&empty_p).unwrap()["features"], serde_json::json!([]));
        assert_eq!(serde_json::from_str::<serde_json::Value>(&empty_pts).unwrap()["features"], serde_json::json!([]));

        // No radar timeline: all cells across buckets, no forecast polygons.
        data.cells.entry(20).or_default().push(StormCell { lat: 55.68, lon: 12.57, speed_kmh: None, bearing_deg: None });
        let (no_polys, all_points) = to_geojson(&data, None);
        let no_p: serde_json::Value = serde_json::from_str(&no_polys).unwrap();
        assert_eq!(no_p["features"], serde_json::json!([]));
        let all_pts: serde_json::Value = serde_json::from_str(&all_points).unwrap();
        assert_eq!(all_pts["features"].as_array().unwrap().len(), 2);
        // DWD/DMI distinction for the legend.
        assert!(data.has_areas());
        assert!(!StormData::from_parts(BTreeMap::new(), BTreeMap::new()).has_areas());
    }

    #[test]
    fn motion_arrows_encode_30_minute_endpoint_and_skip_cells_without_velocity() {
        let mut cells = BTreeMap::new();
        cells.insert(10, vec![
            StormCell { lat: 52.0, lon: 13.0, speed_kmh: Some(40.0), bearing_deg: Some(90.0) },
            StormCell { lat: 52.0, lon: 13.0, speed_kmh: None, bearing_deg: None },
        ]);
        let data = StormData::from_parts(cells, BTreeMap::new());
        let arrows: serde_json::Value =
            serde_json::from_str(&motion_arrows_geojson(&data, Some(10))).unwrap();
        let features = arrows["features"].as_array().unwrap();
        assert_eq!(features.len(), 3);
        let shaft = &features[0]["geometry"]["coordinates"];
        assert_eq!(shaft[0], serde_json::json!([13.0, 52.0]));
        let (elat, elon) = (52.0, 13.0 + 20.0 / (111.32 * 52.0_f64.to_radians().cos()));
        assert!((shaft[1][0].as_f64().unwrap() - elon).abs() < 1e-6);
        assert!((shaft[1][1].as_f64().unwrap() - elat).abs() < 1e-6);
        assert_eq!(features[1]["geometry"]["type"], "LineString");
        assert_eq!(features[2]["geometry"]["type"], "LineString");
    }

    #[test]
    fn display_bucket_keeps_the_old_fallback_only_with_radar() {
        let now = bucket_epoch(1_000_000);
        assert_eq!(display_bucket(true, Some(7), now), Some(7));
        // Radar provider whose first frames are still downloading.
        assert_eq!(display_bucket(true, None, now), Some(now));
        // No radar timeline: the renderer aggregates the whole window.
        assert_eq!(display_bucket(false, None, now), None);
        assert_eq!(display_bucket(false, Some(7), now), Some(7));
    }
}
