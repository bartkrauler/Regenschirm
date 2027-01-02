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
    METEOSWISS_RADAR_E0, METEOSWISS_RADAR_E1, METEOSWISS_RADAR_N0, METEOSWISS_RADAR_N1,
    SMHI_RADAR_E0, SMHI_RADAR_E1, SMHI_RADAR_N0, SMHI_RADAR_N1, ViewportLut, full_pixel,
    mercator_m_bbox_to_latlon, meteoswiss_lv95_to_mercator, render_mercator_rgba,
    smhi_tm_to_mercator, stereographic, tile_pixel_latlon, tm_forward, tm_inverse,
};
pub(crate) use projection::mercator_xy;
pub use nowcast::{
    Nowcast, RADAR_SAMPLE_MM_PER_HOUR, nowcast_from_samples, rain_rates_from_samples,
    samples_from_frames, samples_from_response,
};
pub use nowcast::RAIN_THRESHOLD;
pub(crate) use nowcast::nowcast_from_samples_with_horizon;

pub(crate) use overlay::encode_png_rgba;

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

/// Requested time window and frame limit for the home-screen radar widget.
/// `start_min` and `end_min` are offsets in minutes relative to `now`
/// (negative = past, positive = future). When the requested window targets the
/// future (`end_min > 0`) on a past-only radar, selection automatically mirrors
/// the span into the past so the widget still animates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WidgetRadarRequest {
    pub start_min: i32,
    pub end_min: i32,
    pub max_frames: usize,
}

impl Default for WidgetRadarRequest {
    fn default() -> Self {
        Self {
            start_min: 0,
            end_min: 120,
            max_frames: WIDGET_RADAR_FRAMES,
        }
    }
}

impl WidgetRadarRequest {
    pub const MIN_OFFSET_MIN: i32 = -120;
    pub const MAX_OFFSET_MIN: i32 = 120;

    pub fn new(start_min: i32, end_min: i32, max_frames: usize) -> Self {
        let a = start_min.clamp(Self::MIN_OFFSET_MIN, Self::MAX_OFFSET_MIN);
        let b = end_min.clamp(Self::MIN_OFFSET_MIN, Self::MAX_OFFSET_MIN);
        let (start_min, end_min) = if a <= b { (a, b) } else { (b, a) };
        Self {
            start_min,
            end_min,
            max_frames: max_frames.min(WIDGET_RADAR_FRAMES),
        }
    }
}

/// Pick up to `max_frames` chronologically ordered indices spanning `candidates`
/// evenly by timestamp. When `anchor_idx` lies inside `candidates`, ensure it is
/// included so the widget always has the current ("now") frame.
fn sample_even_by_time(
    candidates: &[(usize, DateTime<Utc>)],
    max_frames: usize,
    anchor_idx: usize,
) -> Vec<usize> {
    if candidates.is_empty() || max_frames == 0 {
        return Vec::new();
    }
    if candidates.len() <= max_frames {
        return candidates.iter().map(|&(idx, _)| idx).collect();
    }
    if max_frames == 1 {
        if let Some((idx, _)) = candidates.iter().find(|&&(idx, _)| idx == anchor_idx) {
            return vec![*idx];
        }
        return vec![candidates.last().unwrap().0];
    }
    let first_ms = candidates[0].1.timestamp_millis();
    let last_ms = candidates.last().unwrap().1.timestamp_millis();
    let span_ms = (last_ms - first_ms).max(0);
    let mut picked_pos: Vec<usize> = Vec::with_capacity(max_frames);
    let last_pos = candidates.len() - 1;
    for slot in 0..max_frames {
        let min_pos = picked_pos.last().map_or(0, |&p| p + 1);
        let remaining_after = max_frames - 1 - slot;
        let max_pos = last_pos - remaining_after;
        if slot == 0 {
            picked_pos.push(0);
            continue;
        }
        if slot == max_frames - 1 {
            picked_pos.push(last_pos);
            continue;
        }
        let target_ms = first_ms + span_ms * (slot as i64) / ((max_frames - 1) as i64);
        let mut best_pos = min_pos;
        let mut best_dist = (candidates[min_pos].1.timestamp_millis() - target_ms).abs();
        for (pos, &(_, ts)) in candidates
            .iter()
            .enumerate()
            .take(max_pos + 1)
            .skip(min_pos + 1)
        {
            let dist = (ts.timestamp_millis() - target_ms).abs();
            if dist < best_dist {
                best_dist = dist;
                best_pos = pos;
            }
        }
        picked_pos.push(best_pos);
    }

    // If `anchor_idx` ("now") is in the candidate range, snap the closest
    // picked slot to it so static fallback / radar_now always has the exact
    // current frame.
    if let Some(anchor_pos) = candidates.iter().position(|&(idx, _)| idx == anchor_idx)
        && !picked_pos.contains(&anchor_pos)
    {
        let anchor_ms = candidates[anchor_pos].1.timestamp_millis();
        if let Some((slot_idx, _)) = picked_pos
            .iter()
            .enumerate()
            .filter(|&(slot_idx, _)| {
                let prev_ok = slot_idx == 0 || picked_pos[slot_idx - 1] < anchor_pos;
                let next_ok =
                    slot_idx + 1 == picked_pos.len() || anchor_pos < picked_pos[slot_idx + 1];
                prev_ok && next_ok
            })
            .min_by_key(|&(_, &pos)| (candidates[pos].1.timestamp_millis() - anchor_ms).abs())
        {
            picked_pos[slot_idx] = anchor_pos;
        }
    }

    picked_pos.into_iter().map(|pos| candidates[pos].0).collect()
}

/// Pick the frames for the radar widget within `request`'s time window.
/// Returns empty when no timestamp is at or before `now_utc` (never shows
/// forecast-only data as "now"). When the requested window looks into the
/// future but the provider only delivers past frames, the same span length is
/// mirrored into the past so past-only radars still animate.
pub fn select_widget_radar_indices_for(
    timestamps: &[String],
    now_utc: DateTime<Utc>,
    request: WidgetRadarRequest,
) -> Vec<usize> {
    let request = WidgetRadarRequest::new(request.start_min, request.end_min, request.max_frames);
    if timestamps.is_empty() || request.max_frames == 0 {
        return Vec::new();
    }
    let parsed: Vec<(usize, DateTime<Utc>)> = timestamps
        .iter()
        .enumerate()
        .filter_map(|(i, ts)| {
            crate::api::parse_ts(ts).map(|t| (i, t.with_timezone(&Utc)))
        })
        .collect();
    let Some(now_pos) = parsed.iter().rposition(|&(_, t)| t <= now_utc) else {
        return Vec::new();
    };
    let (now_idx, now_ts) = parsed[now_pos];
    if request.max_frames == 1 {
        return vec![now_idx];
    }

    let in_range = |lo: DateTime<Utc>, hi: DateTime<Utc>| -> Vec<(usize, DateTime<Utc>)> {
        parsed.iter().copied().filter(|&(_, t)| t >= lo && t <= hi).collect()
    };

    let win_start = now_ts + Duration::minutes(i64::from(request.start_min));
    let win_end = now_ts + Duration::minutes(i64::from(request.end_min));
    let mut candidates = in_range(win_start, win_end);

    if candidates.len() < 2 {
        let span_min = i64::from(request.end_min - request.start_min).max(15);
        // Past-only radar (or missing forecast): mirror the requested span
        // into the past ending at `now_ts` so the widget still animates.
        let past_fallback = in_range(now_ts - Duration::minutes(span_min), now_ts);
        if past_fallback.len() >= 2 {
            candidates = past_fallback;
        } else {
            let all_past = in_range(
                now_ts - Duration::minutes(i64::from(WidgetRadarRequest::MAX_OFFSET_MIN)),
                now_ts,
            );
            if all_past.len() >= 2 {
                candidates = all_past;
            } else if candidates.is_empty() {
                candidates = vec![(now_idx, now_ts)];
            }
        }
    }

    sample_even_by_time(&candidates, request.max_frames, now_idx)
}

/// Default widget selection (`now` .. `+2 h`, falling back to past frames on
/// past-only radars).
pub fn select_widget_radar_indices(
    timestamps: &[String],
    now_utc: DateTime<Utc>,
    max_frames: usize,
) -> Vec<usize> {
    select_widget_radar_indices_for(
        timestamps,
        now_utc,
        WidgetRadarRequest {
            max_frames,
            ..WidgetRadarRequest::default()
        },
    )
}

/// Candidate frames to fetch for the widget: the selected frames plus up to
/// `fallback_past` earlier past frames immediately preceding `now` (so a
/// lagging or 404 newest slot falls back cleanly). Empty when no past/current
/// frame exists.
pub fn widget_fetch_indices_for(
    timestamps: &[String],
    now_utc: DateTime<Utc>,
    request: WidgetRadarRequest,
    fallback_past: usize,
) -> Vec<usize> {
    let selected = select_widget_radar_indices_for(timestamps, now_utc, request);
    if selected.is_empty() {
        return Vec::new();
    }
    let Some(now_idx) = timestamps
        .iter()
        .rposition(|ts| crate::api::parse_ts(ts).is_some_and(|t| t.with_timezone(&Utc) <= now_utc))
    else {
        return Vec::new();
    };
    let mut keep = vec![false; timestamps.len()];
    for idx in selected {
        keep[idx] = true;
    }
    let fallback_start = now_idx.saturating_sub(fallback_past);
    for idx in fallback_start..=now_idx {
        if crate::api::parse_ts(&timestamps[idx])
            .is_some_and(|t| t.with_timezone(&Utc) <= now_utc)
        {
            keep[idx] = true;
        }
    }
    keep.into_iter()
        .enumerate()
        .filter_map(|(idx, k)| k.then_some(idx))
        .collect()
}

/// Default candidate frames to fetch for the widget.
pub fn widget_fetch_indices(
    timestamps: &[String],
    now_utc: DateTime<Utc>,
    max_frames: usize,
    fallback_past: usize,
) -> Vec<usize> {
    widget_fetch_indices_for(
        timestamps,
        now_utc,
        WidgetRadarRequest {
            max_frames,
            ..WidgetRadarRequest::default()
        },
        fallback_past,
    )
}

#[cfg(test)]
mod tests;
