//! DWD municipality-merged warning polygons (`dwd:Warnungen_Gemeinden_vereinigt`,
//! open WFS GeoJSON, no API key).

use crate::api::{get_json_url_limited, parse_ts, ApiResult};
use crate::storms::{parse_rings, point_in_rings, FeatureCollection, WFS_URL};
use crate::alerts::severity_rank;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::collections::HashMap;

const BODY_LIMIT: u64 = 8 * 1024 * 1024;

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
    pub expires: Option<String>,
    pub polygons: Vec<WarningPoly>,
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
        self.areas.iter().rev().find(|area| {
            area.polygons.iter().any(|poly| {
                let (min_lat, max_lat, min_lon, max_lon) = poly.bbox;
                (min_lat..=max_lat).contains(&lat)
                    && (min_lon..=max_lon).contains(&lon)
                    && point_in_rings(lat, lon, &poly.rings)
            })
        })
    }
}

/// Fetch active German warning polygons around `(lat, lon)`. Outside Germany
/// returns empty. The map is centred on the user, so a local bbox (about
/// ±3.5 degrees, clamped to Germany) is enough for the visible area and far
/// cheaper than downloading the whole country every 10 minutes; polygons far
/// outside the bbox simply do not appear until the next fetch.
pub fn fetch(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<WarningMap> {
    if !(46.5..=55.5).contains(&lat) || !(5.0..=16.0).contains(&lon) {
        return Ok(WarningMap::default());
    }
    let bbox = format!(
        "BBOX(THE_GEOM,{:.4},{:.4},{:.4},{:.4},'EPSG:4326')",
        (lon - 3.5).max(5.5),
        (lat - 3.5).max(47.0),
        (lon + 3.5).min(15.5),
        (lat + 3.5).min(55.5),
    );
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
        ("CQL_FILTER", bbox),
    ];
    let fc: FeatureCollection<Props> = get_json_url_limited(WFS_URL, &params, BODY_LIMIT)?;
    Ok(build(fc, now))
}

#[cfg(test)]
pub fn parse(json: &str, now: DateTime<Utc>) -> ApiResult<WarningMap> {
    let fc: FeatureCollection<Props> =
        serde_json::from_str(json).map_err(|e| format!("warning map parse: {e}"))?;
    Ok(build(fc, now))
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

fn build(fc: FeatureCollection<Props>, now: DateTime<Utc>) -> WarningMap {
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

/// GeoJSON FeatureCollection for MapLibre fill/line layers. Properties:
/// `severity`, `color_hex`, `area_index` (into `WarningMap.areas`), `event`, `headline`.
pub fn to_geojson(map: &WarningMap) -> String {
    let mut features = Vec::new();
    for (area_index, area) in map.areas.iter().enumerate() {
        let to_hex = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        let color_hex = format!("#{:02x}{:02x}{:02x}", to_hex(area.color.0), to_hex(area.color.1), to_hex(area.color.2));
        for poly in &area.polygons {
            let rings: Vec<Vec<[f64; 2]>> = poly.rings.iter()
                .map(|ring| ring.iter().map(|&(lat, lon)| [lon, lat]).collect()).collect();
            features.push(serde_json::json!({
                "type": "Feature",
                "geometry": { "type": "Polygon", "coordinates": rings },
                "properties": {
                    "severity": area.severity,
                    "color_hex": color_hex,
                    "area_index": area_index,
                    "event": area.event,
                    "headline": area.headline,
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
            headline: "Storm".into(), description: String::new(), instruction: None, expires: None,
            polygons: vec![WarningPoly {
                bbox: (50.0, 51.0, 8.0, 9.0),
                rings: vec![vec![(50.0, 8.0), (50.0, 9.0), (51.0, 9.0), (51.0, 8.0), (50.0, 8.0)]],
            }],
        }]};
        let v: serde_json::Value = serde_json::from_str(&to_geojson(&map)).unwrap();
        assert_eq!(v["type"], "FeatureCollection");
        let f = &v["features"][0];
        assert_eq!(f["geometry"]["coordinates"][0][0], serde_json::json!([8.0, 50.0]));
        assert_eq!(f["properties"]["severity"], "severe");
        assert_eq!(f["properties"]["color_hex"], "#ff7800");
        assert_eq!(f["properties"]["area_index"], 0);
    }
}
