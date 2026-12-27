//! Toggleable weather-station markers with viewport filtering and clustering.
//!
//! Reuses existing provider station caches where available (DWD Bright Sky
//! `/sources`, SMHI METOBS, FMI AWS). Remaining `station=true` providers can
//! plug in by exposing their cached station list as `Vec<StationMarker>`.
//! Tapping a marker reuses the existing `provider::current_weather` /
//! `provider::weather` facade at the station's coordinates.

use crate::api::{get_json_url_limited, ApiResult};
use crate::pollen::distance_km;
use crate::provider::ProviderId;
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};

const BRIGHTSKY_SOURCES_URL: &str = "https://api.brightsky.dev/sources";
const MAX_SOURCE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_CLUSTERS: usize = 200;

#[derive(Debug, Clone, PartialEq)]
pub struct StationMarker {
    pub id: String,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    pub elevation_m: Option<f64>,
    pub temp_c: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StationCluster {
    pub lat: f64,
    pub lon: f64,
    pub count: usize,
    /// Present when the cluster represents a single station (`count == 1`).
    pub station: Option<StationMarker>,
}

/// True when the active provider has a station-marker adapter wired up.
pub fn available(lat: f64, lon: f64) -> bool {
    matches!(
        crate::provider::resolve(lat, lon),
        ProviderId::Dwd | ProviderId::Smhi | ProviderId::Fmi
    )
}

/// Filter stations to a WGS84 bounding box (handling invalid bounds safely).
pub fn filter_bbox(
    stations: &[StationMarker],
    north: f64,
    south: f64,
    west: f64,
    east: f64,
) -> Vec<StationMarker> {
    if !north.is_finite() || !south.is_finite() || !west.is_finite() || !east.is_finite() {
        return Vec::new();
    }
    let (lat_min, lat_max) = if south <= north { (south, north) } else { (north, south) };
    let wraps_dateline = west > east;
    stations
        .iter()
        .filter(|s| {
            let in_lat = s.lat >= lat_min && s.lat <= lat_max;
            let in_lon = if wraps_dateline {
                s.lon >= west || s.lon <= east
            } else {
                s.lon >= west && s.lon <= east
            };
            in_lat && in_lon
        })
        .cloned()
        .collect()
}

/// Grid-cell size in degrees for clustering at a Web-Mercator zoom level.
pub fn cell_size_deg(zoom: f64) -> f64 {
    if !zoom.is_finite() {
        return 0.5;
    }
    if zoom >= 11.0 {
        0.01
    } else if zoom >= 9.0 {
        0.08
    } else if zoom >= 7.0 {
        0.25
    } else if zoom >= 5.0 {
        0.8
    } else {
        2.0
    }
}

/// Cluster nearby station markers on a degree grid, capped at `max_items`.
pub fn cluster(
    stations: &[StationMarker],
    cell_deg: f64,
    max_items: usize,
) -> Vec<StationCluster> {
    if stations.is_empty() || max_items == 0 {
        return Vec::new();
    }
    let step = if cell_deg.is_finite() && cell_deg > 0.0 { cell_deg } else { 0.25 };
    let mut buckets: BTreeMap<(i64, i64), Vec<&StationMarker>> = BTreeMap::new();
    for s in stations {
        if !s.lat.is_finite() || !s.lon.is_finite() {
            continue;
        }
        let key = ((s.lat / step).floor() as i64, (s.lon / step).floor() as i64);
        buckets.entry(key).or_default().push(s);
    }
    let mut out: Vec<StationCluster> = buckets
        .into_values()
        .map(|group| {
            let count = group.len();
            if count == 1 {
                let s = group[0];
                StationCluster {
                    lat: s.lat,
                    lon: s.lon,
                    count: 1,
                    station: Some(s.clone()),
                }
            } else {
                let lat = group.iter().map(|s| s.lat).sum::<f64>() / count as f64;
                let lon = group.iter().map(|s| s.lon).sum::<f64>() / count as f64;
                StationCluster {
                    lat,
                    lon,
                    count,
                    station: None,
                }
            }
        })
        .collect();
    // Keep largest clusters first if capping is needed.
    if out.len() > max_items {
        out.sort_by(|a, b| b.count.cmp(&a.count));
        out.truncate(max_items);
    }
    out
}

/// GeoJSON FeatureCollection of station markers/clusters (`[lon, lat]` order).
pub fn to_geojson(clusters: &[StationCluster]) -> String {
    let features: Vec<serde_json::Value> = clusters
        .iter()
        .map(|c| {
            let mut props = serde_json::json!({ "count": c.count });
            if let Some(s) = &c.station {
                props["id"] = serde_json::json!(s.id);
                props["name"] = serde_json::json!(s.name);
                if let Some(el) = s.elevation_m {
                    props["elevation_m"] = serde_json::json!(el);
                }
                if let Some(t) = s.temp_c {
                    props["temp_c"] = serde_json::json!(t);
                }
            }
            serde_json::json!({
                "type": "Feature",
                "geometry": { "type": "Point", "coordinates": [c.lon, c.lat] },
                "properties": props,
            })
        })
        .collect();
    serde_json::json!({ "type": "FeatureCollection", "features": features }).to_string()
}

#[derive(Deserialize)]
struct BrightSkySources {
    #[serde(default)]
    sources: Vec<BrightSkySource>,
}

#[derive(Deserialize)]
struct BrightSkySource {
    id: i64,
    #[serde(default)]
    dwd_station_id: Option<String>,
    #[serde(default)]
    observation_type: String,
    #[serde(default)]
    station_name: String,
    lat: f64,
    lon: f64,
    #[serde(default)]
    height: Option<f64>,
}

/// Parse Bright Sky `/sources`, keeping active observation stations only
/// (skipping `"historical"` and `"forecast"` entries) and deduplicating by station ID.
pub fn parse_brightsky_sources(resp: &str) -> ApiResult<Vec<StationMarker>> {
    let parsed: BrightSkySources =
        serde_json::from_str(resp).map_err(|e| format!("brightsky sources parse: {e}"))?;
    Ok(filter_brightsky_sources(parsed.sources))
}

fn filter_brightsky_sources(sources: Vec<BrightSkySource>) -> Vec<StationMarker> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for s in sources {
        let obs_type = s.observation_type.to_ascii_lowercase();
        if !matches!(obs_type.as_str(), "current" | "synop") {
            continue;
        }
        if !s.lat.is_finite() || !s.lon.is_finite()
            || !(-90.0..=90.0).contains(&s.lat)
            || !(-180.0..=180.0).contains(&s.lon)
        {
            continue;
        }
        let id = s
            .dwd_station_id
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| s.id.to_string());
        if !seen.insert(id.clone()) {
            continue;
        }
        let name = s.station_name.trim();
        if name.is_empty() {
            continue;
        }
        out.push(StationMarker {
            id,
            name: name.to_string(),
            lat: s.lat,
            lon: s.lon,
            elevation_m: s.height.filter(|h| h.is_finite()),
            temp_c: None,
        });
    }
    out
}

/// Fetch station markers inside a viewport bounding box for the provider at `(lat, lon)`.
pub fn fetch_in_bbox(
    lat: f64,
    lon: f64,
    north: f64,
    south: f64,
    west: f64,
    east: f64,
) -> ApiResult<Vec<StationMarker>> {
    let raw = match crate::provider::resolve(lat, lon) {
        ProviderId::Dwd => {
            let center_lat = (north + south) * 0.5;
            let center_lon = (west + east) * 0.5;
            let radius_m = (distance_km(center_lat, center_lon, north, east) * 1000.0)
                .clamp(20_000.0, 250_000.0)
                .round() as u32;
            let body: BrightSkySources = get_json_url_limited(
                BRIGHTSKY_SOURCES_URL,
                &[
                    ("lat", format!("{center_lat:.3}")),
                    ("lon", format!("{center_lon:.3}")),
                    ("max_dist", radius_m.to_string()),
                ],
                MAX_SOURCE_BYTES,
            )?;
            filter_brightsky_sources(body.sources)
        }
        ProviderId::Smhi => crate::provider::smhi::station_markers()?,
        ProviderId::Fmi => crate::provider::fmi::station_markers(),
        _ => Vec::new(),
    };
    Ok(filter_bbox(&raw, north, south, west, east))
}

/// Convenience helper combining viewport fetch and zoom-aware clustering.
pub fn fetch_clusters(
    lat: f64,
    lon: f64,
    north: f64,
    south: f64,
    west: f64,
    east: f64,
    zoom: f64,
) -> ApiResult<Vec<StationCluster>> {
    let markers = fetch_in_bbox(lat, lon, north, south, west, east)?;
    Ok(cluster(&markers, cell_size_deg(zoom), MAX_CLUSTERS))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_brightsky_sources_and_skips_historical_and_forecast() {
        let json = r#"{
            "sources": [
                {"id": 1, "dwd_station_id": "00399", "observation_type": "historical", "station_name": "Old", "lat": 52.52, "lon": 13.41, "height": 36.0},
                {"id": 2, "dwd_station_id": "00399", "observation_type": "forecast", "station_name": "Fcst", "lat": 52.52, "lon": 13.42, "height": 37.0},
                {"id": 3, "dwd_station_id": "00399", "observation_type": "current", "station_name": "Berlin-Alexanderplatz", "lat": 52.5205, "lon": 13.4101, "height": 36.6},
                {"id": 4, "dwd_station_id": "00399", "observation_type": "synop", "station_name": "Berlin-Alexanderplatz", "lat": 52.5205, "lon": 13.4101, "height": 36.6},
                {"id": 5, "dwd_station_id": "00403", "observation_type": "synop", "station_name": "Berlin-Dahlem", "lat": 52.4537, "lon": 13.3017, "height": 51.0}
            ]
        }"#;
        let stations = parse_brightsky_sources(json).unwrap();
        assert_eq!(stations.len(), 2);
        assert_eq!(stations[0].id, "00399");
        assert_eq!(stations[0].name, "Berlin-Alexanderplatz");
        assert_eq!(stations[1].id, "00403");
        assert_eq!(stations[1].elevation_m, Some(51.0));
    }

    #[test]
    fn filters_clusters_and_emits_geojson() {
        let stations = vec![
            StationMarker { id: "a".into(), name: "A".into(), lat: 52.51, lon: 13.41, elevation_m: Some(34.0), temp_c: Some(8.2) },
            StationMarker { id: "b".into(), name: "B".into(), lat: 52.53, lon: 13.43, elevation_m: None, temp_c: None },
            StationMarker { id: "c".into(), name: "C".into(), lat: 48.14, lon: 11.58, elevation_m: None, temp_c: None },
        ];
        let in_box = filter_bbox(&stations, 53.0, 52.0, 13.0, 14.0);
        assert_eq!(in_box.len(), 2);

        let merged = cluster(&in_box, 0.25, 10);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].count, 2);
        assert!(merged[0].station.is_none());

        let split = cluster(&in_box, 0.01, 10);
        assert_eq!(split.len(), 2);
        assert!(split.iter().all(|c| c.count == 1 && c.station.is_some()));

        let capped = cluster(&stations, 0.01, 1);
        assert_eq!(capped.len(), 1);

        let geojson: serde_json::Value = serde_json::from_str(&to_geojson(&split)).unwrap();
        let coords = &geojson["features"][0]["geometry"]["coordinates"];
        assert_eq!(coords, &serde_json::json!([13.41, 52.51]));
    }

    #[test]
    fn availability_matches_wired_providers() {
        assert!(available(52.52, 13.405)); // DWD
        assert!(available(59.33, 18.07));  // SMHI
        assert!(available(60.17, 24.94));  // FMI
        assert!(!available(52.37, 4.90));  // KNMI (no station API in core)
    }
}
