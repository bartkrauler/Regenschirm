//! DWD municipality-merged warning polygons (`dwd:Warnungen_Gemeinden_vereinigt`,
//! open WFS GeoJSON, no API key).

use crate::api::{get_json_url_limited, parse_ts, ApiResult};
use crate::storms::{point_in_rings, WFS_URL};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;

const BODY_LIMIT: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct WarningArea {
    pub event: String,
    pub severity: String,
    pub color: (f64, f64, f64),
    pub headline: String,
    pub description: String,
    pub instruction: Option<String>,
    pub expires: Option<String>,
    /// Each polygon is a list of `(lat, lon)` rings (`rings[0]` outer, `rings[1..]` holes).
    pub polygons: Vec<Vec<Vec<(f64, f64)>>>,
}

#[derive(Debug, Clone, Default)]
pub struct WarningMap {
    /// Sorted ascending by severity so higher warnings draw and hit-test on top.
    pub areas: Vec<WarningArea>,
}

impl WarningMap {
    pub fn is_empty(&self) -> bool {
        self.areas.is_empty()
    }

    /// Most severe active warning polygon containing `(lat, lon)`.
    pub fn hit_test(&self, lat: f64, lon: f64) -> Option<&WarningArea> {
        self.areas
            .iter()
            .rev()
            .find(|area| area.polygons.iter().any(|rings| point_in_rings(lat, lon, rings)))
    }
}

/// Fetch active German warning polygons. Outside Germany returns empty.
pub fn fetch(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<WarningMap> {
    if !(46.5..=55.5).contains(&lat) || !(5.0..=16.0).contains(&lon) {
        return Ok(WarningMap::default());
    }
    let params = [
        ("service", "WFS".to_string()),
        ("version", "2.0.0".to_string()),
        ("request", "GetFeature".to_string()),
        ("typeNames", "dwd:Warnungen_Gemeinden_vereinigt".to_string()),
        ("outputFormat", "application/json".to_string()),
        (
            "propertyName",
            "THE_GEOM,IDENTIFIER,EVENT,SEVERITY,EC_AREA_COLOR,HEADLINE,DESCRIPTION,INSTRUCTION,EXPIRES"
                .to_string(),
        ),
        ("count", "1500".to_string()),
        ("CQL_FILTER", "BBOX(THE_GEOM,5.5,47.0,15.5,55.5,'EPSG:4326')".to_string()),
    ];
    let fc: FeatureCollection = get_json_url_limited(WFS_URL, &params, BODY_LIMIT)?;
    Ok(build(fc, now))
}

pub fn parse(json: &str, now: DateTime<Utc>) -> ApiResult<WarningMap> {
    let fc: FeatureCollection =
        serde_json::from_str(json).map_err(|e| format!("warning map parse: {e}"))?;
    Ok(build(fc, now))
}

#[derive(Deserialize)]
struct FeatureCollection {
    #[serde(default)]
    features: Vec<Feature>,
}

#[derive(Deserialize)]
struct Feature {
    geometry: Option<Geometry>,
    properties: Props,
}

#[derive(Deserialize)]
struct Geometry {
    #[serde(rename = "type")]
    kind: String,
    coordinates: Value,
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
}

fn severity_rank(s: &str) -> i32 {
    match s.to_ascii_lowercase().as_str() {
        "extreme" => 3,
        "severe" => 2,
        "moderate" => 1,
        "minor" => 0,
        _ => -1,
    }
}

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

fn parse_coord(v: &Value) -> Option<(f64, f64)> {
    let arr = v.as_array()?;
    let lon = arr.first()?.as_f64()?;
    let lat = arr.get(1)?.as_f64()?;
    if lat.is_finite() && lon.is_finite() && (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) {
        Some((lat, lon))
    } else {
        None
    }
}

fn parse_polygon(v: &Value) -> Option<Vec<Vec<(f64, f64)>>> {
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

fn build(fc: FeatureCollection, now: DateTime<Utc>) -> WarningMap {
    let mut by_id: HashMap<String, usize> = HashMap::new();
    let mut areas: Vec<WarningArea> = Vec::new();

    for f in fc.features {
        if let Some(exp) = f.properties.expires.as_deref().and_then(parse_ts) {
            if exp.with_timezone(&Utc) <= now {
                continue;
            }
        }
        let Some(geom) = f.geometry else { continue };
        let mut polys = Vec::new();
        match geom.kind.as_str() {
            "Polygon" => {
                if let Some(p) = parse_polygon(&geom.coordinates) {
                    polys.push(p);
                }
            }
            "MultiPolygon" => {
                if let Some(arr) = geom.coordinates.as_array() {
                    for item in arr {
                        if let Some(p) = parse_polygon(item) {
                            polys.push(p);
                        }
                    }
                }
            }
            _ => {}
        }
        if polys.is_empty() {
            continue;
        }
        let id = f.properties.identifier.unwrap_or_default();
        if !id.is_empty() {
            if let Some(&idx) = by_id.get(&id) {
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
            expires: f.properties.expires,
            polygons: polys,
        });
    }

    areas.sort_by_key(|a| severity_rank(&a.severity));
    WarningMap { areas }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_merges_filters_and_hit_tests_fixture() {
        let json = include_str!("../tests/fixtures/warning_map.json");
        let active_at = parse_ts("2026-12-02T20:00:00Z").unwrap().with_timezone(&Utc);
        let map = parse(json, active_at).unwrap();
        // Fixture has 3 features, two sharing one IDENTIFIER -> merged to 2.
        assert_eq!(map.areas.len(), 2);
        assert_eq!(map.areas[0].polygons.len(), 2);
        // EC_AREA_COLOR "255 235 59" -> yellow.
        assert!((map.areas[0].color.0 - 1.0).abs() < 1e-6);

        // Inside second polygon of first warning (near 50.30, 6.90), outside its hole.
        let hit = map.hit_test(50.30, 6.90).expect("hit inside warning");
        assert_eq!(hit.event, "FROST");
        // Outside Germany.
        assert!(map.hit_test(48.85, 2.35).is_none());

        // Past expiry hides expired warnings.
        let expired_at = parse_ts("2026-12-04T00:00:00Z").unwrap().with_timezone(&Utc);
        assert!(parse(json, expired_at).unwrap().is_empty());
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
        let hit = map.hit_test(50.5, 8.5).expect("overlap hit");
        assert_eq!(hit.event, "STURM");
    }
}
