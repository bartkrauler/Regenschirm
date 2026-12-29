//! Radar decoding, polar-stereographic reprojection and viewport rendering.
//!
//! Bright Sky radar values are 0.01 mm per 5 minutes. The grid is a polar
//! stereographic projection; pixel centres sit at X = 1000*col, Y = -1000*row
//! (verified against the API's `latlon_position`). Also decodes provider PNG
//! overlays, reprojects SMHI's SWEREF99 TM grid, renders Web-Mercator overlays,
//! and paints them into Cairo/Android pixel buffers.


use base64::Engine;
use chrono::{DateTime, Duration, Utc};
use std::io::Read;

mod nowcast;
mod overlay;
mod projection;

pub use overlay::{
    RadarOverlayImage, crop_overlay_around, decode_png_rgba, downscale_rgba,
    overlay_from_png, overlay_is_wet, paint_overlay_argb32,
};
pub use projection::{
    SMHI_RADAR_E0, SMHI_RADAR_E1, SMHI_RADAR_N0, SMHI_RADAR_N1, ViewportLut, full_pixel,
    mercator_m_bbox_to_latlon, render_mercator_rgba, smhi_tm_to_mercator, stereographic,
    tile_pixel_latlon, tm_forward, tm_inverse,
};
pub(crate) use projection::mercator_xy;
pub use nowcast::{
    Nowcast, RADAR_SAMPLE_MM_PER_HOUR, nowcast_from_samples, rain_rates_from_samples,
    samples_from_frames, samples_from_response,
};
pub use nowcast::RAIN_THRESHOLD;
pub(crate) use nowcast::nowcast_from_samples_with_horizon;

use overlay::encode_png_rgba;

/// A decoded radar sub-grid together with its origin in full-grid pixels.
#[derive(Clone)]
pub struct RadarGrid {
    pub values: Vec<i16>,
    pub width: usize,
    pub height: usize,
    pub top: i32,
    pub left: i32,
}

/// Upper bound for one decoded sub-grid. The real DWD grid is far smaller;
/// this only stops a hostile response from exhausting memory.
const MAX_CELLS: u64 = 4_000_000;
const MAX_FRAMES: usize = 64;
/// The largest real answer (49 frames of 1001×1001 cells for the 500 km
/// request, ~49M cells) must fit; this bounds decoded memory
/// to ~128 MiB.
const MAX_TOTAL_CELLS: u64 = 64_000_000;

/// Decode a base64+zlib `precipitation_5` payload into a sub-grid.
pub fn decode(precip_b64: &str, bbox: &[i32]) -> Result<RadarGrid, String> {
    if bbox.len() != 4 { return Err("bbox must have 4 entries".into()); }
    let (top, left, bottom, right) = (bbox[0], bbox[1], bbox[2], bbox[3]);
    // i64 avoids overflow on hostile bbox values.
    let width = (right as i64 - left as i64 + 1).max(0) as u64;
    let height = (bottom as i64 - top as i64 + 1).max(0) as u64;
    let cells = width.checked_mul(height).ok_or("radar grid overflow")?;
    if cells > MAX_CELLS {
        return Err(format!("radar grid too large: {width}x{height}"));
    }
    let (width, height, expected) = (width as usize, height as usize, cells as usize * 2);
    let comp = base64::engine::general_purpose::STANDARD
        .decode(precip_b64).map_err(|e| format!("base64: {e}"))?;
    let raw = inflate_capped(&comp, expected)?;
    if raw.len() != expected {
        return Err(format!("radar size mismatch: {} bytes for {}x{}", raw.len(), width, height));
    }
    let values = raw.as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
    Ok(RadarGrid { values, width, height, top, left })
}

/// Inflate at most `max` bytes (plus one to detect overflow), so a compression
/// bomb cannot allocate more than the grid itself.
fn inflate_capped(comp: &[u8], max: usize) -> Result<Vec<u8>, String> {
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(comp)
        .take(max as u64 + 1)
        .read_to_end(&mut raw).map_err(|e| format!("zlib: {e}"))?;
    Ok(raw)
}

impl RadarGrid {
    /// Nearest-neighbour sample at a coordinate, in 0.01 mm / 5 min.
    pub fn sample(&self, lat: f64, lon: f64) -> Option<i16> {
        let (cf, rf) = full_pixel(lat, lon);
        let c = (cf - self.left as f64).round() as i64;
        let r = (rf - self.top as f64).round() as i64;
        if c < 0 || r < 0 || c >= self.width as i64 || r >= self.height as i64 { return None; }
        Some(self.values[r as usize * self.width + c as usize])
    }
}

/// Straight (non-premultiplied) RGBA colour for a radar value; transparent when dry.
pub fn color_rgba_for(value: i16) -> [u8; 4] {
    if value <= 0 { return [0, 0, 0, 0]; }
    let mmh = value as f64 * RADAR_SAMPLE_MM_PER_HOUR;
    let (r, g, b) = if mmh < 0.5 { (0x99, 0xc1, 0xf1) }
        else if mmh < 2.0 { (0x35, 0x84, 0xe4) }
        else if mmh < 5.0 { (0x33, 0xd1, 0x7a) }
        else if mmh < 10.0 { (0xf6, 0xd3, 0x2d) }
        else if mmh < 20.0 { (0xff, 0x78, 0x00) }
        else { (0xe0, 0x1b, 0x24) };
    [r, g, b, 191]
}

#[cfg(test)]
fn color_for(value: i16) -> [u8; 4] { color_rgba_for(value) }

/// Premultiplied native-endian ARGB32 colour for Cairo `Format::ARgb32`.
pub fn premul_argb_for(value: i16) -> u32 {
    if value <= 0 { return 0; }
    const fn premul(r: u8, g: u8, b: u8, a: u8) -> u32 {
        let a32 = a as u32;
        let r = (r as u32 * a32 + 127) / 255;
        let g = (g as u32 * a32 + 127) / 255;
        let b = (b as u32 * a32 + 127) / 255;
        (a32 << 24) | (r << 16) | (g << 8) | b
    }
    // Integer thresholds match `color_for` (mm/h = value * 0.12) without float math.
    let v12 = value as i32 * 12;
    if v12 < 50 { premul(0x99, 0xc1, 0xf1, 191) }
    else if v12 < 200 { premul(0x35, 0x84, 0xe4, 191) }
    else if v12 < 500 { premul(0x33, 0xd1, 0x7a, 191) }
    else if v12 < 1000 { premul(0xf6, 0xd3, 0x2d, 191) }
    else if v12 < 2000 { premul(0xff, 0x78, 0x00, 191) }
    else { premul(0xe0, 0x1b, 0x24, 191) }
}

/// Decode every frame of a radar response into (timestamp, grid) pairs.
pub fn decode_all(resp: &crate::api::RadarResponse) -> Result<Vec<(String, RadarGrid)>, String> {
    if resp.radar.is_empty() { return Ok(Vec::new()); }
    if resp.radar.len() > MAX_FRAMES {
        return Err(format!("too many radar frames: {}", resp.radar.len()));
    }
    let bbox = resp.bbox.as_deref().ok_or("radar response has no bbox")?;
    let mut total_cells = 0u64;
    let mut out = Vec::with_capacity(resp.radar.len());
    for f in &resp.radar {
        let grid = decode(&f.precipitation_5, bbox)?;
        total_cells = total_cells.checked_add(grid.values.len() as u64)
            .ok_or("radar total cell count overflow")?;
        if total_cells > MAX_TOTAL_CELLS {
            return Err(format!("radar response too large: {total_cells} cells"));
        }
        out.push((f.timestamp.clone(), grid));
    }
    Ok(out)
}

/// One radar frame: a decoded DWD precipitation grid, a finished
/// Web-Mercator RGBA overlay, or the raw Web-Mercator PNG kept compressed
/// until it is actually rendered. `dim` applies the 75 % alpha cap when the
/// PNG came from an opaque provider image; overlays encoded back to PNG
/// already carry their final alpha and set `dim: false`.
#[derive(Clone)]
pub enum RadarFrameData {
    Grid(RadarGrid),
    Overlay(RadarOverlayImage),
    Png {
        bytes: Vec<u8>,
        north: f64,
        south: f64,
        west: f64,
        east: f64,
        dim: bool,
    },
}

/// Shared anonymous-API quota snapshot (KNMI): requests still allowed in
/// the current window, the window size, and when it resets (epoch seconds).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RadarQuota {
    pub remaining: i64,
    pub limit: i64,
    pub reset_epoch: i64,
}

/// Short human note about a shared radar quota, e.g. for the map footer.
pub fn format_quota_note(quota: RadarQuota) -> String {
    let reset = chrono::DateTime::<chrono::Utc>::from_timestamp(quota.reset_epoch, 0)
        .map(|t| t.format("%H:%M").to_string())
        .unwrap_or_else(|| "??:??".to_string());
    if quota.limit <= 0 {
        return crate::i18n::tr_fmt(
            "Radar quota exhausted (shared, resets {reset} UTC)",
            &[("reset", &reset)],
        );
    }
    crate::i18n::tr_fmt(
        "Radar quota: {remaining} of {limit} left (shared, resets {reset} UTC)",
        &[
            ("remaining", &quota.remaining.to_string()),
            ("limit", &quota.limit.to_string()),
            ("reset", &reset),
        ],
    )
}

/// A provider's radar animation: frames oldest-first plus whether the tail
/// reaches into the forecast.
#[derive(Clone, Default)]
pub struct RadarFrames {
    pub frames: Vec<(String, RadarFrameData)>,
    pub has_forecast: bool,
    /// Shared-API quota state when the provider reports one (KNMI).
    pub quota: Option<RadarQuota>,
}

impl RadarFrames {
    pub fn timestamps(&self) -> Vec<String> {
        self.frames.iter().map(|(t, _)| t.clone()).collect()
    }
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Replace decoded RGBA overlays with compressed PNGs (keeping their final
    /// alpha) so retained radar animations do not hold tens of MB of pixels.
    pub fn compress_overlays(&mut self) {
        for (_, frame) in &mut self.frames {
            let compressed = match frame {
                RadarFrameData::Overlay(img) => encode_png_rgba(img.width, img.height, &img.rgba)
                    .ok()
                    .map(|bytes| RadarFrameData::Png {
                        bytes,
                        north: img.north,
                        south: img.south,
                        west: img.west,
                        east: img.east,
                        dim: false,
                    }),
                _ => None,
            };
            if let Some(compressed) = compressed {
                *frame = compressed;
            }
        }
    }
}

/// Number of frames the animated home-screen radar widget shows.
pub const WIDGET_RADAR_FRAMES: usize = 6;

/// Extra past candidates fetched for the widget so a lagging or failed newest
/// slot falls back to an older past frame. Five-minute grids need about 15
/// minutes of margin (CHMI publishes past PNGs with lag); 6/10-minute grids
/// need two older slots.
pub const WIDGET_FALLBACK_5MIN: usize = 3;
pub const WIDGET_FALLBACK_6_10MIN: usize = 2;

/// Pick the "now" frame and up to `max_frames - 1` future frames roughly 15
/// minutes apart (DWD delivers a 5-minute grid) for the animated radar widget.
pub fn select_widget_radar_indices(
    timestamps: &[String],
    now_utc: DateTime<Utc>,
    max_frames: usize,
) -> Vec<usize> {
    if timestamps.is_empty() || max_frames == 0 {
        return Vec::new();
    }
    let now_index = timestamps
        .iter()
        .rposition(|ts| crate::api::parse_ts(ts).is_some_and(|t| t.with_timezone(&Utc) <= now_utc))
        .unwrap_or(0);
    let mut indices = vec![now_index];
    let mut next_pick = now_utc + Duration::minutes(12);
    for (index, ts) in timestamps.iter().enumerate().skip(now_index + 1) {
        if indices.len() >= max_frames {
            break;
        }
        let Some(parsed) = crate::api::parse_ts(ts) else { continue };
        let parsed = parsed.with_timezone(&Utc);
        if parsed >= next_pick {
            indices.push(index);
            next_pick = parsed + Duration::minutes(12);
        }
    }
    indices
}

/// Candidate frames to fetch for the widget: up to `fallback_past` earlier
/// past frames, the current frame and up to `max_frames - 1` future frames
/// roughly 15 minutes apart. Empty when no past/current frame exists.
pub fn widget_fetch_indices(
    timestamps: &[String],
    now_utc: DateTime<Utc>,
    max_frames: usize,
    fallback_past: usize,
) -> Vec<usize> {
    let mut indices = select_widget_radar_indices(timestamps, now_utc, max_frames);
    let Some(&first) = indices.first() else { return indices };
    let first_in_past = crate::api::parse_ts(&timestamps[first])
        .is_some_and(|t| t.with_timezone(&Utc) <= now_utc);
    // Never fetch forecast-only frames: without a current/past frame the
    // widget has nothing honest to show.
    if !first_in_past {
        return Vec::new();
    }
    let fallback_start = first.saturating_sub(fallback_past);
    let mut with_fallback: Vec<usize> = (fallback_start..first)
        .filter(|&index| {
            crate::api::parse_ts(&timestamps[index])
                .is_some_and(|t| t.with_timezone(&Utc) <= now_utc)
        })
        .collect();
    with_fallback.append(&mut indices);
    with_fallback
}

#[cfg(test)]
mod tests;
