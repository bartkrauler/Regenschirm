//! Radar decoding, polar-stereographic reprojection and tile rendering.
//!
//! Bright Sky radar values are 0.01 mm per 5 minutes. The grid is a polar
//! stereographic projection; pixel centres sit at X = 1000*col, Y = -1000*row
//! (verified against the API's `latlon_position`).

use base64::Engine;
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
    let phi = phi_deg.to_radians();
    let e = ecc2().sqrt();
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

/// Decode a base64+zlib `precipitation_5` payload into a sub-grid.
pub fn decode(precip_b64: &str, bbox: &[i32]) -> Result<RadarGrid, String> {
    if bbox.len() != 4 { return Err("bbox must have 4 entries".into()); }
    let (top, left, bottom, right) = (bbox[0], bbox[1], bbox[2], bbox[3]);
    let width = (right - left + 1).max(0) as usize;
    let height = (bottom - top + 1).max(0) as usize;
    let comp = base64::engine::general_purpose::STANDARD
        .decode(precip_b64).map_err(|e| format!("base64: {e}"))?;
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(&comp[..])
        .read_to_end(&mut raw).map_err(|e| format!("zlib: {e}"))?;
    if raw.len() != width * height * 2 {
        return Err(format!("radar size mismatch: {} bytes for {}x{}", raw.len(), width, height));
    }
    let values = raw.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
    Ok(RadarGrid { values, width, height, top, left })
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

/// Web-Mercator inverse: a pixel inside tile (z,x,y) -> (lat, lon).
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
    let bbox = resp.bbox.as_deref().ok_or("radar response has no bbox")?;
    let mut out = Vec::with_capacity(resp.radar.len());
    for f in &resp.radar {
        out.push((f.timestamp.clone(), decode(&f.precipitation_5, bbox)?));
    }
    Ok(out)
}

/// Render one 256x256 (or `size`) map tile as PNG bytes.
pub fn render_tile(grid: &RadarGrid, z: u32, x: u32, y: u32, size: u32) -> Result<Vec<u8>, String> {
    let s = size as usize;
    let mut rgba = vec![0u8; s * s * 4];
    for py in 0..s {
        for px in 0..s {
            let (lat, lon) = tile_pixel_latlon(z, x, y, px as f64 + 0.5, py as f64 + 0.5, size as f64);
            if let Some(v) = grid.sample(lat, lon) {
                let c = color_for(v);
                let i = (py * s + px) * 4;
                rgba[i..i + 4].copy_from_slice(&c);
            }
        }
    }
    encode_png(&rgba, size, size)
}

fn encode_png(rgba: &[u8], w: u32, h: u32) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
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
}
