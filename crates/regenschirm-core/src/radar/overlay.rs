use std::cmp::Ordering;
use std::io::{Read, Write};

use super::projection::{mercator_latlon, mercator_xy};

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

/// Encode straight RGBA8 pixels as a non-interlaced PNG using the existing
/// flate2 dependency (filter 0 rows).
pub(super) fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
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
