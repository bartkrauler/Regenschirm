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
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty() && self.areas.is_empty()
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
            get_wfs("dwd:Gewitterzellen", "LATLON,AUTOWARN_RUNTIME,LIGHTNING_RATE,CELL_CATEGORY_KON", &cells_cql)
        });
        let areas = scope.spawn(|| {
            get_wfs("dwd:NCEW_EU", "POLYGON_GEOOBJECT,VALID_DATE,OBJECT_TYPE_ID", &areas_cql)
        });
        (
            cells.join().unwrap_or_else(|_| Err("storms cells worker failed".into())),
            areas.join().unwrap_or_else(|_| Err("storms areas worker failed".into())),
        )
    });

    assemble(
        cells_res.and_then(|body| parse_cells(&body)),
        areas_res.and_then(|body| parse_areas(&body)),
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
        (cells, areas) => Ok(StormData {
            cells: cells.unwrap_or_default(),
            areas: areas.unwrap_or_default(),
        }),
    }
}

fn areas_cql(bbox: &str, since: &str, until: &str) -> String {
    format!(
        "OBJECT_TYPE_ID = 2 AND VALID_DATE >= {since} AND VALID_DATE <= {until} \
         AND BBOX(POLYGON_GEOOBJECT,{bbox},'EPSG:4326')"
    )
}

fn get_wfs(type_name: &str, properties: &str, cql: &str) -> ApiResult<String> {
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
        .query("count", "2000")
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
        map.entry(bucket).or_default().push(StormCell { lat, lon });
    }
    Ok(map)
}

pub fn parse_areas(json: &str) -> ApiResult<BTreeMap<i64, Vec<LightningArea>>> {
    let fc: FeatureCollection<AreaProps> =
        serde_json::from_str(json).map_err(|e| format!("storms areas parse: {e}"))?;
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
    Ok(map)
}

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
        assert_eq!(cells[&b], vec![StormCell { lat: 52.02, lon: 8.53 }]);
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
        assert_eq!(data.at_bucket(bucket).0, [StormCell { lat: 52.02, lon: 8.53 }]);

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
        data.cells.insert(b10, vec![StormCell { lat: 52.0, lon: 8.5 }]);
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

/// GeoJSON for a 5-minute bucket: (lightning polygons, storm cells as points).
/// Coordinates are `[lon, lat]` as GeoJSON requires.
pub fn to_geojson(data: &StormData, bucket: i64) -> (String, String) {
    let (cells, areas) = data.at_bucket(bucket);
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
        serde_json::json!({
            "type": "Feature",
            "geometry": { "type": "Point", "coordinates": [cell.lon, cell.lat] },
            "properties": { "bucket": bucket },
        })
    }).collect();
    (
        serde_json::json!({ "type": "FeatureCollection", "features": polygon_features }).to_string(),
        serde_json::json!({ "type": "FeatureCollection", "features": point_features }).to_string(),
    )
}

#[cfg(test)]
mod geojson_tests {
    use super::*;

    #[test]
    fn geojson_uses_lon_lat_order() {
        let mut cells = BTreeMap::new();
        cells.insert(10, vec![StormCell { lat: 52.52, lon: 13.405 }]);
        let mut areas = BTreeMap::new();
        areas.insert(10, vec![LightningArea { rings: vec![vec![(50.0, 8.0), (50.0, 9.0), (51.0, 9.0), (50.0, 8.0)]] }]);
        let data = StormData { cells, areas };
        let (polys, points) = to_geojson(&data, 10);
        let p: serde_json::Value = serde_json::from_str(&polys).unwrap();
        assert_eq!(p["features"][0]["geometry"]["coordinates"][0][0], serde_json::json!([8.0, 50.0]));
        let pts: serde_json::Value = serde_json::from_str(&points).unwrap();
        assert_eq!(pts["features"][0]["geometry"]["coordinates"], serde_json::json!([13.405, 52.52]));
        // Unknown bucket still yields valid empty collections.
        let (empty_p, empty_pts) = to_geojson(&data, 999);
        assert_eq!(serde_json::from_str::<serde_json::Value>(&empty_p).unwrap()["features"], serde_json::json!([]));
        assert_eq!(serde_json::from_str::<serde_json::Value>(&empty_pts).unwrap()["features"], serde_json::json!([]));
    }
}
