//! Radar decoding, polar-stereographic reprojection and viewport rendering.
//!
//! Bright Sky radar values are 0.01 mm per 5 minutes. The grid is a polar
//! stereographic projection; pixel centres sit at X = 1000*col, Y = -1000*row
//! (verified against the API's `latlon_position`). Also decodes provider PNG
//! overlays, reprojects SMHI's SWEREF99 TM grid, renders Web-Mercator overlays,
//! and paints them into Cairo/Android pixel buffers.

use base64::Engine;
use chrono::{DateTime, Duration, FixedOffset, Utc};
use std::cmp::Ordering;
use std::io::{Read, Write};

const A: f64 = 6378137.0;
const B: f64 = 6_356_752.314_245_18;
const LAT_TS: f64 = 60.0;
const LON0: f64 = 10.0;
const X0: f64 = 543_196.835_217_764;
const Y0: f64 = 3_622_588.861_931_002;

/// A decoded radar sub-grid together with its origin in full-grid pixels.
#[derive(Clone)]
pub struct RadarGrid {
    pub values: Vec<i16>,
    pub width: usize,
    pub height: usize,
    pub top: i32,
    pub left: i32,
}

fn ecc2() -> f64 { 1.0 - (B * B) / (A * A) }

fn t(phi_deg: f64) -> f64 {
    t_with_e(phi_deg, ecc2().sqrt())
}

fn t_with_e(phi_deg: f64, e: f64) -> f64 {
    let phi = phi_deg.to_radians();
    let s = e * phi.sin();
    (std::f64::consts::FRAC_PI_4 - phi / 2.0).tan() / ((1.0 - s) / (1.0 + s)).powf(e / 2.0)
}

/// Polar stereographic (north pole) projection, metres.
pub fn stereographic(lat: f64, lon: f64) -> (f64, f64) {
    let mc = LAT_TS.to_radians().cos() / (1.0 - ecc2() * LAT_TS.to_radians().sin().powi(2)).sqrt();
    let rho = A * mc * t(lat) / t(LAT_TS);
    let dl = (lon - LON0).to_radians();
    (X0 + rho * dl.sin(), Y0 - rho * dl.cos())
}

/// Fractional full-grid pixel (centre-based) for a coordinate.
pub fn full_pixel(lat: f64, lon: f64) -> (f64, f64) {
    let (x, y) = stereographic(lat, lon);
    (x / 1000.0, -y / 1000.0)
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

/// Rain at the location below this value is treated as dry so radar noise
/// does not trigger a nowcast or a notification. 2 = 0.24 mm/h.
pub const RAIN_THRESHOLD: i16 = 2;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Nowcast {
    Dry,
    Raining { ends_at: Option<DateTime<FixedOffset>> },
    Starting { starts_in_min: i64, ends_at: Option<DateTime<FixedOffset>> },
}

/// Point samples at one coordinate from decoded radar frames, oldest first.
/// `None` when no frame covers the coordinate.
pub fn samples_from_frames(
    frames: &[(String, RadarGrid)],
    lat: f64,
    lon: f64,
) -> Option<Vec<(DateTime<FixedOffset>, i16)>> {
    let mut samples: Vec<(DateTime<FixedOffset>, i16)> = frames.iter()
        .filter_map(|(ts, grid)| Some((crate::api::parse_ts(ts)?, grid.sample(lat, lon)?)))
        .collect();
    if samples.is_empty() { return None; }
    samples.sort_by_key(|(ts, _)| *ts);
    Some(samples)
}

/// Radar sample unit (`0.01 mm / 5 min`) expressed in mm/h.
pub const RADAR_SAMPLE_MM_PER_HOUR: f64 = 0.12;

/// Convert point samples into mm/h for the precipitation chart. Samples
/// older than 15 minutes mean the radar feed is stale and yield an empty
/// series so the chart falls back to the hourly forecast.
pub fn rain_rates_from_samples(
    samples: &[(DateTime<FixedOffset>, i16)],
    now: DateTime<Utc>,
) -> Vec<(DateTime<FixedOffset>, f64)> {
    let mut sorted = samples.to_vec();
    sorted.sort_by_key(|(ts, _)| *ts);
    let Some(current) = sorted.iter().rposition(|(ts, _)| ts.with_timezone(&Utc) <= now) else {
        return Vec::new();
    };
    if now.signed_duration_since(sorted[current].0.with_timezone(&Utc)) > Duration::minutes(15) {
        return Vec::new();
    }
    let horizon = now + Duration::minutes(125);
    let rates: Vec<_> = sorted.into_iter().skip(current)
        .filter(|(ts, _)| ts.with_timezone(&Utc) <= horizon)
        .map(|(ts, value)| (ts, value.max(0) as f64 * RADAR_SAMPLE_MM_PER_HOUR))
        .collect();
    if rates.len() < 2
        || rates.first().zip(rates.last()).is_none_or(|(first, last)| first.0 >= last.0)
    {
        return Vec::new();
    }
    rates
}

/// Default nowcast wrapper for DWD/GeoSphere: requires a complete dry horizon
/// 105 minutes ahead with 5- or 15-minute frame steps.
pub fn nowcast_from_samples(samples: Vec<(DateTime<FixedOffset>, i16)>, now: DateTime<Utc>) -> Option<Nowcast> {
    nowcast_from_samples_with_horizon(samples, now, 105, Some(&[5, 15]))
}

/// Shared nowcast classification for providers whose dry coverage is shorter
/// than two hours or uses another frame cadence. `steps == None` skips the
/// regular-step check (used by CHMI's +10..+60 min archive).
pub(crate) fn nowcast_from_samples_with_horizon(
    samples: Vec<(DateTime<FixedOffset>, i16)>,
    now: DateTime<Utc>,
    dry_horizon_minutes: i64,
    steps: Option<&[i64]>,
) -> Option<Nowcast> {
    let current = samples.iter().rposition(|(ts, _)| ts.with_timezone(&Utc) <= now)?;
    if now.signed_duration_since(samples[current].0.with_timezone(&Utc)) > Duration::minutes(15) {
        return None;
    }
    if samples[current].1 >= RAIN_THRESHOLD {
        let ends_at = samples.iter().skip(current + 1)
            .find(|(_, v)| *v < RAIN_THRESHOLD)
            .map(|(ts, _)| *ts);
        return Some(Nowcast::Raining { ends_at });
    }

    let start = (current + 1..samples.len())
        .find(|&i| samples[i].1 >= RAIN_THRESHOLD);
    let Some(start) = start else {
        // Frames end 2 h after the newest run, and that run is up to ~9 min
        // old: "now + 2 h" is never reached. Allow the same 15 minutes the
        // current frame may be old. DWD sends 5-minute steps, GeoSphere 15.
        let horizon = now + Duration::minutes(dry_horizon_minutes);
        let covered = match steps {
            None => samples.last().is_some_and(|(ts, _)| ts.with_timezone(&Utc) >= horizon),
            Some(allowed) => {
                let step = samples[current..].windows(2).next().map(|w| w[1].0 - w[0].0);
                let regular = step.is_some_and(|d| {
                    allowed.iter().any(|m| d == Duration::minutes(*m))
                });
                regular
                    && samples.last()
                        .is_some_and(|(ts, _)| ts.with_timezone(&Utc) >= horizon)
                    && samples[current..].windows(2)
                        .all(|w| Some(w[1].0 - w[0].0) == step)
            }
        };
        return covered.then_some(Nowcast::Dry);
    };

    let starts_in_min = (samples[start].0.with_timezone(&Utc) - now).num_minutes().max(0);
    let ends_at = samples.iter().skip(start + 1)
        .find(|(_, v)| *v < RAIN_THRESHOLD)
        .map(|(ts, _)| *ts);
    Some(Nowcast::Starting { starts_in_min, ends_at })
}

/// Web-Mercator inverse: a pixel inside tile (z,x,y) -> (lat, lon).
#[cfg(test)]
pub fn tile_pixel_latlon(z: u32, x: u32, y: u32, px: f64, py: f64, size: f64) -> (f64, f64) {
    let n = 2f64.powi(z as i32);
    let lon = (x as f64 + px / size) / n * 360.0 - 180.0;
    let lat = (std::f64::consts::PI * (1.0 - 2.0 * (y as f64 + py / size) / n)).sinh().atan().to_degrees();
    (lat, lon)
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

/// SMHI burns its own palette into the PNG (grays for drizzle/ground clutter,
/// then blue, green, yellow, orange, red). Remap it onto the shared DWD
/// palette so every provider matches the mm/h legend; alpha is the same 75 %
/// as `color_rgba_for`.
fn smhi_palette_rgba(r: u8, g: u8, b: u8) -> Option<[u8; 4]> {
    let value = if r == g && g == b {
        // Very weak echoes / drizzle / instrument noise.
        1
    } else if b > 150 && r < 60 {
        // Cyan is SMHI's light rain, deep blue its moderate step.
        if g >= 130 { 1 } else { 10 }
    } else if g > 100 && r < 60 && b < 80 {
        // Dark green is moderate, the bright green shades approach heavy.
        if r > 5 || g > 190 { 60 } else { 30 }
    } else if r > 220 && g > 180 && b < 80 {
        60
    } else if r > 220 && g >= 60 {
        100
    } else if r > 180 && g < 80 {
        200
    } else {
        return None;
    };
    Some(color_rgba_for(value))
}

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

/// Precomputed mapping from viewport pixels to flat indices in a `RadarGrid`.
/// Reused across every radar frame until the viewport or grid bounds change.
pub struct ViewportLut {
    width: usize,
    height: usize,
    indices: Vec<u32>,
    has_overlap: bool,
}

impl ViewportLut {
    /// Precompute the pixel-to-grid-cell mapping for one viewport/grid. The
    /// unrotated Web-Mercator path runs trig once per column/row instead of per
    /// pixel; rotated viewports fall back to the per-pixel path.
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        grid: &RadarGrid,
        width: usize,
        height: usize,
        center_lat: f64,
        center_lon: f64,
        zoom: f64,
        rotation: f64,
        tile_size: f64,
    ) -> Self {
        let mut indices = vec![u32::MAX; width * height];
        if width == 0 || height == 0 || grid.width == 0 || grid.height == 0 {
            return Self { width, height, indices, has_overlap: false };
        }
        if !tile_size.is_finite() || tile_size <= 0.0 {
            return Self { width, height, indices, has_overlap: false };
        }
        let map_size = tile_size * 2f64.powf(zoom);
        if !map_size.is_finite() || map_size <= 0.0 {
            return Self { width, height, indices, has_overlap: false };
        }
        let cx = (center_lon + 180.0) / 360.0 * map_size;
        let sin_lat = center_lat.clamp(-85.0511287798, 85.0511287798).to_radians().sin();
        let cy = (0.5 - ((1.0 + sin_lat) / (1.0 - sin_lat)).ln() / (4.0 * std::f64::consts::PI))
            * map_size;
        let half_w = width as f64 * 0.5;
        let half_h = height as f64 * 0.5;
        let gw = grid.width as i64;
        let gh = grid.height as i64;
        let left = grid.left as f64;
        let top = grid.top as f64;
        let mut has_overlap = false;

        if rotation.abs() < 1e-6 {
            let e = ecc2().sqrt();
            let t_lat_ts = t(LAT_TS);
            let mc = LAT_TS.to_radians().cos()
                / (1.0 - ecc2() * LAT_TS.to_radians().sin().powi(2)).sqrt();
            let scale_km = (A * mc / t_lat_ts) / 1000.0;
            let x0_km = X0 / 1000.0 - left;
            let y0_km = -Y0 / 1000.0 - top;

            // Unrotated Web Mercator separates X (lon) and Y (lat), so trig runs
            // once per column/row instead of once per pixel.
            let mut columns = Vec::with_capacity(width);
            for px in 0..width {
                let wx = cx + (px as f64 + 0.5 - half_w);
                let lon = (wx / map_size) * 360.0 - 180.0;
                let dl = (lon - LON0).to_radians();
                columns.push((dl.sin(), dl.cos()));
            }
            for py in 0..height {
                let wy = cy + (py as f64 + 0.5 - half_h);
                if !(0.0..=map_size).contains(&wy) {
                    continue;
                }
                let lat = (std::f64::consts::PI * (1.0 - 2.0 * wy / map_size))
                    .sinh()
                    .atan()
                    .to_degrees();
                let rho_km = scale_km * t_with_e(lat, e);
                let row_off = py * width;
                for (px, &(sin, cos)) in columns.iter().enumerate() {
                    let c = (x0_km + rho_km * sin).round() as i64;
                    let r = (y0_km + rho_km * cos).round() as i64;
                    if c >= 0 && r >= 0 && c < gw && r < gh {
                        indices[row_off + px] = (r as usize * grid.width + c as usize) as u32;
                        has_overlap = true;
                    }
                }
            }
        } else {
            let (sin_r, cos_r) = (-rotation).sin_cos();
            for py in 0..height {
                let dy = py as f64 + 0.5 - half_h;
                let row_off = py * width;
                for px in 0..width {
                    let dx = px as f64 + 0.5 - half_w;
                    let wx = cx + dx * cos_r - dy * sin_r;
                    let wy = cy + dx * sin_r + dy * cos_r;
                    if !(0.0..=map_size).contains(&wy) {
                        continue;
                    }
                    let lon = (wx / map_size) * 360.0 - 180.0;
                    let lat = (std::f64::consts::PI * (1.0 - 2.0 * wy / map_size))
                        .sinh()
                        .atan()
                        .to_degrees();
                    let (cf, rf) = full_pixel(lat, lon);
                    let c = (cf - left).round() as i64;
                    let r = (rf - top).round() as i64;
                    if c >= 0 && r >= 0 && c < gw && r < gh {
                        indices[row_off + px] = (r as usize * grid.width + c as usize) as u32;
                        has_overlap = true;
                    }
                }
            }
        }

        Self { width, height, indices, has_overlap }
    }

    pub fn has_overlap(&self) -> bool {
        self.has_overlap
    }

    /// Paint a grid into a zeroed premultiplied Cairo ARGB32 pixel buffer.
    pub fn paint_argb32(&self, grid: &RadarGrid, buf: &mut [u8], stride: usize) {
        let values = &grid.values;
        for py in 0..self.height {
            let row_idx = &self.indices[py * self.width..(py + 1) * self.width];
            let row_buf = &mut buf[py * stride..py * stride + self.width * 4];
            for (&idx, dst) in row_idx.iter().zip(row_buf.as_chunks_mut::<4>().0) {
                if let Some(&v) = values.get(idx as usize)
                    && v > 0 {
                        dst.copy_from_slice(&premul_argb_for(v).to_ne_bytes());
                    }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_encoder_round_trips_rgba_and_writes_valid_crc() {
        let rgba = vec![
            255, 0, 0, 191, 0, 0, 0, 0,
            0, 128, 255, 191, 10, 20, 30, 191,
        ];
        let png = encode_png_rgba(2, 2, &rgba).expect("encode");
        // Validate every chunk checksum independently (covers IHDR, IDAT and IEND).
        let crc_of = |bytes: &[u8]| -> u32 {
            let mut crc = 0xffff_ffffu32;
            for &byte in bytes {
                crc ^= byte as u32;
                for _ in 0..8 {
                    crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
                }
            }
            !crc
        };
        let mut pos = 8;
        let mut saw_idat = false;
        let mut ihdr_crc = 0;
        while pos + 12 <= png.len() {
            let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
            let kind = &png[pos + 4..pos + 8];
            let data = &png[pos + 8..pos + 8 + len];
            let stored = u32::from_be_bytes(
                png[pos + 8 + len..pos + 12 + len].try_into().unwrap(),
            );
            let mut type_and_data = Vec::with_capacity(4 + len);
            type_and_data.extend_from_slice(kind);
            type_and_data.extend_from_slice(data);
            assert_eq!(
                stored, crc_of(&type_and_data),
                "CRC for chunk {}", String::from_utf8_lossy(kind),
            );
            match kind {
                b"IHDR" => {
                    assert_eq!(data, [0, 0, 0, 2, 0, 0, 0, 2, 8, 6, 0, 0, 0]);
                    ihdr_crc = stored;
                }
                b"IDAT" => saw_idat |= !data.is_empty(),
                _ => {}
            }
            pos += 12 + len;
        }
        assert_eq!(pos, png.len(), "complete chunk stream");
        assert_eq!(ihdr_crc, 0x72b6_0d24, "known-good IHDR CRC");
        assert!(saw_idat, "non-empty IDAT chunk");
        assert!(png.ends_with(&[b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82]));
        let (w, h, decoded) = decode_png_rgba(&png).expect("decode");
        assert_eq!((w, h), (2, 2));
        assert_eq!(decoded, rgba);
        assert!(encode_png_rgba(2, 2, &[0; 8]).is_err());
        assert!(encode_png_rgba(0, 1, &[]).is_err());
    }

    #[test]
    fn compress_overlays_keeps_final_alpha() {
        let img = RadarOverlayImage {
            width: 1, height: 1, north: 1.0, south: 0.0, west: 0.0, east: 1.0,
            rgba: vec![255, 0, 0, 191],
        };
        let mut frames = RadarFrames {
            frames: vec![("2026-12-23T08:00:00+01:00".into(), RadarFrameData::Overlay(img))],
            has_forecast: true,
            quota: None,
        };
        frames.compress_overlays();
        let decoded = match &frames.frames[0].1 {
            RadarFrameData::Png { bytes, north, south, west, east, dim } => {
                assert!(!*dim, "stored overlays already carry final alpha");
                overlay_from_png(bytes, *north, *south, *west, *east, *dim).expect("decode")
            }
            _ => panic!("overlay was not compressed"),
        };
        assert_eq!(decoded.rgba, vec![255, 0, 0, 191]);
    }

    #[test]
    fn widget_fetch_indices_include_bounded_past_fallback() {
        let start = DateTime::parse_from_rfc3339("2026-11-22T23:00:00+01:00").unwrap();
        let timestamps: Vec<String> = (0..12)
            .map(|i| (start + Duration::minutes(5 * i)).to_rfc3339())
            .collect();
        let now = DateTime::parse_from_rfc3339("2026-11-22T23:12:00+01:00")
            .unwrap().with_timezone(&Utc);
        // Current index is 2: three fallback past frames + current + future picks.
        assert_eq!(
            widget_fetch_indices(&timestamps, now, 6, WIDGET_FALLBACK_5MIN),
            vec![0, 1, 2, 5, 8, 11],
        );
        assert_eq!(widget_fetch_indices(&timestamps, now, 6, 1), vec![1, 2, 5, 8, 11]);
        // All future: nothing to fall back to, do not fetch forecast-only data.
        let future = timestamps[3..].to_vec();
        assert!(widget_fetch_indices(&future, now, 6, 3).is_empty());
    }

    #[test]
    fn widget_radar_indices_pick_now_and_fifteen_minute_steps() {
        let start = DateTime::parse_from_rfc3339("2026-11-22T23:00:00+01:00").unwrap();
        let timestamps: Vec<String> = (0..27)
            .map(|i| (start + Duration::minutes(5 * i)).to_rfc3339())
            .collect();
        let now = DateTime::parse_from_rfc3339("2026-11-22T23:12:00+01:00")
            .unwrap().with_timezone(&Utc);
        let picks = select_widget_radar_indices(&timestamps, now, 6);
        assert_eq!(picks, vec![2, 5, 8, 11, 14, 17]);
        // Fewer frames than requested: no duplicates, just stop at the end.
        let short = select_widget_radar_indices(&timestamps[..5], now, 6);
        assert_eq!(short, vec![2]);
        assert!(select_widget_radar_indices(&[], now, 6).is_empty());
        assert!(select_widget_radar_indices(&timestamps, now, 0).is_empty());
    }

    #[test]
    fn decode_fixture_frame() {
        let r: crate::api::RadarResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/radar_small.json")).unwrap();
        let bbox = r.bbox.unwrap();
        let g = decode(&r.radar[0].precipitation_5, &bbox).unwrap();
        assert_eq!(g.width, 21);
        assert_eq!(g.height, 21);
        assert_eq!(g.values.len(), 441);
    }

    #[test]
    fn rejects_oversized_bbox_before_inflating() {
        let err = decode("eF5jGAWjYBTQEQAAA3IAAQ==", &[0, 0, 100_000, 100_000])
            .err().expect("oversized bbox");
        assert!(err.contains("too large"), "{err}");
        // i32 extremes overflow a u64 cell count without panicking.
        assert!(decode("eF5jGAWjYBTQEQAAA3IAAQ==", &[i32::MIN, i32::MIN, i32::MAX, i32::MAX]).is_err());
    }

    #[test]
    fn inflate_stops_one_byte_past_the_grid() {
        use std::io::Write;
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(&[0u8; 2000]).unwrap();
        let comp = enc.finish().unwrap();
        // 21x21 i16 grid expects 882 bytes; the payload holds 2000.
        assert_eq!(inflate_capped(&comp, 882).unwrap().len(), 883);
    }

    #[test]
    fn projection_matches_api_reference() {
        // radar_small.json was fetched for lat=52.52 lon=13.405,
        // bbox=[406,774,426,794], latlon_position={x:9.502,y:10.26}.
        let (cf, rf) = full_pixel(52.52, 13.405);
        let x = cf - 774.0;
        let y = rf - 406.0;
        assert!((x - 9.502).abs() < 0.02, "x={x}");
        assert!((y - 10.26).abs() < 0.02, "y={y}");
    }

    #[test]
    fn mercator_center() {
        let (lat, lon) = tile_pixel_latlon(0, 0, 0, 128.0, 128.0, 256.0);
        assert!(lat.abs() < 1e-9);
        assert!(lon.abs() < 1e-9);
    }

    #[test]
    fn color_scale() {
        assert_eq!(color_for(0), [0, 0, 0, 0]);
        assert_eq!(color_for(-3), [0, 0, 0, 0]);
        assert_eq!(color_for(1)[3], 191);       // light rain, opaque-ish
        assert_eq!(color_for(1000)[..3], [0xe0, 0x1b, 0x24]); // extreme
    }

    #[test]
    fn premul_argb_matches_color_for() {
        for v in -5..=300 {
            let [r, g, b, a] = color_for(v);
            let expected = if a == 0 {
                0
            } else {
                let scale = |c: u8| (c as u32 * a as u32 + 127) / 255;
                ((a as u32) << 24) | (scale(r) << 16) | (scale(g) << 8) | scale(b)
            };
            assert_eq!(premul_argb_for(v), expected, "mismatch at value {v}");
        }
    }

    #[test]
    fn viewport_lut_paints_wet_skips_dry_and_detects_miss() {
        let (cf, rf) = full_pixel(TEST_LAT, TEST_LON);
        let (c, r) = (cf.round() as i32, rf.round() as i32);
        let wet = RadarGrid { values: vec![50; 9], width: 3, height: 3, top: r - 1, left: c - 1 };
        let lut = ViewportLut::build(&wet, 64, 64, TEST_LAT, TEST_LON, 8.0, 0.0, 256.0);
        assert!(lut.has_overlap(), "Berlin grid must overlap Berlin viewport");

        let mut buf = vec![0u8; 64 * 64 * 4];
        lut.paint_argb32(&wet, &mut buf, 64 * 4);
        let center_off = (32 * 64 + 32) * 4;
        assert_eq!(
            &buf[center_off..center_off + 4],
            &premul_argb_for(50).to_ne_bytes(),
            "viewport center must paint Berlin rain pixel"
        );

        let dry = RadarGrid { values: vec![0; 9], width: 3, height: 3, top: r - 1, left: c - 1 };
        let mut dry_buf = vec![0u8; 64 * 64 * 4];
        lut.paint_argb32(&dry, &mut dry_buf, 64 * 4);
        assert!(dry_buf.iter().all(|&b| b == 0), "dry grid must stay transparent");

        let rotated = ViewportLut::build(&wet, 64, 64, TEST_LAT, TEST_LON, 8.0, 0.5, 256.0);
        assert!(rotated.has_overlap());
        let mut rot_buf = vec![0u8; 64 * 64 * 4];
        rotated.paint_argb32(&wet, &mut rot_buf, 64 * 4);
        assert_eq!(&rot_buf[center_off..center_off + 4], &premul_argb_for(50).to_ne_bytes());

        let outside = ViewportLut::build(&wet, 64, 64, 0.0, 0.0, 8.0, 0.0, 256.0);
        assert!(!outside.has_overlap(), "viewport at equator must not overlap Berlin grid");
    }

    #[test]
    fn viewport_lut_respects_tile_size() {
        // The same ground area is one zoom level lower with 512 px vector tiles;
        // both must map every viewport pixel to the same radar cell.
        let (cf, rf) = full_pixel(TEST_LAT, TEST_LON);
        let (c, r) = (cf.round() as i32, rf.round() as i32);
        let wet = RadarGrid { values: vec![50; 9], width: 3, height: 3, top: r - 1, left: c - 1 };
        let raster = ViewportLut::build(&wet, 64, 64, TEST_LAT, TEST_LON, 8.0, 0.0, 256.0);
        let vector = ViewportLut::build(&wet, 64, 64, TEST_LAT, TEST_LON, 7.0, 0.0, 512.0);
        let mut raster_buf = vec![0u8; 64 * 64 * 4];
        let mut vector_buf = vec![0u8; 64 * 64 * 4];
        raster.paint_argb32(&wet, &mut raster_buf, 64 * 4);
        vector.paint_argb32(&wet, &mut vector_buf, 64 * 4);
        assert_eq!(raster_buf, vector_buf);
        assert!(vector_buf.iter().any(|&b| b != 0), "wet grid must paint");
    }

    const TEST_LAT: f64 = 52.52;
    const TEST_LON: f64 = 13.405;

    fn at(min: i64) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339("2026-11-23T13:00:00+01:00").unwrap()
            + chrono::Duration::minutes(min)
    }

    fn test_frame(min: i64, value: i16) -> (String, RadarGrid) {
        let (cf, rf) = full_pixel(TEST_LAT, TEST_LON);
        let (c, r) = (cf.round() as i32, rf.round() as i32);
        let grid = RadarGrid {
            values: vec![value; 9], width: 3, height: 3,
            top: r - 1, left: c - 1,
        };
        (at(min).to_rfc3339(), grid)
    }

    /// The production path without the HTTP fetch: frames → samples → episode.
    fn nowcast_of(
        frames: &[(String, RadarGrid)],
        lat: f64,
        lon: f64,
        now: DateTime<Utc>,
    ) -> Option<Nowcast> {
        nowcast_from_samples(samples_from_frames(frames, lat, lon)?, now)
    }

    #[test]
    fn nowcast_starts_and_ends() {
        let frames = vec![
            test_frame(20, 0), test_frame(25, 0), test_frame(30, 0),
            test_frame(35, 2), test_frame(40, 9), test_frame(45, 1),
        ];
        let nc = nowcast_of(&frames, TEST_LAT, TEST_LON, at(30).with_timezone(&Utc));
        assert_eq!(nc, Some(Nowcast::Starting {
            starts_in_min: 5,
            ends_at: Some(at(45)),
        }));
    }

    #[test]
    fn nowcast_already_raining() {
        let frames = vec![
            test_frame(20, 4), test_frame(25, 3), test_frame(30, 2),
            test_frame(35, 1), test_frame(40, 0),
        ];
        let nc = nowcast_of(&frames, TEST_LAT, TEST_LON, at(30).with_timezone(&Utc));
        assert_eq!(nc, Some(Nowcast::Raining { ends_at: Some(at(35)) }));
    }

    #[test]
    fn nowcast_dry_and_coverage() {        let short = vec![test_frame(25, 0), test_frame(30, 1), test_frame(35, 0)];
        assert_eq!(nowcast_of(&short, TEST_LAT, TEST_LON, at(30).with_timezone(&Utc)), None);

        let covered: Vec<_> = (30..=145).step_by(5).map(|min| test_frame(min, 0)).collect();
        let nc = nowcast_of(&covered, TEST_LAT, TEST_LON, at(30).with_timezone(&Utc));
        assert_eq!(nc, Some(Nowcast::Dry));
        let mut gapped = covered.clone();
        gapped.remove(12);
        assert_eq!(nowcast_of(&gapped, TEST_LAT, TEST_LON, at(30).with_timezone(&Utc)), None);

        // Real Bright Sky answers end at "newest run + 2 h", and the run is
        // 4-9 minutes old: 9 minutes after minute 25 the last frame is 145.
        let live: Vec<_> = (25..=145).step_by(5).map(|min| test_frame(min, 0)).collect();
        let late = at(34).with_timezone(&Utc);
        assert_eq!(nowcast_of(&live, TEST_LAT, TEST_LON, late), Some(Nowcast::Dry));
        // Too little forecast is still not "dry for two hours".
        let short_run: Vec<_> = (25..=125).step_by(5).map(|min| test_frame(min, 0)).collect();
        assert_eq!(nowcast_of(&short_run, TEST_LAT, TEST_LON, late), None);

        // A wet frame older than 15 minutes is not current weather.
        let stale = vec![test_frame(0, 4), test_frame(150, 4)];
        assert_eq!(nowcast_of(&stale, TEST_LAT, TEST_LON, at(30).with_timezone(&Utc)), None);

        // Test grid is around Berlin; the origin is outside it.
        assert_eq!(nowcast_of(&covered, 0.0, 0.0, at(30).with_timezone(&Utc)), None);
        // No frame at or before "now".
        assert_eq!(nowcast_of(&covered[2..], TEST_LAT, TEST_LON, at(30).with_timezone(&Utc)), None);
        // Out-of-coverage 404 yields an empty RadarResponse without bbox.
        let empty = crate::api::RadarResponse { radar: Vec::new(), bbox: None };
        assert!(decode_all(&empty).unwrap().is_empty());
    }

    #[test]
    fn nowcast_accepts_quarter_hour_steps() {
        let quarter: Vec<_> = (30..=150).step_by(15).map(|min| test_frame(min, 0)).collect();
        assert_eq!(nowcast_of(&quarter, TEST_LAT, TEST_LON, at(30).with_timezone(&Utc)), Some(Nowcast::Dry));
        let mut gapped = quarter.clone();
        gapped.remove(4);
        assert_eq!(nowcast_of(&gapped, TEST_LAT, TEST_LON, at(30).with_timezone(&Utc)), None);
    }

    #[test]
    fn decode_all_caps_frame_count_and_total_cells() {
        let fixture: crate::api::RadarResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/radar_small.json")).unwrap();
        let frame = fixture.radar[0].clone();
        let too_many = crate::api::RadarResponse {
            radar: (0..=MAX_FRAMES).map(|i| crate::api::RadarFrame {
                timestamp: format!("2026-11-23T13:{i:02}:00+01:00"),
                ..frame.clone()
            }).collect(),
            bbox: fixture.bbox.clone(),
        };
        assert!(matches!(decode_all(&too_many), Err(error) if error.contains("too many")));

        let bbox = [0, 0, 1999, 1999];
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut enc, &vec![0u8; 2000 * 2000 * 2]).unwrap();
        let payload = base64::engine::general_purpose::STANDARD.encode(enc.finish().unwrap());
        let big = crate::api::RadarFrame {
            timestamp: "2026-11-23T13:00:00+01:00".into(),
            precipitation_5: payload,
        };
        // 17 frames × 4M cells = 68M cells, past the 64M total cap.
        let too_large = crate::api::RadarResponse {
            radar: vec![big; 17],
            bbox: Some(bbox.to_vec()),
        };
        assert!(matches!(decode_all(&too_large), Err(error) if error.contains("too large")));
    }

    #[test]
    fn rain_rates_convert_units_and_drop_stale_samples() {
        let now = at(30).with_timezone(&Utc);
        let samples = vec![
            test_frame(25, 0), test_frame(30, 10), test_frame(35, 20), test_frame(40, 3),
        ].into_iter().map(|(ts, grid)| {
            let t = crate::api::parse_ts(&ts).unwrap();
            (t, grid.sample(TEST_LAT, TEST_LON).unwrap())
        }).collect::<Vec<_>>();
        let rates = rain_rates_from_samples(&samples, now);
        assert_eq!(rates.len(), 3, "current and future samples only");
        assert!((rates[0].1 - 1.2).abs() < 1e-9);
        assert!((rates[1].1 - 2.4).abs() < 1e-9);
        assert_eq!(rates[0].0, at(30));

        // Older than 15 minutes: stale feed yields no high-resolution series.
        let later = at(60).with_timezone(&Utc);
        assert!(rain_rates_from_samples(&samples, later).is_empty());
        // Exactly 15 minutes is still fresh; one second beyond is stale.
        let boundary = vec![(at(30), 10), (at(50), 20)];
        let now15 = at(45).with_timezone(&Utc);
        assert_eq!(rain_rates_from_samples(&boundary, now15).len(), 2);
        assert!(rain_rates_from_samples(&boundary, now15 + Duration::seconds(1)).is_empty());
        // No sample at or before now yet.
        assert!(rain_rates_from_samples(&samples[1..], at(20).with_timezone(&Utc)).is_empty());
        assert!(rain_rates_from_samples(&[], now).is_empty());
        // A single sample (or one beyond the lead-in horizon) cannot form a series.
        assert!(rain_rates_from_samples(&[(at(30), 10)], at(30).with_timezone(&Utc)).is_empty());
        let far_future = vec![(at(30), 10), (at(30) + Duration::minutes(126), 20)];
        assert!(rain_rates_from_samples(&far_future, at(30).with_timezone(&Utc)).is_empty());
        // Two fresh samples entirely in the past cannot form a forecast series.
        let past_only = vec![(at(25), 5), (at(30), 10)];
        assert!(rain_rates_from_samples(&past_only, at(32).with_timezone(&Utc)).is_empty());
        // Duplicate timestamps would make the lead-in span collapse to one millisecond.
        let duplicate = vec![(at(30), 10), (at(30), 20)];
        assert!(rain_rates_from_samples(&duplicate, at(30).with_timezone(&Utc)).is_empty());
    }

    #[test]
    fn frames_samples_cover_the_coordinate() {
        let frames = vec![test_frame(30, 4), test_frame(25, 2)];
        let samples = samples_from_frames(&frames, TEST_LAT, TEST_LON).expect("samples");
        assert_eq!(samples.len(), 2);
        assert_eq!(samples[0].1, 2, "sorted oldest first");
        assert_eq!(samples[1].1, 4);
        assert!(samples_from_frames(&frames, 0.0, 0.0).is_none());
    }

    #[test]
    fn samples_from_response_applies_the_same_caps() {
        let fixture: crate::api::RadarResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/radar_small.json")).unwrap();
        let frame = fixture.radar[0].clone();
        let now = crate::api::parse_ts("2026-11-23T13:00:00+01:00").unwrap().with_timezone(&Utc);
        let too_many = crate::api::RadarResponse {
            radar: (0..=MAX_FRAMES).map(|i| crate::api::RadarFrame {
                timestamp: format!("2026-11-23T13:{i:02}:00+01:00"),
                ..frame.clone()
            }).collect(),
            bbox: fixture.bbox.clone(),
        };
        assert!(samples_from_response(&too_many, 52.52, 13.405, now).is_none());

        let bbox = [0, 0, 1999, 1999];
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut enc, &vec![0u8; 2000 * 2000 * 2]).unwrap();
        let payload = base64::engine::general_purpose::STANDARD.encode(enc.finish().unwrap());
        let big = crate::api::RadarFrame {
            timestamp: "2026-11-23T13:00:00+01:00".into(),
            precipitation_5: payload,
        };
        let too_large = crate::api::RadarResponse {
            radar: vec![big; 17],
            bbox: Some(bbox.to_vec()),
        };
        assert!(samples_from_response(&too_large, 52.52, 13.405, now).is_none());
    }
}

/// Mercator-projected radar image for mobile map overlays.
#[derive(Debug, Clone)]
pub struct RadarOverlayImage {
    pub width: u32,
    pub height: u32,
    pub north: f64,
    pub south: f64,
    pub west: f64,
    pub east: f64,
    pub rgba: Vec<u8>,
}

fn inverse_stereographic(x_m: f64, y_m: f64) -> (f64, f64) {
    let e = ecc2().sqrt();
    let mc = LAT_TS.to_radians().cos() / (1.0 - ecc2() * LAT_TS.to_radians().sin().powi(2)).sqrt();
    let rho = ((x_m - X0).powi(2) + (y_m - Y0).powi(2)).sqrt();
    if rho < 1e-9 { return (90.0, LON0); }
    let t = rho * t_with_e(LAT_TS, e) / (A * mc);
    let mut phi = std::f64::consts::FRAC_PI_2 - 2.0 * t.atan();
    for _ in 0..10 {
        let s = e * phi.sin();
        phi = std::f64::consts::FRAC_PI_2 - 2.0 * (t * ((1.0 - s) / (1.0 + s)).powf(e / 2.0)).atan();
    }
    (phi.to_degrees(), LON0 + (x_m - X0).atan2(-(y_m - Y0)).to_degrees())
}

pub(crate) fn mercator_xy(lat: f64, lon: f64) -> (f64, f64) {
    let lat = lat.clamp(-85.0511287798, 85.0511287798).to_radians();
    ((lon + 180.0) / 360.0, 0.5 - (lat.tan() + 1.0 / lat.cos()).ln() / (2.0 * std::f64::consts::PI))
}

fn mercator_latlon(mx: f64, my: f64) -> (f64, f64) {
    ((std::f64::consts::PI * (1.0 - 2.0 * my)).sinh().atan().to_degrees(), mx * 360.0 - 180.0)
}

/// Render a decoded grid as a Web-Mercator RGBA8888 image (Android
/// `Bitmap.Config.ARGB_8888`), sized so the long edge is at most `max_dim`.
pub fn render_mercator_rgba(grid: &RadarGrid, max_dim: u32) -> Option<RadarOverlayImage> {
    if max_dim == 0 || grid.width == 0 || grid.height == 0 { return None; }
    // The projected grid edges bulge northwards between the corners, so sample
    // the whole border instead of only the four corners (Sylt would clip).
    let mut bounds = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
    let mut add = |cf: f64, rf: f64| {
        let (lat, lon) = inverse_stereographic(cf * 1000.0, -rf * 1000.0);
        let (mx, my) = mercator_xy(lat, lon);
        bounds.0 = bounds.0.min(mx); bounds.1 = bounds.1.max(mx);
        bounds.2 = bounds.2.min(my); bounds.3 = bounds.3.max(my);
    };
    let left = grid.left as f64 - 0.5;
    let right = grid.left as f64 + grid.width as f64 - 0.5;
    let top = grid.top as f64 - 0.5;
    let bottom = grid.top as f64 + grid.height as f64 - 0.5;
    for col in 0..=grid.width {
        let cf = left + col as f64;
        add(cf, top);
        add(cf, bottom);
    }
    for row in 1..grid.height {
        let rf = top + row as f64;
        add(left, rf);
        add(right, rf);
    }
    let (min_x, max_x, min_y, max_y) = bounds;
    let (range_x, range_y) = (max_x - min_x, max_y - min_y);
    if range_x.partial_cmp(&0.0) != Some(Ordering::Greater)
        || range_y.partial_cmp(&0.0) != Some(Ordering::Greater)
    {
        return None;
    }
    let longest = range_x.max(range_y);
    let width = ((max_dim as f64 * range_x / longest).round() as u32).clamp(1, max_dim);
    let height = ((max_dim as f64 * range_y / longest).round() as u32).clamp(1, max_dim);
    let mut rgba = vec![0u8; width as usize * height as usize * 4];

    // Unrotated Web Mercator separates X (lon) and Y (lat), so trig runs once
    // per column/row instead of once per pixel (same as `ViewportLut::build`).
    let e = ecc2().sqrt();
    let t_lat_ts = t(LAT_TS);
    let mc = LAT_TS.to_radians().cos()
        / (1.0 - ecc2() * LAT_TS.to_radians().sin().powi(2)).sqrt();
    let scale_km = (A * mc / t_lat_ts) / 1000.0;
    let x0_km = X0 / 1000.0 - grid.left as f64;
    let y0_km = -Y0 / 1000.0 - grid.top as f64;
    let gw = grid.width as i64;
    let gh = grid.height as i64;
    let mut columns = Vec::with_capacity(width as usize);
    for px in 0..width {
        let mx = min_x + (px as f64 + 0.5) / width as f64 * range_x;
        let lon = mx * 360.0 - 180.0;
        let dl = (lon - LON0).to_radians();
        columns.push((dl.sin(), dl.cos()));
    }
    for py in 0..height {
        let my = min_y + (py as f64 + 0.5) / height as f64 * range_y;
        let lat = (std::f64::consts::PI * (1.0 - 2.0 * my)).sinh().atan().to_degrees();
        let rho_km = scale_km * t_with_e(lat, e);
        let row_off = py as usize * width as usize;
        for (px, &(sin, cos)) in columns.iter().enumerate() {
            let c = (x0_km + rho_km * sin).round() as i64;
            let r = (y0_km + rho_km * cos).round() as i64;
            if c >= 0 && r >= 0 && c < gw && r < gh {
                let off = (row_off + px) * 4;
                rgba[off..off + 4].copy_from_slice(&color_rgba_for(
                    grid.values[r as usize * grid.width + c as usize],
                ));
            }
        }
    }
    let (north, west) = mercator_latlon(min_x, min_y);
    let (south, east) = mercator_latlon(max_x, max_y);
    Some(RadarOverlayImage { width, height, north, south, west, east, rgba })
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

/// Encode straight RGBA8 pixels as a non-interlaced PNG using the existing
/// flate2 dependency (filter 0 rows).
fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err("empty PNG".into());
    }
    let stride = (width as usize).checked_mul(4).ok_or("PNG stride overflow")?;
    let expected = stride.checked_mul(height as usize).ok_or("PNG size overflow")?;
    if rgba.len() != expected {
        return Err("RGBA length does not match dimensions".into());
    }
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    for row in rgba.chunks_exact(stride) {
        encoder.write_all(&[0]).map_err(|e| format!("PNG compression: {e}"))?;
        encoder.write_all(row).map_err(|e| format!("PNG compression: {e}"))?;
    }
    let idat = encoder.finish().map_err(|e| format!("PNG compression: {e}"))?;

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        png.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = png.len();
        png.extend_from_slice(kind);
        png.extend_from_slice(data);
        let mut crc = flate2::Crc::new();
        crc.update(&png[start..]);
        png.extend_from_slice(&crc.sum().to_be_bytes());
    };
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &idat);
    chunk(b"IEND", &[]);
    Ok(png)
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

/// Decode an 8-bit (or 1/2/4-bit palette/grey) non-interlaced PNG to RGBA8.
/// Hand-rolled on top of the existing flate2 zlib decoder so no new dependency
/// lands in the Flatpak offline build.
/// shortcut: interlaced/16-bit PNGs are rejected; upgrade to the `png`
/// crate if a provider starts serving those.
pub fn decode_png_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if bytes.len() < 8 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        return Err("not a PNG".into());
    }
    let (mut w, mut h, mut bit_depth, mut color_type, mut interlace) = (0u32, 0u32, 0u8, 0u8, 0u8);
    let mut palette: Vec<[u8; 3]> = Vec::new();
    let mut trns: Vec<u8> = Vec::new();
    let mut idat: Vec<u8> = Vec::new();
    let mut pos = 8usize;
    while pos + 8 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]) as usize;
        let kind = &bytes[pos + 4..pos + 8];
        let start = pos + 8;
        let end = start.checked_add(len).ok_or("PNG chunk overflow")?;
        if end.checked_add(4).is_none_or(|e| e > bytes.len()) {
            return Err("truncated PNG".into());
        }
        let data = &bytes[start..end];
        match kind {
            b"IHDR" if data.len() >= 13 => {
                w = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                h = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
                bit_depth = data[8];
                color_type = data[9];
                interlace = data[12];
            }
            b"PLTE" => {
                for c in data.as_chunks::<3>().0 {
                    palette.push([c[0], c[1], c[2]]);
                }
            }
            b"tRNS" => trns = data.to_vec(),
            b"IDAT" => {
                idat.extend_from_slice(data);
                if idat.len() > 64 * 1024 * 1024 {
                    return Err("PNG too large".into());
                }
            }
            b"IEND" => break,
            _ => {}
        }
        pos = end + 4;
    }
    let subbyte = matches!(bit_depth, 1 | 2 | 4) && matches!(color_type, 0 | 3);
    if w == 0 || h == 0 || interlace != 0 || !(bit_depth == 8 || subbyte) {
        return Err("unsupported PNG (need 8-bit or 1/2/4-bit palette/grey, non-interlaced)".into());
    }
    let channels: usize = match color_type {
        0 => 1,
        2 => 3,
        3 => 1,
        4 => 2,
        6 => 4,
        _ => return Err(format!("unsupported PNG color type {color_type}")),
    };
    // Packed scanline bytes: sub-byte samples share bytes (MSB first).
    let stride = if subbyte {
        (w as usize * bit_depth as usize).div_ceil(8)
    } else {
        w as usize * channels
    };
    // Filter neighbour distance in bytes (1 for sub-byte rows).
    let bpp = if subbyte { 1 } else { channels };
    let expected = (stride + 1).checked_mul(h as usize).ok_or("PNG overflow")?;
    // Remote header values: cap the output before inflating (a 20k x 20k
    // header would otherwise allow a multi-GB allocation).
    if w as u64 * h as u64 > 16_777_216 || expected > 64 * 1024 * 1024 {
        return Err("PNG dimensions too large".into());
    }
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(&idat[..])
        .take((expected + 1) as u64)
        .read_to_end(&mut raw)
        .map_err(|e| format!("PNG inflate: {e}"))?;
    if raw.len() != expected {
        return Err("PNG data size mismatch".into());
    }
    // Undo per-scanline filters (None/Sub/Up/Average/Paeth).
    let mut out = vec![0u8; stride * h as usize];
    for y in 0..h as usize {
        let row = &raw[y * (stride + 1)..(y + 1) * (stride + 1)];
        let filter = row[0];
        let src = &row[1..];
        // Borrow the previous and current scanline from `out` instead of
        // copying the previous row on every iteration.
        let (above, current_and_below) = out.split_at_mut(y * stride);
        let prev: &[u8] = if y == 0 { &[] } else { &above[(y - 1) * stride..] };
        let dst = &mut current_and_below[..stride];
        for x in 0..stride {
            let a: i32 = if x >= bpp { dst[x - bpp] as i32 } else { 0 };
            let b: i32 = if y > 0 { prev[x] as i32 } else { 0 };
            let c: i32 = if x >= bpp && y > 0 { prev[x - bpp] as i32 } else { 0 };
            let pred: i32 = match filter {
                0 => 0,
                1 => a,
                2 => b,
                3 => (a + b) / 2,
                4 => {
                    let p = a + b - c;
                    let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
                    if pa <= pb && pa <= pc { a } else if pb <= pc { b } else { c }
                }
                _ => return Err(format!("bad PNG filter {filter}")),
            };
            dst[x] = src[x].wrapping_add(pred as u8);
        }
    }
    // Expand to RGBA8. Sub-byte samples are unpacked MSB-first per byte.
    let mut rgba = vec![0u8; w as usize * h as usize * 4];
    let width = w as usize;
    for i in 0..width * h as usize {
        let d = &mut rgba[i * 4..i * 4 + 4];
        if subbyte {
            let bd = bit_depth as usize;
            let x = i % width;
            let byte = out[(i / width) * stride + (x * bd) / 8];
            let shift = 8 - bd - ((x * bd) % 8);
            let sample = (byte >> shift) & ((1u16 << bd) - 1) as u8;
            if color_type == 3 {
                let idx = sample as usize;
                let rgb = palette.get(idx).copied().unwrap_or([0, 0, 0]);
                d[0] = rgb[0]; d[1] = rgb[1]; d[2] = rgb[2];
                d[3] = trns.get(idx).copied().unwrap_or(255);
            } else {
                let v = (u16::from(sample) * 255 / ((1u16 << bd) - 1)) as u8;
                d[0] = v; d[1] = v; d[2] = v; d[3] = 255;
            }
            continue;
        }
        let s = &out[i * channels..(i + 1) * channels];
        match color_type {
            0 => { d[0] = s[0]; d[1] = s[0]; d[2] = s[0]; d[3] = 255; }
            2 => { d[0] = s[0]; d[1] = s[1]; d[2] = s[2]; d[3] = 255; }
            3 => {
                let idx = s[0] as usize;
                let rgb = palette.get(idx).copied().unwrap_or([0, 0, 0]);
                d[0] = rgb[0]; d[1] = rgb[1]; d[2] = rgb[2];
                d[3] = trns.get(idx).copied().unwrap_or(255);
            }
            4 => { d[0] = s[0]; d[1] = s[0]; d[2] = s[0]; d[3] = s[1]; }
            _ => { d[0] = s[0]; d[1] = s[1]; d[2] = s[2]; d[3] = s[3]; }
        }
    }
    Ok((w, h, rgba))
}

/// Downscale an RGBA overlay with nearest-neighbour sampling (long edge cap).
pub fn downscale_rgba(rgba: &[u8], w: u32, h: u32, max_dim: u32) -> (u32, u32, Vec<u8>) {
    if max_dim == 0 || w == 0 || h == 0 || w.max(h) <= max_dim {
        return (w, h, rgba.to_vec());
    }
    let scale = max_dim as f64 / w.max(h) as f64;
    let nw = ((w as f64 * scale).round() as u32).max(1);
    let nh = ((h as f64 * scale).round() as u32).max(1);
    let mut out = vec![0u8; (nw * nh) as usize * 4];
    for y in 0..nh {
        let sy = ((y as f64 + 0.5) / nh as f64 * h as f64) as u32;
        for x in 0..nw {
            let sx = ((x as f64 + 0.5) / nw as f64 * w as f64) as u32;
            let (sx, sy) = (sx.min(w - 1), sy.min(h - 1));
            let si = (sy * w + sx) as usize * 4;
            let di = (y * nw + x) as usize * 4;
            out[di..di + 4].copy_from_slice(&rgba[si..si + 4]);
        }
    }
    (nw, nh, out)
}

/// Paint a Mercator overlay into a premultiplied ARGB32 viewport buffer
/// (same centre/zoom/tile-size convention as `ViewportLut::build`).
#[allow(clippy::too_many_arguments)]
pub fn paint_overlay_argb32(
    overlay: &RadarOverlayImage,
    buf: &mut [u8],
    stride: usize,
    width: usize,
    height: usize,
    center_lat: f64,
    center_lon: f64,
    zoom: f64,
    rotation: f64,
    tile_size: f64,
) {
    if overlay.width == 0 || width == 0 || buf.is_empty() {
        return;
    }
    let (ox0, oy0) = mercator_xy(overlay.north, overlay.west);
    let (ox1, oy1) = mercator_xy(overlay.south, overlay.east);
    let map_size = tile_size * 2f64.powf(zoom);
    if !map_size.is_finite() || map_size <= 0.0 {
        return;
    }
    let cx = (center_lon + 180.0) / 360.0 * map_size;
    let sin_lat = center_lat.clamp(-85.0511287798, 85.0511287798).to_radians().sin();
    let cy = (0.5 - ((1.0 + sin_lat) / (1.0 - sin_lat)).ln() / (4.0 * std::f64::consts::PI)) * map_size;
    let (sin_r, cos_r) = (-rotation).sin_cos();
    let dx_range = (ox1 - ox0).abs().max(f64::MIN_POSITIVE);
    let dy_range = (oy1 - oy0).abs().max(f64::MIN_POSITIVE);
    for py in 0..height {
        let dy = py as f64 + 0.5 - height as f64 * 0.5;
        let row_off = py * stride;
        for px in 0..width {
            let dx = px as f64 + 0.5 - width as f64 * 0.5;
            let wx = cx + dx * cos_r - dy * sin_r;
            let wy = cy + dx * sin_r + dy * cos_r;
            let fx = wx / map_size;
            let fy = wy / map_size;
            if fx < ox0 || fx > ox1 || fy < oy0 || fy > oy1 {
                continue;
            }
            // Bilinear sampling in premultiplied space: provider PNGs (SMHI's
            // 2 km grid) otherwise look like hard blocks when scaled up.
            let ox = ((fx - ox0) / dx_range) * overlay.width as f64 - 0.5;
            let oy = ((fy - oy0) / dy_range) * overlay.height as f64 - 0.5;
            let (x0, y0) = (ox.floor() as i64, oy.floor() as i64);
            let (tx, ty) = (ox - x0 as f64, oy - y0 as f64);
            let mut premul = [0.0f64; 3];
            let mut alpha = 0.0f64;
            for (step_x, step_y, weight) in [
                (0, 0, (1.0 - tx) * (1.0 - ty)),
                (1, 0, tx * (1.0 - ty)),
                (0, 1, (1.0 - tx) * ty),
                (1, 1, tx * ty),
            ] {
                if weight <= 0.0 {
                    continue;
                }
                let (sx, sy) = (x0 + step_x, y0 + step_y);
                if sx < 0 || sy < 0 || sx >= overlay.width as i64 || sy >= overlay.height as i64 {
                    continue;
                }
                let si = ((sy as u32 * overlay.width + sx as u32) * 4) as usize;
                if si + 4 > overlay.rgba.len() {
                    continue;
                }
                let a = overlay.rgba[si + 3] as f64 / 255.0;
                if a <= 0.0 {
                    continue;
                }
                let w = weight * a;
                premul[0] += w * overlay.rgba[si] as f64;
                premul[1] += w * overlay.rgba[si + 1] as f64;
                premul[2] += w * overlay.rgba[si + 2] as f64;
                alpha += w;
            }
            if alpha <= 0.0 {
                continue;
            }
            let a = (alpha * 255.0).round().clamp(0.0, 255.0) as u32;
            let r = premul[0].round().clamp(0.0, 255.0) as u32;
            let g = premul[1].round().clamp(0.0, 255.0) as u32;
            let b = premul[2].round().clamp(0.0, 255.0) as u32;
            let v = (a << 24) | (r << 16) | (g << 8) | b;
            let di = row_off + px * 4;
            if di + 4 <= buf.len() {
                buf[di..di + 4].copy_from_slice(&v.to_ne_bytes());
            }
        }
    }
}

// --- Transverse Mercator (EPSG:3006 SWEREF99 TM, used by SMHI radar) ---

const TM_A: f64 = 6378137.0;
const TM_F: f64 = 1.0 / 298.257222101;
const TM_K0: f64 = 0.9996;
const TM_LON0: f64 = 15.0;
const TM_FE: f64 = 500_000.0;

fn tm_params() -> (f64, f64) {
    // (e2, ep2)
    let e2 = TM_F * (2.0 - TM_F);
    (e2, e2 / (1.0 - e2))
}

fn tm_meridian_arc(phi: f64, e2: f64) -> f64 {
    let e4 = e2 * e2;
    let e6 = e4 * e2;
    TM_A * ((1.0 - e2 / 4.0 - 3.0 * e4 / 64.0 - 5.0 * e6 / 256.0) * phi
        - (3.0 * e2 / 8.0 + 3.0 * e4 / 32.0 + 45.0 * e6 / 1024.0) * (2.0 * phi).sin()
        + (15.0 * e4 / 256.0 + 45.0 * e6 / 1024.0) * (4.0 * phi).sin()
        - (35.0 * e6 / 3072.0) * (6.0 * phi).sin())
}

/// Forward TM: (lat, lon) degrees -> (easting, northing) metres.
pub fn tm_forward(lat_deg: f64, lon_deg: f64) -> (f64, f64) {
    let (e2, ep2) = tm_params();
    let phi = lat_deg.to_radians();
    let dlon = (lon_deg - TM_LON0).to_radians();
    let (s, c) = (phi.sin(), phi.cos());
    let t = phi.tan();
    let n = TM_A / (1.0 - e2 * s * s).sqrt();
    let m = tm_meridian_arc(phi, e2);
    let x = TM_FE + TM_K0 * n * c * dlon
        + TM_K0 * n * c.powi(3) * dlon.powi(3) / 6.0 * (1.0 - t * t + ep2 * c * c)
        + TM_K0 * n * c.powi(5) * dlon.powi(5) / 120.0
            * (5.0 - 18.0 * t * t + t.powi(4) + 72.0 * ep2 * c * c - 58.0 * ep2);
    // Snyder's A = dλ·cosφ drives every term of the northing correction.
    let a = dlon * c;
    let y = TM_K0 * (m + n * t * (a * a / 2.0
        + a.powi(4) / 24.0 * (5.0 - t * t + 9.0 * ep2 * c * c + 4.0 * ep2 * ep2 * c.powi(4))
        + a.powi(6) / 720.0
            * (61.0 - 58.0 * t * t + t.powi(4) + 600.0 * t * t * ep2 * c * c - 330.0 * ep2)));
    (x, y)
}

/// Inverse TM: (easting, northing) metres -> (lat, lon) degrees.
pub fn tm_inverse(x: f64, y: f64) -> (f64, f64) {
    let (e2, ep2) = tm_params();
    let e4 = e2 * e2;
    let e6 = e4 * e2;
    let m = y / TM_K0;
    let mu = m / (TM_A * (1.0 - e2 / 4.0 - 3.0 * e4 / 64.0 - 5.0 * e6 / 256.0));
    let e1 = (1.0 - (1.0 - e2).sqrt()) / (1.0 + (1.0 - e2).sqrt());
    let phi1 = mu
        + (3.0 * e1 / 2.0 - 27.0 * e1.powi(3) / 32.0) * (2.0 * mu).sin()
        + (21.0 * e1 * e1 / 16.0 - 55.0 * e1.powi(4) / 32.0) * (4.0 * mu).sin()
        + (151.0 * e1.powi(3) / 96.0) * (6.0 * mu).sin()
        + (1097.0 * e1.powi(4) / 512.0) * (8.0 * mu).sin();
    let (s1, c1) = (phi1.sin(), phi1.cos());
    let t1 = phi1.tan();
    let c1sq = c1 * c1;
    let n1 = TM_A / (1.0 - e2 * s1 * s1).sqrt();
    let r1 = TM_A * (1.0 - e2) / (1.0 - e2 * s1 * s1).powf(1.5);
    let d = (x - TM_FE) / (n1 * TM_K0);
    let lat = phi1 - (n1 * t1 / r1) * (d * d / 2.0
        - (5.0 + 3.0 * t1 * t1 + 10.0 * ep2 * c1sq - 4.0 * ep2 * ep2 * c1sq * c1sq - 9.0 * ep2) * d.powi(4) / 24.0
        + (61.0 + 90.0 * t1 * t1 + 298.0 * ep2 * c1sq + 45.0 * t1.powi(4)
            - 252.0 * ep2 - 3.0 * ep2 * ep2 * c1sq * c1sq) * d.powi(6) / 720.0);
    let lon = TM_LON0.to_radians() + (d
        - (1.0 + 2.0 * t1 * t1 + ep2 * c1sq) * d.powi(3) / 6.0
        + (5.0 - 2.0 * ep2 * c1sq + 28.0 * t1 * t1 - 8.0 * ep2 * ep2 * c1sq * c1sq
            + 8.0 * ep2 + 24.0 * t1.powi(4)) * d.powi(5) / 120.0) / c1;
    (lat.to_degrees(), lon.to_degrees())
}

/// SMHI radar image corners in SWEREF99 TM (northing, easting):
/// bottom-left (5983984, 126648), top-right (7771252, 1075693).
pub const SMHI_RADAR_N0: f64 = 5983984.0;
pub const SMHI_RADAR_N1: f64 = 7771252.0;
pub const SMHI_RADAR_E0: f64 = 126648.0;
pub const SMHI_RADAR_E1: f64 = 1075693.0;

/// Reproject an SMHI SWEREF99-TM RGBA PNG to a Web-Mercator overlay.
pub fn smhi_tm_to_mercator(rgba: &[u8], w: u32, h: u32, max_dim: u32) -> Option<RadarOverlayImage> {
    if w == 0 || h == 0 || max_dim == 0 {
        return None;
    }
    // Bounds from the image border (corners bulge like the DWD grid).
    let mut bounds = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
    let mut add = |e: f64, n: f64| {
        let (lat, lon) = tm_inverse(e, n);
        let (mx, my) = mercator_xy(lat, lon);
        bounds.0 = bounds.0.min(mx);
        bounds.1 = bounds.1.max(mx);
        bounds.2 = bounds.2.min(my);
        bounds.3 = bounds.3.max(my);
    };
    for i in 0..=20 {
        let f = i as f64 / 20.0;
        let e = SMHI_RADAR_E0 + f * (SMHI_RADAR_E1 - SMHI_RADAR_E0);
        let n = SMHI_RADAR_N0 + f * (SMHI_RADAR_N1 - SMHI_RADAR_N0);
        add(e, SMHI_RADAR_N0);
        add(e, SMHI_RADAR_N1);
        add(SMHI_RADAR_E0, n);
        add(SMHI_RADAR_E1, n);
    }
    let (min_x, max_x, min_y, max_y) = bounds;
    let (range_x, range_y) = (max_x - min_x, max_y - min_y);
    if range_x.partial_cmp(&0.0) != Some(Ordering::Greater)
        || range_y.partial_cmp(&0.0) != Some(Ordering::Greater)
    {
        return None;
    }
    let longest = range_x.max(range_y);
    let ow = ((max_dim as f64 * range_x / longest).round() as u32).clamp(1, max_dim);
    let oh = ((max_dim as f64 * range_y / longest).round() as u32).clamp(1, max_dim);
    let mut out = vec![0u8; (ow * oh) as usize * 4];
    for py in 0..oh {
        let my = min_y + (py as f64 + 0.5) / oh as f64 * range_y;
        for px in 0..ow {
            let mx = min_x + (px as f64 + 0.5) / ow as f64 * range_x;
            let (lat, lon) = mercator_latlon(mx, my);
            let (e, n) = tm_forward(lat, lon);
            let sx = ((e - SMHI_RADAR_E0) / (SMHI_RADAR_E1 - SMHI_RADAR_E0) * w as f64) as i64;
            let sy = ((SMHI_RADAR_N1 - n) / (SMHI_RADAR_N1 - SMHI_RADAR_N0) * h as f64) as i64;
            if sx < 0 || sy < 0 || sx >= w as i64 || sy >= h as i64 {
                continue;
            }
            let si = ((sy as u32 * w + sx as u32) * 4) as usize;
            if si + 4 > rgba.len() {
                continue;
            }
            // SMHI burns a black logo with anti-aliased edges into the
            // top-left corner and a dark coverage mask over the rest. The logo
            // occupies roughly the first quarter/16th of the 471x887 image.
            if sx < (w / 4) as i64 && sy < (h / 16) as i64 {
                continue;
            }
            if rgba[si] == 0 && rgba[si + 1] == 0 && rgba[si + 2] == 0 {
                continue;
            }
            let Some(pixel) = smhi_palette_rgba(rgba[si], rgba[si + 1], rgba[si + 2]) else {
                continue;
            };
            let di = ((py * ow + px) * 4) as usize;
            out[di..di + 4].copy_from_slice(&pixel);
        }
    }
    let (north, west) = mercator_latlon(min_x, min_y);
    let (south, east) = mercator_latlon(max_x, max_y);
    Some(RadarOverlayImage { width: ow, height: oh, north, south, west, east, rgba: out })
}

/// Lat/lon bounds of an EPSG:3857 metre bbox (WMS requests).
pub fn mercator_m_bbox_to_latlon(min_x_m: f64, min_y_m: f64, max_x_m: f64, max_y_m: f64)
    -> (f64, f64, f64, f64)
{
    const R: f64 = 6378137.0;
    const CIRC: f64 = 2.0 * std::f64::consts::PI * R;
    let (north, west) = mercator_latlon(min_x_m / CIRC + 0.5, 0.5 - max_y_m / CIRC);
    let (south, east) = mercator_latlon(max_x_m / CIRC + 0.5, 0.5 - min_y_m / CIRC);
    (north, south, west, east)
}

/// Decode an RGBA PNG into a georeferenced overlay with caller-supplied
/// bounds. `dim` scales alpha to 75 % (matching the DWD radar palette) so the
/// base map stays visible; opaque map layers (satellite) pass `false`.
pub fn overlay_from_png(
    bytes: &[u8],
    north: f64,
    south: f64,
    west: f64,
    east: f64,
    dim: bool,
) -> Option<RadarOverlayImage> {
    let (width, height, mut rgba) = decode_png_rgba(bytes).ok()?;
    if dim {
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel[3] = (pixel[3] as u16 * 191 / 255) as u8;
        }
    }
    Some(RadarOverlayImage { width, height, north, south, west, east, rgba })
}

/// Web-Mercator bbox of an overlay from its lat/lon bounds. Normalized
/// Mercator y grows southward, so the north latitude is `min_y`.
fn overlay_mercator_bounds(img: &RadarOverlayImage) -> (f64, f64, f64, f64) {
    let (xw, yn) = mercator_xy(img.north, img.west);
    let (xe, ys) = mercator_xy(img.south, img.east);
    (xw, yn, xe, ys)
}

/// True when the overlay paints radar data at `(lat, lon)`.
///
/// Provider PNGs (GeoMet) are transparent where it is dry; semi-transparent
/// edge pixels count as dry below half opacity. Pixel rows are Web-Mercator
/// spaced, so latitude is mapped through Mercator instead of linearly.
pub fn overlay_is_wet(img: &RadarOverlayImage, lat: f64, lon: f64) -> Option<bool> {
    if img.width == 0 || img.height == 0 || !lat.is_finite() || !lon.is_finite() {
        return None;
    }
    let (mx, my) = mercator_xy(lat, lon);
    let (xmin, ymin, xmax, ymax) = overlay_mercator_bounds(img);
    if xmax.partial_cmp(&xmin) != Some(Ordering::Greater)
        || ymax.partial_cmp(&ymin) != Some(Ordering::Greater)
    {
        return None;
    }
    if mx < xmin || mx > xmax || my < ymin || my > ymax {
        return None;
    }
    let width = img.width as usize;
    let px = (((mx - xmin) / (xmax - xmin)) * img.width as f64) as usize;
    // Normalized Mercator y grows southward: the north edge is `ymin` and the
    // first image row, so the row index grows with `my - ymin`.
    let py = (((my - ymin) / (ymax - ymin)) * img.height as f64) as usize;
    let px = px.min(width - 1);
    let py = py.min(img.height as usize - 1);
    let alpha = img.rgba.get((py * width + px) * 4 + 3).copied().unwrap_or(0);
    Some(alpha >= 128)
}

/// Crop an overlay to `radius_m` (ground metres) around `(lat, lon)` and
/// downscale the result so its long edge is at most `max_dim` pixels.
/// National composites (SMHI, CHMI, NEA) are not centred on the user, so a
/// plain downscale would shrink the local rain area to a few pixels; the
/// widget snapshot crops first. Returns `None` outside the overlay.
pub fn crop_overlay_around(
    img: &RadarOverlayImage,
    lat: f64,
    lon: f64,
    radius_m: f64,
    max_dim: u32,
) -> Option<RadarOverlayImage> {
    if img.width == 0
        || img.height == 0
        || !lat.is_finite()
        || !lon.is_finite()
        || radius_m.partial_cmp(&0.0) != Some(Ordering::Greater)
    {
        return None;
    }
    let (mx, my) = mercator_xy(lat, lon);
    let (xmin, ymin, xmax, ymax) = overlay_mercator_bounds(img);
    if xmax.partial_cmp(&xmin) != Some(Ordering::Greater)
        || ymax.partial_cmp(&ymin) != Some(Ordering::Greater)
    {
        return None;
    }
    if mx < xmin || mx > xmax || my < ymin || my > ymax {
        return None;
    }
    // Ground metres -> normalized Mercator units (the projected metre is
    // stretched by 1/cos(lat) away from the equator).
    const CIRC: f64 = 2.0 * std::f64::consts::PI * 6378137.0;
    let half = radius_m / lat.to_radians().cos().abs().max(0.15) / CIRC;
    let (cx0, cy0) = ((mx - half).max(xmin), (my - half).max(ymin));
    let (cx1, cy1) = ((mx + half).min(xmax), (my + half).min(ymax));
    if cx1 <= cx0 || cy1 <= cy0 {
        return None;
    }
    let px0 = (((cx0 - xmin) / (xmax - xmin)) * img.width as f64).floor() as usize;
    let py0 = (((cy0 - ymin) / (ymax - ymin)) * img.height as f64).floor() as usize;
    let px1 = (((cx1 - xmin) / (xmax - xmin)) * img.width as f64).ceil() as usize;
    let py1 = (((cy1 - ymin) / (ymax - ymin)) * img.height as f64).ceil() as usize;
    let (px0, py0) = (px0.min(img.width as usize - 1), py0.min(img.height as usize - 1));
    let (px1, py1) = (
        (px1.max(px0 + 1)).min(img.width as usize),
        (py1.max(py0 + 1)).min(img.height as usize),
    );
    let crop_w = (px1 - px0) as u32;
    let crop_h = (py1 - py0) as u32;
    let src_stride = img.width as usize * 4;
    let mut rgba = vec![0u8; crop_w as usize * crop_h as usize * 4];
    for row in 0..crop_h as usize {
        let src = img.rgba.get((py0 + row) * src_stride + px0 * 4..(py0 + row) * src_stride + px1 * 4);
        let src = src?;
        rgba[row * crop_w as usize * 4..(row + 1) * crop_w as usize * 4].copy_from_slice(src);
    }
    // Bounds of the cropped pixel rectangle, not the requested circle: the
    // pixel edges may sit slightly inside the requested radius.
    let fx0 = xmin + (px0 as f64 / img.width as f64) * (xmax - xmin);
    let fx1 = xmin + (px1 as f64 / img.width as f64) * (xmax - xmin);
    let fy0 = ymin + (py0 as f64 / img.height as f64) * (ymax - ymin);
    let fy1 = ymin + (py1 as f64 / img.height as f64) * (ymax - ymin);
    let (north, west) = mercator_latlon(fx0, fy0);
    let (south, east) = mercator_latlon(fx1, fy1);
    let (width, height, rgba) = downscale_rgba(&rgba, crop_w, crop_h, max_dim);
    Some(RadarOverlayImage { width, height, north, south, west, east, rgba })
}

/// Sample a radar response at one coordinate without cloning it, decoding only
/// frames newer than 15 minutes (older frames can no longer affect the nowcast).
pub fn samples_from_response(
    resp: &crate::api::RadarResponse,
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> Option<Vec<(DateTime<FixedOffset>, i16)>> {
    let bbox = resp.bbox.as_deref()?;
    // Same guards as decode_all: a hostile answer with many frames must not
    // inflate unbounded grids here.
    if resp.radar.len() > MAX_FRAMES {
        return None;
    }
    let cutoff = now - Duration::minutes(15);
    let mut total_cells = 0u64;
    let mut samples = Vec::new();
    for frame in &resp.radar {
        let Some(ts) = crate::api::parse_ts(&frame.timestamp) else { continue };
        if ts.with_timezone(&Utc) < cutoff { continue; }
        let Ok(grid) = decode(&frame.precipitation_5, bbox) else { continue };
        total_cells = total_cells.checked_add(grid.values.len() as u64)?;
        if total_cells > MAX_TOTAL_CELLS {
            return None;
        }
        if let Some(value) = grid.sample(lat, lon) {
            samples.push((ts, value));
        }
    }
    samples.sort_by_key(|(ts, _)| *ts);
    (!samples.is_empty()).then_some(samples)
}

#[cfg(test)]
mod mobile_tests {
    use super::*;

    #[test]
    fn berlin_rain_pixel_lands_at_mercator_centre() {
        let (cf, rf) = full_pixel(52.52, 13.405);
        let (c, r) = (cf.round() as i32, rf.round() as i32);
        let mut values = vec![0i16; 9];
        values[4] = 50;
        let grid = RadarGrid { values, width: 3, height: 3, top: r - 1, left: c - 1 };
        let img = render_mercator_rgba(&grid, 64).expect("rendered");
        assert!(img.width <= 64 && img.height <= 64 && img.width > 0);
        assert!(img.south < 52.52 && 52.52 < img.north, "lat in bbox: {:?}", (img.south, img.north));
        assert!(img.west < 13.405 && 13.405 < img.east);
        let cx = (img.width / 2) as usize;
        let cy = (img.height / 2) as usize;
        let off = (cy * img.width as usize + cx) * 4;
        assert_eq!(&img.rgba[off..off + 4], &color_rgba_for(50), "centre pixel");
        let corner = &img.rgba[0..4];
        assert_eq!(corner, &[0, 0, 0, 0], "dry corner stays transparent");
    }

    #[test]
    fn mercator_render_keeps_north_west_orientation() {
        let (cf, rf) = full_pixel(52.52, 13.405);
        let (c, r) = (cf.round() as i32, rf.round() as i32);
        let mut values = vec![0i16; 25];
        values[0] = 50; // row 0, col 0 = north-west cell
        let grid = RadarGrid { values, width: 5, height: 5, top: r - 2, left: c - 2 };
        let img = render_mercator_rgba(&grid, 64).expect("rendered");
        let mut wet = Vec::new();
        for py in 0..img.height as usize {
            for px in 0..img.width as usize {
                let off = (py * img.width as usize + px) * 4;
                if img.rgba[off + 3] != 0 { wet.push((px, py)); }
            }
        }
        assert!(!wet.is_empty(), "the wet cell must paint");
        let (cx, cy) = (img.width as usize / 2, img.height as usize / 2);
        assert!(
            wet.iter().all(|&(px, py)| px < cx && py < cy),
            "north-west cell must paint the upper-left: {wet:?}"
        );
    }

    #[test]
    fn png_overlay_samples_are_mercator_aware() {
        // Live GeoMet frame (radar over Toronto) frozen as a fixture.
        let bytes = include_bytes!("../../../tests/fixtures/eccc_radar_frame.png");
        let (north, south, west, east) = mercator_m_bbox_to_latlon(
            -9_113_296.287742589, 5_135_478.077861387, -8_560_453.987542279, 5_688_320.378061695,
        );
        let img = overlay_from_png(bytes, north, south, west, east, true).expect("decoded PNG");
        assert_eq!(overlay_is_wet(&img, 43.64949, -79.37815), Some(true), "rain pixel");
        assert_eq!(overlay_is_wet(&img, 43.40334, -80.08623), Some(false), "transparent pixel");
        assert_eq!(overlay_is_wet(&img, 40.0, -79.0), None, "outside the crop");
    }

    #[test]
    fn overlay_is_wet_reads_the_northern_row_above_the_centre() {
        // Wet band only in the top (northern) rows: a point north of centre
        // must hit it, a point south of centre must stay dry (regression for
        // the flipped Y axis, which mirrored the sampling row).
        let mut rgba = vec![0u8; 100 * 100 * 4];
        for py in 0..10 {
            for px in 0..100 {
                rgba[(py * 100 + px) * 4 + 3] = 255;
            }
        }
        let img = RadarOverlayImage {
            width: 100, height: 100, north: 50.0, south: 40.0, west: 0.0, east: 10.0, rgba,
        };
        assert_eq!(overlay_is_wet(&img, 49.5, 5.0), Some(true), "north band");
        assert_eq!(overlay_is_wet(&img, 40.5, 5.0), Some(false), "south dry");
        assert_eq!(overlay_is_wet(&img, 60.0, 5.0), None, "outside");
    }

    #[test]
    fn crop_overlay_around_centres_on_point_and_caps_size() {
        let mut rgba = vec![0u8; 200 * 200 * 4];
        // Wet 2x2 block where (45°, 5°) lands in Mercator space (the exact
        // centre sits on a pixel boundary, so cover both neighbours).
        for py in 104..=105 {
            for px in 99..=100 {
                rgba[(py * 200 + px) * 4 + 3] = 255;
            }
        }
        let img = RadarOverlayImage {
            width: 200, height: 200, north: 50.0, south: 40.0, west: 0.0, east: 10.0, rgba,
        };
        let cropped = crop_overlay_around(&img, 45.0, 5.0, 20_000.0, 50).expect("crop");
        assert!(cropped.width.max(cropped.height) <= 50, "{}x{}", cropped.width, cropped.height);
        assert!(cropped.south < 45.0 && 45.0 < cropped.north, "{:?}", (cropped.south, cropped.north));
        assert!(cropped.west < 5.0 && 5.0 < cropped.east);
        assert_eq!(overlay_is_wet(&cropped, 45.0, 5.0), Some(true), "centre pixel survives");
        assert!(crop_overlay_around(&img, 60.0, 5.0, 20_000.0, 50).is_none());
        // A radius covering the whole overlay keeps the bounds (downscaled).
        let whole = crop_overlay_around(&img, 45.0, 5.0, 5_000_000.0, 200).expect("whole");
        assert_eq!((whole.width, whole.height), (200, 200));
    }

    #[test]
    fn response_samples_skip_frames_older_than_fifteen_minutes() {
        let resp: crate::api::RadarResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/radar_small.json")).unwrap();
        let first = crate::api::parse_ts(&resp.radar[0].timestamp).unwrap();
        let now = first.with_timezone(&Utc) + Duration::minutes(30);
        let samples = samples_from_response(&resp, 52.52, 13.405, now).expect("samples");
        assert!(!samples.is_empty());
        let cutoff = first + Duration::minutes(15);
        assert!(samples.iter().all(|(ts, _)| *ts >= cutoff));
    }
}

#[cfg(test)]
mod overlay_tests {
    use super::*;

    #[test]
    fn decodes_png_fixtures() {
        let (w, h, rgba) = decode_png_rgba(include_bytes!("../../../tests/fixtures/png_rgba.png")).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(&rgba[0..4], &[255, 0, 0, 255]);
        assert_eq!(&rgba[4..8], &[0, 255, 0, 0]);
        assert_eq!(&rgba[8..12], &[0, 0, 255, 128]);
        let (w, h, rgba) = decode_png_rgba(include_bytes!("../../../tests/fixtures/png_rgb_sub.png")).unwrap();
        assert_eq!((w, h), (2, 1));
        assert_eq!(&rgba[0..4], &[10, 20, 30, 255]);
        assert_eq!(&rgba[4..8], &[15, 25, 35, 255], "Sub filter must accumulate");
        let (_w, _h, rgba) = decode_png_rgba(include_bytes!("../../../tests/fixtures/png_palette.png")).unwrap();
        assert_eq!(&rgba[0..4], &[255, 0, 0, 255]);
        assert_eq!(&rgba[4..8], &[0, 255, 0, 255]);
        assert!(decode_png_rgba(b"not a png").is_err());
        assert!(decode_png_rgba(&include_bytes!("../../../tests/fixtures/png_rgba.png")[..20]).is_err());
        // A remote 100k x 100k header must be rejected before inflating.
        let mut huge = include_bytes!("../../../tests/fixtures/png_rgba.png").to_vec();
        huge[16..20].copy_from_slice(&100_000u32.to_be_bytes());
        huge[20..24].copy_from_slice(&100_000u32.to_be_bytes());
        assert!(decode_png_rgba(&huge).is_err());
    }

    #[test]
    fn decodes_up_average_and_paeth_png_filters() {
        use std::io::Write;
        fn encode_png(rows: &[Vec<u8>], channels: usize, filters: &[u8]) -> Vec<u8> {
            let stride = rows[0].len();
            let mut raw = Vec::new();
            for (y, row) in rows.iter().enumerate() {
                let filter = filters[y];
                raw.push(filter);
                for x in 0..stride {
                    let a: i32 = if x >= channels { row[x - channels] as i32 } else { 0 };
                    let b: i32 = if y > 0 { rows[y - 1][x] as i32 } else { 0 };
                    let c: i32 = if x >= channels && y > 0 { rows[y - 1][x - channels] as i32 } else { 0 };
                    let pred: i32 = match filter {
                        0 => 0,
                        1 => a,
                        2 => b,
                        3 => (a + b) / 2,
                        4 => {
                            let p = a + b - c;
                            let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
                            if pa <= pb && pa <= pc { a } else if pb <= pc { b } else { c }
                        }
                        _ => 0,
                    };
                    raw.push(row[x].wrapping_sub(pred as u8));
                }
            }
            let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            z.write_all(&raw).unwrap();
            let idat = z.finish().unwrap();
            let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
            let mut chunk = |kind: &[u8; 4], data: &[u8]| {
                png.extend_from_slice(&(data.len() as u32).to_be_bytes());
                png.extend_from_slice(kind);
                png.extend_from_slice(data);
                png.extend_from_slice(&[0, 0, 0, 0]); // decoder ignores CRC
            };
            let mut ihdr = Vec::new();
            ihdr.extend_from_slice(&(rows[0].len() as u32 / channels as u32).to_be_bytes());
            ihdr.extend_from_slice(&(rows.len() as u32).to_be_bytes());
            ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
            chunk(b"IHDR", &ihdr);
            chunk(b"IDAT", &idat);
            chunk(b"IEND", &[]);
            png
        }
        let row = |seed: u8| -> Vec<u8> {
            (0..16).map(|i| seed.wrapping_mul(17).wrapping_add(i as u8 * 13)).collect()
        };
        let rows = vec![row(1), row(2), row(3), row(4)];
        let png = encode_png(&rows, 4, &[0, 2, 3, 4]);
        let (w, h, rgba) = decode_png_rgba(&png).expect("filters 2/3/4 decode");
        assert_eq!((w, h), (4, 4));
        let expected: Vec<u8> = rows.concat();
        assert_eq!(rgba, expected);
    }

    #[test]
    fn decodes_subbyte_palette_pngs_and_rejects_16bit_or_interlaced() {
        use std::io::Write;
        #[allow(clippy::too_many_arguments)]
        fn make_png(w: u32, h: u32, bd: u8, ct: u8, interlace: u8, plte: &[u8], trns: &[u8], rows: &[Vec<u8>]) -> Vec<u8> {
            let mut raw = Vec::new();
            for row in rows {
                raw.push(0);
                raw.extend_from_slice(row);
            }
            let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            z.write_all(&raw).unwrap();
            let idat = z.finish().unwrap();
            let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
            let mut chunk = |kind: &[u8; 4], data: &[u8]| {
                png.extend_from_slice(&(data.len() as u32).to_be_bytes());
                png.extend_from_slice(kind);
                png.extend_from_slice(data);
                png.extend_from_slice(&[0, 0, 0, 0]);
            };
            let mut ihdr = Vec::new();
            ihdr.extend_from_slice(&w.to_be_bytes());
            ihdr.extend_from_slice(&h.to_be_bytes());
            ihdr.extend_from_slice(&[bd, ct, 0, 0, interlace]);
            chunk(b"IHDR", &ihdr);
            if !plte.is_empty() { chunk(b"PLTE", plte); }
            if !trns.is_empty() { chunk(b"tRNS", trns); }
            chunk(b"IDAT", &idat);
            chunk(b"IEND", &[]);
            png
        }
        // 1-bit palette (MSB-first): 1, 0, 1, 1 -> 0b1011_0000
        let p1 = make_png(4, 1, 1, 3, 0, &[10, 20, 30, 40, 50, 60], &[0, 255], &[vec![0b1011_0000]]);
        let (_, _, rgba1) = decode_png_rgba(&p1).expect("1-bit palette");
        assert_eq!(&rgba1[0..4], &[40, 50, 60, 255]);
        assert_eq!(&rgba1[4..8], &[10, 20, 30, 0]);
        assert_eq!(&rgba1[8..12], &[40, 50, 60, 255]);
        assert_eq!(&rgba1[12..16], &[40, 50, 60, 255]);
        // 2-bit palette (MSB-first): 3, 2, 1, 0 -> 0b11_10_01_00
        let pal = &[0, 0, 0, 1, 1, 1, 2, 2, 2, 3, 3, 3];
        let p2 = make_png(4, 1, 2, 3, 0, pal, &[0, 128, 200, 255], &[vec![0b11_10_01_00]]);
        let (_, _, rgba2) = decode_png_rgba(&p2).expect("2-bit palette");
        assert_eq!(&rgba2[0..4], &[3, 3, 3, 255]);
        assert_eq!(&rgba2[4..8], &[2, 2, 2, 200]);
        assert_eq!(&rgba2[8..12], &[1, 1, 1, 128]);
        assert_eq!(&rgba2[12..16], &[0, 0, 0, 0]);
        // 4-bit palette (MSB-first): 2, 1, 3 -> [0x21, 0x30]
        let p4 = make_png(3, 1, 4, 3, 0, pal, &[0, 255, 255, 255], &[vec![0x21, 0x30]]);
        let (_, _, rgba4) = decode_png_rgba(&p4).expect("4-bit palette");
        assert_eq!(&rgba4[0..4], &[2, 2, 2, 255]);
        assert_eq!(&rgba4[4..8], &[1, 1, 1, 255]);
        assert_eq!(&rgba4[8..12], &[3, 3, 3, 255]);
        // 4-bit greyscale (MSB-first): 0, 8, 15 -> [0x08, 0xF0]; sample >= 2
        // used to overflow u8 in `sample * 255`.
        let g4 = make_png(3, 1, 4, 0, 0, &[], &[], &[vec![0x08, 0xF0]]);
        let (_, _, rgba_g4) = decode_png_rgba(&g4).expect("4-bit greyscale");
        assert_eq!(&rgba_g4[0..4], &[0, 0, 0, 255]);
        assert_eq!(&rgba_g4[4..8], &[136, 136, 136, 255]);
        assert_eq!(&rgba_g4[8..12], &[255, 255, 255, 255]);
        // 16-bit and interlaced PNGs stay rejected.
        let p16 = make_png(1, 1, 16, 6, 0, &[], &[], &[vec![0; 8]]);
        assert!(decode_png_rgba(&p16).is_err(), "16-bit rejected");
        let pi = make_png(1, 1, 8, 6, 1, &[], &[], &[vec![0; 4]]);
        assert!(decode_png_rgba(&pi).is_err(), "interlaced rejected");
    }

    #[test]
    fn tm_roundtrip_stockholm() {
        let (x, y) = tm_forward(59.3293, 18.0686);
        // Stockholm in SWEREF99 TM is around E 674k, N 6585k.
        assert!((x - 674_000.0).abs() < 5_000.0, "E={x}");
        assert!((y - 6_580_743.0).abs() < 5_000.0, "N={y}");
        let (lat, lon) = tm_inverse(x, y);
        assert!((lat - 59.3293).abs() < 1e-6, "lat={lat}");
        assert!((lon - 18.0686).abs() < 1e-6, "lon={lon}");
        let (lat2, lon2) = tm_inverse(SMHI_RADAR_E0 + 100_000.0, SMHI_RADAR_N0 + 100_000.0);
        assert!(lat2 > 54.5 && lat2 < 56.0 && lon2 > 10.0 && lon2 < 13.0, "{lat2},{lon2}");
    }

    #[test]
    fn smhi_reprojection_drops_black_logo_and_mask() {
        // All-black source like the SMHI logo/background; the blue block is rain.
        let mut rgba = vec![0u8; 4 * 4 * 4];
        for chunk in rgba.as_chunks_mut::<4>().0 {
            chunk.copy_from_slice(&[0, 0, 0, 255]);
        }
        for y in 0..2 {
            for x in 0..2 {
                let i = (y * 4 + x) * 4;
                rgba[i..i + 4].copy_from_slice(&[0, 90, 255, 255]);
            }
        }
        let img = smhi_tm_to_mercator(&rgba, 4, 4, 64).expect("reprojected");
        assert!(
            img.rgba.as_chunks::<4>().0.iter().any(|p| *p == color_rgba_for(10)),
            "blue rain must survive in the shared palette"
        );
        assert!(
            !img.rgba.as_chunks::<4>().0.iter().any(|p| p[0] == 0 && p[1] == 0 && p[2] == 0 && p[3] > 0),
            "black logo/background must be transparent"
        );
    }

    #[test]
    fn smhi_palette_maps_onto_the_shared_scale() {
        assert_eq!(smhi_palette_rgba(181, 181, 181), Some(color_rgba_for(1)));
        assert_eq!(smhi_palette_rgba(0, 170, 255), Some(color_rgba_for(1)));
        assert_eq!(smhi_palette_rgba(0, 90, 255), Some(color_rgba_for(10)));
        assert_eq!(smhi_palette_rgba(0, 128, 0), Some(color_rgba_for(30)));
        assert_eq!(smhi_palette_rgba(10, 218, 10), Some(color_rgba_for(60)));
        assert_eq!(smhi_palette_rgba(255, 246, 15), Some(color_rgba_for(60)));
        assert_eq!(smhi_palette_rgba(255, 120, 0), Some(color_rgba_for(100)));
        assert_eq!(smhi_palette_rgba(215, 0, 0), Some(color_rgba_for(200)));
        assert_eq!(smhi_palette_rgba(1, 2, 3), None);
    }

    #[test]
    fn provider_png_alpha_is_capped_like_dwd() {
        let img = overlay_from_png(
            include_bytes!("../../../tests/fixtures/png_rgba.png"),
            60.0, 40.0, 5.0, 15.0, true,
        ).expect("overlay");
        assert_eq!(img.rgba[3], 191, "fully opaque rain becomes 75 %");
        assert_eq!(img.rgba[7], 0, "transparent stays transparent");
        // 128 * 191 / 255 = 95
        assert_eq!(img.rgba[11], 95);
    }

    #[test]
    fn overlay_paint_blends_neighbours() {
        let overlay = RadarOverlayImage {
            width: 2,
            height: 1,
            north: 85.0511287798,
            south: -85.0511287798,
            west: -180.0,
            east: 180.0,
            rgba: vec![255, 0, 0, 255, 0, 0, 255, 255],
        };
        let mut buf = vec![0u8; 2 * 4];
        paint_overlay_argb32(&overlay, &mut buf, 8, 2, 1, 0.0, 0.0, 0.0, 0.0, 256.0);
        for pixel in buf.as_chunks::<4>().0 {
            let v = u32::from_ne_bytes(*pixel);
            let (a, r, b) = (v >> 24, (v >> 16) & 0xff, v & 0xff);
            assert!(a > 0, "pixel must be painted: {v:08x}");
            assert!(r > 0 && b > 0, "expect a red/blue blend: {v:08x}");
        }
    }

    #[test]
    fn smhi_reprojection_keeps_orientation() {
        // 4x4 TM image, NW quadrant red: must land upper-left in Mercator.
        let mut rgba = vec![0u8; 4 * 4 * 4];
        for y in 0..2 {
            for x in 0..2 {
                let i = (y * 4 + x) * 4;
                rgba[i..i + 4].copy_from_slice(&[255, 0, 0, 255]);
            }
        }
        let img = smhi_tm_to_mercator(&rgba, 4, 4, 64).expect("reprojected");
        assert!(img.width > 0 && img.height > 0);
        assert!(img.south < 59.3 && 59.3 < img.north, "Stockholm lat inside {:?}", (img.south, img.north));
        assert!(img.west < 18.07 && 18.07 < img.east, "Stockholm lon inside {:?}", (img.west, img.east));
        let mut wet = Vec::new();
        for py in 0..img.height as usize {
            for px in 0..img.width as usize {
                let i = (py * img.width as usize + px) * 4;
                if img.rgba[i + 3] != 0 { wet.push((px, py)); }
            }
        }
        assert!(!wet.is_empty(), "red quadrant must paint somewhere");
        let (cx, cy) = (img.width as usize / 2, img.height as usize / 2);
        // TM north-half maps below the Mercator midline (lat 62 < mid-lat ~64),
        // so only the west-half + upper-two-thirds bounds are asserted.
        assert!(
            wet.iter().all(|&(px, py)| px < cx && py < cy * 5 / 4),
            "NW source cell must paint upper-left area"
        );
        assert!(wet.contains(&(0, 0)), "top-left corner must be wet");
        assert!(!wet.contains(&(img.width as usize - 1, img.height as usize - 1)), "bottom-right must be dry");
    }

    #[test]
    fn overlay_paint_and_downscale() {
        let (w, h, rgba) = (2u32, 2u32, vec![255u8, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255]);
        let (nw, nh, small) = downscale_rgba(&rgba, w, h, 1);
        assert_eq!((nw, nh), (1, 1));
        assert_eq!(&small[0..4], &[255, 0, 0, 255]);
        let overlay = RadarOverlayImage {
            width: 1, height: 1, north: 60.0, south: 59.0, west: 17.0, east: 19.0,
            rgba: vec![255, 0, 0, 255],
        };
        let mut buf = vec![0u8; 16 * 16 * 4];
        paint_overlay_argb32(&overlay, &mut buf, 16 * 4, 16, 16, 59.5, 18.0, 1.0, 0.0, 256.0);
        let center = (8 * 16 + 8) * 4;
        assert_ne!(&buf[center..center + 4], &[0, 0, 0, 0], "centre must paint Stockholm");
        let corner = 0;
        assert_eq!(&buf[corner..corner + 4], &[0, 0, 0, 0], "corner stays transparent");
    }

    #[test]
    fn mercator_m_bbox_roundtrip() {
        const R: f64 = 6378137.0;
        let cases: [(f64, f64); 4] =
            [(40.713, -74.006), (0.0, 0.0), (49.28, -123.12), (52.52, 13.405)];
        for (lat, lon) in cases {
            let x = lon.to_radians() * R;
            let y = R * (lat.to_radians().tan() + 1.0 / lat.to_radians().cos()).ln();
            let half = 150_000.0;
            let (north, south, west, east) =
                mercator_m_bbox_to_latlon(x - half, y - half, x + half, y + half);
            assert!(south < lat && lat < north, "{lat},{lon}: {south}..{north}");
            assert!(west < lon && lon < east, "{lat},{lon}: {west}..{east}");
            assert!(east - west > 0.5 && east - west < 10.0, "width {}", east - west);
        }
    }
}
