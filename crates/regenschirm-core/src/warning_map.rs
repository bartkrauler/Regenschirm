//! DWD municipality-merged warning polygons (`dwd:Warnungen_Gemeinden_vereinigt`,
//! open WFS GeoJSON, no API key).

use crate::api::{
    get_json_url_limited, parse_ts, Alert, AlertSource, ApiResult, WarningScope,
};
use crate::storms::{parse_rings, point_in_rings, FeatureCollection, WFS_URL};
use crate::alerts::severity_rank;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

const BODY_LIMIT: u64 = 8 * 1024 * 1024;
const MARINE_FETCH_TIMEOUT: Duration = Duration::from_secs(10);
// AREADESC exists on the marine layers but not on the commune layer; asking
// for it there makes GeoServer reject the whole GetFeature.
const WARNING_PROPERTIES: &str = "THE_GEOM,IDENTIFIER,EVENT,SEVERITY,EC_AREA_COLOR,HEADLINE,\
    DESCRIPTION,INSTRUCTION,EXPIRES,ONSET,SENDERNAME";
const MARINE_WARNING_PROPERTIES: &str = "THE_GEOM,IDENTIFIER,EVENT,SEVERITY,EC_AREA_COLOR,HEADLINE,\
    DESCRIPTION,INSTRUCTION,EXPIRES,AREADESC,ONSET,SENDERNAME";
const COMMUNE_LAYER: &str = "dwd:Warnungen_Gemeinden_vereinigt";
const COASTAL_LAYER: &str = "dwd:Warnungen_Kueste";
const INLAND_LAKE_LAYER: &str = "dwd:Warnungen_Binnenseen";

fn warning_properties(scope: WarningScope) -> &'static str {
    match scope {
        WarningScope::Commune => WARNING_PROPERTIES,
        WarningScope::Coastal | WarningScope::InlandLake => MARINE_WARNING_PROPERTIES,
    }
}

#[derive(Debug, Clone)]
pub struct WarningPoly {
    /// `(min_lat, max_lat, min_lon, max_lon)` for fast viewport & hit-test culling.
    pub bbox: (f64, f64, f64, f64),
    pub rings: Vec<Vec<(f64, f64)>>,
}

#[derive(Debug, Clone)]
pub struct WarningArea {
    pub event: String,
    pub severity: String,
    pub color: (f64, f64, f64),
    pub headline: String,
    pub description: String,
    pub instruction: Option<String>,
    pub onset: Option<String>,
    pub expires: Option<String>,
    pub polygons: Vec<WarningPoly>,
    /// MeteoAlarm EMMA region code used for exact map tap tests instead of
    /// the simplified display polygons; `None` tests `polygons` directly.
    pub hit_iso: Option<String>,
    pub hit_emma_ids: Vec<String>,
    pub scope: WarningScope,
    pub identifier: Option<String>,
    pub area_desc: Option<String>,
    pub sender_name: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct WarningMap {
    /// Sorted ascending by severity so higher warnings draw and hit-test on top.
    pub areas: Vec<WarningArea>,
}

impl WarningArea {
    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        self.expires
            .as_deref()
            .and_then(parse_ts)
            .is_some_and(|exp| exp.with_timezone(&Utc) <= now)
    }

    pub fn onset_at(&self) -> Option<DateTime<Utc>> {
        self.onset
            .as_deref()
            .and_then(parse_ts)
            .map(|t| t.with_timezone(&Utc))
    }
}

impl WarningMap {
    pub fn is_empty(&self) -> bool {
        self.areas.is_empty()
    }

    /// Most severe active warning polygon containing `(lat, lon)`, preferring
    /// warnings that have already started over announced future ones.
    pub fn hit_test_at(&self, lat: f64, lon: f64, now: DateTime<Utc>) -> Option<&WarningArea> {
        // Tuple order is deliberate: started warnings outrank future ones, then
        // higher severity, then latest started / soonest upcoming onset.
        let key = |area: &WarningArea| {
            let onset = area.onset_at();
            let started = onset.is_none_or(|t| t <= now);
            let onset_order = match (started, onset) {
                (true, Some(t)) => t.timestamp(),
                (true, None) => i64::MIN,
                (false, Some(t)) => -t.timestamp(),
                (false, None) => i64::MAX,
            };
            (started, severity_rank(Some(&area.severity)), onset_order)
        };
        let mut emma_cache: Option<(String, Vec<&'static str>)> = None;
        let mut contains = |area: &WarningArea| {
            if area.is_expired(now) {
                return false;
            }
            if let Some(iso) = area.hit_iso.as_deref() {
                if !matches!(&emma_cache, Some((cached, _)) if cached == iso) {
                    emma_cache = Some((
                        iso.to_string(),
                        crate::provider::emma::codes_for_point(iso, lat, lon),
                    ));
                }
                let codes = &emma_cache.as_ref().expect("filled").1;
                area.hit_emma_ids
                    .iter()
                    .any(|id| codes.contains(&id.as_str()))
            } else {
                point_in_polys(lat, lon, &area.polygons)
            }
        };
        self.areas
            .iter()
            .filter(|area| contains(area))
            .max_by_key(|area| key(area))
    }
}

/// Bounding-box warning polygons from a GeoJSON `Feature` or a bare geometry
/// (`Polygon` / `MultiPolygon`), shared by the non-DWD providers.
pub fn geojson_polygons(value: &serde_json::Value) -> Vec<WarningPoly> {
    geojson_polygons_inner(value, parse_rings)
}

/// Like [`geojson_polygons`], but accepts projected coordinates such as Swiss
/// LV95 `[easting, northing]` pairs (stored as `(northing, easting)`).
pub fn geojson_polygons_projected(value: &serde_json::Value) -> Vec<WarningPoly> {
    geojson_polygons_inner(value, projected_rings)
}

fn projected_rings(v: &serde_json::Value) -> Option<Vec<Vec<(f64, f64)>>> {
    let rings_raw = v.as_array()?;
    let mut rings = Vec::with_capacity(rings_raw.len());
    for ring_val in rings_raw {
        let pts: Vec<(f64, f64)> = ring_val
            .as_array()?
            .iter()
            .filter_map(|coord| {
                let arr = coord.as_array()?;
                let east = arr.first()?.as_f64()?;
                let north = arr.get(1)?.as_f64()?;
                (east.is_finite() && north.is_finite()).then_some((north, east))
            })
            .collect();
        if pts.len() >= 3 {
            rings.push(pts);
        }
    }
    (!rings.is_empty()).then_some(rings)
}

type RingsParser = fn(&serde_json::Value) -> Option<Vec<Vec<(f64, f64)>>>;

fn geojson_polygons_inner(value: &serde_json::Value, parse: RingsParser) -> Vec<WarningPoly> {
    let geom = value.get("geometry").unwrap_or(value);
    let kind = geom.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let Some(coords) = geom.get("coordinates") else { return Vec::new() };
    let polygons: Vec<Vec<Vec<(f64, f64)>>> = match kind {
        "Polygon" => parse(coords).into_iter().collect(),
        "MultiPolygon" => coords
            .as_array()
            .map(|arr| arr.iter().filter_map(parse).collect())
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    polygons
        .into_iter()
        .filter_map(|rings| {
            let first = rings.first()?;
            let (mut min_lat, mut max_lat) = (f64::INFINITY, f64::NEG_INFINITY);
            let (mut min_lon, mut max_lon) = (f64::INFINITY, f64::NEG_INFINITY);
            for &(la, lo) in first {
                min_lat = min_lat.min(la);
                max_lat = max_lat.max(la);
                min_lon = min_lon.min(lo);
                max_lon = max_lon.max(lo);
            }
            Some(WarningPoly { bbox: (min_lat, max_lat, min_lon, max_lon), rings })
        })
        .collect()
}

/// True when any polygon (outer ring minus holes) contains the point.
pub fn point_in_polys(lat: f64, lon: f64, polys: &[WarningPoly]) -> bool {
    polys.iter().any(|p| {
        let (min_lat, max_lat, min_lon, max_lon) = p.bbox;
        (min_lat..=max_lat).contains(&lat)
            && (min_lon..=max_lon).contains(&lon)
            && point_in_rings(lat, lon, &p.rings)
    })
}

/// Fetch active German warning polygons around `(lat, lon)`. Outside Germany
/// returns empty. The map is centred on the user, so a local bbox (about
/// ±3.5 degrees, clamped to Germany) is enough for the visible area and far
/// cheaper than downloading the whole country every 10 minutes; polygons far
/// outside the bbox simply do not appear until the next fetch.
pub fn fetch(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<WarningMap> {
    if !(46.5..=56.5).contains(&lat) || !(3.5..=16.0).contains(&lon) {
        return Ok(WarningMap::default());
    }
    let bbox = format!(
        "BBOX(THE_GEOM,{:.4},{:.4},{:.4},{:.4},'EPSG:4326')",
        (lon - 3.5).max(5.5),
        (lat - 3.5).max(47.0),
        (lon + 3.5).min(15.5),
        (lat + 3.5).min(55.5),
    );
    let mut map = fetch_layer(COMMUNE_LAYER, WarningScope::Commune, &bbox, 2000, now, lat, lon)?;

    // Coastal and inland-lake layers are tiny nationwide (8 + 23 features),
    // so fetch them over their full extent and keep going if one fails. One
    // shared deadline stops a hanging GeoServer from delaying the map twice.
    let marine_bbox = "BBOX(THE_GEOM,3.5000,46.5000,16.0000,56.5000,'EPSG:4326')";
    crate::api::with_http_deadline(MARINE_FETCH_TIMEOUT, || {
        for (type_name, scope) in [
            (COASTAL_LAYER, WarningScope::Coastal),
            (INLAND_LAKE_LAYER, WarningScope::InlandLake),
        ] {
            match fetch_layer(type_name, scope, marine_bbox, 500, now, lat, lon) {
                Ok(layer) => map.areas.extend(layer.areas),
                Err(error) => eprintln!("DWD {type_name} unavailable: {error}"),
            }
        }
    });
    map.areas.sort_by_key(|a| severity_rank(Some(&a.severity)));
    Ok(map)
}

/// Coastal and inland-lake warnings containing `(lat, lon)` as alert rows.
/// Only exact point-in-polygon hits count, so inland places never receive
/// unrelated sea warnings. Both layers may fail independently; only a total
/// failure returns `Err`.
pub fn fetch_marine_at(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<Vec<Alert>> {
    if !(46.5..=56.5).contains(&lat) || !(3.5..=16.0).contains(&lon) {
        return Ok(Vec::new());
    }
    let bbox = format!(
        "BBOX(THE_GEOM,{:.4},{:.4},{:.4},{:.4},'EPSG:4326')",
        lon - 0.05,
        lat - 0.05,
        lon + 0.05,
        lat + 0.05,
    );
    let mut areas = Vec::new();
    let mut ok_layers = 0;
    crate::api::with_http_deadline(MARINE_FETCH_TIMEOUT, || {
        for (type_name, scope) in [
            (COASTAL_LAYER, WarningScope::Coastal),
            (INLAND_LAKE_LAYER, WarningScope::InlandLake),
        ] {
            match fetch_layer(type_name, scope, &bbox, 100, now, lat, lon) {
                Ok(layer) => {
                    ok_layers += 1;
                    areas.extend(layer.areas);
                }
                Err(error) => eprintln!("DWD {type_name} unavailable: {error}"),
            }
        }
    });
    if ok_layers == 0 {
        return Err("DWD marine warning layers unavailable".into());
    }
    let map = WarningMap { areas };
    Ok(alerts_for_point(&map, lat, lon, now))
}

/// Exact point-in-polygon alerts for marine/lake warnings (never municipal
/// polygons), deduplicated by `IDENTIFIER` / `external_id`.
pub fn alerts_for_point(
    map: &WarningMap,
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> Vec<Alert> {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for area in &map.areas {
        if area.scope == WarningScope::Commune || area.is_expired(now) {
            continue;
        }
        if !point_in_polys(lat, lon, &area.polygons) {
            continue;
        }
        let external = area.identifier.clone().unwrap_or_else(|| {
            format!("dwd-{}-{}-{}", area.scope.as_key(), area.event, area.onset.as_deref().unwrap_or(""))
        });
        if !seen.insert(external.clone()) {
            continue;
        }
        let event = area.event.clone();
        let headline = if area.headline.trim().is_empty() {
            event.clone()
        } else {
            area.headline.clone()
        };
        let nonempty = |s: &str| (!s.trim().is_empty()).then(|| s.to_string());
        out.push(Alert {
            id: crate::provider::fnv1a_id(&external),
            severity: Some(area.severity.clone()),
            onset: area.onset.clone().unwrap_or_default(),
            expires: area.expires.clone(),
            event_de: nonempty(&event),
            event_en: nonempty(&event),
            headline_de: nonempty(&headline),
            headline_en: nonempty(&headline),
            description_de: nonempty(&area.description),
            description_en: nonempty(&area.description),
            instruction_de: area.instruction.clone(),
            instruction_en: area.instruction.clone(),
            source: AlertSource::Dwd,
            is_civil: Some(false),
            alert_source_label: None,
            external_id: Some(external),
            area_desc: area.area_desc.clone(),
            sender_name: area.sender_name.clone(),
            url: None,
            is_cancel: false,
            scope: area.scope,
        });
    }
    out
}

fn fetch_layer(
    type_name: &str,
    scope: WarningScope,
    bbox: &str,
    count: u32,
    now: DateTime<Utc>,
    lat: f64,
    lon: f64,
) -> ApiResult<WarningMap> {
    let properties = warning_properties(scope);
    let mut fc = fetch_page(type_name, properties, bbox, count)?;
    // A hard `count` cap can silently drop polygons in a nationwide storm.
    // GeoServer reports the full match count, so retry once when truncated.
    if let Some(matched) = fc.truncated_count() {
        eprintln!("DWD {type_name} truncated at {count} of {matched}; refetching");
        match fetch_page(type_name, properties, bbox, matched.min(10_000) as u32) {
            Ok(full) => fc = full,
            Err(error) => eprintln!("DWD {type_name} refetch failed: {error}"),
        }
    }
    Ok(build(fc, now, scope, lat, lon))
}

fn fetch_page(
    type_name: &str,
    properties: &str,
    bbox: &str,
    count: u32,
) -> ApiResult<FeatureCollection<Props>> {
    let params = [
        ("service", "WFS".to_string()),
        ("version", "2.0.0".to_string()),
        ("request", "GetFeature".to_string()),
        ("typeNames", type_name.to_string()),
        ("outputFormat", "application/json".to_string()),
        ("propertyName", properties.to_string()),
        ("count", count.to_string()),
        ("CQL_FILTER", bbox.to_string()),
    ];
    get_json_url_limited(WFS_URL, &params, BODY_LIMIT)
}

#[cfg(test)]
pub fn parse(json: &str, now: DateTime<Utc>) -> ApiResult<WarningMap> {
    parse_scoped(json, now, WarningScope::Commune)
}

#[cfg(test)]
pub fn parse_scoped(
    json: &str,
    now: DateTime<Utc>,
    scope: WarningScope,
) -> ApiResult<WarningMap> {
    let fc: FeatureCollection<Props> =
        serde_json::from_str(json).map_err(|e| format!("warning map parse: {e}"))?;
    Ok(build(fc, now, scope, 50.0, 10.0))
}

#[derive(Default, Deserialize)]
struct Props {
    #[serde(rename = "IDENTIFIER", default)]
    identifier: Option<String>,
    #[serde(rename = "EVENT", default)]
    event: Option<String>,
    #[serde(rename = "SEVERITY", default)]
    severity: Option<String>,
    #[serde(rename = "EC_AREA_COLOR", default)]
    ec_area_color: Option<String>,
    #[serde(rename = "HEADLINE", default)]
    headline: Option<String>,
    #[serde(rename = "DESCRIPTION", default)]
    description: Option<String>,
    #[serde(rename = "INSTRUCTION", default)]
    instruction: Option<String>,
    #[serde(rename = "EXPIRES", default)]
    expires: Option<String>,
    #[serde(rename = "AREADESC", default)]
    area_desc: Option<String>,
    #[serde(rename = "ONSET", default)]
    onset: Option<String>,
    #[serde(rename = "SENDERNAME", default)]
    sender_name: Option<String>,
}

/// EC_AREA_COLOR is "R G B" in 0..=255; fall back to severity colours when it
/// is missing or malformed.
fn parse_color(ec_area_color: Option<&str>, severity: &str) -> (f64, f64, f64) {
    if let Some(raw) = ec_area_color {
        let nums: Vec<f64> = raw
            .split_whitespace()
            .filter_map(|p| p.parse::<u8>().ok())
            .map(|v| v as f64 / 255.0)
            .collect();
        if nums.len() == 3 {
            return (nums[0], nums[1], nums[2]);
        }
    }
    match severity.to_ascii_lowercase().as_str() {
        "extreme" => (0.878, 0.106, 0.141),
        "severe" => (1.0, 0.47, 0.0),
        "moderate" => (0.965, 0.827, 0.176),
        _ => (0.208, 0.518, 0.894),
    }
}

/// Compute the bbox from the exterior ring only (holes stay inside it); the
/// caller guarantees rings[0] exists.
fn poly_with_bbox(rings: Vec<Vec<(f64, f64)>>) -> WarningPoly {
    let (mut min_lat, mut max_lat) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut min_lon, mut max_lon) = (f64::INFINITY, f64::NEG_INFINITY);
    for &(lat, lon) in &rings[0] {
        min_lat = min_lat.min(lat);
        max_lat = max_lat.max(lat);
        min_lon = min_lon.min(lon);
        max_lon = max_lon.max(lon);
    }
    WarningPoly {
        bbox: (min_lat, max_lat, min_lon, max_lon),
        rings,
    }
}

fn localize_warning_time(value: Option<String>, lat: f64, lon: f64) -> Option<String> {
    let value = value.filter(|s| !s.trim().is_empty())?;
    Some(
        parse_ts(&value)
            .map(|ts| {
                let utc = ts.with_timezone(&Utc);
                ts.with_timezone(&crate::provider::place_offset(lat, lon, utc)).to_rfc3339()
            })
            .unwrap_or(value),
    )
}

fn build(
    fc: FeatureCollection<Props>,
    now: DateTime<Utc>,
    scope: WarningScope,
    lat: f64,
    lon: f64,
) -> WarningMap {
    let mut by_id: HashMap<String, usize> = HashMap::new();
    let mut areas: Vec<WarningArea> = Vec::new();

    for f in fc.features {
        if let Some(exp) = f.properties.expires.as_deref().and_then(parse_ts)
            && exp.with_timezone(&Utc) <= now {
                continue;
            }
        let Some(geom) = f.geometry else { continue };
        let mut polys = Vec::new();
        match geom.kind.as_str() {
            "Polygon" => {
                if let Some(rings) = parse_rings(&geom.coordinates) {
                    polys.push(poly_with_bbox(rings));
                }
            }
            "MultiPolygon" => {
                if let Some(arr) = geom.coordinates.as_array() {
                    for item in arr {
                        if let Some(rings) = parse_rings(item) {
                            polys.push(poly_with_bbox(rings));
                        }
                    }
                }
            }
            _ => {}
        }
        if polys.is_empty() {
            continue;
        }
        let id = f.properties.identifier.filter(|s| !s.trim().is_empty());
        // Polygons sharing an IDENTIFIER belong to one warning; keep the first
        // feature's metadata and append the additional polygons.
        if let Some(id) = &id {
            if let Some(&idx) = by_id.get(id) {
                areas[idx].polygons.extend(polys);
                continue;
            }
            by_id.insert(id.clone(), areas.len());
        }
        let severity = f.properties.severity.unwrap_or_default().to_ascii_lowercase();
        let color = parse_color(f.properties.ec_area_color.as_deref(), &severity);
        let instruction = f.properties.instruction.filter(|s| !s.trim().is_empty());
        areas.push(WarningArea {
            event: f.properties.event.unwrap_or_default(),
            severity,
            color,
            headline: f.properties.headline.unwrap_or_default(),
            description: f.properties.description.unwrap_or_default(),
            instruction,
            onset: localize_warning_time(f.properties.onset, lat, lon),
            expires: localize_warning_time(f.properties.expires, lat, lon),
            polygons: polys,
            hit_iso: None,
            hit_emma_ids: Vec::new(),
            scope,
            identifier: id,
            area_desc: f.properties.area_desc.filter(|s| !s.trim().is_empty()),
            sender_name: f.properties.sender_name.filter(|s| !s.trim().is_empty()),
        });
    }

    areas.sort_by_key(|a| severity_rank(Some(&a.severity)));
    WarningMap { areas }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_merges_filters_and_hit_tests_fixture() {
        let json = include_str!("../../../tests/fixtures/warning_map.json");
        let active_at = parse_ts("2026-12-02T20:00:00Z").unwrap().with_timezone(&Utc);
        let map = parse(json, active_at).unwrap();
        // Fixture has 3 features, two sharing one IDENTIFIER -> merged to 2.
        assert_eq!(map.areas.len(), 2);
        assert_eq!(map.areas[0].polygons.len(), 2);
        // EC_AREA_COLOR "255 235 59" -> yellow.
        assert!((map.areas[0].color.0 - 1.0).abs() < 1e-6);

        // Inside second polygon of first warning (near 50.30, 6.90), outside its hole.
        let hit = map.hit_test_at(50.30, 6.90, active_at).expect("hit inside warning");
        assert_eq!(hit.event, "FROST");
        // Outside Germany.
        assert!(map.hit_test_at(48.85, 2.35, active_at).is_none());

        // Past expiry hides expired warnings.
        let expired_at = parse_ts("2026-12-04T00:00:00Z").unwrap().with_timezone(&Utc);
        assert!(parse(json, expired_at).unwrap().is_empty());
    }

    #[test]
    fn active_filters_expired_warnings() {
        let expired = WarningArea {
            event: "FROST".into(), severity: "moderate".into(), color: (1.0, 0.47, 0.0),
            headline: "Old".into(), description: String::new(), instruction: None,
            onset: None,
            expires: Some("2026-12-17T18:00:00+00:00".into()),
            polygons: vec![WarningPoly {
                bbox: (50.0, 51.0, 8.0, 9.0),
                rings: vec![vec![(50.0, 8.0), (50.0, 9.0), (51.0, 9.0), (51.0, 8.0), (50.0, 8.0)]],
            }],
            hit_iso: None,
            hit_emma_ids: Vec::new(),
            scope: WarningScope::Commune,
            identifier: None,
            area_desc: None,
            sender_name: None,
        };
        let map = WarningMap { areas: vec![expired] };
        let before = parse_ts("2026-12-17T17:00:00Z").unwrap().with_timezone(&Utc);
        let after = parse_ts("2026-12-17T19:00:00Z").unwrap().with_timezone(&Utc);
        assert!(map.hit_test_at(50.5, 8.5, before).is_some());
        assert!(map.hit_test_at(50.5, 8.5, after).is_none());
        let before_json: serde_json::Value =
            serde_json::from_str(&to_geojson_at(&map, before)).unwrap();
        assert_eq!(before_json["features"].as_array().unwrap().len(), 1);
        let after_json: serde_json::Value =
            serde_json::from_str(&to_geojson_at(&map, after)).unwrap();
        assert!(after_json["features"].as_array().unwrap().is_empty());
    }

    #[test]
    fn coastal_layer_keeps_null_expires_active_and_maps_to_alerts() {
        let json = include_str!("../../../tests/fixtures/warning_map_kueste.json");
        let active_at = parse_ts("2026-12-28T12:00:00Z").unwrap().with_timezone(&Utc);
        let map = parse_scoped(json, active_at, WarningScope::Coastal).unwrap();
        assert_eq!(map.areas.len(), 1);
        let area = &map.areas[0];
        assert_eq!(area.scope, WarningScope::Coastal);
        assert_eq!(area.expires, None);
        assert_eq!(area.area_desc.as_deref(), Some("Flensburg bis Fehmarn"));
        assert_eq!(area.sender_name.as_deref(), Some("DWD / Seewetterdienst Hamburg"));
        let hit = map.hit_test_at(54.5, 10.0, active_at).expect("coastal hit");
        assert_eq!(hit.scope, WarningScope::Coastal);

        let alerts = alerts_for_point(&map, 54.5, 10.0, active_at);
        assert_eq!(alerts.len(), 1);
        let alert = &alerts[0];
        assert_eq!(alert.scope, WarningScope::Coastal);
        assert_eq!(alert.is_civil, Some(false));
        assert_eq!(alert.external_id.as_deref(), Some("2.49.0.0.276.0.DWD.PVW.1"));
        assert_eq!(alert.expires, None);
        assert_eq!(alert.area_desc.as_deref(), Some("Flensburg bis Fehmarn"));
        // Exact point-in-polygon: inland places get no sea warnings.
        assert!(alerts_for_point(&map, 52.5, 13.4, active_at).is_empty());

        // A warning without EXPIRES stays active ("until further notice").
        let later = parse_ts("2027-01-01T00:00:00Z").unwrap().with_timezone(&Utc);
        assert!(!map.areas[0].is_expired(later));
    }

    #[test]
    fn kueste_utc_onset_is_shown_in_german_local_time() {
        let json = include_str!("../../../tests/fixtures/warning_map_kueste.json");
        let active_at = parse_ts("2026-12-28T12:00:00Z").unwrap().with_timezone(&Utc);
        let map = parse_scoped(json, active_at, WarningScope::Coastal).unwrap();
        let area = &map.areas[0];
        assert_eq!(area.onset.as_deref(), Some("2026-12-28T09:46:00+01:00"));
        let alerts = alerts_for_point(&map, 54.5, 10.0, active_at);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].onset, "2026-12-28T09:46:00+01:00");
    }

    #[test]
    fn warning_times_use_the_offset_at_each_timestamp_across_dst() {
        let json = r#"{
            "type": "FeatureCollection",
            "features": [{
                "type": "Feature",
                "geometry": { "type": "Polygon", "coordinates": [[[8.0, 50.0], [9.0, 50.0], [9.0, 51.0], [8.0, 51.0], [8.0, 50.0]]] },
                "properties": {
                    "IDENTIFIER": "dst",
                    "EVENT": "STURM",
                    "SEVERITY": "Severe",
                    "HEADLINE": "Sturm",
                    "DESCRIPTION": "d",
                    "ONSET": "2026-03-28T18:00:00Z",
                    "EXPIRES": "2026-03-30T06:00:00Z"
                }
            }]
        }"#;
        let now = parse_ts("2026-03-28T12:00:00Z").unwrap().with_timezone(&Utc);
        let map = parse_scoped(json, now, WarningScope::Commune).unwrap();
        assert_eq!(map.areas[0].onset.as_deref(), Some("2026-03-28T19:00:00+01:00"));
        assert_eq!(map.areas[0].expires.as_deref(), Some("2026-03-30T08:00:00+02:00"));
    }

    #[test]
    fn inland_lake_layer_sorts_severity_and_ignores_commune_areas() {
        let json = include_str!("../../../tests/fixtures/warning_map_binnenseen.json");
        let now = parse_ts("2026-12-28T12:00:00Z").unwrap().with_timezone(&Utc);
        let map = parse_scoped(json, now, WarningScope::InlandLake).unwrap();
        assert_eq!(map.areas.len(), 2);
        // Ascending so higher severities draw and hit-test on top.
        assert_eq!(map.areas[0].severity, "minor");
        assert_eq!(map.areas[1].severity, "severe");
        assert!(map.areas.iter().all(|a| a.scope == WarningScope::InlandLake));

        let alerts = alerts_for_point(&map, 47.6, 9.2, now);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].scope, WarningScope::InlandLake);
        assert_eq!(alerts[0].instruction_de.as_deref(), Some("Boote sichern."));
        assert!(alerts_for_point(&map, 48.1, 11.5, now).is_empty());

        // A municipal polygon never becomes a marine alert.
        let commune = parse(include_str!("../../../tests/fixtures/warning_map.json"), now).unwrap();
        assert!(alerts_for_point(&commune, 50.30, 6.90, now).is_empty());
    }

    #[test]
    fn duplicate_identifiers_produce_one_marine_alert() {
        let now = parse_ts("2026-12-28T12:00:00Z").unwrap().with_timezone(&Utc);
        let rings = vec![vec![(54.3, 9.5), (54.3, 11.3), (54.9, 11.3), (54.9, 9.5), (54.3, 9.5)]];
        let area = WarningArea {
            event: "BÖEN".into(),
            severity: "minor".into(),
            color: (1.0, 0.9, 0.2),
            headline: "Böen".into(),
            description: String::new(),
            instruction: None,
            onset: None,
            expires: None,
            polygons: vec![WarningPoly { bbox: (54.3, 54.9, 9.5, 11.3), rings }],
            hit_iso: None,
            hit_emma_ids: Vec::new(),
            scope: WarningScope::Coastal,
            identifier: Some("same-id".into()),
            area_desc: None,
            sender_name: None,
        };
        let map = WarningMap { areas: vec![area.clone(), area] };
        assert_eq!(alerts_for_point(&map, 54.5, 10.0, now).len(), 1);
    }

    #[test]
    fn commune_layer_does_not_request_marine_only_areadesc() {
        let has_areadesc = |scope| {
            warning_properties(scope).split(',').any(|p| p.trim() == "AREADESC")
        };
        assert!(!has_areadesc(WarningScope::Commune));
        assert!(has_areadesc(WarningScope::Coastal));
        assert!(has_areadesc(WarningScope::InlandLake));
    }

    #[test]
    fn hit_test_prefers_higher_severity() {
        let json = r#"{
            "type": "FeatureCollection",
            "features": [
                {
                    "type": "Feature",
                    "geometry": { "type": "Polygon", "coordinates": [[[8.0, 50.0], [9.0, 50.0], [9.0, 51.0], [8.0, 51.0], [8.0, 50.0]]] },
                    "properties": { "IDENTIFIER": "a", "EVENT": "FROST", "SEVERITY": "Minor", "HEADLINE": "Minor", "DESCRIPTION": "d" }
                },
                {
                    "type": "Feature",
                    "geometry": { "type": "Polygon", "coordinates": [[[8.2, 50.2], [8.8, 50.2], [8.8, 50.8], [8.2, 50.8], [8.2, 50.2]]] },
                    "properties": { "IDENTIFIER": "b", "EVENT": "STURM", "SEVERITY": "Severe", "HEADLINE": "Severe", "DESCRIPTION": "d" }
                }
            ]
        }"#;
        let map = parse(json, Utc::now()).unwrap();
        let hit = map.hit_test_at(50.5, 8.5, Utc::now()).expect("overlap hit");
        assert_eq!(hit.event, "STURM");
    }

    #[test]
    fn hit_test_prefers_started_warning_over_higher_future_severity() {
        let rings = vec![vec![(41.0, 12.0), (41.0, 13.0), (42.0, 13.0), (42.0, 12.0), (41.0, 12.0)]];
        let map = WarningMap { areas: vec![
            WarningArea {
                event: "WIND".into(), severity: "moderate".into(), color: (1.0, 0.8, 0.0),
                headline: "Wind".into(), description: String::new(), instruction: None,
                onset: Some("2026-12-17T19:00:00+01:00".into()), expires: None,
                polygons: vec![WarningPoly { bbox: (41.0, 42.0, 12.0, 13.0), rings: rings.clone() }],
                hit_iso: None,
                hit_emma_ids: Vec::new(),
                scope: WarningScope::Commune,
                identifier: None,
                area_desc: None,
                sender_name: None,
            },
            WarningArea {
                event: "RAIN".into(), severity: "severe".into(), color: (1.0, 0.5, 0.0),
                headline: "Rain".into(), description: String::new(), instruction: None,
                onset: Some("2026-12-18T01:00:00+01:00".into()), expires: None,
                polygons: vec![WarningPoly { bbox: (41.0, 42.0, 12.0, 13.0), rings }],
                hit_iso: None,
                hit_emma_ids: Vec::new(),
                scope: WarningScope::Commune,
                identifier: None,
                area_desc: None,
                sender_name: None,
            },
        ]};
        let now = parse_ts("2026-12-17T20:00:00Z").unwrap().with_timezone(&Utc);
        let hit = map.hit_test_at(41.5, 12.5, now).expect("overlap hit");
        assert_eq!(hit.event, "WIND");
    }
}

/// GeoJSON FeatureCollection for MapLibre fill/line layers. Properties:
/// `severity`, `color_hex`, `area_index` (into `WarningMap.areas`), `event`, `headline`.
/// Expired areas are skipped without cloning the map first.
pub fn to_geojson_at(map: &WarningMap, now: DateTime<Utc>) -> String {
    let mut features = Vec::new();
    for (area_index, area) in map.areas.iter().enumerate() {
        if area.is_expired(now) {
            continue;
        }
        let to_hex = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        let color_hex = format!("#{:02x}{:02x}{:02x}", to_hex(area.color.0), to_hex(area.color.1), to_hex(area.color.2));
        for poly in &area.polygons {
            let rings: Vec<Vec<[f64; 2]>> = poly.rings.iter()
                .map(|ring| {
                    let mut coords: Vec<[f64; 2]> = ring.iter().map(|&(lat, lon)| [lon, lat]).collect();
                    if let (Some(&first), Some(&last)) = (coords.first(), coords.last())
                        && first != last {
                            coords.push(first);
                        }
                    coords
                }).collect();
            features.push(serde_json::json!({
                "type": "Feature",
                "geometry": { "type": "Polygon", "coordinates": rings },
                "properties": {
                    "severity": area.severity,
                    "color_hex": color_hex,
                    "area_index": area_index,
                    "event": area.event,
                    "headline": area.headline,
                    "expires": area.expires,
                    "scope": area.scope.as_key(),
                },
            }));
        }
    }
    serde_json::json!({ "type": "FeatureCollection", "features": features }).to_string()
}

#[cfg(test)]
mod geojson_tests {
    use super::*;

    #[test]
    fn geojson_uses_lon_lat_order_and_properties() {
        let map = WarningMap { areas: vec![WarningArea {
            event: "STURM".into(), severity: "severe".into(), color: (1.0, 0.47, 0.0),
            headline: "Storm".into(), description: String::new(), instruction: None,
            onset: None, expires: None,
            polygons: vec![WarningPoly {
                bbox: (50.0, 51.0, 8.0, 9.0),
                rings: vec![vec![(50.0, 8.0), (50.0, 9.0), (51.0, 9.0), (51.0, 8.0)]],
            }],
            hit_iso: None,
            hit_emma_ids: Vec::new(),
            scope: WarningScope::Coastal,
            identifier: Some("coast-1".into()),
            area_desc: Some("Flensburg bis Fehmarn".into()),
            sender_name: Some("DWD / Seewetterdienst Hamburg".into()),
        }]};
        let v: serde_json::Value = serde_json::from_str(&to_geojson_at(&map, Utc::now())).unwrap();
        assert_eq!(v["type"], "FeatureCollection");
        let f = &v["features"][0];
        assert_eq!(f["geometry"]["coordinates"][0][0], serde_json::json!([8.0, 50.0]));
        let ring = f["geometry"]["coordinates"][0].as_array().unwrap();
        assert_eq!(ring.first(), ring.last(), "GeoJSON linear rings must be closed");
        assert_eq!(f["properties"]["severity"], "severe");
        assert_eq!(f["properties"]["color_hex"], "#ff7800");
        assert_eq!(f["properties"]["area_index"], 0);
        assert_eq!(f["properties"]["scope"], "coastal");
    }
}
