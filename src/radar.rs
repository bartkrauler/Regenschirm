//! Radar decoding, polar-stereographic reprojection and tile rendering.
//!
//! Bright Sky radar values are 0.01 mm per 5 minutes. The grid is a polar
//! stereographic projection; pixel centres sit at X = 1000*col, Y = -1000*row
//! (verified against the API's `latlon_position`).

use base64::Engine;
use chrono::{DateTime, Duration, FixedOffset, Utc};
use std::io::Read;

const A: f64 = 6378137.0;
const B: f64 = 6356752.3142451802;
const LAT_TS: f64 = 60.0;
const LON0: f64 = 10.0;
const X0: f64 = 543196.83521776402;
const Y0: f64 = 3622588.8619310018;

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
/// whole-Germany request, ~49M cells) must fit; this bounds decoded memory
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
    let values = raw.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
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

/// The rain episode at a coordinate, from 5-minute radar frames. `None` when
/// the coordinate is outside the radar grid.
pub fn nowcast(
    frames: &[(String, RadarGrid)],
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> Option<Nowcast> {
    let mut samples: Vec<(DateTime<FixedOffset>, i16)> = frames.iter()
        .filter_map(|(ts, grid)| Some((crate::api::parse_ts(ts)?, grid.sample(lat, lon)?)))
        .collect();
    if samples.is_empty() { return None; }
    samples.sort_by_key(|(ts, _)| *ts);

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
        // Bright Sky ends the frames 2 h after its newest radar run, and that
        // run is up to ~9 min old: "now + 2 h" is never reached. Allow the same
        // 15 minutes the current frame may be old.
        let horizon = now + Duration::hours(2) - Duration::minutes(15);
        let covered = samples.last()
            .is_some_and(|(ts, _)| ts.with_timezone(&Utc) >= horizon)
            && samples[current..].windows(2)
                .all(|w| w[1].0 - w[0].0 == Duration::minutes(5));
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

/// RGBA colour for a radar value; transparent when there is no rain.
pub fn color_for(value: i16) -> [u8; 4] {
    if value <= 0 { return [0, 0, 0, 0]; }
    let mmh = value as f64 * 0.12;
    let (r, g, b) = if mmh < 0.5 { (0x99, 0xc1, 0xf1) }
        else if mmh < 2.0 { (0x35, 0x84, 0xe4) }
        else if mmh < 5.0 { (0x33, 0xd1, 0x7a) }
        else if mmh < 10.0 { (0xf6, 0xd3, 0x2d) }
        else if mmh < 20.0 { (0xff, 0x78, 0x00) }
        else { (0xe0, 0x1b, 0x24) };
    [r, g, b, 191]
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

/// Render one 256x256 (or `size`) map tile as PNG bytes.
pub fn render_tile(grid: &RadarGrid, z: u32, x: u32, y: u32, size: u32) -> Result<Vec<u8>, String> {
    let s = size as usize;
    let mut rgba = vec![0u8; s * s * 4];
    let n = 2f64.powi(z as i32);
    let e = ecc2().sqrt();
    let t_lat_ts = t(LAT_TS);
    let mc = LAT_TS.to_radians().cos()
        / (1.0 - ecc2() * LAT_TS.to_radians().sin().powi(2)).sqrt();

    // Web-Mercator column and row terms only depend on their pixel index.
    // Precomputing them removes a latitude/longitude projection per pixel.
    let mut columns = Vec::with_capacity(s);
    for px in 0..s {
        let lon = (x as f64 + (px as f64 + 0.5) / size as f64) / n * 360.0 - 180.0;
        let dl = (lon - LON0).to_radians();
        columns.push((dl.sin(), dl.cos()));
    }
    let mut rows = Vec::with_capacity(s);
    for py in 0..s {
        let lat = (std::f64::consts::PI
            * (1.0 - 2.0 * (y as f64 + (py as f64 + 0.5) / size as f64) / n))
            .sinh()
            .atan()
            .to_degrees();
        rows.push(A * mc * t_with_e(lat, e) / t_lat_ts);
    }

    let left = grid.left as f64;
    let top = grid.top as f64;
    let mut any_wet = false;
    for (py, rho) in rows.into_iter().enumerate() {
        for (px, &(sin, cos)) in columns.iter().enumerate() {
            let x_m = X0 + rho * sin;
            let y_m = Y0 - rho * cos;
            let c = (x_m / 1000.0 - left).round() as i64;
            let r = (-y_m / 1000.0 - top).round() as i64;
            if c < 0 || r < 0 || c >= grid.width as i64 || r >= grid.height as i64 {
                continue;
            }
            let v = grid.values[r as usize * grid.width + c as usize];
            if v > 0 {
                any_wet = true;
                let color = color_for(v);
                let i = (py * s + px) * 4;
                rgba[i..i + 4].copy_from_slice(&color);
            }
        }
    }

    if !any_wet && size == 256 {
        // Most frames are dry. Reuse one transparent PNG instead of encoding
        // the same empty tile again for every map tile and frame.
        static EMPTY: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
        return Ok(EMPTY
            .get_or_init(|| encode_png(&vec![0u8; 256 * 256 * 4], 256, 256).expect("empty PNG"))
            .clone());
    }
    encode_png(&rgba, size, size)
}

fn encode_png(rgba: &[u8], w: u32, h: u32) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut writer = enc.write_header().map_err(|e| format!("png header: {e}"))?;
        writer.write_image_data(rgba).map_err(|e| format!("png data: {e}"))?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_fixture_frame() {
        let r: crate::api::RadarResponse =
            serde_json::from_str(include_str!("../tests/fixtures/radar_small.json")).unwrap();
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
    fn render_tile_is_png() {
        let g = RadarGrid { values: vec![50; 4], width: 2, height: 2, top: 0, left: 0 };
        let png = render_tile(&g, 8, 137, 86, 32).unwrap();
        assert_eq!(&png[0..8], &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
    }

    fn tile_alpha(png: &[u8]) -> Vec<u8> {
        let mut reader = png::Decoder::new(png).read_info().unwrap();
        let mut buf = vec![0; reader.output_buffer_size()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!(info.color_type, png::ColorType::Rgba);
        buf[..info.buffer_size()].chunks_exact(4).map(|p| p[3]).collect()
    }

    #[test]
    fn render_tile_paints_wet_pixels_and_reuses_empty_png() {
        let (cf, rf) = full_pixel(TEST_LAT, TEST_LON);
        let (c, r) = (cf.round() as i32, rf.round() as i32);
        // z10 tile containing Berlin; the 3x3 km grid covers a few pixels.
        let wet = RadarGrid { values: vec![50; 9], width: 3, height: 3, top: r - 1, left: c - 1 };
        let alpha = tile_alpha(&render_tile(&wet, 10, 550, 335, 256).unwrap());
        assert!(alpha.iter().any(|a| *a > 0), "wet tile must paint pixels");

        let dry = RadarGrid { values: vec![0; 9], width: 3, height: 3, top: r - 1, left: c - 1 };
        let first = render_tile(&dry, 10, 550, 335, 256).unwrap();
        let second = render_tile(&dry, 10, 550, 335, 256).unwrap();
        assert_eq!(first, second, "empty tiles reuse the same PNG");
        assert!(tile_alpha(&first).iter().all(|a| *a == 0), "empty tile is transparent");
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

    #[test]
    fn nowcast_starts_and_ends() {
        let frames = vec![
            test_frame(20, 0), test_frame(25, 0), test_frame(30, 0),
            test_frame(35, 2), test_frame(40, 9), test_frame(45, 1),
        ];
        let nc = nowcast(&frames, TEST_LAT, TEST_LON, at(30).with_timezone(&Utc));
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
        let nc = nowcast(&frames, TEST_LAT, TEST_LON, at(30).with_timezone(&Utc));
        assert_eq!(nc, Some(Nowcast::Raining { ends_at: Some(at(35)) }));
    }

    #[test]
    fn nowcast_dry_and_coverage() {
        let short = vec![test_frame(25, 0), test_frame(30, 1), test_frame(35, 0)];
        assert_eq!(nowcast(&short, TEST_LAT, TEST_LON, at(30).with_timezone(&Utc)), None);

        let covered: Vec<_> = (30..=145).step_by(5).map(|min| test_frame(min, 0)).collect();
        let nc = nowcast(&covered, TEST_LAT, TEST_LON, at(30).with_timezone(&Utc));
        assert_eq!(nc, Some(Nowcast::Dry));
        let mut gapped = covered.clone();
        gapped.remove(12);
        assert_eq!(nowcast(&gapped, TEST_LAT, TEST_LON, at(30).with_timezone(&Utc)), None);

        // Real Bright Sky answers end at "newest run + 2 h", and the run is
        // 4-9 minutes old: 9 minutes after minute 25 the last frame is 145.
        let live: Vec<_> = (25..=145).step_by(5).map(|min| test_frame(min, 0)).collect();
        let late = at(34).with_timezone(&Utc);
        assert_eq!(nowcast(&live, TEST_LAT, TEST_LON, late), Some(Nowcast::Dry));
        // Too little forecast is still not "dry for two hours".
        let short_run: Vec<_> = (25..=125).step_by(5).map(|min| test_frame(min, 0)).collect();
        assert_eq!(nowcast(&short_run, TEST_LAT, TEST_LON, late), None);

        // A wet frame older than 15 minutes is not current weather.
        let stale = vec![test_frame(0, 4), test_frame(150, 4)];
        assert_eq!(nowcast(&stale, TEST_LAT, TEST_LON, at(30).with_timezone(&Utc)), None);

        // Test grid is around Berlin; the origin is outside it.
        assert_eq!(nowcast(&covered, 0.0, 0.0, at(30).with_timezone(&Utc)), None);
        // No frame at or before "now".
        assert_eq!(nowcast(&covered[2..], TEST_LAT, TEST_LON, at(30).with_timezone(&Utc)), None);
        // Out-of-coverage 404 yields an empty RadarResponse without bbox.
        let empty = crate::api::RadarResponse { radar: Vec::new(), bbox: None };
        assert!(decode_all(&empty).unwrap().is_empty());
    }

    #[test]
    fn decode_all_caps_frame_count_and_total_cells() {
        let fixture: crate::api::RadarResponse =
            serde_json::from_str(include_str!("../tests/fixtures/radar_small.json")).unwrap();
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
}
