//! Optional raster map layers from a provider WMS (DWD GeoServer, ECCC GeoMet).
//! Only providers whose WMS serves finished PNGs without an API key are exposed;
//! the frontends draw the image georeferenced over the map.
//!
//! Verified live GetCapabilities endpoints:
//! - DWD (`maps.dwd.de/geoserver/dwd/wms`): satellite composite + ICON global
//!   temperature (`Icon_reg025_fd_sl_T2M`), wind barbs (`Icon_reg025_fd_sl_UV10M`),
//!   and 3-hourly precipitation (`Icon_reg025_fd_sl_TOTPREC03H`).
//! - ECCC (`geo.weather.gc.ca/geomet`): HRDPS continental temperature, wind, and
//!   precipitation (`HRDPS.CONTINENTAL_TT` / `_UU` / `_PR`, +48 h).
//! - FMI (`openwms.fmi.fi`) only exposes radar layers in GetCapabilities, and
//!   KNMI shares an anonymous rate-limited quota endpoint, so neither is enabled here.

use crate::api::{get_bytes_url, parse_ts, ApiResult};
use crate::provider::ProviderId;
use chrono::{DateTime, Duration, FixedOffset, Timelike, Utc};
use std::collections::HashSet;

/// What a raster map layer displays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapLayerKind {
    Satellite,
    Temperature,
    Wind,
    Precipitation,
}

/// How a layer's legend should be rendered by the frontends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapLayerLegendStyle {
    /// Stepped or continuous quantitative color scale (`stops` non-empty).
    ColorScale,
    /// Monochrome WMO wind barbs (calm circle, 5/10 kt barbs, 50 kt pennant).
    WindBarbs,
    /// Colored wind arrows whose speed buckets are listed in `stops`.
    WindArrows,
    /// Qualitative layer with no quantitative color stops (e.g. satellite RGB).
    Qualitative,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegendStop {
    pub color_hex: &'static str,
    /// Short tick label shown below this color band; empty for unlabeled bands.
    pub label: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapLayerLegend {
    pub style: MapLayerLegendStyle,
    /// Unit appended to the layer title and shown in the legend header.
    pub unit: &'static str,
    /// Translation key for the temporal reference of the layer.
    pub period_key: &'static str,
    /// Translation key explaining what the layer and its colors/symbols mean.
    pub description_key: &'static str,
    pub stops: &'static [LegendStop],
}

/// Format a legend tick label for the active locale (only decimal points
/// appear in the WMS-derived labels).
pub fn legend_label(label: &str, decimal_comma: bool) -> String {
    if decimal_comma {
        label.replace('.', ",")
    } else {
        label.to_string()
    }
}

/// One selectable raster overlay layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapLayer {
    pub id: &'static str,
    /// Translation key for the layer toggle.
    pub title_key: &'static str,
    pub attribution: &'static str,
    /// Semantic layer kind, used for icons and menu grouping.
    pub kind: MapLayerKind,
    /// Verified legend metadata (units and colors match the active WMS style).
    pub legend: MapLayerLegend,
    endpoint: &'static str,
    layer: &'static str,
    style: &'static str,
    /// DWD's wind-barb style renders sparsely in EPSG:4326; request Mercator
    /// tiles for it so the whole grid is populated.
    mercator_bbox: bool,
    /// Whether the layer accepts an ISO-8601 UTC `TIME` parameter.
    pub supports_time: bool,
    /// Forecast step interval in hours (0 for static layers).
    pub step_hours: u32,
    /// Maximum guaranteed forecast horizon from `now` in hours (accounts for
    /// run lag and shorter intermediate runs; 0 for static layers).
    pub max_hours: u32,
    /// After this many hours from `now`, switch to `coarse_step_hours` (0 = fixed step).
    coarse_after_hours: u32,
    coarse_step_hours: u32,
}

const DWD_BASE: &str = "https://maps.dwd.de/geoserver/dwd/wms";
const ECCC_BASE: &str = "https://geo.weather.gc.ca/geomet";
const BODY_LIMIT: u64 = 4 * 1024 * 1024;

// DWD ICON T2M style `icon_reg025_fd_sl_t2m_wmc_isoarea` (GeoServer
// GetLegendGraphic JSON, 5 °C intervals).
const DWD_TEMP_STOPS: &[LegendStop] = &[
    LegendStop { color_hex: "#FFF7F3", label: "<-60" },
    LegendStop { color_hex: "#FDE0DD", label: "" },
    LegendStop { color_hex: "#FCC5C0", label: "" },
    LegendStop { color_hex: "#FA9FB5", label: "" },
    LegendStop { color_hex: "#F768A1", label: "" },
    LegendStop { color_hex: "#DD3497", label: "-40" },
    LegendStop { color_hex: "#AE017E", label: "" },
    LegendStop { color_hex: "#7A0177", label: "" },
    LegendStop { color_hex: "#680099", label: "" },
    LegendStop { color_hex: "#0570B0", label: "-20" },
    LegendStop { color_hex: "#74A9CF", label: "" },
    LegendStop { color_hex: "#BDC9E1", label: "" },
    LegendStop { color_hex: "#EDF8FB", label: "" },
    LegendStop { color_hex: "#C7E9B4", label: "0" },
    LegendStop { color_hex: "#FFFFB2", label: "" },
    LegendStop { color_hex: "#FED976", label: "" },
    LegendStop { color_hex: "#FEB24C", label: "" },
    LegendStop { color_hex: "#FD8D3C", label: "20" },
    LegendStop { color_hex: "#FC4E2A", label: "" },
    LegendStop { color_hex: "#E31A1C", label: "" },
    LegendStop { color_hex: "#B10026", label: "" },
    LegendStop { color_hex: "#4D0000", label: ">40" },
];

// DWD ICON 3 h precipitation style `icon_reg025_fd_sl_totprec03h_lawa`.
const DWD_PRECIP_STOPS: &[LegendStop] = &[
    LegendStop { color_hex: "#C0C0C0", label: "0.1" },
    LegendStop { color_hex: "#FEFEC0", label: "" },
    LegendStop { color_hex: "#FEFE5B", label: "5" },
    LegendStop { color_hex: "#CFF200", label: "" },
    LegendStop { color_hex: "#A0D625", label: "" },
    LegendStop { color_hex: "#36C969", label: "20" },
    LegendStop { color_hex: "#00D7D7", label: "" },
    LegendStop { color_hex: "#00A6DD", label: "" },
    LegendStop { color_hex: "#0000FE", label: "40" },
    LegendStop { color_hex: "#9730C2", label: "" },
    LegendStop { color_hex: "#D926C7", label: "" },
    LegendStop { color_hex: "#FE0000", label: "100" },
    LegendStop { color_hex: "#A00000", label: "" },
    LegendStop { color_hex: "#606060", label: ">=160" },
];

// ECCC HRDPS `TEMPERATURE-LINEAR` legend sample points (every 10 °C).
const ECCC_TEMP_STOPS: &[LegendStop] = &[
    LegendStop { color_hex: "#00007F", label: "-40" },
    LegendStop { color_hex: "#0000EC", label: "" },
    LegendStop { color_hex: "#008FFD", label: "-20" },
    LegendStop { color_hex: "#33FC86", label: "" },
    LegendStop { color_hex: "#B7FD46", label: "0" },
    LegendStop { color_hex: "#FDBD00", label: "" },
    LegendStop { color_hex: "#FD3200", label: "20" },
    LegendStop { color_hex: "#B60000", label: "" },
    LegendStop { color_hex: "#550000", label: "40" },
];

// ECCC HRDPS default `WINDARROW` 5 kt speed buckets.
const ECCC_WIND_STOPS: &[LegendStop] = &[
    LegendStop { color_hex: "#00007F", label: "0-5" },
    LegendStop { color_hex: "#0000CB", label: "" },
    LegendStop { color_hex: "#0028FE", label: "10-15" },
    LegendStop { color_hex: "#009BFE", label: "" },
    LegendStop { color_hex: "#0DFDF1", label: "20-25" },
    LegendStop { color_hex: "#6AFD94", label: "" },
    LegendStop { color_hex: "#C7FE37", label: "30-35" },
    LegendStop { color_hex: "#FED900", label: "" },
    LegendStop { color_hex: "#FE7D00", label: "40-45" },
    LegendStop { color_hex: "#FE2000", label: "" },
    LegendStop { color_hex: "#CB0000", label: "" },
    LegendStop { color_hex: "#7F0000", label: ">=55" },
];

// ECCC HRDPS `CAPA24-LINEAR` legend sample points.
const ECCC_PRECIP_STOPS: &[LegendStop] = &[
    LegendStop { color_hex: "#C2D9FE", label: "0.1" },
    LegendStop { color_hex: "#AED1FE", label: "" },
    LegendStop { color_hex: "#8EB8FE", label: "5" },
    LegendStop { color_hex: "#509AFB", label: "" },
    LegendStop { color_hex: "#1CB7E1", label: "20" },
    LegendStop { color_hex: "#26E4D6", label: "" },
    LegendStop { color_hex: "#35EDC7", label: "" },
    LegendStop { color_hex: "#61FE9C", label: "50" },
    LegendStop { color_hex: "#C7FE37", label: "" },
    LegendStop { color_hex: "#FEE700", label: "" },
    LegendStop { color_hex: "#FE7100", label: "80" },
    LegendStop { color_hex: "#F20D00", label: "" },
    LegendStop { color_hex: "#CB0000", label: "100" },
    LegendStop { color_hex: "#840000", label: "" },
    LegendStop { color_hex: "#000000", label: "150" },
];

const SATELLITE_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::Qualitative,
    unit: "",
    period_key: "3-hourly composite",
    description_key: "Day: visible clouds (RGB) · Night: infrared (IR)",
    stops: &[],
};

const DWD_TEMP_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::ColorScale,
    unit: "°C",
    period_key: "2 m air temperature",
    description_key: "Forecast air temperature at 2 m above ground",
    stops: DWD_TEMP_STOPS,
};

const DWD_WIND_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::WindBarbs,
    unit: "kt",
    period_key: "10 m mean wind",
    description_key: "Wind barbs point into the wind: circle = calm (<3 kt), half barb = 5 kt (~9 km/h), full barb = 10 kt (~19 km/h), pennant = 50 kt (~93 km/h)",
    stops: &[],
};

const DWD_PRECIP_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::ColorScale,
    unit: "mm / 3 h",
    period_key: "3-hour precipitation total",
    description_key: "Forecast total precipitation over the preceding 3 hours (LAWA scale)",
    stops: DWD_PRECIP_STOPS,
};

const ECCC_TEMP_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::ColorScale,
    unit: "°C",
    period_key: "2 m air temperature",
    description_key: "Forecast air temperature at 2 m above ground",
    stops: ECCC_TEMP_STOPS,
};

const ECCC_WIND_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::WindArrows,
    unit: "kt",
    period_key: "10 m wind",
    description_key: "Arrows show wind direction and speed in knots (circle = 0 kt, 1 kt ≈ 1.85 km/h)",
    stops: ECCC_WIND_STOPS,
};

const ECCC_PRECIP_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::ColorScale,
    unit: "mm",
    period_key: "Accumulated since model run start",
    description_key: "Cumulative forecast precipitation since the start of the HRDPS model run",
    stops: ECCC_PRECIP_STOPS,
};

pub const SATELLITE: MapLayer = MapLayer {
    id: "satellite",
    title_key: "Satellite",
    attribution: "DWD GeoServer",
    kind: MapLayerKind::Satellite,
    legend: SATELLITE_LEGEND,
    endpoint: DWD_BASE,
    layer: "Satellite_meteosat_1km_euat_rgb_day_hrv_and_night_ir108_3h",
    style: "raster",
    mercator_bbox: false,
    supports_time: false,
    step_hours: 0,
    max_hours: 0,
    coarse_after_hours: 0,
    coarse_step_hours: 0,
};

// DWD ICON-global 06Z/18Z runs stop at +120 h (00Z/12Z reach +180 h) and
// switch from 1 h to 3 h steps after +78 h; subtract 10 h (6 h cycle + 4 h
// publish lag) so generated slots stay valid without fetching GetCapabilities.
pub const DWD_TEMP: MapLayer = MapLayer {
    id: "model-temp",
    title_key: "Temperature (ICON)",
    attribution: "DWD GeoServer",
    kind: MapLayerKind::Temperature,
    legend: DWD_TEMP_LEGEND,
    endpoint: DWD_BASE,
    layer: "Icon_reg025_fd_sl_T2M",
    style: "icon_reg025_fd_sl_t2m_wmc_isoarea",
    mercator_bbox: false,
    supports_time: true,
    step_hours: 1,
    max_hours: 110,
    coarse_after_hours: 68,
    coarse_step_hours: 3,
};

pub const DWD_WIND: MapLayer = MapLayer {
    id: "model-wind",
    title_key: "Wind (ICON)",
    attribution: "DWD GeoServer",
    kind: MapLayerKind::Wind,
    legend: DWD_WIND_LEGEND,
    endpoint: DWD_BASE,
    layer: "Icon_reg025_fd_sl_UV10M",
    style: "icon_reg025_fd_sl_uv10m_wmc_windbarbs",
    mercator_bbox: true,
    supports_time: true,
    step_hours: 1,
    max_hours: 110,
    coarse_after_hours: 68,
    coarse_step_hours: 3,
};

pub const DWD_PRECIP: MapLayer = MapLayer {
    id: "model-precip",
    title_key: "Precipitation (ICON)",
    attribution: "DWD GeoServer",
    kind: MapLayerKind::Precipitation,
    legend: DWD_PRECIP_LEGEND,
    endpoint: DWD_BASE,
    layer: "Icon_reg025_fd_sl_TOTPREC03H",
    style: "icon_reg025_fd_sl_totprec03h_lawa",
    mercator_bbox: false,
    supports_time: true,
    step_hours: 3,
    max_hours: 110,
    coarse_after_hours: 0,
    coarse_step_hours: 0,
};

// ECCC HRDPS runs reach +48 h; subtract 10 h (6 h cycle + 4 h publish lag).
pub const ECCC_TEMP: MapLayer = MapLayer {
    id: "model-temp",
    title_key: "Temperature (HRDPS)",
    attribution: "ECCC GeoMet",
    kind: MapLayerKind::Temperature,
    legend: ECCC_TEMP_LEGEND,
    endpoint: ECCC_BASE,
    layer: "HRDPS.CONTINENTAL_TT",
    style: "",
    mercator_bbox: false,
    supports_time: true,
    step_hours: 1,
    max_hours: 38,
    coarse_after_hours: 0,
    coarse_step_hours: 0,
};

pub const ECCC_WIND: MapLayer = MapLayer {
    id: "model-wind",
    title_key: "Wind (HRDPS)",
    attribution: "ECCC GeoMet",
    kind: MapLayerKind::Wind,
    legend: ECCC_WIND_LEGEND,
    endpoint: ECCC_BASE,
    layer: "HRDPS.CONTINENTAL_UU",
    style: "",
    mercator_bbox: false,
    supports_time: true,
    step_hours: 1,
    max_hours: 38,
    coarse_after_hours: 0,
    coarse_step_hours: 0,
};

pub const ECCC_PRECIP: MapLayer = MapLayer {
    id: "model-precip",
    title_key: "Precipitation (HRDPS)",
    attribution: "ECCC GeoMet",
    kind: MapLayerKind::Precipitation,
    legend: ECCC_PRECIP_LEGEND,
    endpoint: ECCC_BASE,
    layer: "HRDPS.CONTINENTAL_PR",
    style: "",
    mercator_bbox: false,
    supports_time: true,
    step_hours: 1,
    max_hours: 38,
    coarse_after_hours: 0,
    coarse_step_hours: 0,
};

const DWD_LAYERS: [MapLayer; 4] = [SATELLITE, DWD_TEMP, DWD_WIND, DWD_PRECIP];
const ECCC_LAYERS: [MapLayer; 3] = [ECCC_TEMP, ECCC_WIND, ECCC_PRECIP];

/// Layers the active provider can serve for this place.
pub fn layers(lat: f64, lon: f64) -> &'static [MapLayer] {
    match crate::provider::resolve(lat, lon) {
        ProviderId::Dwd => &DWD_LAYERS,
        ProviderId::Eccc => &ECCC_LAYERS,
        _ => &[],
    }
}

/// One step in a unified past (radar) -> future (WMS model) timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineSlot {
    pub timestamp: String,
    /// `false` for radar/nowcast frames, `true` for WMS forecast model steps.
    pub is_model: bool,
}

/// Index of the first forecast/model slot in a unified timeline.
pub fn first_model_index(slots: &[TimelineSlot]) -> Option<usize> {
    slots.iter().position(|slot| slot.is_model)
}

fn format_timestamp(ts: DateTime<Utc>, offset: FixedOffset) -> String {
    let local = ts.with_timezone(&offset);
    if offset.local_minus_utc() == 0 {
        local.format("%Y-%m-%dT%H:%M:%SZ").to_string()
    } else {
        local.format("%Y-%m-%dT%H:%M:%S%:z").to_string()
    }
}

/// Build a seamless timeline combining sorted/deduplicated past/nowcast radar
/// timestamps with future forecast slots snapped to `layer.step_hours`.
/// Model timestamps use the place's local offset at each forecast instant so
/// clock labels are right without radar data and across DST switches.
pub fn unified_timeline(
    radar_timestamps: &[String],
    layer: &MapLayer,
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> Vec<TimelineSlot> {
    let mut parsed: Vec<DateTime<FixedOffset>> = radar_timestamps
        .iter()
        .filter_map(|raw| parse_ts(raw))
        .collect();
    parsed.sort_by_key(|ts| ts.timestamp());
    parsed.dedup_by(|a, b| a.timestamp() == b.timestamp());

    let mut seen: HashSet<i64> = HashSet::new();
    let mut slots: Vec<TimelineSlot> = parsed
        .iter()
        .filter_map(|ts| {
            let utc = ts.with_timezone(&Utc);
            seen.insert(utc.timestamp()).then(|| TimelineSlot {
                timestamp: format_timestamp(
                    utc,
                    crate::provider::place_offset(lat, lon, utc),
                ),
                is_model: false,
            })
        })
        .collect();
    if !layer.supports_time || layer.step_hours == 0 || layer.max_hours == 0 {
        return slots;
    }
    let last_radar = parsed
        .last()
        .map(|ts| ts.with_timezone(&Utc))
        .unwrap_or(now);
    let cutoff = last_radar.max(now);

    let step = layer.step_hours as i64;
    let base_hour = now
        .with_minute(0)
        .and_then(|t| t.with_second(0))
        .and_then(|t| t.with_nanosecond(0))
        .unwrap_or(now);
    let end = base_hour + Duration::hours(layer.max_hours as i64);
    // shortcut: static run-lag margin and step coarsening instead of parsing GetCapabilities;
    // switch to cached Capabilities TIME parsing when the timeline UI exposes full 00Z/12Z +180 h runs.
    let coarse_from = (layer.coarse_after_hours > 0 && layer.coarse_step_hours > layer.step_hours)
        .then(|| base_hour + Duration::hours(layer.coarse_after_hours as i64));

    let mut cursor = base_hour;
    while cursor.hour() as i64 % step != 0 {
        cursor += Duration::hours(1);
    }
    while cursor <= end {
        let active_step = match coarse_from {
            Some(threshold) if cursor >= threshold => layer.coarse_step_hours as i64,
            _ => step,
        }
        .max(1);
        if cursor.hour() as i64 % active_step != 0 {
            cursor += Duration::hours(1);
            continue;
        }
        if cursor > cutoff && seen.insert(cursor.timestamp()) {
            let offset = crate::provider::place_offset(lat, lon, cursor);
            slots.push(TimelineSlot {
                timestamp: format_timestamp(cursor, offset),
                is_model: true,
            });
        }
        cursor += Duration::hours(active_step);
    }
    slots
}

/// A fetched WMS image and its WGS84 bounds in degrees.
pub struct MapLayerImage {
    pub png: Vec<u8>,
    pub north: f64,
    pub south: f64,
    pub west: f64,
    pub east: f64,
}

fn request(layer: &MapLayer, bbox: &str, time_iso: Option<&str>) -> Vec<(&'static str, String)> {
    let crs = if layer.mercator_bbox { "EPSG:3857" } else { "EPSG:4326" };
    let mut params = vec![
        ("service", "WMS".to_string()),
        ("version", "1.3.0".to_string()),
        ("request", "GetMap".to_string()),
        ("layers", layer.layer.to_string()),
        ("styles", layer.style.to_string()),
        // WMS 1.3.0 takes lat/lon axis order for EPSG:4326 and x/y for EPSG:3857.
        ("crs", crs.to_string()),
        ("bbox", bbox.to_string()),
        ("width", "512".to_string()),
        ("height", "512".to_string()),
        ("format", "image/png".to_string()),
        ("transparent", "true".to_string()),
    ];
    if layer.supports_time {
        if let Some(time) = time_iso.map(str::trim).filter(|s| !s.is_empty()) {
            // Timeline timestamps keep the location offset for display; WMS
            // TIME values stay in canonical UTC to avoid offset-format quirks.
            let canonical = parse_ts(time)
                .map(|ts| ts.with_timezone(&Utc).format("%Y-%m-%dT%H:%M:%SZ").to_string())
                .unwrap_or_else(|| time.to_string());
            params.push(("time", canonical));
        }
    }
    params
}

/// Model WMS images are 512 px; cap their coverage so wind barbs stay legible
/// even when the user's radar-coverage setting is 500 km. Static layers keep
/// the full radar radius so the satellite overlay aligns with the radar.
fn effective_radius_m(layer: &MapLayer, radar_radius_m: f64) -> f64 {
    if layer.supports_time {
        radar_radius_m.clamp(1_000.0, 110_000.0)
    } else {
        radar_radius_m
    }
}

/// Fetch one layer around the place at its default/latest time.
pub fn fetch(id: &str, lat: f64, lon: f64, radius_m: f64) -> ApiResult<MapLayerImage> {
    fetch_at(id, lat, lon, radius_m, None)
}

/// Fetch one layer around the place for an optional ISO-8601 UTC `TIME` slot.
/// `radius_m` matches the radar coverage so the image and radar overlay align;
/// timed model layers are capped to 110 km inside `fetch_at`.
pub fn fetch_at(
    id: &str,
    lat: f64,
    lon: f64,
    radius_m: f64,
    time_iso: Option<&str>,
) -> ApiResult<MapLayerImage> {
    let layer = layers(lat, lon)
        .iter()
        .find(|layer| layer.id == id)
        .ok_or_else(|| "map layer not available".to_string())?;
    let radius_m = effective_radius_m(layer, radius_m);
    let (min_x, min_y, max_x, max_y, north, south, west, east) =
        crate::provider::wms_mercator_box(lat, lon, radius_m);
    let bbox = if layer.mercator_bbox {
        format!("{min_x},{min_y},{max_x},{max_y}")
    } else {
        format!("{south},{west},{north},{east}")
    };
    let png = get_bytes_url(layer.endpoint, &request(layer, &bbox, time_iso), BODY_LIMIT)?;
    if !png.starts_with(b"\x89PNG") {
        return Err("map layer response is not a PNG".to_string());
    }
    Ok(MapLayerImage { png, north, south, west, east })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layers_match_verified_wms_providers() {
        let dwd = layers(52.52, 13.405);
        assert!(dwd.iter().any(|l| l.id == "satellite"));
        assert!(dwd.iter().any(|l| l.id == "model-temp" && l.max_hours == 110));
        assert!(dwd.iter().any(|l| l.id == "model-wind" && l.max_hours == 110));
        assert!(dwd.iter().any(|l| l.id == "model-precip" && l.step_hours == 3 && l.max_hours == 110));

        let eccc = layers(43.65, -79.38);
        assert!(eccc.iter().any(|l| l.id == "model-temp" && l.max_hours == 38));
        assert!(eccc.iter().any(|l| l.id == "model-wind" && l.max_hours == 38));
        assert!(eccc.iter().any(|l| l.id == "model-precip" && l.max_hours == 38));

        assert!(layers(48.2, 16.37).is_empty());
        assert!(layers(40.71, -74.0).is_empty());
    }

    #[test]
    fn wms_request_uses_lat_lon_axis_order_and_optional_time() {
        let params = request(&SATELLITE, "51.1,11.2,53.8,15.6", Some("2026-12-27T12:00:00Z"));
        let get = |key: &str| params.iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_str());
        assert_eq!(get("version"), Some("1.3.0"));
        assert_eq!(get("request"), Some("GetMap"));
        assert_eq!(get("crs"), Some("EPSG:4326"));
        assert_eq!(get("bbox"), Some("51.1,11.2,53.8,15.6"));
        assert_eq!(get("format"), Some("image/png"));
        assert_eq!(get("layers"), Some(SATELLITE.layer));
        assert_eq!(get("time"), None, "static layer omits TIME");

        let timed = request(&DWD_TEMP, "51.1,11.2,53.8,15.6", Some("2026-12-27T12:00:00Z"));
        let get_t = |key: &str| timed.iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_str());
        assert_eq!(get_t("time"), Some("2026-12-27T12:00:00Z"));
        assert_eq!(get_t("styles"), Some("icon_reg025_fd_sl_t2m_wmc_isoarea"));

        let offset = request(&DWD_TEMP, "51.1,11.2,53.8,15.6", Some("2026-12-27T13:00:00+01:00"));
        assert_eq!(offset.iter().find(|(k, _)| *k == "time").map(|(_, v)| v.as_str()), Some("2026-12-27T12:00:00Z"));

        let wind = request(&DWD_WIND, "0,0,1,1", None);
        assert_eq!(wind.iter().find(|(k, _)| *k == "crs").map(|(_, v)| v.as_str()), Some("EPSG:3857"));
        let temp = request(&DWD_TEMP, "51.1,11.2,53.8,15.6", None);
        assert_eq!(temp.iter().find(|(k, _)| *k == "crs").map(|(_, v)| v.as_str()), Some("EPSG:4326"));
    }

    #[test]
    fn unified_timeline_transitions_from_radar_to_model() {
        let now = parse_ts("2026-12-27T10:15:00Z").unwrap().with_timezone(&Utc);
        let radar = vec![
            "2026-12-27T09:00:00Z".to_string(),
            "2026-12-27T12:00:00Z".to_string(),
        ];
        let slots = unified_timeline(&radar, &DWD_PRECIP, 52.52, 13.405, now);
        assert_eq!(slots[0], TimelineSlot { timestamp: "2026-12-27T10:00:00+01:00".into(), is_model: false });
        assert_eq!(slots[1], TimelineSlot { timestamp: "2026-12-27T13:00:00+01:00".into(), is_model: false });
        assert!(slots[2].is_model);
        assert_eq!(slots[2].timestamp, "2026-12-27T16:00:00+01:00");
        assert_eq!(slots.last().unwrap().timestamp, "2027-01-01T01:00:00+01:00");

        // Just before a new run publishes (~10 h after 06Z), DWD T2M/UV10M
        // switch from 1 h to UTC-aligned 3 h steps by +78 h and stop at +120 h.
        let pre_publish = parse_ts("2026-12-27T15:00:00Z").unwrap().with_timezone(&Utc);
        let dwd_t2m = unified_timeline(&[], &DWD_TEMP, 52.52, 13.405, pre_publish);
        assert!(dwd_t2m.iter().any(|s| s.timestamp == "2026-12-30T11:00:00+01:00"));
        assert!(!dwd_t2m.iter().any(|s| s.timestamp == "2026-12-30T12:00:00+01:00"));
        assert!(dwd_t2m.iter().any(|s| s.timestamp == "2026-12-30T13:00:00+01:00"));
        assert!(!dwd_t2m.iter().any(|s| s.timestamp == "2026-12-30T14:00:00+01:00"));
        assert!(!dwd_t2m.iter().any(|s| s.timestamp == "2026-12-30T15:00:00+01:00"));
        assert!(dwd_t2m.iter().any(|s| s.timestamp == "2026-12-30T16:00:00+01:00"));
        assert!(!dwd_t2m.iter().any(|s| s.timestamp == "2027-01-01T10:00:00+01:00"));
        assert_eq!(dwd_t2m.last().unwrap().timestamp, "2027-01-01T04:00:00+01:00");
        for slot in &dwd_t2m {
            let ts = parse_ts(&slot.timestamp).unwrap().with_timezone(&Utc);
            if ts >= parse_ts("2026-12-30T12:00:00Z").unwrap().with_timezone(&Utc) {
                assert_eq!(ts.hour() % 3, 0, "expected 3 h step at {}", slot.timestamp);
            }
        }

        // Exact 10 h lag boundary stays inside the 06Z run's +78 h/+120 h limits.
        let ten_h_lag = parse_ts("2026-12-27T16:00:00Z").unwrap().with_timezone(&Utc);
        let dwd_boundary = unified_timeline(&[], &DWD_TEMP, 52.52, 13.405, ten_h_lag);
        assert!(dwd_boundary.iter().any(|s| s.timestamp == "2026-12-30T12:00:00+01:00"));
        assert!(dwd_boundary.iter().any(|s| s.timestamp == "2026-12-30T13:00:00+01:00"));
        assert!(!dwd_boundary.iter().any(|s| s.timestamp == "2026-12-30T14:00:00+01:00"));
        assert_eq!(dwd_boundary.last().unwrap().timestamp, "2027-01-01T07:00:00+01:00");

        // ECCC HRDPS stops before +48 h of the 06Z run during publish lag.
        let eccc = unified_timeline(&[], &ECCC_TEMP, 43.65, -79.38, pre_publish);
        assert!(!eccc.iter().any(|s| s.timestamp == "2026-12-29T02:00:00-05:00"));
        assert_eq!(eccc.last().unwrap().timestamp, "2026-12-29T00:00:00-05:00");
        assert_eq!(
            unified_timeline(&[], &ECCC_TEMP, 43.65, -79.38, ten_h_lag)
                .last().unwrap().timestamp,
            "2026-12-29T01:00:00-05:00",
        );

        // Static satellite layer does not append model slots.
        let static_slots = unified_timeline(&radar, &SATELLITE, 52.52, 13.405, now);
        assert_eq!(static_slots.len(), 2);
    }

    #[test]
    fn unified_timeline_sorts_dedupes_and_keeps_radar_before_model() {
        let now = parse_ts("2026-12-27T10:15:00Z").unwrap().with_timezone(&Utc);
        let radar = vec![
            "2026-12-27T12:00:00Z".to_string(),
            "2026-12-27T10:00:00+01:00".to_string(), // 09:00Z, same epoch as next
            "2026-12-27T09:00:00Z".to_string(),
            "".to_string(),
            "not a timestamp".to_string(),
            "2026-12-27T11:00:00Z".to_string(),
        ];
        let slots = unified_timeline(&radar, &DWD_TEMP, 52.52, 13.405, now);
        let radar_slots: Vec<_> = slots.iter().filter(|s| !s.is_model).collect();
        assert_eq!(radar_slots.len(), 3, "duplicate and invalid radar timestamps dropped");
        let epochs: Vec<_> = slots
            .iter()
            .map(|s| parse_ts(&s.timestamp).unwrap().timestamp())
            .collect();
        assert!(epochs.windows(2).all(|w| w[0] < w[1]), "strictly increasing: {slots:?}");
        let first_model = first_model_index(&slots).expect("model slots present");
        assert!(slots[..first_model].iter().all(|s| !s.is_model));
        assert!(slots[first_model..].iter().all(|s| s.is_model));
        assert_eq!(slots[first_model].timestamp, "2026-12-27T14:00:00+01:00");

        // Stale radar timestamps never create model slots in the past.
        let stale = vec!["2026-12-27T07:00:00Z".to_string()];
        let future = unified_timeline(&stale, &DWD_TEMP, 52.52, 13.405, now);
        assert_eq!(future.iter().filter(|s| s.is_model).next().unwrap().timestamp, "2026-12-27T12:00:00+01:00");
        let only_radar = unified_timeline(&stale, &SATELLITE, 52.52, 13.405, now);
        assert_eq!(only_radar.len(), 1);
    }

    #[test]
    fn unified_timeline_keeps_radar_timezone_offset_for_model_slots() {
        let now = parse_ts("2026-12-27T10:15:00Z").unwrap().with_timezone(&Utc);
        let radar = vec!["2026-12-27T12:00:00+01:00".to_string()];
        let slots = unified_timeline(&radar, &DWD_TEMP, 52.52, 13.405, now);
        assert_eq!(slots[0].timestamp, "2026-12-27T12:00:00+01:00");
        let first_model = &slots[first_model_index(&slots).unwrap()];
        assert_eq!(first_model.timestamp, "2026-12-27T13:00:00+01:00");
        let ts = parse_ts(&first_model.timestamp).unwrap();
        assert_eq!(ts.hour(), 13, "model clock uses the place's local time");
    }

    #[test]
    fn unified_timeline_uses_place_offset_without_radar_and_across_dst() {
        let now = parse_ts("2026-12-27T10:15:00Z").unwrap().with_timezone(&Utc);
        let berlin = unified_timeline(&[], &DWD_TEMP, 52.52, 13.405, now);
        assert!(berlin.iter().all(|s| s.timestamp.ends_with("+01:00")), "{berlin:?}");
        assert_eq!(berlin[0].timestamp, "2026-12-27T12:00:00+01:00");

        let toronto = unified_timeline(&[], &ECCC_TEMP, 43.65, -79.38, now);
        assert!(toronto.iter().all(|s| s.timestamp.ends_with("-05:00")), "{toronto:?}");
        assert_eq!(toronto[0].timestamp, "2026-12-27T06:00:00-05:00");

        let dst_now = parse_ts("2026-03-28T10:15:00Z").unwrap().with_timezone(&Utc);
        let dst = unified_timeline(&[], &DWD_TEMP, 52.52, 13.405, dst_now);
        assert!(dst.iter().any(|s| s.timestamp == "2026-03-28T13:00:00+01:00"), "{dst:?}");
        assert!(dst.iter().any(|s| s.timestamp == "2026-03-29T14:00:00+02:00"), "{dst:?}");
    }

    #[test]
    fn unified_timeline_normalizes_radar_frames_to_the_place_offset() {
        let now = parse_ts("2026-12-27T10:15:00Z").unwrap().with_timezone(&Utc);
        let radar = vec!["2026-12-27T12:00:00+00:00".to_string()];
        let slots = unified_timeline(&radar, &DWD_TEMP, 52.52, 13.405, now);
        assert_eq!(slots[0].timestamp, "2026-12-27T13:00:00+01:00");
        assert!(slots[1..].iter().all(|s| s.timestamp.ends_with("+01:00")), "{slots:?}");
        assert!(slots.iter().all(|s| parse_ts(&s.timestamp)
            .is_some_and(|ts| ts.with_timezone(&Utc) >= parse_ts("2026-12-27T12:00:00Z")
                .unwrap().with_timezone(&Utc))));
    }

    #[test]
    fn map_layer_legends_match_verified_wms_styles() {
        fn valid_hex(color: &str) -> bool {
            color.len() == 7
                && color.starts_with('#')
                && color[1..].chars().all(|c| c.is_ascii_hexdigit())
        }
        let all = [SATELLITE, DWD_TEMP, DWD_WIND, DWD_PRECIP, ECCC_TEMP, ECCC_WIND, ECCC_PRECIP];
        for layer in all {
            assert!(!layer.title_key.is_empty());
            assert!(!layer.legend.unit.is_empty() || layer.kind == MapLayerKind::Satellite);
            assert!(!layer.legend.period_key.is_empty());
            assert!(!layer.legend.description_key.is_empty());
            for stop in layer.legend.stops {
                assert!(valid_hex(stop.color_hex), "{}: bad color {}", layer.id, stop.color_hex);
            }
            match layer.legend.style {
                MapLayerLegendStyle::ColorScale | MapLayerLegendStyle::WindArrows => {
                    assert!(!layer.legend.stops.is_empty(), "{} needs stops", layer.title_key);
                    let labeled = layer.legend.stops.iter().filter(|s| !s.label.is_empty()).count();
                    assert!(labeled >= 4, "{} needs readable tick labels", layer.title_key);
                }
                MapLayerLegendStyle::WindBarbs | MapLayerLegendStyle::Qualitative => {
                    assert!(layer.legend.stops.is_empty());
                }
            }
            assert_eq!(layer.kind == MapLayerKind::Satellite, layer.legend.style == MapLayerLegendStyle::Qualitative);
        }
        assert_eq!(DWD_TEMP.legend.unit, "°C");
        assert_eq!(DWD_WIND.legend.style, MapLayerLegendStyle::WindBarbs);
        assert_eq!(DWD_PRECIP.legend.unit, "mm / 3 h");
        assert_eq!(ECCC_WIND.legend.style, MapLayerLegendStyle::WindArrows);
        assert_eq!(ECCC_PRECIP.legend.unit, "mm");
        assert_eq!(SATELLITE.legend.style, MapLayerLegendStyle::Qualitative);
        assert_eq!(legend_label("0.1–2.0", true), "0,1–2,0");
        assert_eq!(legend_label("0.1–2.0", false), "0.1–2.0");
    }

    #[test]
    fn model_fetch_radius_is_capped_but_static_layers_keep_radar_coverage() {
        assert_eq!(effective_radius_m(&DWD_TEMP, 500_000.0), 110_000.0);
        assert_eq!(effective_radius_m(&DWD_TEMP, 150_000.0), 110_000.0);
        assert_eq!(effective_radius_m(&DWD_TEMP, 100_000.0), 100_000.0);
        assert_eq!(effective_radius_m(&SATELLITE, 500_000.0), 500_000.0);
        assert_eq!(effective_radius_m(&SATELLITE, 150_000.0), 150_000.0);
    }

    #[test]
    fn satellite_fixture_decodes_as_an_overlay() {
        let png = include_bytes!("../../../tests/fixtures/dwd_satellite.png");
        let image = crate::radar::overlay_from_png(png, 53.8, 51.1, 11.2, 15.6, false)
            .expect("fixture decodes");
        assert_eq!(image.width, 96);
        assert_eq!(image.height, 96);
        assert_eq!(image.north, 53.8);
        assert_eq!(image.rgba[3], 255, "satellite keeps its opaque alpha");
    }
}
