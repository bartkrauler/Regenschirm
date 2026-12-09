//! Radar decoding, polar-stereographic reprojection and viewport rendering.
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
#[cfg(test)]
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
    pub fn build(
        grid: &RadarGrid,
        width: usize,
        height: usize,
        center_lat: f64,
        center_lon: f64,
        zoom: f64,
        rotation: f64,
    ) -> Self {
        let mut indices = vec![u32::MAX; width * height];
        if width == 0 || height == 0 || grid.width == 0 || grid.height == 0 {
            return Self { width, height, indices, has_overlap: false };
        }
        let map_size = 256.0 * 2f64.powf(zoom);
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
            for (&idx, dst) in row_idx.iter().zip(row_buf.chunks_exact_mut(4)) {
                if let Some(&v) = values.get(idx as usize) {
                    if v > 0 {
                        dst.copy_from_slice(&premul_argb_for(v).to_ne_bytes());
                    }
                }
            }
        }
    }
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
        let lut = ViewportLut::build(&wet, 64, 64, TEST_LAT, TEST_LON, 8.0, 0.0);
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

        let rotated = ViewportLut::build(&wet, 64, 64, TEST_LAT, TEST_LON, 8.0, 0.5);
        assert!(rotated.has_overlap());
        let mut rot_buf = vec![0u8; 64 * 64 * 4];
        rotated.paint_argb32(&wet, &mut rot_buf, 64 * 4);
        assert_eq!(&rot_buf[center_off..center_off + 4], &premul_argb_for(50).to_ne_bytes());

        let outside = ViewportLut::build(&wet, 64, 64, 0.0, 0.0, 8.0, 0.0);
        assert!(!outside.has_overlap(), "viewport at equator must not overlap Berlin grid");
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
