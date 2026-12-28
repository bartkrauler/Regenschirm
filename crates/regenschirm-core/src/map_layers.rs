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
use chrono::{DateTime, Duration, Timelike, Utc};

/// One selectable raster overlay layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapLayer {
    pub id: &'static str,
    /// Translation key for the layer toggle.
    pub title_key: &'static str,
    pub attribution: &'static str,
    endpoint: &'static str,
    layer: &'static str,
    style: &'static str,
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

pub const SATELLITE: MapLayer = MapLayer {
    id: "satellite",
    title_key: "Satellite",
    attribution: "DWD GeoServer",
    endpoint: DWD_BASE,
    layer: "Satellite_meteosat_1km_euat_rgb_day_hrv_and_night_ir108_3h",
    style: "raster",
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
    endpoint: DWD_BASE,
    layer: "Icon_reg025_fd_sl_T2M",
    style: "icon_reg025_fd_sl_t2m_wmc_isoarea",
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
    endpoint: DWD_BASE,
    layer: "Icon_reg025_fd_sl_UV10M",
    style: "icon_reg025_fd_sl_uv10m_wmc_windbarbs",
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
    endpoint: DWD_BASE,
    layer: "Icon_reg025_fd_sl_TOTPREC03H",
    style: "icon_reg025_fd_sl_totprec03h_lawa",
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
    endpoint: ECCC_BASE,
    layer: "HRDPS.CONTINENTAL_TT",
    style: "",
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
    endpoint: ECCC_BASE,
    layer: "HRDPS.CONTINENTAL_UU",
    style: "",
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
    endpoint: ECCC_BASE,
    layer: "HRDPS.CONTINENTAL_PR",
    style: "",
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

/// Build a seamless timeline combining past/nowcast radar timestamps with
/// future UTC forecast slots snapped to `layer.step_hours`.
pub fn unified_timeline(
    radar_timestamps: &[String],
    layer: &MapLayer,
    now: DateTime<Utc>,
) -> Vec<TimelineSlot> {
    let mut slots: Vec<TimelineSlot> = radar_timestamps
        .iter()
        .map(|ts| TimelineSlot {
            timestamp: ts.clone(),
            is_model: false,
        })
        .collect();
    if !layer.supports_time || layer.step_hours == 0 || layer.max_hours == 0 {
        return slots;
    }
    let last_radar = radar_timestamps
        .iter()
        .filter_map(|s| parse_ts(s))
        .map(|t| t.with_timezone(&Utc))
        .max()
        .unwrap_or(now);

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
        };
        if cursor.hour() as i64 % active_step != 0 {
            cursor += Duration::hours(1);
            continue;
        }
        if cursor > last_radar {
            slots.push(TimelineSlot {
                timestamp: cursor.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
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
    let mut params = vec![
        ("service", "WMS".to_string()),
        ("version", "1.3.0".to_string()),
        ("request", "GetMap".to_string()),
        ("layers", layer.layer.to_string()),
        ("styles", layer.style.to_string()),
        // WMS 1.3.0 takes bbox in lat/lon axis order for EPSG:4326.
        ("crs", "EPSG:4326".to_string()),
        ("bbox", bbox.to_string()),
        ("width", "512".to_string()),
        ("height", "512".to_string()),
        ("format", "image/png".to_string()),
        ("transparent", "true".to_string()),
    ];
    if layer.supports_time {
        if let Some(time) = time_iso.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(("time", time.to_string()));
        }
    }
    params
}

/// Fetch one layer around the place at its default/latest time.
pub fn fetch(id: &str, lat: f64, lon: f64, radius_m: f64) -> ApiResult<MapLayerImage> {
    fetch_at(id, lat, lon, radius_m, None)
}

/// Fetch one layer around the place for an optional ISO-8601 UTC `TIME` slot.
/// `radius_m` matches the radar coverage so the image and radar overlay align.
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
    let (_, _, _, _, north, south, west, east) =
        crate::provider::wms_mercator_box(lat, lon, radius_m);
    let bbox = format!("{south},{west},{north},{east}");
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
    }

    #[test]
    fn unified_timeline_transitions_from_radar_to_model() {
        let now = parse_ts("2026-12-27T10:15:00Z").unwrap().with_timezone(&Utc);
        let radar = vec![
            "2026-12-27T09:00:00Z".to_string(),
            "2026-12-27T12:00:00Z".to_string(),
        ];
        let slots = unified_timeline(&radar, &DWD_PRECIP, now);
        assert_eq!(slots[0], TimelineSlot { timestamp: radar[0].clone(), is_model: false });
        assert_eq!(slots[1], TimelineSlot { timestamp: radar[1].clone(), is_model: false });
        assert!(slots[2].is_model);
        assert_eq!(slots[2].timestamp, "2026-12-27T15:00:00Z");
        assert_eq!(slots.last().unwrap().timestamp, "2027-01-01T00:00:00Z");

        // Just before a new run publishes (~10 h after 06Z), DWD T2M/UV10M
        // switch from 1 h to UTC-aligned 3 h steps by +78 h and stop at +120 h.
        let pre_publish = parse_ts("2026-12-27T15:00:00Z").unwrap().with_timezone(&Utc);
        let dwd_t2m = unified_timeline(&[], &DWD_TEMP, pre_publish);
        assert!(dwd_t2m.iter().any(|s| s.timestamp == "2026-12-30T10:00:00Z"));
        assert!(!dwd_t2m.iter().any(|s| s.timestamp == "2026-12-30T11:00:00Z"));
        assert!(dwd_t2m.iter().any(|s| s.timestamp == "2026-12-30T12:00:00Z"));
        assert!(!dwd_t2m.iter().any(|s| s.timestamp == "2026-12-30T13:00:00Z"));
        assert!(!dwd_t2m.iter().any(|s| s.timestamp == "2026-12-30T14:00:00Z"));
        assert!(dwd_t2m.iter().any(|s| s.timestamp == "2026-12-30T15:00:00Z"));
        assert!(!dwd_t2m.iter().any(|s| s.timestamp == "2027-01-01T09:00:00Z"));
        assert_eq!(dwd_t2m.last().unwrap().timestamp, "2027-01-01T03:00:00Z");
        for slot in &dwd_t2m {
            let ts = parse_ts(&slot.timestamp).unwrap().with_timezone(&Utc);
            if ts >= parse_ts("2026-12-30T12:00:00Z").unwrap().with_timezone(&Utc) {
                assert_eq!(ts.hour() % 3, 0, "expected 3 h step at {}", slot.timestamp);
            }
        }

        // Exact 10 h lag boundary stays inside the 06Z run's +78 h/+120 h limits.
        let ten_h_lag = parse_ts("2026-12-27T16:00:00Z").unwrap().with_timezone(&Utc);
        let dwd_boundary = unified_timeline(&[], &DWD_TEMP, ten_h_lag);
        assert!(dwd_boundary.iter().any(|s| s.timestamp == "2026-12-30T11:00:00Z"));
        assert!(dwd_boundary.iter().any(|s| s.timestamp == "2026-12-30T12:00:00Z"));
        assert!(!dwd_boundary.iter().any(|s| s.timestamp == "2026-12-30T13:00:00Z"));
        assert_eq!(dwd_boundary.last().unwrap().timestamp, "2027-01-01T06:00:00Z");

        // ECCC HRDPS stops before +48 h of the 06Z run during publish lag.
        let eccc = unified_timeline(&[], &ECCC_TEMP, pre_publish);
        assert!(!eccc.iter().any(|s| s.timestamp == "2026-12-29T07:00:00Z"));
        assert_eq!(eccc.last().unwrap().timestamp, "2026-12-29T05:00:00Z");
        assert_eq!(
            unified_timeline(&[], &ECCC_TEMP, ten_h_lag).last().unwrap().timestamp,
            "2026-12-29T06:00:00Z",
        );

        // Static satellite layer does not append model slots.
        let static_slots = unified_timeline(&radar, &SATELLITE, now);
        assert_eq!(static_slots.len(), 2);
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
