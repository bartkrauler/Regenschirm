//! Toggleable weather-station markers with viewport filtering and clustering.
//!
//! Reuses existing provider station caches where available (DWD Bright Sky
//! `/sources`, SMHI METOBS, FMI AWS). Remaining `station=true` providers can
//! plug in by exposing their cached station list as `Vec<StationMarker>`.
//! Tapping a marker reuses the existing `provider::current_weather` /
//! `provider::weather` facade at the station's coordinates.

use crate::api::ApiResult;
use crate::pollen::distance_km;
use crate::provider::registry::StationMarkersHandler;
use crate::provider::ProviderId;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const MAX_SOURCE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_CLUSTERS: usize = 200;
const TILE_DEG: f64 = 2.0;
/// Cap for provider-sampling grid points. Bright Sky tiles only ever cover
/// the DE box below (~30 cells at 2°), so the tile cache is bounded by that.
const MAX_TILES: usize = 144;
const SOURCES_TTL: Duration = Duration::from_secs(3600);
/// DWD station area (same bounds as `pollen::nearest_region`); Bright Sky
/// tiles are intersected with it instead of tiling a whole Europe-size bbox,
/// most of whose discs could never contain a DWD station.
/// `shortcut:` foreign synop rows far from Germany inside the bbox are then
/// not fetched — no adapter owns them yet; revisit when one plugs in.
const DE_LAT: (f64, f64) = (47.2, 55.1);
const DE_LON: (f64, f64) = (5.8, 15.1);
/// Small island areas outside the 1:50m country rings that still have SMHI/
/// FMI stations: Stockholm archipelago (Landsort) and Åland, as
/// `(min_lat, min_lon, max_lat, max_lon)`.
const SMHI_ISLAND_BOXES: &[(f64, f64, f64, f64)] = &[(58.5, 17.4, 59.2, 18.4)];
const FMI_ISLAND_BOXES: &[(f64, f64, f64, f64)] = &[(59.8, 19.2, 60.7, 20.9)];
/// Live `/sources` rows for one physical station often differ by metres in
/// the 4th decimal; anything within this distance is the same station.
const NEAR_DUP_KM: f64 = 0.1;
/// `/sources` keeps retired `current`/`synop` rows with an old `last_record`;
/// only keep rows that reported within this many days.
const SOURCE_FRESH_DAYS: i64 = 30;
/// Cap a station provider's HTTP calls so one stalled endpoint cannot hold
/// back markers the other providers already returned.
const STATION_PROVIDER_TIMEOUT: Duration = Duration::from_secs(8);
/// Failed providers are skipped for a minute so panning does not retry them.
const STATION_PROVIDER_BACKOFF: Duration = Duration::from_secs(60);
static PROVIDER_FAILURES: LazyLock<Mutex<HashMap<ProviderId, (Instant, String)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeoBounds {
    pub north: f64,
    pub south: f64,
    pub west: f64,
    pub east: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StationMarker {
    pub id: String,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    pub elevation_m: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StationCluster {
    pub lat: f64,
    pub lon: f64,
    pub count: usize,
    /// Present when the cluster represents a single station (`count == 1`).
    pub station: Option<StationMarker>,
}

/// True when at least one wired provider owns part of the viewport. Uses
/// the same bbox sampling as `fetch_in_bbox`, so the availability check and
/// the fetch agree (a home place outside DE/SE/FI does not matter).
pub fn available_in_bbox(north: f64, south: f64, west: f64, east: f64) -> bool {
    if ![north, south, west, east].iter().all(|v| v.is_finite()) {
        return false;
    }
    !providers_in_bbox(north, south, west, east).is_empty()
}

fn overlaps_box(
    north: f64,
    south: f64,
    west: f64,
    east: f64,
    bbox: (f64, f64, f64, f64),
) -> bool {
    let lat_lo = south.min(north).clamp(-90.0, 90.0);
    let lat_hi = south.max(north).clamp(-90.0, 90.0);
    let (b_lat_lo, b_lon_lo, b_lat_hi, b_lon_hi) = bbox;
    let lat_overlaps = lat_lo <= b_lat_hi && lat_hi >= b_lat_lo;
    let lon_overlaps = if west <= east {
        west <= b_lon_hi && east >= b_lon_lo
    } else {
        west <= b_lon_hi || east >= b_lon_lo
    };
    lat_overlaps && lon_overlaps
}

fn point_in_bbox(lat: f64, lon: f64, north: f64, south: f64, west: f64, east: f64) -> bool {
    let (lat_min, lat_max) = if south <= north { (south, north) } else { (north, south) };
    let in_lat = lat >= lat_min && lat <= lat_max;
    let in_lon = if west > east {
        lon >= west || lon <= east
    } else {
        lon >= west && lon <= east
    };
    in_lat && in_lon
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
    stations
        .iter()
        .filter(|s| point_in_bbox(s.lat, s.lon, north, south, west, east))
        .cloned()
        .collect()
}

/// Grid-cell size in degrees for clustering at a Web-Mercator zoom level.
pub fn cell_size_deg(zoom: f64) -> f64 {
    if !zoom.is_finite() {
        return 0.5;
    }
    if zoom >= 20.0 {
        0.00004
    } else if zoom >= 18.0 {
        0.00015
    } else if zoom >= 15.0 {
        0.0006
    } else if zoom >= 13.0 {
        0.0025
    } else if zoom >= 11.0 {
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
/// If the grid yields more cells than the cap, the cell size is doubled
/// until it fits, so coarsening never drops a whole region of the map.
pub fn cluster(
    stations: &[StationMarker],
    cell_deg: f64,
    max_items: usize,
) -> Vec<StationCluster> {
    if stations.is_empty() || max_items == 0 {
        return Vec::new();
    }
    let mut step = if cell_deg.is_finite() && cell_deg > 0.0 { cell_deg } else { 0.25 };
    loop {
        let lon_cols = ((360.0 / step).ceil() as i64).max(1);
        let mut buckets: BTreeMap<(i64, i64), Vec<&StationMarker>> = BTreeMap::new();
        for s in stations {
            if !s.lat.is_finite() || !s.lon.is_finite() {
                continue;
            }
            // Offset the grid so once step exceeds the coordinate range all
            // remaining stations collapse into one cell and the loop ends;
            // longitude columns wrap around the antimeridian.
            let key = (
                ((s.lat + 90.0) / step).floor() as i64,
                (((s.lon + 180.0) / step).floor() as i64).rem_euclid(lon_cols),
            );
            buckets.entry(key).or_default().push(s);
        }
        let out: Vec<StationCluster> = buckets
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
                    // Average longitude along the shortest arc so a cluster
                    // straddling ±180 lands at the antimeridian, not at 0.
                    let (sin_sum, cos_sum) = group.iter().fold((0.0_f64, 0.0_f64), |(sy, cy), s| {
                        let r = s.lon.to_radians();
                        (sy + r.sin(), cy + r.cos())
                    });
                    let lon = if sin_sum.hypot(cos_sum) < 1e-9 {
                        group[0].lon
                    } else {
                        sin_sum.atan2(cos_sum).to_degrees()
                    };
                    StationCluster {
                        lat,
                        lon,
                        count,
                        station: None,
                    }
                }
            })
            .collect();
        if out.len() <= max_items {
            return out;
        }
        step *= 2.0;
    }
}

#[derive(Deserialize)]
struct BrightSkySources {
    #[serde(default)]
    sources: Vec<BrightSkySource>,
}

#[derive(Deserialize)]
struct BrightSkySource {
    #[serde(default)]
    dwd_station_id: Option<String>,
    #[serde(default)]
    wmo_station_id: Option<String>,
    #[serde(default)]
    observation_type: String,
    #[serde(default)]
    station_name: Option<String>,
    lat: f64,
    lon: f64,
    #[serde(default)]
    height: Option<f64>,
    #[serde(default)]
    last_record: Option<String>,
}

/// Parse Bright Sky `/sources`, keeping active observation stations only
/// (skipping `"historical"` and `"forecast"` entries) and deduplicating by
/// station ID and proximity (rows within 0.1 km are one station).
pub fn parse_brightsky_sources(resp: &str) -> ApiResult<Vec<StationMarker>> {
    let parsed: BrightSkySources =
        serde_json::from_str(resp).map_err(|e| format!("brightsky sources parse: {e}"))?;
    Ok(filter_brightsky_sources(parsed.sources))
}

/// Dedup by station id and by proximity: live rows for one station differ
/// by metres in the 4th decimal, so an exact rounded-coordinate key keeps
/// near-identical duplicates. Kept markers are bucketed by 0.01-degree cell
/// and only neighbouring buckets are distance-checked (0.01° > NEAR_DUP_KM,
/// so anything within the radius lies in the same or an adjacent cell).
#[derive(Default)]
struct ProximityDedup {
    seen_ids: HashSet<String>,
    buckets: HashMap<(i64, i64), Vec<(f64, f64)>>,
}

impl ProximityDedup {
    /// True when `m` duplicates an already-kept marker; otherwise records it.
    fn is_duplicate(&mut self, m: &StationMarker) -> bool {
        if self.seen_ids.contains(&m.id) {
            return true;
        }
        let cell = ((m.lat / 0.01).floor() as i64, (m.lon / 0.01).floor() as i64);
        for d_lat in -1..=1 {
            for d_lon in -1..=1 {
                if let Some(coords) = self.buckets.get(&(cell.0 + d_lat, cell.1 + d_lon))
                    && coords
                        .iter()
                        .any(|&(lat, lon)| distance_km(m.lat, m.lon, lat, lon) <= NEAR_DUP_KM)
                    {
                        return true;
                    }
            }
        }
        self.seen_ids.insert(m.id.clone());
        self.buckets.entry(cell).or_default().push((m.lat, m.lon));
        false
    }
}

fn source_rank(s: &BrightSkySource) -> u8 {
    if s.observation_type.eq_ignore_ascii_case("synop") {
        0
    } else if s.observation_type.eq_ignore_ascii_case("current") {
        1
    } else {
        2
    }
}

fn filter_brightsky_sources(mut sources: Vec<BrightSkySource>) -> Vec<StationMarker> {
    // `/sources` is ordered by distance from the query point, so overlapping
    // tiles see the same station's rows in different orders. Sort into a
    // deterministic key first: prefer the precise `synop` row over `current`'s
    // rounded coordinates, then break ties on stable fields.
    sources.sort_by(|a, b| {
        source_rank(a)
            .cmp(&source_rank(b))
            .then_with(|| a.lat.total_cmp(&b.lat))
            .then_with(|| a.lon.total_cmp(&b.lon))
            .then_with(|| a.station_name.cmp(&b.station_name))
            .then_with(|| a.dwd_station_id.cmp(&b.dwd_station_id))
            .then_with(|| b.last_record.cmp(&a.last_record))
    });
    let fresh_cutoff = chrono::Utc::now() - chrono::Duration::days(SOURCE_FRESH_DAYS);
    let mut dedup = ProximityDedup::default();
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
        // Retired rows keep their old observation type; drop anything that
        // has not reported within the freshness window. Missing/unparseable
        // last_record stays (treated as unknown, not stale).
        if s.last_record
            .as_deref()
            .and_then(crate::api::parse_ts)
            .is_some_and(|t| t.with_timezone(&chrono::Utc) < fresh_cutoff)
        {
            continue;
        }
        // Before the dedup inserts: a blank-name row must not claim the
        // station and shadow a later named row for the same station.
        let name = s.station_name.as_deref().unwrap_or("").trim();
        if name.is_empty() {
            continue;
        }
        // Rows without `dwd_station_id` (common via live `/sources`) carry a
        // per-row numeric id, so falling back to it would keep duplicates.
        // Use the WMO id next (same station despite rows km apart), then
        // rounded coordinates; proximity dedup (below) collapses rows metres
        // apart for every row, mixed or not.
        let coord_key = format!("{:.4},{:.4}", s.lat, s.lon);
        let dwd = s.dwd_station_id.as_deref().map(str::trim).filter(|v| !v.is_empty());
        let wmo = s.wmo_station_id.as_deref().map(str::trim).filter(|v| !v.is_empty());
        let id = match (dwd, wmo) {
            (Some(dwd), _) => dwd.to_string(),
            (None, Some(wmo)) => format!("wmo:{wmo}"),
            (None, None) => coord_key.clone(),
        };
        let marker = StationMarker {
            id,
            name: name.to_string(),
            lat: s.lat,
            lon: s.lon,
            elevation_m: s.height.filter(|h| h.is_finite()),
        };
        if !dedup.is_duplicate(&marker) {
            out.push(marker);
        }
    }
    out
}

pub fn normalize_lon(lon: f64) -> f64 {
    (lon + 180.0).rem_euclid(360.0) - 180.0
}

/// Viewport bounds covering `points`, wrapped around the antimeridian relative
/// to `centre_lon` and clamped to the valid world view.
pub fn viewport_bounds_from_points(
    points: &[(f64, f64)],
    centre_lon: f64,
    pad: f64,
) -> Option<GeoBounds> {
    if points.is_empty()
        || !centre_lon.is_finite()
        || !pad.is_finite()
        || pad < 0.0
    {
        return None;
    }
    let mut north = f64::NEG_INFINITY;
    let mut south = f64::INFINITY;
    let mut raw_west = f64::INFINITY;
    let mut raw_east = f64::NEG_INFINITY;
    let mut min_delta = f64::INFINITY;
    let mut max_delta = f64::NEG_INFINITY;
    let mut max_abs_delta = 0.0_f64;
    for &(lat, lon) in points {
        if !lat.is_finite() || !lon.is_finite() {
            continue;
        }
        north = north.max(lat);
        south = south.min(lat);
        raw_west = raw_west.min(lon);
        raw_east = raw_east.max(lon);
        let delta = normalize_lon(lon - centre_lon);
        min_delta = min_delta.min(delta);
        max_delta = max_delta.max(delta);
        max_abs_delta = max_abs_delta.max(delta.abs());
    }
    if !north.is_finite()
        || !south.is_finite()
        || !raw_west.is_finite()
        || !raw_east.is_finite()
    {
        return None;
    }
    let raw_span = raw_east - raw_west;
    let (west, east) = if raw_span >= 360.0 || (raw_span >= 359.999 && max_abs_delta >= 90.0) {
        (-180.0, 180.0)
    } else {
        let min_lon = centre_lon + min_delta;
        let max_lon = centre_lon + max_delta;
        if max_lon - min_lon + 2.0 * pad >= 360.0 {
            (-180.0, 180.0)
        } else {
            (normalize_lon(min_lon - pad), normalize_lon(max_lon + pad))
        }
    };
    Some(GeoBounds {
        north: (north + pad).min(90.0),
        south: (south - pad).max(-90.0),
        west,
        east,
    })
}

/// Centre of a bbox, resolving the provider from the viewport itself (not
/// from the user's home place) and handling dateline-wrapping bounds.
fn bbox_centre(north: f64, south: f64, west: f64, east: f64) -> (f64, f64) {
    let lat = (north + south) * 0.5;
    let lon = if west <= east {
        (west + east) * 0.5
    } else {
        normalize_lon(west + (east + 360.0 - west) * 0.5)
    };
    (lat, lon)
}

/// Bright Sky queries covering the German part of a bbox: `(lat, lon,
/// radius_m)` per tile, each radius reaching the tile's farthest corner.
/// Tiling only the DE box intersected with the bbox (~30 tiles at 2°)
/// avoids the corner pockets and dead off-Germany discs a whole-Europe
/// tiling produced; border-cell discs still return near-border synop rows
/// inside the bbox.
/// Tiles are aligned to a global grid so panning reuses cached neighbours.
fn tile_queries(north: f64, south: f64, west: f64, east: f64) -> Vec<(f64, f64, u32)> {
    if ![north, south, west, east].iter().all(|v| v.is_finite()) {
        return Vec::new();
    }
    let lat_lo = south.min(north).clamp(-90.0, 90.0).max(DE_LAT.0);
    let lat_hi = south.max(north).clamp(-90.0, 90.0).min(DE_LAT.1);
    if lat_hi < lat_lo {
        return Vec::new();
    }
    // A dateline-wrapped viewport has two longitude ranges; both can touch
    // Germany (e.g. west=170..-180 plus -180..east=7 includes 5.8..7).
    let lon_segments: Vec<(f64, f64)> = if west <= east {
        vec![(west, east)]
    } else {
        vec![(west, 180.0), (-180.0, east)]
    };
    let tile = TILE_DEG;
    let span = |lo: f64, hi: f64| -> (i64, i64) {
        let first = (lo / tile).floor() as i64;
        let last = (((hi - 1e-9) / tile).floor() as i64).max(first);
        (first, last)
    };
    let (la0, la1) = span(lat_lo, lat_hi);
    let mut lon_cells: Vec<i64> = Vec::new();
    for (seg_lo, seg_hi) in lon_segments {
        let lon_lo = seg_lo.max(DE_LON.0);
        let lon_hi = seg_hi.min(DE_LON.1);
        if lon_hi < lon_lo {
            continue;
        }
        let (lo0, lo1) = span(lon_lo, lon_hi);
        for lo in lo0..=lo1 {
            if !lon_cells.contains(&lo) {
                lon_cells.push(lo);
            }
        }
    }
    if lon_cells.is_empty() {
        return Vec::new();
    }
    lon_cells.sort_unstable();
    let mut out = Vec::new();
    for la in la0..=la1 {
        // Centre/radius from the *unclipped* grid cell, so the cache key in
        // `brightsky_tile` is stable per cell while panning (a bbox-clipped
        // centre would change on every edge move). The disc then also
        // covers the clipped part of the cell.
        let cell_lat_lo = la as f64 * tile;
        let cell_lat_hi = (la + 1) as f64 * tile;
        for &lo in &lon_cells {
            let cell_lon_lo = lo as f64 * tile;
            let cell_lon_hi = (lo + 1) as f64 * tile;
            let c_lat = (cell_lat_lo + cell_lat_hi) * 0.5;
            let c_lon = (cell_lon_lo + cell_lon_hi) * 0.5;
            let radius_km = [
                (cell_lat_lo, cell_lon_lo),
                (cell_lat_lo, cell_lon_hi),
                (cell_lat_hi, cell_lon_lo),
                (cell_lat_hi, cell_lon_hi),
            ]
            .iter()
            .map(|&(la_c, lo_c)| distance_km(c_lat, c_lon, la_c, lo_c))
            .fold(0.0_f64, f64::max);
            let radius_m = (radius_km * 1000.0).round() as u32;
            out.push((c_lat, normalize_lon(c_lon), radius_m));
        }
    }
    out
}

/// Per-tile Bright Sky `/sources` markers, cached for an hour so panning
/// reuses tiles instead of re-downloading ~1 MB per move. Fetches check the
/// Bright Sky breaker (10 s timeout) in `api::brightsky_get` but do not open
/// it: one slow tile must not knock DWD weather/alerts onto Open-Meteo.
type SourcesCache = HashMap<(i64, i64, u32), (Instant, Vec<StationMarker>)>;
static SOURCES_CACHE: LazyLock<Mutex<SourcesCache>> = LazyLock::new(|| Mutex::new(HashMap::new()));
/// Separate cooldown for the station-tile path: a stalled `/sources` must
/// fail fast on later tiles/pans without disturbing weather/alerts.
const SOURCES_BACKOFF_SECS: u64 = 60;
static SOURCES_DOWN_UNTIL: LazyLock<Mutex<Option<Instant>>> = LazyLock::new(|| Mutex::new(None));

fn sources_backoff_active() -> bool {
    SOURCES_DOWN_UNTIL
        .lock()
        .ok()
        .and_then(|guard| *guard)
        .is_some_and(|until| Instant::now() < until)
}

/// Clear the station-sources cooldown (manual provider refresh).
pub(crate) fn reset_station_sources_backoff() {
    if let Ok(mut guard) = SOURCES_DOWN_UNTIL.lock() {
        *guard = None;
    }
    PROVIDER_FAILURES.lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

fn provider_failure(provider: ProviderId) -> Option<String> {
    let now = Instant::now();
    let mut failures = PROVIDER_FAILURES.lock().unwrap_or_else(|e| e.into_inner());
    match failures.get(&provider) {
        Some((until, error)) if now < *until => Some(error.clone()),
        Some(_) => {
            failures.remove(&provider);
            None
        }
        None => None,
    }
}

fn record_provider_failure(provider: ProviderId, error: &str) {
    PROVIDER_FAILURES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            provider,
            (Instant::now() + STATION_PROVIDER_BACKOFF, error.to_string()),
        );
}

fn clear_provider_failure(provider: ProviderId) {
    PROVIDER_FAILURES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&provider);
}

fn trip_sources_backoff() {
    if let Ok(mut guard) = SOURCES_DOWN_UNTIL.lock() {
        *guard = Some(Instant::now() + Duration::from_secs(SOURCES_BACKOFF_SECS));
    }
}

fn parse_brightsky_tile(body: &str) -> ApiResult<Vec<StationMarker>> {
    match parse_brightsky_sources(body) {
        Ok(markers) => Ok(markers),
        Err(e) => {
            // A malformed answer would otherwise re-download on every pan.
            trip_sources_backoff();
            Err(e)
        }
    }
}

fn fetch_brightsky_tile_body(base: &str, lat: f64, lon: f64, radius_m: u32) -> ApiResult<String> {
    match crate::api::brightsky_get(
        base,
        "/sources",
        &[
            ("lat", format!("{lat:.3}")),
            ("lon", format!("{lon:.3}")),
            ("max_dist", radius_m.to_string()),
        ],
        MAX_SOURCE_BYTES,
    ) {
        Ok(body) => Ok(body),
        Err(crate::api::BrightskyGetError::BreakerOpen) => {
            // The weather breaker rejected locally; do not extend that outage
            // into the station-sources cooldown.
            Err("request failed: brightsky backoff active".into())
        }
        Err(crate::api::BrightskyGetError::Request(e)) => {
            trip_sources_backoff();
            Err(e)
        }
    }
}

fn brightsky_tile(lat: f64, lon: f64, radius_m: u32) -> ApiResult<Vec<StationMarker>> {
    let key = (
        (lat * 1000.0).round() as i64,
        (lon * 1000.0).round() as i64,
        radius_m,
    );
    if let Ok(cache) = SOURCES_CACHE.lock()
        && let Some((at, markers)) = cache.get(&key)
            && at.elapsed() < SOURCES_TTL {
                return Ok(markers.clone());
            }
    if sources_backoff_active() {
        return Err("request failed: station sources backoff active".into());
    }
    let body = fetch_brightsky_tile_body(crate::api::BASE, lat, lon, radius_m)?;
    let markers = parse_brightsky_tile(&body)?;
    if let Ok(mut cache) = SOURCES_CACHE.lock() {
        cache.retain(|_, (at, _)| at.elapsed() < SOURCES_TTL);
        cache.insert(key, (Instant::now(), markers.clone()));
    }
    Ok(markers)
}

/// Merge per-tile/per-provider fetch results. A failed batch (e.g. breaker
/// open) must not discard the others; only when every batch failed does the
/// first error surface. `dedup` collapses overlapping Bright Sky tiles by
/// station id and proximity (see `ProximityDedup`).
fn merge_results(
    results: Vec<ApiResult<Vec<StationMarker>>>,
    dedup: bool,
) -> ApiResult<Vec<StationMarker>> {
    let mut seen = ProximityDedup::default();
    let mut out = Vec::new();
    let mut first_err: Option<String> = None;
    let mut any_ok = false;
    for result in results {
        match result {
            Ok(markers) => {
                any_ok = true;
                for m in markers {
                    if dedup && seen.is_duplicate(&m) {
                        continue;
                    }
                    out.push(m);
                }
            }
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
    }
    if !any_ok
        && let Some(e) = first_err {
            return Err(e);
        }
    Ok(out)
}

fn fetch_brightsky(north: f64, south: f64, west: f64, east: f64) -> ApiResult<Vec<StationMarker>> {
    // Tiles download concurrently (6 workers, like the radar providers);
    // a Germany-sized viewport is ~25 tiles, far too slow one by one.
    let tiles = tile_queries(north, south, west, east);
    let results = crate::provider::map_ordered(&tiles, 6, |&(lat, lon, radius_m)| {
        brightsky_tile(lat, lon, radius_m)
    });
    let markers = merge_results(results, true)?;
    Ok(drop_other_provider_owned(markers))
}

/// Bright Sky also lists nearby foreign stations (e.g. Swedish/Finnish rows
/// near the border); the local provider adapters own those, so drop Bright
/// Sky rows resolving to another wired station provider to avoid duplicate
/// pins. Rows resolving to a provider without station markers stay.
fn drop_other_provider_owned(mut markers: Vec<StationMarker>) -> Vec<StationMarker> {
    markers.retain(|m| {
        let provider = crate::provider::resolve(m.lat, m.lon);
        provider == ProviderId::Dwd || !crate::provider::capabilities(provider).station
    });
    markers
}

/// Every station provider wired into `fetch_in_bbox_with_providers`.
fn is_wired_station_provider(provider: ProviderId) -> bool {
    crate::provider::capabilities(provider).station
}

/// Station providers covering a bbox: every provider country bbox that
/// overlaps the viewport is included (so a coarsened grid can never step over
/// a whole country), plus providers resolved from a sampled grid over the box
/// (centre, corners, edge midpoints and <=2° points capped at `MAX_TILES`)
/// for border/coastal tolerance cases.
fn providers_in_bbox(north: f64, south: f64, west: f64, east: f64) -> Vec<ProviderId> {
    if ![north, south, west, east].iter().all(|v| v.is_finite())
        || !(-180.0..=180.0).contains(&west)
        || !(-180.0..=180.0).contains(&east)
    {
        return Vec::new();
    }
    let (centre_lat, centre_lon) = bbox_centre(north, south, west, east);
    let lat_lo = south.min(north).clamp(-90.0, 90.0);
    let lat_hi = south.max(north).clamp(-90.0, 90.0);
    let lon_lo = west;
    let lon_hi = if west <= east { east } else { east + 360.0 };
    let mut out: Vec<ProviderId> = Vec::new();
    for region in crate::provider::geo_regions::countries() {
        let provider = crate::provider::geo::provider_for(&region.code);
        if !is_wired_station_provider(provider) {
            continue;
        }
        let (r_lat_lo, r_lon_lo, r_lat_hi, r_lon_hi) = region.bbox;
        let lat_overlaps = lat_lo <= r_lat_hi && lat_hi >= r_lat_lo;
        let lon_overlaps = if west <= east {
            west <= r_lon_hi && east >= r_lon_lo
        } else {
            // Wrapped viewport: [west, 180] U [-180, east].
            west <= r_lon_hi || east >= r_lon_lo
        };
        let island_boxes = match provider {
            ProviderId::Smhi => SMHI_ISLAND_BOXES,
            ProviderId::Fmi => FMI_ISLAND_BOXES,
            _ => &[],
        };
        // The rectangular country bbox includes neighbours; require a ring
        // vertex in view. Small island boxes cover wired stations outside
        // the 1:50m rings.
        let vertex_inside = region
            .rings
            .iter()
            .flatten()
            .any(|&(lat, lon)| point_in_bbox(lat, lon, north, south, west, east));
        let island_overlap = island_boxes
            .iter()
            .any(|&b| overlaps_box(north, south, west, east, b));
        if ((lat_overlaps && lon_overlaps && vertex_inside) || island_overlap)
            && !out.contains(&provider)
        {
            out.push(provider);
        }
    }
    let consider = |lat: f64, lon: f64, out: &mut Vec<ProviderId>| {
        let provider = crate::provider::resolve(lat, lon);
        if is_wired_station_provider(provider) && !out.contains(&provider) {
            out.push(provider);
        }
    };
    for lat in [lat_lo, centre_lat, lat_hi] {
        for lon in [west, centre_lon, east] {
            consider(lat, lon, &mut out);
        }
    }
    let mut step = TILE_DEG;
    loop {
        let rows = ((lat_hi - lat_lo) / step).ceil() as i64 + 1;
        let cols = ((lon_hi - lon_lo) / step).ceil() as i64 + 1;
        if rows * cols <= MAX_TILES as i64 || step > 720.0 {
            let mut lat = lat_lo;
            while lat <= lat_hi + 1e-9 {
                let mut lon = lon_lo;
                while lon <= lon_hi + 1e-9 {
                    consider(lat.min(lat_hi), normalize_lon(lon), &mut out);
                    lon += step;
                }
                lat += step;
            }
            break;
        }
        step *= 2.0;
    }
    out
}

fn fetch_provider_stations(
    provider: ProviderId,
    north: f64,
    south: f64,
    west: f64,
    east: f64,
) -> ApiResult<Vec<StationMarker>> {
    match provider.spec().station_markers {
        StationMarkersHandler::None => Ok(Vec::new()),
        StationMarkersHandler::DwdBrightSky => fetch_brightsky(north, south, west, east),
        StationMarkersHandler::National(handler) => handler(),
        StationMarkersHandler::Bbox(handler) => handler(north, south, west, east),
    }
}

fn fetch_in_bbox_with_providers(
    north: f64,
    south: f64,
    west: f64,
    east: f64,
) -> ApiResult<(Vec<StationMarker>, Vec<ProviderId>)> {
    if ![north, south, west, east].iter().all(|v| v.is_finite()) {
        return Ok((Vec::new(), Vec::new()));
    }
    // Providers fetch concurrently with a per-provider HTTP deadline. A slow
    // provider times out on its own instead of holding back the others, and a
    // failed provider is backed off briefly so panning retries fast.
    let providers = providers_in_bbox(north, south, west, east);
    let results = crate::provider::map_ordered(&providers, providers.len().min(8), |&provider| {
        if let Some(error) = provider_failure(provider) {
            return Err(error);
        }
        let result = crate::api::with_http_deadline(STATION_PROVIDER_TIMEOUT, || {
            fetch_provider_stations(provider, north, south, west, east)
        });
        match &result {
            Ok(_) => clear_provider_failure(provider),
            Err(error) => record_provider_failure(provider, error),
        }
        result
    });
    let mut used = Vec::new();
    for (provider, result) in providers.iter().zip(results.iter()) {
        if let Ok(markers) = result
            && markers
                .iter()
                .any(|m| point_in_bbox(m.lat, m.lon, north, south, west, east))
            {
                used.push(*provider);
            }
    }
    let raw = merge_results(results, false)?;
    Ok((filter_bbox(&raw, north, south, west, east), used))
}

/// Fetch station markers inside a viewport bounding box. Providers are
/// resolved from the viewport itself (sampled across the box), so panning
/// outside the home-place region still queries every wired provider that
/// owns part of the view.
pub fn fetch_in_bbox(
    north: f64,
    south: f64,
    west: f64,
    east: f64,
) -> ApiResult<Vec<StationMarker>> {
    fetch_in_bbox_with_providers(north, south, west, east).map(|(markers, _)| markers)
}

/// Convenience helper combining viewport fetch and zoom-aware clustering.
pub fn fetch_clusters(
    north: f64,
    south: f64,
    west: f64,
    east: f64,
    zoom: f64,
) -> ApiResult<Vec<StationCluster>> {
    fetch_clusters_with_providers(north, south, west, east, zoom).map(|(clusters, _)| clusters)
}

/// Like `fetch_clusters`, also returning the wired providers that actually
/// contributed markers inside the viewport (for attribution).
pub fn fetch_clusters_with_providers(
    north: f64,
    south: f64,
    west: f64,
    east: f64,
    zoom: f64,
) -> ApiResult<(Vec<StationCluster>, Vec<ProviderId>)> {
    let (markers, providers) = fetch_in_bbox_with_providers(north, south, west, east)?;
    Ok((cluster(&markers, cell_size_deg(zoom), MAX_CLUSTERS), providers))
}

/// Primary attribution credit for each contributing provider (the extra
/// sources in `provider::attribution`, e.g. NINA warning data, do not apply
/// to station markers).
pub fn provider_credits(providers: &[ProviderId]) -> Vec<(&'static str, &'static str)> {
    providers
        .iter()
        .filter_map(|p| crate::provider::attribution(*p).into_iter().next())
        .collect()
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
        let alex = stations.iter().find(|s| s.id == "00399").unwrap();
        assert_eq!(alex.name, "Berlin-Alexanderplatz");
        let dahlem = stations.iter().find(|s| s.id == "00403").unwrap();
        assert_eq!(dahlem.elevation_m, Some(51.0));
    }

    #[test]
    fn filters_clusters() {
        let stations = vec![
            StationMarker { id: "a".into(), name: "A".into(), lat: 52.51, lon: 13.41, elevation_m: Some(34.0) },
            StationMarker { id: "b".into(), name: "B".into(), lat: 52.53, lon: 13.43, elevation_m: None },
            StationMarker { id: "c".into(), name: "C".into(), lat: 48.14, lon: 11.58, elevation_m: None },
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
    }

    #[test]
    fn cluster_cap_coarsens_instead_of_dropping_regions() {
        let stations: Vec<StationMarker> = (0..400)
            .map(|i| {
                let lat = 47.0 + (i % 20) as f64 * 0.4;
                let lon = 6.0 + (i / 20) as f64 * 0.4;
                StationMarker {
                    id: format!("s{i}"),
                    name: format!("S{i}"),
                    lat,
                    lon,
                    elevation_m: None,
                }
            })
            .collect();
        let out = cluster(&stations, 0.25, 20);
        assert!(out.len() <= 20);
        assert_eq!(out.iter().map(|c| c.count).sum::<usize>(), stations.len());
        assert!(out.iter().any(|c| c.lat > 52.0), "northern stations dropped");
    }

    #[test]
    fn viewport_bounds_wrap_antimeridian_and_clamp_world_view() {
        let points = [
            (10.0, 170.0),
            (20.0, 175.0),
            (10.0, -175.0),
            (20.0, -170.0),
            (15.0, 177.5),
        ];
        let bounds = viewport_bounds_from_points(&points, 177.5, 0.05).unwrap();
        assert!((bounds.north - 20.05).abs() < 1e-9);
        assert!((bounds.south - 9.95).abs() < 1e-9);
        assert!(bounds.west > bounds.east, "dateline viewport must wrap: {bounds:?}");
        assert!((bounds.west - 169.95).abs() < 1e-9, "{}", bounds.west);
        assert!((bounds.east + 169.95).abs() < 1e-9, "{}", bounds.east);

        let narrow = [
            (10.0, 179.8),
            (20.0, -179.8),
            (10.0, -179.8),
            (20.0, 179.8),
            (15.0, 180.0),
        ];
        let bounds = viewport_bounds_from_points(&narrow, 180.0, 0.05).unwrap();
        assert!(bounds.west > bounds.east, "narrow dateline view must wrap: {bounds:?}");
        assert!((bounds.west - 179.75).abs() < 1e-9, "{}", bounds.west);
        assert!((bounds.east + 179.75).abs() < 1e-9, "{}", bounds.east);
    }

    #[test]
    fn viewport_bounds_wrap_narrow_view_at_full_raw_span() {
        let points = [
            (51.4996, 179.9996),
            (51.5004, -179.9996),
            (51.4996, -179.9996),
            (51.5004, 179.9996),
        ];
        let bounds = viewport_bounds_from_points(&points, 180.0, 0.05).unwrap();
        assert!(bounds.west > bounds.east, "dateline view must wrap: {bounds:?}");
        assert!((bounds.west - 179.9496).abs() < 1e-9, "{}", bounds.west);
        assert!((bounds.east + 179.9496).abs() < 1e-9, "{}", bounds.east);
    }

    #[test]
    fn viewport_bounds_use_full_world_for_full_raw_span() {
        let corners = [(-10.0, -180.0), (10.0, 180.0), (-10.0, 180.0), (10.0, -180.0)];
        for centre in [-123.1, 180.0] {
            let bounds = viewport_bounds_from_points(&corners, centre, 0.05).unwrap();
            assert_eq!((bounds.west, bounds.east), (-180.0, 180.0), "centre {centre}");
        }
        let unwrapped = [(-10.0, -280.0), (10.0, 280.0), (-10.0, 280.0), (10.0, -280.0)];
        let bounds = viewport_bounds_from_points(&unwrapped, 0.0, 0.05).unwrap();
        assert_eq!((bounds.west, bounds.east), (-180.0, 180.0));
    }

    #[test]
    fn viewport_bounds_use_full_world_for_wide_spans_and_clamp_latitude() {
        let world = [
            (-80.0, -180.0),
            (80.0, 180.0),
            (-80.0, 180.0),
            (80.0, -180.0),
            (0.0, 0.0),
        ];
        let bounds = viewport_bounds_from_points(&world, 0.0, 0.05).unwrap();
        assert_eq!((bounds.west, bounds.east), (-180.0, 180.0));

        // Span plus padding reaches 360 even though the raw span does not.
        let padded = [(-10.0, -170.0), (10.0, 170.0)];
        let bounds = viewport_bounds_from_points(&padded, 0.0, 10.0).unwrap();
        assert_eq!((bounds.west, bounds.east), (-180.0, 180.0));

        let polar = [(-89.9, 10.0), (89.9, 11.0)];
        let bounds = viewport_bounds_from_points(&polar, 10.5, 5.0).unwrap();
        assert_eq!(bounds.north, 90.0);
        assert_eq!(bounds.south, -90.0);
    }

    #[test]
    fn viewport_bounds_reject_invalid_inputs_and_skip_non_finite_points() {
        let point = [(10.0, 20.0)];
        assert_eq!(viewport_bounds_from_points(&[], 0.0, 0.05), None);
        assert_eq!(viewport_bounds_from_points(&point, f64::NAN, 0.05), None);
        assert_eq!(viewport_bounds_from_points(&point, f64::INFINITY, 0.05), None);
        assert_eq!(viewport_bounds_from_points(&point, 0.0, f64::NAN), None);
        assert_eq!(viewport_bounds_from_points(&point, 0.0, f64::INFINITY), None);
        assert_eq!(viewport_bounds_from_points(&point, 0.0, -0.1), None);
        assert_eq!(
            viewport_bounds_from_points(&[(f64::NAN, 10.0), (10.0, f64::NAN)], 0.0, 0.05),
            None,
        );

        let mixed = [
            (f64::NAN, 10.0),
            (10.0, f64::INFINITY),
            (20.0, 30.0),
        ];
        let bounds = viewport_bounds_from_points(&mixed, 30.0, 1.0).unwrap();
        assert_eq!(
            bounds,
            GeoBounds { north: 21.0, south: 19.0, west: 29.0, east: 31.0 },
        );
        assert_eq!(normalize_lon(190.0), -170.0);
        assert_eq!(normalize_lon(-190.0), 170.0);
    }

    #[test]
    fn bbox_handles_dateline_inverted_lat_and_nan() {
        let stations = vec![
            StationMarker { id: "e".into(), name: "E".into(), lat: 0.0, lon: 175.0, elevation_m: None },
            StationMarker { id: "w".into(), name: "W".into(), lat: 0.0, lon: -175.0, elevation_m: None },
            StationMarker { id: "m".into(), name: "M".into(), lat: 0.0, lon: 0.0, elevation_m: None },
            StationMarker { id: "n".into(), name: "N".into(), lat: 20.0, lon: 175.0, elevation_m: None },
        ];
        // Dateline wrap: +/-175 kept, lon 0 dropped.
        let wrapped = filter_bbox(&stations, 10.0, -10.0, 170.0, -170.0);
        assert_eq!(wrapped.len(), 2);
        // Inverted lat bounds are swapped, not emptied.
        let inverted = filter_bbox(&stations, -10.0, 10.0, -180.0, 180.0);
        assert_eq!(inverted.len(), 3);
        // NaN bound -> empty.
        assert!(filter_bbox(&stations, f64::NAN, -10.0, -180.0, 180.0).is_empty());
    }

    #[test]
    fn brightsky_dedup_without_dwd_id_and_blank_name_first() {
        // Two synop rows without `dwd_station_id` at the same coordinates are
        // one station; their per-row numeric ids must not keep both.
        let json = r#"{
            "sources": [
                {"id": 14499, "observation_type": "synop", "station_name": "Kleinmachnow", "lat": 52.4045, "lon": 13.2134},
                {"id": 173895, "observation_type": "current", "station_name": "Kleinmachnow", "lat": 52.4045, "lon": 13.2134}
            ]
        }"#;
        let stations = parse_brightsky_sources(json).unwrap();
        assert_eq!(stations.len(), 1);
        assert_eq!(stations[0].id, "52.4045,13.2134");

        // A blank-name row must not claim the id ahead of a named row.
        let json = r#"{
            "sources": [
                {"id": 9, "dwd_station_id": "00399", "observation_type": "synop", "station_name": "", "lat": 52.5205, "lon": 13.4101},
                {"id": 10, "dwd_station_id": "00399", "observation_type": "current", "station_name": "Berlin-Alexanderplatz", "lat": 52.5205, "lon": 13.4101}
            ]
        }"#;
        let stations = parse_brightsky_sources(json).unwrap();
        assert_eq!(stations.len(), 1);
        assert_eq!(stations[0].name, "Berlin-Alexanderplatz");
    }

    #[test]
    fn brightsky_stale_sources_are_skipped() {
        let fresh = chrono::Utc::now().to_rfc3339();
        // A retired row with the same station id must not claim the id and
        // hide the fresh row; a null last_record stays unknown.
        let json = format!(
            r#"{{
                "sources": [
                    {{"id": 1, "dwd_station_id": "01234", "observation_type": "synop", "station_name": "Rotenburg-Braach", "lat": 51.0031, "lon": 9.69885, "last_record": "2021-04-10T06:00:00+00:00"}},
                    {{"id": 2, "dwd_station_id": "01234", "observation_type": "current", "station_name": "Rotenburg-Braach", "lat": 51.0084, "lon": 9.68814, "last_record": "{fresh}"}},
                    {{"id": 3, "dwd_station_id": "09999", "observation_type": "synop", "station_name": "Unknown time", "lat": 50.5, "lon": 10.5, "last_record": null}}
                ]
            }}"#
        );
        let stations = parse_brightsky_sources(&json).unwrap();
        assert_eq!(stations.len(), 2);
        assert!(stations.iter().any(|s| s.name == "Rotenburg-Braach" && s.lat == 51.0084));
        assert!(stations.iter().any(|s| s.name == "Unknown time"));
    }

    #[test]
    fn brightsky_null_station_name_is_ignored() {
        let json = r#"{
            "sources": [
                {"id": 1, "dwd_station_id": "00399", "observation_type": "synop", "station_name": null, "lat": 52.5205, "lon": 13.4101},
                {"id": 2, "dwd_station_id": "00399", "observation_type": "current", "station_name": "Berlin-Alexanderplatz", "lat": 52.5205, "lon": 13.4101}
            ]
        }"#;
        let stations = parse_brightsky_sources(json).unwrap();
        assert_eq!(stations.len(), 1);
        assert_eq!(stations[0].name, "Berlin-Alexanderplatz");
    }

    #[test]
    fn brightsky_tiles_cover_large_bbox() {
        // Germany-sized viewport: tiled (not one disc), every corner within
        // some tile's radius.
        let tiles = tile_queries(55.0, 47.0, 6.0, 15.0);
        assert!(tiles.len() > 1 && tiles.len() <= MAX_TILES);
        for &(lat, lon) in &[(55.0, 6.0), (55.0, 15.0), (47.0, 6.0), (47.0, 15.0)] {
            assert!(
                tiles.iter().any(|&(c_lat, c_lon, r)| {
                    distance_km(lat, lon, c_lat, c_lon) * 1000.0 <= r as f64 + 1.0
                }),
                "corner {lat},{lon} uncovered"
            );
        }
        // Small viewport stays a single query.
        assert_eq!(tile_queries(52.53, 52.51, 13.40, 13.41).len(), 1);

        // Germany-plus-neighbours viewport stays at 2° tiles: the interior
        // grid point (52, 8) must be within some tile's radius.
        let tiles = tile_queries(56.0, 45.0, 4.0, 17.0);
        assert!(tiles.iter().any(|&(c_lat, c_lon, r)| {
            distance_km(52.0, 8.0, c_lat, c_lon) * 1000.0 <= r as f64 + 1.0
        }));
    }

    #[test]
    fn brightsky_near_identical_rows_collapse_by_proximity() {
        // Live Ronneburg-style rows: same station, coords metres apart in
        // the 4th decimal, no `dwd_station_id` -> one marker, not three.
        let json = r#"{
            "sources": [
                {"id": 1, "observation_type": "synop", "station_name": "Ronneburg-Huettenges", "lat": 50.2092, "lon": 9.0378},
                {"id": 2, "observation_type": "synop", "station_name": "Ronneburg-Huettenges", "lat": 50.2090, "lon": 9.03819},
                {"id": 3, "observation_type": "current", "station_name": "Ronneburg-Huettenges", "lat": 50.2091, "lon": 9.03821},
                {"id": 4, "observation_type": "synop", "station_name": "Far Away", "lat": 50.30, "lon": 9.04}
            ]
        }"#;
        let stations = parse_brightsky_sources(json).unwrap();
        assert_eq!(stations.len(), 2);
    }

    #[test]
    fn brightsky_tiles_cover_europe_bbox_german_stations_without_pockets() {
        // Europe-size viewport: tiles cover only DE intersect bbox (~30),
        // and German stations near former coarsened-tile corners are inside
        // some disc.
        let tiles = tile_queries(70.0, 35.0, -10.0, 40.0);
        assert!(!tiles.is_empty() && tiles.len() <= 40);
        for &(lat, lon) in &[(52.0087, 7.85195), (47.9625, 7.99834)] {
            assert!(
                tiles.iter().any(|&(c_lat, c_lon, r)| {
                    distance_km(lat, lon, c_lat, c_lon) * 1000.0 <= r as f64 + 1.0
                }),
                "station {lat},{lon} uncovered"
            );
        }
        // No tiles at all when the bbox misses Germany.
        assert!(tile_queries(59.0, 56.0, 8.0, 20.0).is_empty());
    }

    #[test]
    fn tile_cache_keys_are_stable_across_pans() {
        // The unclipped-cell centre (53, 9) with the same radius appears in
        // both viewports; bbox-clipped centres would differ after the pan.
        let shared = |tiles: &[(f64, f64, u32)]| {
            tiles
                .iter()
                .find(|&&(lat, lon, _)| lat == 53.0 && lon == 9.0)
                .copied()
        };
        let a = tile_queries(55.0, 47.0, 6.0, 15.0);
        let b = tile_queries(55.5, 47.5, 6.5, 15.5);
        assert!(shared(&a).is_some());
        assert_eq!(shared(&a), shared(&b));
    }

    #[test]
    fn smhi_fmi_owned_brightsky_rows_are_dropped() {
        let marker = |id: &str, lat: f64, lon: f64| StationMarker {
            id: id.into(),
            name: id.into(),
            lat,
            lon,
            elevation_m: None,
        };
        let kept = drop_other_provider_owned(vec![
            marker("berlin", 52.52, 13.405),
            marker("visby", 57.67, 18.35),    // SMHI-owned
            marker("helsinki", 60.32, 24.97), // FMI-owned
            marker("vienna", 48.21, 16.37),   // GeoSphere-owned
        ]);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, "berlin");
    }

    #[test]
    fn high_zoom_tiers_split_close_stations() {
        // ~800 m apart: merged at the old zoom>=11 cell, split by zoom 16.
        let stations = vec![
            StationMarker { id: "a".into(), name: "A".into(), lat: 52.0, lon: 13.0, elevation_m: None },
            StationMarker { id: "b".into(), name: "B".into(), lat: 52.0072, lon: 13.0, elevation_m: None },
        ];
        let split = cluster(&stations, cell_size_deg(16.0), 10);
        assert_eq!(split.len(), 2);
        assert!(split.iter().all(|c| c.count == 1 && c.station.is_some()));

        // ~30 m apart: still split at zoom 20 (tiers continue past 15).
        let close = vec![
            StationMarker { id: "a".into(), name: "A".into(), lat: 52.0, lon: 13.0, elevation_m: None },
            StationMarker { id: "b".into(), name: "B".into(), lat: 52.00027, lon: 13.0, elevation_m: None },
        ];
        assert_eq!(cluster(&close, cell_size_deg(20.0), 10).len(), 2);
    }

    #[test]
    fn providers_sampled_across_bbox_cover_border_viewports() {
        // Centre (52.5, 6.0) is in the Netherlands (KNMI, unwired), but the
        // eastern half is Germany: DWD must still be sampled via the corners.
        assert!(providers_in_bbox(54.0, 51.0, 3.0, 9.0).contains(&ProviderId::Dwd));
        // Centre (54, 16) is open Baltic Sea; the south-west corner/coast
        // samples still reach DWD.
        assert!(providers_in_bbox(55.0, 53.0, 13.0, 19.0).contains(&ProviderId::Dwd));
        // Large northern-Europe viewport: the fixed 3x3 samples never land
        // in Germany, but grid sampling must find DWD (Dresden/Görlitz are
        // inside this box).
        assert!(providers_in_bbox(58.2, 50.2, 13.55, 25.55).contains(&ProviderId::Dwd));
    }

    #[test]
    fn providers_cover_whole_world_and_full_longitude_viewports() {
        // The capped sampling grid coarsens to 32 degrees at world scale and
        // steps over all three wired countries; the country bbox overlap
        // must still include them.
        let world = providers_in_bbox(85.0, -85.0, -180.0, 180.0);
        assert!(world.contains(&ProviderId::Dwd));
        assert!(world.contains(&ProviderId::Smhi));
        assert!(world.contains(&ProviderId::Fmi));
        assert!(available_in_bbox(85.0, -85.0, -180.0, 180.0));

        // Full-longitude band at 47-50N contains Germany; the old grid only
        // sampled lat 47, outside the German ring.
        assert!(providers_in_bbox(50.0, 47.0, -180.0, 180.0).contains(&ProviderId::Dwd));
    }

    #[test]
    fn island_stations_keep_their_provider_available() {
        // Åland (FMI Jomala/Mariehamn) is outside the mainland Finland ring.
        assert!(providers_in_bbox(60.3, 60.0, 19.5, 20.2).contains(&ProviderId::Fmi));
        assert!(available_in_bbox(60.3, 60.0, 19.5, 20.2));
        // Landsort (SMHI) is offshore outside the Sweden ring.
        assert!(providers_in_bbox(58.9, 58.6, 17.6, 18.1).contains(&ProviderId::Smhi));
        assert!(available_in_bbox(58.9, 58.6, 17.6, 18.1));
        // Oslo (MetNo has no station markers) stays unavailable; Copenhagen
        // is covered by the wired DMI network.
        assert!(!available_in_bbox(60.1, 59.8, 10.9, 11.2));
        assert!(!providers_in_bbox(60.1, 59.8, 10.9, 11.2).contains(&ProviderId::Smhi));
        assert!(available_in_bbox(55.8, 55.6, 12.4, 12.6));
        assert!(providers_in_bbox(55.8, 55.6, 12.4, 12.6).contains(&ProviderId::Dmi));
    }

    #[test]
    fn failed_station_provider_is_backed_off_until_expiry_or_reset() {
        let provider = ProviderId::Bmkg;
        clear_provider_failure(provider);
        assert!(provider_failure(provider).is_none());
        record_provider_failure(provider, "timed out");
        assert_eq!(provider_failure(provider).as_deref(), Some("timed out"));
        PROVIDER_FAILURES.lock().unwrap().insert(
            provider,
            (Instant::now() - Duration::from_secs(1), "expired".into()),
        );
        assert!(provider_failure(provider).is_none());
        record_provider_failure(provider, "again");
        clear_provider_failure(provider);
        assert!(provider_failure(provider).is_none());
    }

    #[test]
    fn merge_results_keeps_successes_and_surfaces_first_error_on_all_fail() {
        let marker = |id: &str| StationMarker {
            id: id.into(),
            name: id.into(),
            lat: 52.0,
            lon: 13.0,
            elevation_m: None,
        };
        // Partial failure keeps the successes (no dedup requested here).
        let merged = merge_results(
            vec![Err("tile down".into()), Ok(vec![marker("a")]), Ok(vec![marker("a")])],
            false,
        )
        .unwrap();
        assert_eq!(merged.len(), 2);
        // With dedup, overlapping tiles collapse by id/proximity.
        let merged = merge_results(
            vec![Ok(vec![marker("a")]), Err("tile down".into()), Ok(vec![marker("a")])],
            true,
        )
        .unwrap();
        assert_eq!(merged.len(), 1);
        // All failed -> the first error, not an empty success.
        assert_eq!(
            merge_results(vec![Err("first".into()), Err("second".into())], true).unwrap_err(),
            "first"
        );
        // No batches at all -> empty success.
        assert!(merge_results(vec![], true).unwrap().is_empty());
    }

    #[test]
    fn availability_in_bbox_uses_the_same_sampling_as_the_fetch() {
        // Full DE viewport: available regardless of the home place.
        assert!(available_in_bbox(55.1, 47.2, 5.8, 15.1));
        // Central France (Open-Meteo fallback): no station markers.
        assert!(!available_in_bbox(47.5, 47.0, 2.0, 2.5));
        // DE/NL border viewport: available for the DWD part.
        assert!(available_in_bbox(54.0, 52.0, 4.0, 8.0));
        // Non-finite bounds: same as fetch_in_bbox returning empty.
        assert!(!available_in_bbox(f64::NAN, 52.0, 4.0, 8.0));
        // Prague is covered by CHMI now; central France (Open-Meteo) is
        // still outside any station network.
        assert!(available_in_bbox(50.2, 50.0, 14.2, 14.6));
        assert!(providers_in_bbox(50.2, 50.0, 14.2, 14.6).contains(&ProviderId::Chmi));
        assert!(!available_in_bbox(47.5, 47.0, 2.0, 2.5));
    }

    #[test]
    fn wrapped_viewport_tiles_cover_visible_german_strip() {
        // west=170 -> -180 -> east=7 includes the German strip 5.8..7.
        let tiles = tile_queries(55.1, 47.2, 170.0, 7.0);
        assert!(!tiles.is_empty());
        let (lat, lon) = (50.0, 6.5);
        assert!(tiles.iter().any(|&(c_lat, c_lon, r)| {
            distance_km(lat, lon, c_lat, c_lon) * 1000.0 <= r as f64 + 1.0
        }));
        assert!(available_in_bbox(55.1, 47.2, 170.0, 7.0));
    }

    #[test]
    fn sources_backoff_trips_on_parse_failure_and_fails_tiles_fast() {
        let _guard = crate::api::BREAKER_TEST_LOCK.lock().unwrap();
        crate::api::reset_brightsky_backoff();
        *SOURCES_DOWN_UNTIL.lock().unwrap() = None;
        assert!(parse_brightsky_tile("not json").is_err());
        assert!(sources_backoff_active());
        let started = Instant::now();
        let err = brightsky_tile(53.0, 9.0, 100_000);
        let elapsed = started.elapsed();
        *SOURCES_DOWN_UNTIL.lock().unwrap() = None;
        let err = err.unwrap_err();
        assert!(err.contains("backoff"), "{err}");
        assert!(elapsed < Duration::from_secs(1));
        assert!(!sources_backoff_active());

        // A real request failure trips the sources cooldown but must leave
        // the weather breaker closed; manual reset clears both.
        let err = fetch_brightsky_tile_body("http://127.0.0.1:1", 53.0, 9.0, 100_000);
        let sources_down = sources_backoff_active();
        let weather_down = crate::api::brightsky_is_down();
        crate::api::reset_brightsky_backoff();
        let cleared = !sources_backoff_active();
        assert!(err.is_err());
        assert!(sources_down);
        assert!(!weather_down);
        assert!(cleared);

        // A successful weather call clears only the weather breaker, never
        // the separate station-sources cooldown.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                use std::io::{Read, Write};
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    if stream.read(&mut byte).unwrap_or(0) == 0 { break; }
                    head.push(byte[0]);
                }
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                );
            }
        });
        trip_sources_backoff();
        let weather_ok = crate::api::brightsky_call(
            &format!("http://{addr}"),
            "/weather",
            &[],
            1024,
            Duration::from_secs(2),
        );
        let sources_still_down = sources_backoff_active();
        crate::api::reset_brightsky_backoff();
        assert!(weather_ok.is_ok());
        assert!(sources_still_down, "weather success cleared the sources cooldown");
    }

    #[test]
    fn all_station_capable_providers_are_wired() {
        let providers = [
            ProviderId::Dwd, ProviderId::GeoSphere, ProviderId::Smhi, ProviderId::Nws,
            ProviderId::Eccc, ProviderId::Dmi, ProviderId::Fmi, ProviderId::MeteoSwiss,
            ProviderId::MetEireann, ProviderId::Imgw, ProviderId::Lhmt, ProviderId::MeteoLux,
            ProviderId::Hko, ProviderId::Nea, ProviderId::Chmi, ProviderId::Dhmz,
            ProviderId::Arso, ProviderId::Imo, ProviderId::Rmi, ProviderId::Ilmateenistus,
            ProviderId::Anm, ProviderId::Dpc, ProviderId::Jma, ProviderId::Ipma,
            ProviderId::Lvgmc,
        ];
        for provider in providers {
            assert!(crate::provider::capabilities(provider).station, "{provider:?}");
            assert!(is_wired_station_provider(provider), "{provider:?}");
        }
        // A few capital-city viewports resolve to the expected wired network.
        assert!(providers_in_bbox(48.4, 48.0, 16.1, 16.6).contains(&ProviderId::GeoSphere));
        assert!(providers_in_bbox(46.0, 45.6, 14.3, 14.8).contains(&ProviderId::Arso));
        assert!(providers_in_bbox(1.5, 1.2, 103.6, 104.0).contains(&ProviderId::Nea));
        assert!(providers_in_bbox(23.0, 22.0, 113.8, 114.5).contains(&ProviderId::Hko));
        assert!(providers_in_bbox(49.7, 49.4, 6.0, 6.4).contains(&ProviderId::MeteoLux));
        assert!(providers_in_bbox(44.0, 43.6, -79.8, -79.2).contains(&ProviderId::Eccc));
        assert!(providers_in_bbox(41.0, 40.5, -74.5, -73.5).contains(&ProviderId::Nws));
    }

    #[test]
    fn provider_credits_use_only_the_primary_source() {
        let credits = provider_credits(&[ProviderId::Dwd, ProviderId::Smhi, ProviderId::Fmi]);
        assert_eq!(credits.len(), 3);
        assert!(credits[0].0.contains("Bright Sky"));
        assert!(credits.iter().all(|(name, _)| !name.contains("NINA")));
        assert!(credits[1].0.contains("SMHI"));
        assert!(credits[2].0.contains("FMI"));
    }

    #[test]
    fn huge_finite_bounds_return_fast_and_empty() {
        let started = Instant::now();
        assert!(!available_in_bbox(10.0, 0.0, -1e18, 1e18));
        assert!(providers_in_bbox(10.0, 0.0, -1e300, 1e300).is_empty());
        assert!(fetch_in_bbox(10.0, 0.0, -1e18, 1e18).unwrap().is_empty());
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn brightsky_representative_is_stable_across_query_order() {
        let synop = r#"{"id": 1, "dwd_station_id": "05097", "observation_type": "synop", "station_name": "Tribsees", "lat": 54.0654, "lon": 12.7655}"#;
        let current = r#"{"id": 2, "dwd_station_id": "05097", "observation_type": "current", "station_name": "TRIBSEES", "lat": 54.08, "lon": 12.78}"#;
        let a = parse_brightsky_sources(&format!(r#"{{"sources": [{synop}, {current}]}}"#)).unwrap();
        let b = parse_brightsky_sources(&format!(r#"{{"sources": [{current}, {synop}]}}"#)).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].name, "Tribsees");
        assert_eq!(a[0].lat, 54.0654);
    }

    #[test]
    fn brightsky_wmo_station_id_dedups_rows_kilometres_apart() {
        let json = r#"{
            "sources": [
                {"id": 1, "wmo_station_id": "U506", "observation_type": "current", "station_name": "Freudenstadt-Kniebis", "lat": 48.4652, "lon": 8.3026},
                {"id": 2, "wmo_station_id": "U506", "observation_type": "synop", "station_name": "Freudenstadt-Kniebis", "lat": 48.4720, "lon": 8.30497}
            ]
        }"#;
        let stations = parse_brightsky_sources(json).unwrap();
        assert_eq!(stations.len(), 1);
        assert_eq!(stations[0].id, "wmo:U506");
        assert_eq!(stations[0].lat, 48.4720);
    }

    #[test]
    fn cluster_wraps_antimeridian_cells_and_centroid() {
        let a = StationMarker { id: "a".into(), name: "A".into(), lat: 0.0, lon: 180.0, elevation_m: None };
        let b = StationMarker { id: "b".into(), name: "B".into(), lat: 0.0, lon: -180.0, elevation_m: None };
        let wrapped = cluster(&[a, b], 0.01, 10);
        assert_eq!(wrapped.len(), 1);
        assert_eq!(wrapped[0].count, 2);

        // Straddling ±180 in one coarse cell: centroid stays at the antimeridian.
        let c = StationMarker { id: "c".into(), name: "C".into(), lat: 0.0, lon: 179.9, elevation_m: None };
        let d = StationMarker { id: "d".into(), name: "D".into(), lat: 0.0, lon: -179.9, elevation_m: None };
        let merged = cluster(&[c, d], 360.0, 10);
        assert_eq!(merged.len(), 1);
        assert!(merged[0].lon.abs() > 179.0, "{}", merged[0].lon);
    }
}
