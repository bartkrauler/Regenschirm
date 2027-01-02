use std::cmp::Ordering;

use super::overlay::RadarOverlayImage;
use super::{RadarGrid, color_rgba_for, premul_argb_for};

const A: f64 = 6378137.0;
const B: f64 = 6_356_752.314_245_18;
const LAT_TS: f64 = 60.0;
const LON0: f64 = 10.0;
const X0: f64 = 543_196.835_217_764;
const Y0: f64 = 3_622_588.861_931_002;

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

/// Web-Mercator inverse: a pixel inside tile (z,x,y) -> (lat, lon).
pub fn tile_pixel_latlon(z: u32, x: u32, y: u32, px: f64, py: f64, size: f64) -> (f64, f64) {
    let n = 2f64.powi(z as i32);
    let lon = (x as f64 + px / size) / n * 360.0 - 180.0;
    let lat = (std::f64::consts::PI * (1.0 - 2.0 * (y as f64 + py / size) / n)).sinh().atan().to_degrees();
    (lat, lon)
}

/// SMHI burns its own palette into the PNG (grays for drizzle/ground clutter,
/// then blue, green, yellow, orange, red). Remap it onto the shared DWD
/// palette so every provider matches the mm/h legend; alpha is the same 75 %
/// as `color_rgba_for`.
pub(super) fn smhi_palette_rgba(r: u8, g: u8, b: u8) -> Option<[u8; 4]> {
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

pub(crate) fn mercator_latlon(mx: f64, my: f64) -> (f64, f64) {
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

/// MeteoSwiss ODIM_H5 radar composite bounds in LV95 (EPSG:2056) metres:
/// 710 × 640 cells at 1 km, row 0 = north.
pub const METEOSWISS_RADAR_E0: f64 = 2_255_000.0;
pub const METEOSWISS_RADAR_E1: f64 = 2_965_000.0;
pub const METEOSWISS_RADAR_N0: f64 = 840_000.0;
pub const METEOSWISS_RADAR_N1: f64 = 1_480_000.0;

/// Reproject a MeteoSwiss LV95 grid of decoded f64 values to a Web-Mercator
/// RGBA overlay, colouring finite cells through `color`.
pub fn meteoswiss_lv95_to_mercator(
    values: &[f64],
    w: u32,
    h: u32,
    max_dim: u32,
    color: impl Fn(f64) -> Option<[u8; 4]>,
) -> Option<RadarOverlayImage> {
    if w == 0 || h == 0 || max_dim == 0 {
        return None;
    }
    if values.len() < (w as usize).checked_mul(h as usize)? {
        return None;
    }
    let mut bounds = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
    let mut add = |e: f64, n: f64| {
        let (lat, lon) = crate::provider::projection::lv95_to_wgs84(e, n);
        let (mx, my) = mercator_xy(lat, lon);
        bounds.0 = bounds.0.min(mx);
        bounds.1 = bounds.1.max(mx);
        bounds.2 = bounds.2.min(my);
        bounds.3 = bounds.3.max(my);
    };
    for i in 0..=20 {
        let f = i as f64 / 20.0;
        let e = METEOSWISS_RADAR_E0 + f * (METEOSWISS_RADAR_E1 - METEOSWISS_RADAR_E0);
        let n = METEOSWISS_RADAR_N0 + f * (METEOSWISS_RADAR_N1 - METEOSWISS_RADAR_N0);
        add(e, METEOSWISS_RADAR_N0);
        add(e, METEOSWISS_RADAR_N1);
        add(METEOSWISS_RADAR_E0, n);
        add(METEOSWISS_RADAR_E1, n);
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
            let (e, n) = crate::provider::projection::wgs84_to_lv95(lat, lon);
            if !e.is_finite() || !n.is_finite() {
                continue;
            }
            let sx = ((e - METEOSWISS_RADAR_E0)
                / (METEOSWISS_RADAR_E1 - METEOSWISS_RADAR_E0)
                * w as f64)
                .floor() as i64;
            let sy = ((METEOSWISS_RADAR_N1 - n)
                / (METEOSWISS_RADAR_N1 - METEOSWISS_RADAR_N0)
                * h as f64)
                .floor() as i64;
            if sx < 0 || sy < 0 || sx >= w as i64 || sy >= h as i64 {
                continue;
            }
            let val = values[sy as usize * w as usize + sx as usize];
            if !val.is_finite() {
                continue;
            }
            if let Some(rgba) = color(val) {
                let di = ((py * ow + px) * 4) as usize;
                out[di..di + 4].copy_from_slice(&rgba);
            }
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
