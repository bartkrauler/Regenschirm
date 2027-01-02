//! 10 m wind field GeoTIFFs from DWD ICON (Germany) and ECCC HRDPS (Canada).
//!
//! Both WCS services return compact uncompressed GeoTIFFs with IEEE-float
//! samples: DWD serves two interleaved `(u, v)` components per pixel, ECCC
//! serves separate speed and direction coverages. This module parses those
//! TIFFs without any image-format crate, bilinearly samples the grid for
//! animated particles and caches recent grids in memory.

use crate::api::{parse_ts, ApiResult};
use crate::map_layers::{
    LegendStop, MapLayerLegend, MapLayerLegendStyle,
};
use crate::provider::{wms_mercator_box, ProviderId};
use crate::units::{Units, WindUnit};
use chrono::{Timelike, Utc};
use std::cmp::Ordering;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

pub const WCS_URL: &str = "https://maps.dwd.de/geoserver/dwd/wcs";
pub const WCS_COVERAGE: &str = "dwd__Icon_reg025_fd_sl_UV10M";
pub const ATTRIBUTION: &str = "DWD GeoServer · ICON";
pub const ECCC_WCS_URL: &str = "https://geo.weather.gc.ca/geomet";
pub const ECCC_WSPD_COVERAGE: &str = "HRDPS.CONTINENTAL_WSPD";
pub const ECCC_WD_COVERAGE: &str = "HRDPS.CONTINENTAL_WD";
pub const ECCC_ATTRIBUTION: &str = "ECCC GeoMet · HRDPS";
const ECCC_DOMAIN_SOUTH: f64 = 27.3;
const ECCC_DOMAIN_NORTH: f64 = 70.6;
const ECCC_DOMAIN_WEST: f64 = -152.7;
const ECCC_DOMAIN_EAST: f64 = -40.7;
const ECCC_CRS: &str = "http://www.opengis.net/def/crs/EPSG/0/4326";
pub const BODY_LIMIT: u64 = 512 * 1024;
pub const MAX_GRID_SIDE: u32 = 512;
pub const MAX_WIND_SPEED_MPS: f32 = 150.0;
const MAX_BLOCK_BYTES: usize = 16 * 1024 * 1024;
const CACHE_MAX_ENTRIES: usize = 16;
const CACHE_TTL: Duration = Duration::from_secs(60 * 60);

/// Attribution label for providers that serve animated wind particles.
pub fn attribution_for_provider(id: ProviderId) -> Option<&'static str> {
    match id {
        ProviderId::Dwd => Some(ATTRIBUTION),
        ProviderId::Eccc => Some(ECCC_ATTRIBUTION),
        _ => None,
    }
}

pub(crate) fn in_eccc_domain(lat: f64, lon: f64) -> bool {
    (ECCC_DOMAIN_SOUTH..=ECCC_DOMAIN_NORTH).contains(&lat)
        && (ECCC_DOMAIN_WEST..=ECCC_DOMAIN_EAST).contains(&lon)
}

/// Attribution label for the wind provider at a coordinate.
pub fn attribution_for(lat: f64, lon: f64) -> Option<&'static str> {
    let id = crate::provider::resolve(lat, lon);
    if id == ProviderId::Eccc && !in_eccc_domain(lat, lon) {
        return None;
    }
    attribution_for_provider(id)
}

/// A decoded wind grid. Bounds are outer grid edges; cell centres sit half a
/// cell inside them, matching the GeoTIFF `ModelTransformation` georeference.
#[derive(Debug, Clone, PartialEq)]
pub struct WindGrid {
    pub width: u32,
    pub height: u32,
    pub north: f64,
    pub south: f64,
    pub west: f64,
    pub east: f64,
    /// Row-major (north -> south, west -> east), metres per second.
    pub u: Vec<f32>,
    pub v: Vec<f32>,
}

impl WindGrid {
    /// Bilinear interpolation at a coordinate, clamped at the outermost cell
    /// centres while the coordinate remains inside the grid bounds.
    pub fn sample(&self, lat: f64, lon: f64) -> Option<(f32, f32)> {
        if self.width == 0 || self.height == 0
            || !lat.is_finite() || !lon.is_finite()
            || lat < self.south || lat > self.north
            || lon < self.west || lon > self.east
            || self.east.partial_cmp(&self.west) != Some(Ordering::Greater)
            || self.north.partial_cmp(&self.south) != Some(Ordering::Greater)
        {
            return None;
        }
        let w = self.width as usize;
        let h = self.height as usize;
        if self.u.len() != w * h || self.v.len() != w * h {
            return None;
        }
        let max_col = (w - 1) as f64;
        let max_row = (h - 1) as f64;
        let fx = (((lon - self.west) / (self.east - self.west)) * w as f64 - 0.5)
            .clamp(0.0, max_col.max(0.0));
        let fy = (((self.north - lat) / (self.north - self.south)) * h as f64 - 0.5)
            .clamp(0.0, max_row.max(0.0));
        let c0 = fx.floor() as usize;
        let r0 = fy.floor() as usize;
        let c1 = (c0 + 1).min(w - 1);
        let r1 = (r0 + 1).min(h - 1);
        let tx = (fx - c0 as f64) as f32;
        let ty = (fy - r0 as f64) as f32;
        let at = |values: &[f32], row: usize, col: usize| {
            let value = values[row * w + col];
            if value.is_finite() { value } else { 0.0 }
        };
        let interp = |values: &[f32]| {
            let top = at(values, r0, c0) + (at(values, r0, c1) - at(values, r0, c0)) * tx;
            let bottom = at(values, r1, c0) + (at(values, r1, c1) - at(values, r1, c0)) * tx;
            top + (bottom - top) * ty
        };
        Some((interp(&self.u), interp(&self.v)))
    }

    /// Overlap of an axis-aligned view box with this grid, or `None` when the
    /// boxes are disjoint or any bound is non-finite.
    pub fn overlap_bounds(
        &self,
        north: f64,
        south: f64,
        west: f64,
        east: f64,
    ) -> Option<(f64, f64, f64, f64)> {
        let bounds = [
            north, south, west, east,
            self.north, self.south, self.west, self.east,
        ];
        if !bounds.iter().all(|value| value.is_finite()) {
            return None;
        }
        let overlap_north = north.min(self.north);
        let overlap_south = south.max(self.south);
        let overlap_west = west.max(self.west);
        let overlap_east = east.min(self.east);
        (overlap_north.partial_cmp(&overlap_south) == Some(Ordering::Greater)
            && overlap_east.partial_cmp(&overlap_west) == Some(Ordering::Greater))
            .then_some((overlap_north, overlap_south, overlap_west, overlap_east))
    }
}

struct Tiff<'a> {
    bytes: &'a [u8],
    le: bool,
    entries: HashMap<u16, Entry>,
}

#[derive(Clone)]
struct Entry {
    typ: u16,
    count: u32,
    value: [u8; 4],
}

impl Tiff<'_> {
    fn u16_at(&self, off: usize) -> ApiResult<u16> {
        let raw = self.bytes.get(off..off + 2).ok_or("GeoTIFF truncated")?;
        Ok(if self.le { u16::from_le_bytes([raw[0], raw[1]]) } else { u16::from_be_bytes([raw[0], raw[1]]) })
    }

    fn u32_at(&self, off: usize) -> ApiResult<u32> {
        let raw = self.bytes.get(off..off + 4).ok_or("GeoTIFF truncated")?;
        Ok(if self.le {
            u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]])
        } else {
            u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]])
        })
    }

    fn type_size(typ: u16) -> Option<usize> {
        Some(match typ {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 11 => 4,
            5 | 10 | 12 => 8,
            _ => return None,
        })
    }

    fn data(&self, entry: &Entry) -> ApiResult<Vec<u8>> {
        let size = Self::type_size(entry.typ).ok_or("unsupported TIFF field type")?;
        let total = size
            .checked_mul(entry.count as usize)
            .ok_or("TIFF field size overflow")?;
        if total > self.bytes.len() {
            return Err("TIFF field exceeds file size".into());
        }
        if total <= 4 {
            return Ok(entry.value[..total].to_vec());
        }
        let offset = if self.le {
            u32::from_le_bytes(entry.value)
        } else {
            u32::from_be_bytes(entry.value)
        } as usize;
        self.bytes
            .get(offset..offset + total)
            .map(|slice| slice.to_vec())
            .ok_or_else(|| "TIFF field offset out of bounds".into())
    }

    fn ints(&self, entry: &Entry) -> ApiResult<Vec<u64>> {
        let data = self.data(entry)?;
        let count = entry.count as usize;
        let mut out = Vec::with_capacity(count);
        match entry.typ {
            1 | 7 => out.extend(data.iter().map(|&v| v as u64)),
            3 | 8 => {
                for chunk in data.as_chunks::<2>().0 {
                    out.push(if self.le {
                        u16::from_le_bytes([chunk[0], chunk[1]]) as u64
                    } else {
                        u16::from_be_bytes([chunk[0], chunk[1]]) as u64
                    });
                }
            }
            4 | 9 => {
                for chunk in data.as_chunks::<4>().0 {
                    out.push(if self.le {
                        u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as u64
                    } else {
                        u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as u64
                    });
                }
            }
            _ => return Err("expected an integer TIFF field".into()),
        }
        if out.len() != count {
            return Err("TIFF integer field has unexpected length".into());
        }
        Ok(out)
    }

    fn doubles(&self, entry: &Entry) -> ApiResult<Vec<f64>> {
        let data = self.data(entry)?;
        let count = entry.count as usize;
        let mut out = Vec::with_capacity(count);
        match entry.typ {
            11 => {
                for chunk in data.as_chunks::<4>().0 {
                    let value = if self.le {
                        f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
                    } else {
                        f32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
                    };
                    out.push(value as f64);
                }
            }
            12 => {
                for chunk in data.as_chunks::<8>().0 {
                    let raw: [u8; 8] = *chunk;
                    out.push(if self.le { f64::from_le_bytes(raw) } else { f64::from_be_bytes(raw) });
                }
            }
            _ => return Err("expected a floating-point TIFF field".into()),
        }
        if out.len() != count {
            return Err("TIFF floating-point field has unexpected length".into());
        }
        Ok(out)
    }

    fn ints_opt(&self, tag: u16) -> ApiResult<Option<Vec<u64>>> {
        self.entries.get(&tag).map(|entry| self.ints(entry)).transpose()
    }

    fn scalar_opt(&self, tag: u16) -> ApiResult<Option<u64>> {
        Ok(self.ints_opt(tag)?.and_then(|values| values.first().copied()))
    }

    fn doubles_opt(&self, tag: u16) -> ApiResult<Option<Vec<f64>>> {
        self.entries.get(&tag).map(|entry| self.doubles(entry)).transpose()
    }

    fn decode_block(
        &self,
        offset: u32,
        byte_count: u32,
        compression: u16,
        expected: usize,
    ) -> ApiResult<Vec<u8>> {
        if expected > MAX_BLOCK_BYTES {
            return Err("GeoTIFF block too large".into());
        }
        let start = offset as usize;
        let end = start.checked_add(byte_count as usize).ok_or("GeoTIFF block offset overflow")?;
        let block = self.bytes.get(start..end).ok_or("GeoTIFF block out of bounds")?;
        match compression {
            1 => {
                if block.len() < expected {
                    return Err(format!("GeoTIFF block too short: {} < {expected}", block.len()));
                }
                Ok(block[..expected].to_vec())
            }
            8 | 32946 => {
                use std::io::Read;
                let mut raw = Vec::new();
                flate2::read::ZlibDecoder::new(block)
                    .take(expected as u64 + 1)
                    .read_to_end(&mut raw)
                    .map_err(|e| format!("GeoTIFF deflate: {e}"))?;
                if raw.len() != expected {
                    return Err(format!(
                        "GeoTIFF deflate size mismatch: {} for {expected}",
                        raw.len()
                    ));
                }
                Ok(raw)
            }
            other => Err(format!("unsupported GeoTIFF compression {other}")),
        }
    }

    fn read_float(raw: &[u8], offset: usize, bytes_per_sample: usize, le: bool) -> ApiResult<f64> {
        let value = match bytes_per_sample {
            4 => {
                let chunk = raw.get(offset..offset + 4).ok_or("GeoTIFF sample out of bounds")?;
                let arr: [u8; 4] = chunk.try_into().map_err(|_| "bad f32 sample")?;
                (if le { f32::from_le_bytes(arr) } else { f32::from_be_bytes(arr) }) as f64
            }
            8 => {
                let chunk = raw.get(offset..offset + 8).ok_or("GeoTIFF sample out of bounds")?;
                let arr: [u8; 8] = chunk.try_into().map_err(|_| "bad f64 sample")?;
                if le { f64::from_le_bytes(arr) } else { f64::from_be_bytes(arr) }
            }
            _ => return Err("unsupported GeoTIFF sample width".into()),
        };
        Ok(value)
    }
}

fn sanitize(value: f64) -> f32 {
    if value.is_finite() && value.abs() <= MAX_WIND_SPEED_MPS as f64 {
        value as f32
    } else {
        0.0
    }
}

struct DecodedTiff {
    width: usize,
    height: usize,
    north: f64,
    south: f64,
    west: f64,
    east: f64,
    values: Vec<f64>,
}

fn decode_geotiff(bytes: &[u8], expected_bands: usize) -> ApiResult<DecodedTiff> {
    let (le, magic_offset) = match bytes.get(..2) {
        Some(b"II") => (true, 2),
        Some(b"MM") => (false, 2),
        _ => return Err("not a TIFF file".into()),
    };
    if bytes.len() < 8 {
        return Err("TIFF header truncated".into());
    }
    let magic = if le {
        u16::from_le_bytes([bytes[magic_offset], bytes[magic_offset + 1]])
    } else {
        u16::from_be_bytes([bytes[magic_offset], bytes[magic_offset + 1]])
    };
    if magic != 42 {
        return Err(format!("not a classic TIFF (magic {magic})"));
    }
    let ifd_offset = if le {
        u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]])
    } else {
        u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]])
    } as usize;

    let mut tiff = Tiff { bytes, le, entries: HashMap::new() };
    let count = tiff.u16_at(ifd_offset).map_err(|_| "TIFF IFD out of bounds")? as usize;
    let ifd_end = ifd_offset
        .checked_add(2 + count * 12)
        .ok_or("TIFF IFD overflow")?;
    if ifd_end > bytes.len() {
        return Err("TIFF IFD truncated".into());
    }
    for index in 0..count {
        let pos = ifd_offset + 2 + index * 12;
        let tag = tiff.u16_at(pos)?;
        let typ = tiff.u16_at(pos + 2)?;
        let count = tiff.u32_at(pos + 4)?;
        let mut value = [0u8; 4];
        value.copy_from_slice(&bytes[pos + 8..pos + 12]);
        tiff.entries.insert(tag, Entry { typ, count, value });
    }

    let width = tiff.scalar_opt(256)?.ok_or("GeoTIFF missing ImageWidth")?;
    let height = tiff.scalar_opt(257)?.ok_or("GeoTIFF missing ImageLength")?;
    if width == 0 || height == 0 || width > MAX_GRID_SIDE as u64 || height > MAX_GRID_SIDE as u64 {
        return Err(format!("wind grid too large: {width}x{height}"));
    }
    let width = width as usize;
    let height = height as usize;

    let bands = tiff.scalar_opt(277)?.unwrap_or(1);
    if bands != expected_bands as u64 {
        return Err(format!(
            "wind grid must have {expected_bands} samples per pixel, got {bands}"
        ));
    }
    let bands = expected_bands;
    let bits = tiff.ints_opt(258)?.ok_or("GeoTIFF missing BitsPerSample")?;
    if bits.len() < bands
        || bits[..bands].iter().any(|&b| b != bits[0])
        || !matches!(bits[0], 32 | 64)
    {
        return Err("wind grid samples must be 32/64-bit".into());
    }
    let bits_per_sample = bits[0] as usize;
    let sample_bytes = bits_per_sample / 8;
    let pixel_bytes = sample_bytes * bands;

    let compression = tiff.scalar_opt(259)?.unwrap_or(1);
    if !matches!(compression, 1 | 8 | 32946) {
        return Err(format!("unsupported GeoTIFF compression {compression}"));
    }
    let planar = tiff.scalar_opt(284)?.unwrap_or(1);
    if planar != 1 {
        return Err("planar GeoTIFF layout is not supported".into());
    }
    let predictor = tiff.scalar_opt(317)?.unwrap_or(1);
    if predictor != 1 {
        return Err(format!("unsupported GeoTIFF predictor {predictor}"));
    }
    let formats = tiff.ints_opt(339)?.ok_or("GeoTIFF missing SampleFormat")?;
    if formats.len() < bands || formats.iter().any(|&format| format != 3) {
        return Err("wind grid samples must be IEEE floats".into());
    }

    let (dx, dy, west, north) = if let Some(transform) = tiff.doubles_opt(34264)? {
        if transform.len() < 16 || transform.iter().any(|v| !v.is_finite()) {
            return Err("invalid GeoTIFF ModelTransformation".into());
        }
        let dx = transform[0];
        let dy = transform[5];
        if dx.partial_cmp(&0.0) != Some(Ordering::Greater)
            || dy.partial_cmp(&0.0) != Some(Ordering::Less)
            || transform[1].abs() > 1e-9 || transform[4].abs() > 1e-9
        {
            return Err("wind grid must be north-up and axis-aligned".into());
        }
        (dx, dy, transform[3], transform[7])
    } else {
        let scale = tiff.doubles_opt(33550)?.ok_or("GeoTIFF missing georeference")?;
        let tiepoint = tiff.doubles_opt(33922)?.ok_or("GeoTIFF missing ModelTiepoint")?;
        if scale.len() < 2 || tiepoint.len() < 6
            || scale[0] <= 0.0 || scale[1] <= 0.0
            || scale[0..2].iter().chain(tiepoint.iter()).any(|v| !v.is_finite())
        {
            return Err("invalid GeoTIFF scale/tiepoint".into());
        }
        let dx = scale[0];
        let dy = -scale[1];
        let west = tiepoint[3] - tiepoint[0] * dx;
        let north = tiepoint[4] + tiepoint[1] * scale[1];
        (dx, dy, west, north)
    };
    let east = west + width as f64 * dx;
    let south = north + height as f64 * dy;
    if !west.is_finite() || !north.is_finite() || !east.is_finite() || !south.is_finite()
        || east.partial_cmp(&west) != Some(Ordering::Greater)
        || north.partial_cmp(&south) != Some(Ordering::Greater)
    {
        return Err("invalid wind grid bounds".into());
    }

    let cells = width.checked_mul(height).ok_or("GeoTIFF dimensions overflow")?;
    let total = cells.checked_mul(bands).ok_or("GeoTIFF sample count overflow")?;
    let mut values = vec![0.0f64; total];
    let tiled = tiff.entries.contains_key(&324) || tiff.entries.contains_key(&325);
    if tiled {
        let tile_w = tiff.scalar_opt(322)?.ok_or("GeoTIFF missing TileWidth")? as usize;
        let tile_h = tiff.scalar_opt(323)?.ok_or("GeoTIFF missing TileLength")? as usize;
        if tile_w == 0 || tile_h == 0 || tile_w > 2048 || tile_h > 2048 {
            return Err("invalid GeoTIFF tile size".into());
        }
        let block_pixels = tile_w.checked_mul(tile_h).ok_or("GeoTIFF tile overflow")?;
        let expected = block_pixels
            .checked_mul(pixel_bytes)
            .ok_or("GeoTIFF tile overflow")?;
        if expected > MAX_BLOCK_BYTES {
            return Err("GeoTIFF tile too large".into());
        }
        let offsets = tiff.ints_opt(324)?.ok_or("GeoTIFF missing TileOffsets")?;
        let counts = tiff.ints_opt(325)?.ok_or("GeoTIFF missing TileByteCounts")?;
        let across = width.div_ceil(tile_w);
        let down = height.div_ceil(tile_h);
        let needed = across.checked_mul(down).ok_or("GeoTIFF tile count overflow")?;
        if offsets.len() < needed || counts.len() < needed {
            return Err("GeoTIFF tile arrays are too short".into());
        }
        for tile_index in 0..needed {
            let offset = u32::try_from(offsets[tile_index]).map_err(|_| "GeoTIFF tile offset overflow")?;
            let byte_count = u32::try_from(counts[tile_index]).map_err(|_| "GeoTIFF tile size overflow")?;
            let raw = tiff.decode_block(offset, byte_count, compression as u16, expected)?;
            let tile_x = tile_index % across;
            let tile_y = tile_index / across;
            for local_y in 0..tile_h {
                let y = tile_y * tile_h + local_y;
                if y >= height { continue; }
                for local_x in 0..tile_w {
                    let x = tile_x * tile_w + local_x;
                    if x >= width { continue; }
                    let pos = (local_y * tile_w + local_x) * pixel_bytes;
                    let cell = (y * width + x) * bands;
                    for band in 0..bands {
                        values[cell + band] = Tiff::read_float(
                            &raw,
                            pos + band * sample_bytes,
                            sample_bytes,
                            le,
                        )?;
                    }
                }
            }
        }
    } else {
        let offsets = tiff.ints_opt(273)?.ok_or("GeoTIFF missing StripOffsets")?;
        let counts = tiff.ints_opt(279)?.ok_or("GeoTIFF missing StripByteCounts")?;
        let rows_per_strip = tiff
            .scalar_opt(278)?
            .unwrap_or(height as u64)
            .clamp(1, height as u64) as usize;
        let needed = height.div_ceil(rows_per_strip);
        if offsets.len() < needed || counts.len() < needed {
            return Err("GeoTIFF strip arrays are too short".into());
        }
        for strip in 0..needed {
            let row0 = strip * rows_per_strip;
            let rows = rows_per_strip.min(height - row0);
            let expected = rows
                .checked_mul(width)
                .and_then(|pixels| pixels.checked_mul(pixel_bytes))
                .ok_or("GeoTIFF strip overflow")?;
            let offset = u32::try_from(offsets[strip]).map_err(|_| "GeoTIFF strip offset overflow")?;
            let byte_count = u32::try_from(counts[strip]).map_err(|_| "GeoTIFF strip size overflow")?;
            let raw = tiff.decode_block(offset, byte_count, compression as u16, expected)?;
            for local_y in 0..rows {
                let y = row0 + local_y;
                for x in 0..width {
                    let pos = (local_y * width + x) * pixel_bytes;
                    let cell = (y * width + x) * bands;
                    for band in 0..bands {
                        values[cell + band] = Tiff::read_float(
                            &raw,
                            pos + band * sample_bytes,
                            sample_bytes,
                            le,
                        )?;
                    }
                }
            }
        }
    }

    Ok(DecodedTiff {
        width,
        height,
        north,
        south,
        west,
        east,
        values,
    })
}

/// Parse a two-band interleaved `(u, v)` wind GeoTIFF (DWD ICON).
pub fn parse_geotiff(bytes: &[u8]) -> ApiResult<WindGrid> {
    let decoded = decode_geotiff(bytes, 2)?;
    let cells = decoded.width * decoded.height;
    let mut u = Vec::with_capacity(cells);
    let mut v = Vec::with_capacity(cells);
    for pair in decoded.values.as_chunks::<2>().0 {
        u.push(sanitize(pair[0]));
        v.push(sanitize(pair[1]));
    }
    Ok(WindGrid {
        width: decoded.width as u32,
        height: decoded.height as u32,
        north: decoded.north,
        south: decoded.south,
        west: decoded.west,
        east: decoded.east,
        u,
        v,
    })
}

/// Parse separate single-band speed (m/s) and meteorological wind-direction
/// (degrees the wind blows from) GeoTIFFs (ECCC HRDPS).
pub fn parse_speed_dir_geotiffs(speed_bytes: &[u8], dir_bytes: &[u8]) -> ApiResult<WindGrid> {
    let speed = decode_geotiff(speed_bytes, 1)?;
    let dir = decode_geotiff(dir_bytes, 1)?;
    if speed.width != dir.width || speed.height != dir.height {
        return Err("speed/direction GeoTIFF dimensions differ".into());
    }
    const BOUNDS_TOLERANCE: f64 = 1e-4;
    if (speed.north - dir.north).abs() > BOUNDS_TOLERANCE
        || (speed.south - dir.south).abs() > BOUNDS_TOLERANCE
        || (speed.west - dir.west).abs() > BOUNDS_TOLERANCE
        || (speed.east - dir.east).abs() > BOUNDS_TOLERANCE
    {
        return Err("speed/direction GeoTIFF bounds differ".into());
    }
    let cells = speed.width * speed.height;
    let mut u = vec![0.0f32; cells];
    let mut v = vec![0.0f32; cells];
    for i in 0..cells {
        let speed_ms = speed.values[i];
        let dir_deg = dir.values[i];
        if !speed_ms.is_finite()
            || speed_ms < 0.0
            || speed_ms > MAX_WIND_SPEED_MPS as f64
            || !dir_deg.is_finite()
            || !(0.0..=360.0).contains(&dir_deg)
        {
            continue;
        }
        let rad = dir_deg.to_radians();
        u[i] = sanitize(-speed_ms * rad.sin());
        v[i] = sanitize(-speed_ms * rad.cos());
    }
    Ok(WindGrid {
        width: speed.width as u32,
        height: speed.height as u32,
        north: speed.north,
        south: speed.south,
        west: speed.west,
        east: speed.east,
        u,
        v,
    })
}

struct CacheEntry {
    key: String,
    grid: WindGrid,
    fetched: Instant,
}

/// Coordination record for one in-flight request: waiters block on `cv`
/// until the leader stores the result in `done`.
struct WindFlight {
    done: Mutex<Option<ApiResult<WindGrid>>>,
    cv: Condvar,
    #[cfg(test)]
    waiters: std::sync::atomic::AtomicUsize,
}

struct WindState {
    cache: VecDeque<CacheEntry>,
    flights: HashMap<String, Arc<WindFlight>>,
    failed_until: HashMap<String, Instant>,
}

impl WindState {
    fn cache_get(&mut self, key: &str) -> Option<WindGrid> {
        let pos = self.cache.iter().position(|entry| entry.key == key)?;
        if self.cache[pos].fetched.elapsed() >= CACHE_TTL {
            self.cache.remove(pos);
            return None;
        }
        let entry = self.cache.remove(pos)?;
        let grid = entry.grid.clone();
        self.cache.push_back(entry);
        Some(grid)
    }

    fn cache_put(&mut self, key: String, grid: &WindGrid) {
        self.cache.retain(|entry| entry.fetched.elapsed() < CACHE_TTL);
        while self.cache.len() >= CACHE_MAX_ENTRIES {
            self.cache.pop_front();
        }
        self.cache.push_back(CacheEntry { key, grid: grid.clone(), fetched: Instant::now() });
    }

    fn backoff_active(&self, key: &str) -> bool {
        self.failed_until.get(key).is_some_and(|until| Instant::now() < *until)
    }

    fn note_failure(&mut self, key: &str) {
        let now = Instant::now();
        self.failed_until.retain(|_, until| now < *until);
        self.failed_until
            .insert(key.to_string(), now + Duration::from_secs(FAILURE_BACKOFF_SECS));
    }
}

static STATE: LazyLock<Mutex<WindState>> = LazyLock::new(|| {
    Mutex::new(WindState {
        cache: VecDeque::new(),
        flights: HashMap::new(),
        failed_until: HashMap::new(),
    })
});

const FAILURE_BACKOFF_SECS: u64 = 60;

/// Clear wind fetch cooldowns (manual refresh).
pub fn reset_backoff() {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.failed_until.clear();
}

/// Leader's drop guard: always removes the flight and wakes waiters, even
/// if the leader panics or is cancelled before finishing.
struct FlightGuard<'a> {
    state: &'a Mutex<WindState>,
    key: String,
    flight: Arc<WindFlight>,
    finished: bool,
}

impl FlightGuard<'_> {
    fn finish(mut self, result: ApiResult<WindGrid>) -> ApiResult<WindGrid> {
        self.publish(result.clone());
        self.finished = true;
        result
    }

    fn publish(&self, result: ApiResult<WindGrid>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.flights.remove(&self.key);
        let mut done = self.flight.done.lock().unwrap_or_else(|e| e.into_inner());
        *done = Some(result);
        self.flight.cv.notify_all();
    }
}

impl Drop for FlightGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.publish(Err("request interrupted".into()));
        }
    }
}

/// Hour key used for the WCS request and grid cache for a slot timestamp.
pub fn hour_key(time_iso: Option<&str>) -> String {
    let requested = time_iso.and_then(parse_ts).map(|ts| ts.with_timezone(&Utc));
    requested
        .unwrap_or_else(Utc::now)
        .with_minute(0)
        .and_then(|ts| ts.with_second(0))
        .and_then(|ts| ts.with_nanosecond(0))
        .unwrap_or_else(Utc::now)
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

/// Fetch and decode the wind grid around a coordinate. The request adds a
/// one-degree margin on every side so particles keep flowing while panning.
pub fn fetch(
    lat: f64,
    lon: f64,
    radius_m: f64,
    time_iso: Option<&str>,
) -> ApiResult<WindGrid> {
    fetch_with(lat, lon, radius_m, time_iso, |url, params| {
        crate::api::get_bytes_url_raw(url, params, BODY_LIMIT)
    })
}

fn fetch_with<F>(
    lat: f64,
    lon: f64,
    radius_m: f64,
    time_iso: Option<&str>,
    download: F,
) -> ApiResult<WindGrid>
where
    F: Fn(&str, &[(&str, String)]) -> Result<Vec<u8>, ureq::Error> + Sync,
{
    let provider = crate::provider::resolve(lat, lon);
    if !matches!(provider, ProviderId::Dwd | ProviderId::Eccc) {
        return Err("wind flow is not available for this location".into());
    }
    let (_, _, _, _, north, south, west, east) = wms_mercator_box(lat, lon, radius_m);
    let mut north = (north + 1.0).clamp(-90.0, 90.0);
    let mut south = (south - 1.0).clamp(-90.0, 90.0);
    let mut west = (west - 1.0).clamp(-180.0, 180.0);
    let mut east = (east + 1.0).clamp(-180.0, 180.0);
    if provider == ProviderId::Eccc {
        north = north.clamp(ECCC_DOMAIN_SOUTH, ECCC_DOMAIN_NORTH);
        south = south.clamp(ECCC_DOMAIN_SOUTH, ECCC_DOMAIN_NORTH);
        west = west.clamp(ECCC_DOMAIN_WEST, ECCC_DOMAIN_EAST);
        east = east.clamp(ECCC_DOMAIN_WEST, ECCC_DOMAIN_EAST);
    }
    if north.partial_cmp(&south) != Some(Ordering::Greater)
        || east.partial_cmp(&west) != Some(Ordering::Greater)
    {
        return Err("empty wind grid request box".into());
    }
    let timestamp = hour_key(time_iso);
    let key = format!(
        "{}|{timestamp}|{south:.4}|{north:.4}|{west:.4}|{east:.4}",
        provider.as_key()
    );

    let (flight, leader) = {
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(grid) = state.cache_get(&key) {
            return Ok(grid);
        }
        if let Some(flight) = state.flights.get(&key) {
            (Arc::clone(flight), false)
        } else if state.backoff_active(&key) {
            return Err("wind grid fetch backoff active".into());
        } else {
            let flight = Arc::new(WindFlight {
                done: Mutex::new(None),
                cv: Condvar::new(),
                #[cfg(test)]
                waiters: std::sync::atomic::AtomicUsize::new(0),
            });
            state.flights.insert(key.clone(), Arc::clone(&flight));
            (flight, true)
        }
    };
    if !leader {
        #[cfg(test)]
        flight.waiters.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut done = flight.done.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(result) = done.as_ref() {
                return result.clone();
            }
            done = flight.cv.wait(done).unwrap_or_else(|e| e.into_inner());
        }
    }

    let guard = FlightGuard { state: &STATE, key: key.clone(), flight, finished: false };
    let result = match provider {
        ProviderId::Dwd => {
            let params = [
                ("service", "WCS".to_string()),
                ("version", "2.0.1".to_string()),
                ("request", "GetCoverage".to_string()),
                ("coverageId", WCS_COVERAGE.to_string()),
                ("subset", format!("Lat({south:.4},{north:.4})")),
                ("subset", format!("Long({west:.4},{east:.4})")),
                ("subset", format!("time(\"{timestamp}\")")),
                ("format", "image/tiff".to_string()),
            ];
            match download(WCS_URL, &params) {
                Ok(bytes) => parse_geotiff(&bytes),
                Err(error) => {
                    if crate::api::should_trip_breaker(&error) {
                        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
                        state.note_failure(&key);
                    }
                    Err(format!("request failed: {error}"))
                }
            }
        }
        ProviderId::Eccc => {
            let params = |coverage: &str| {
                [
                    ("service", "WCS".to_string()),
                    ("version", "2.0.1".to_string()),
                    ("request", "GetCoverage".to_string()),
                    ("coverageId", coverage.to_string()),
                    ("subsettingCrs", ECCC_CRS.to_string()),
                    ("outputCrs", ECCC_CRS.to_string()),
                    ("subset", format!("x({west:.4},{east:.4})")),
                    ("subset", format!("y({south:.4},{north:.4})")),
                    ("scaleSize", "x(64),y(64)".to_string()),
                    ("TIME", timestamp.clone()),
                    ("format", "image/tiff".to_string()),
                ]
            };
            let wspd_params = params(ECCC_WSPD_COVERAGE);
            let wd_params = params(ECCC_WD_COVERAGE);
            let deadline = crate::api::http_deadline();
            let (wspd_result, wd_result) = std::thread::scope(|scope| {
                let wspd = scope.spawn(|| {
                    crate::api::with_http_deadline_at(deadline, || {
                        download(ECCC_WCS_URL, &wspd_params)
                    })
                });
                let wd = crate::api::with_http_deadline_at(deadline, || {
                    download(ECCC_WCS_URL, &wd_params)
                });
                (
                    wspd.join().unwrap_or_else(|e| std::panic::resume_unwind(e)),
                    wd,
                )
            });
            match (wspd_result, wd_result) {
                (Ok(speed_bytes), Ok(dir_bytes)) => {
                    parse_speed_dir_geotiffs(&speed_bytes, &dir_bytes)
                }
                (wspd_result, wd_result) => {
                    let trip = matches!(&wspd_result, Err(error) if crate::api::should_trip_breaker(error))
                        || matches!(&wd_result, Err(error) if crate::api::should_trip_breaker(error));
                    if trip {
                        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
                        state.note_failure(&key);
                    }
                    let error = match (wspd_result, wd_result) {
                        (Err(error), _) | (_, Err(error)) => error,
                        _ => unreachable!(),
                    };
                    Err(format!("request failed: {error}"))
                }
            }
        }
        _ => unreachable!(),
    };
    match result {
        Ok(grid) => {
            let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
            state.cache_put(key.clone(), &grid);
            state.failed_until.remove(&key);
            drop(state);
            guard.finish(Ok(grid))
        }
        Err(error) => guard.finish(Err(error)),
    }
}

/// Upper km/h limit of each speed band and its color; the last band is
/// open-ended.
const SPEED_BANDS: [(f32, &str); 7] = [
    (10.0, "#93C5FD"),
    (20.0, "#38BDF8"),
    (40.0, "#34D399"),
    (60.0, "#FBBF24"),
    (80.0, "#F97316"),
    (120.0, "#EF4444"),
    (f32::INFINITY, "#991B1B"),
];

/// Upper km/h limits and colors of the wind-particle speed bands.
pub fn speed_bands() -> &'static [(f32, &'static str)] {
    &SPEED_BANDS
}

fn wind_legend_stops(unit: WindUnit) -> (&'static str, &'static [LegendStop]) {
    const KMH: &[LegendStop] = &[
        LegendStop { color_hex: SPEED_BANDS[0].1, label: "0" },
        LegendStop { color_hex: SPEED_BANDS[1].1, label: "10" },
        LegendStop { color_hex: SPEED_BANDS[2].1, label: "20" },
        LegendStop { color_hex: SPEED_BANDS[3].1, label: "40" },
        LegendStop { color_hex: SPEED_BANDS[4].1, label: "60" },
        LegendStop { color_hex: SPEED_BANDS[5].1, label: "80" },
        LegendStop { color_hex: SPEED_BANDS[6].1, label: "120" },
    ];
    const MS: &[LegendStop] = &[
        LegendStop { color_hex: SPEED_BANDS[0].1, label: "0" },
        LegendStop { color_hex: SPEED_BANDS[1].1, label: "3" },
        LegendStop { color_hex: SPEED_BANDS[2].1, label: "6" },
        LegendStop { color_hex: SPEED_BANDS[3].1, label: "11" },
        LegendStop { color_hex: SPEED_BANDS[4].1, label: "17" },
        LegendStop { color_hex: SPEED_BANDS[5].1, label: "22" },
        LegendStop { color_hex: SPEED_BANDS[6].1, label: "33" },
    ];
    const MPH: &[LegendStop] = &[
        LegendStop { color_hex: SPEED_BANDS[0].1, label: "0" },
        LegendStop { color_hex: SPEED_BANDS[1].1, label: "6" },
        LegendStop { color_hex: SPEED_BANDS[2].1, label: "12" },
        LegendStop { color_hex: SPEED_BANDS[3].1, label: "25" },
        LegendStop { color_hex: SPEED_BANDS[4].1, label: "37" },
        LegendStop { color_hex: SPEED_BANDS[5].1, label: "50" },
        LegendStop { color_hex: SPEED_BANDS[6].1, label: "75" },
    ];
    const KN: &[LegendStop] = &[
        LegendStop { color_hex: SPEED_BANDS[0].1, label: "0" },
        LegendStop { color_hex: SPEED_BANDS[1].1, label: "5" },
        LegendStop { color_hex: SPEED_BANDS[2].1, label: "11" },
        LegendStop { color_hex: SPEED_BANDS[3].1, label: "22" },
        LegendStop { color_hex: SPEED_BANDS[4].1, label: "32" },
        LegendStop { color_hex: SPEED_BANDS[5].1, label: "43" },
        LegendStop { color_hex: SPEED_BANDS[6].1, label: "65" },
    ];
    const BFT: &[LegendStop] = &[
        LegendStop { color_hex: SPEED_BANDS[0].1, label: "0" },
        LegendStop { color_hex: SPEED_BANDS[1].1, label: "2" },
        LegendStop { color_hex: SPEED_BANDS[2].1, label: "4" },
        LegendStop { color_hex: SPEED_BANDS[3].1, label: "6" },
        LegendStop { color_hex: SPEED_BANDS[4].1, label: "7" },
        LegendStop { color_hex: SPEED_BANDS[5].1, label: "9" },
        LegendStop { color_hex: SPEED_BANDS[6].1, label: "12" },
    ];
    match unit {
        WindUnit::Kmh => ("km/h", KMH),
        WindUnit::Ms => ("m/s", MS),
        WindUnit::Mph => ("mph", MPH),
        WindUnit::Kn => ("kn", KN),
        WindUnit::Bft => ("Bft", BFT),
    }
}

/// Color stops and labels for the wind-flow legend in the user's wind unit.
pub fn wind_flow_legend(units: &Units) -> MapLayerLegend {
    let (unit, stops) = wind_legend_stops(units.wind);
    MapLayerLegend {
        style: MapLayerLegendStyle::ColorScale,
        unit,
        period_key: "10 m wind flow",
        description_key: "Animated particles show wind direction and speed at 10 m above ground",
        stops,
    }
}

/// RGBA color for a particle at the given wind speed, matching the legend.
pub fn speed_color_rgba(speed_ms: f32) -> [u8; 4] {
    let kmh = if speed_ms.is_finite() { speed_ms.max(0.0) * 3.6 } else { 0.0 };
    let (_, hex) = SPEED_BANDS
        .iter()
        .find(|(max, _)| kmh < *max)
        .unwrap_or(&SPEED_BANDS[SPEED_BANDS.len() - 1]);
    let hex = hex.trim_start_matches('#');
    let channel = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).unwrap_or(0);
    [channel(0), channel(2), channel(4), 220]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[derive(Clone, Copy)]
    enum ByteOrder {
        Little,
        Big,
    }

    impl ByteOrder {
        fn u16(self, value: u16) -> [u8; 2] {
            match self {
                Self::Little => value.to_le_bytes(),
                Self::Big => value.to_be_bytes(),
            }
        }
        fn u32(self, value: u32) -> [u8; 4] {
            match self {
                Self::Little => value.to_le_bytes(),
                Self::Big => value.to_be_bytes(),
            }
        }
        fn f32(self, value: f32) -> [u8; 4] {
            match self {
                Self::Little => value.to_le_bytes(),
                Self::Big => value.to_be_bytes(),
            }
        }
        fn f64(self, value: f64) -> [u8; 8] {
            match self {
                Self::Little => value.to_le_bytes(),
                Self::Big => value.to_be_bytes(),
            }
        }
    }

    struct Fixture {
        order: ByteOrder,
        width: u16,
        height: u16,
        bands: u16,
        bits: u16,
        samples: Vec<f32>,
        tiled: bool,
        tile_w: u16,
        tile_h: u16,
        rows_per_strip: u16,
        compression: u16,
        transform: Option<[f64; 16]>,
        scale: Option<[f64; 3]>,
        tiepoint: Option<[f64; 6]>,
    }

    fn build_tiff(f: &Fixture) -> Vec<u8> {
        let order = f.order;
        let bands = f.bands as usize;
        let bytes_per_sample = if f.bits == 64 { 8 } else { 4 };
        let encode_values = |values: &[f32]| -> Vec<u8> {
            let mut out = Vec::with_capacity(values.len() * bytes_per_sample);
            for &value in values {
                if bytes_per_sample == 8 {
                    out.extend_from_slice(&order.f64(value as f64));
                } else {
                    out.extend_from_slice(&order.f32(value));
                }
            }
            out
        };
        let compress = |raw: &[u8]| -> Vec<u8> {
            if f.compression == 1 {
                raw.to_vec()
            } else {
                let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
                enc.write_all(raw).unwrap();
                enc.finish().unwrap()
            }
        };

        let mut blocks: Vec<Vec<u8>> = Vec::new();
        let mut offsets: Vec<u32> = Vec::new();
        let mut counts: Vec<u32> = Vec::new();
        let image_width = f.width as usize;
        let image_height = f.height as usize;
        if f.tiled {
            let tw = f.tile_w as usize;
            let th = f.tile_h as usize;
            let across = image_width.div_ceil(tw);
            let down = image_height.div_ceil(th);
            for ty in 0..down {
                for tx in 0..across {
                    let mut tile_values = vec![0.0f32; tw * th * bands];
                    for ly in 0..th {
                        for lx in 0..tw {
                            let x = tx * tw + lx;
                            let y = ty * th + ly;
                            if x < image_width && y < image_height {
                                let src = (y * image_width + x) * bands;
                                let dst = (ly * tw + lx) * bands;
                                tile_values[dst..dst + bands]
                                    .copy_from_slice(&f.samples[src..src + bands]);
                            }
                        }
                    }
                    let raw = encode_values(&tile_values);
                    blocks.push(compress(&raw));
                }
            }
        } else {
            let rows_per_strip = (f.rows_per_strip as usize).clamp(1, image_height);
            let strips = image_height.div_ceil(rows_per_strip);
            for strip in 0..strips {
                let y0 = strip * rows_per_strip;
                let rows = rows_per_strip.min(image_height - y0);
                let raw = encode_values(
                    &f.samples[y0 * image_width * bands..(y0 + rows) * image_width * bands],
                );
                blocks.push(compress(&raw));
            }
        }
        // Layout data: header 8, fixed-size IFD slot, entries, then external data.
        let entry_capacity = 16usize;
        let ifd_offset = 8u32;
        let ifd_size = 2 + entry_capacity * 12 + 4;
        let mut cursor = ifd_offset as usize + ifd_size;
        // Reserve space for the raw block data after the IFD.
        let mut data_section: Vec<u8> = Vec::new();
        for block in &blocks {
            cursor = (cursor + 7) & !7;
            while (ifd_offset as usize + ifd_size + data_section.len()) < cursor {
                data_section.push(0);
            }
            offsets.push(cursor as u32);
            counts.push(block.len() as u32);
            data_section.extend_from_slice(block);
            cursor += block.len();
        }
        let mut extra: Vec<u8> = Vec::new();
        let mut push_extra = |bytes: &[u8], cursor: &mut usize| -> u32 {
            *cursor = (*cursor + 7) & !7;
            while data_section.len() + extra.len() < *cursor - (ifd_offset as usize + ifd_size) {
                extra.push(0);
            }
            let off = *cursor as u32;
            extra.extend_from_slice(bytes);
            *cursor += bytes.len();
            off
        };
        let inline_pair = |a: u16, b: u16| {
            let first = order.u16(a);
            let second = order.u16(b);
            [first[0], first[1], second[0], second[1]]
        };
        let offsets_bytes: Vec<u8> = offsets.iter().flat_map(|&v| order.u32(v)).collect();
        let offsets_off = (!offsets.is_empty()).then(|| push_extra(&offsets_bytes, &mut cursor));
        let counts_bytes: Vec<u8> = counts.iter().flat_map(|&v| order.u32(v)).collect();
        let counts_off = (!counts.is_empty()).then(|| push_extra(&counts_bytes, &mut cursor));
        let offsets_tag = if offsets.len() == 1 {
            order.u32(offsets[0])
        } else {
            order.u32(offsets_off.unwrap())
        };
        let counts_tag = if counts.len() == 1 {
            order.u32(counts[0])
        } else {
            order.u32(counts_off.unwrap())
        };
        let transform_off = f.transform.map(|matrix| {
            let bytes: Vec<u8> = matrix.iter().flat_map(|&v| order.f64(v)).collect();
            push_extra(&bytes, &mut cursor)
        });
        let scale_off = f.scale.map(|values| {
            let bytes: Vec<u8> = values.iter().flat_map(|&v| order.f64(v)).collect();
            push_extra(&bytes, &mut cursor)
        });
        let tiepoint_off = f.tiepoint.map(|values| {
            let bytes: Vec<u8> = values.iter().flat_map(|&v| order.f64(v)).collect();
            push_extra(&bytes, &mut cursor)
        });

        struct Tag {
            tag: u16,
            typ: u16,
            count: u32,
            value: [u8; 4],
        }
        let short = |value: u16, order: ByteOrder| {
            let b = order.u16(value);
            [b[0], b[1], 0, 0]
        };
        let bits_tag = if bands == 1 {
            Tag { tag: 258, typ: 3, count: 1, value: short(f.bits, order) }
        } else {
            Tag { tag: 258, typ: 3, count: 2, value: inline_pair(f.bits, f.bits) }
        };
        let format_tag = if bands == 1 {
            Tag { tag: 339, typ: 3, count: 1, value: short(3, order) }
        } else {
            Tag { tag: 339, typ: 3, count: 2, value: inline_pair(3, 3) }
        };
        let mut tags = vec![
            Tag { tag: 256, typ: 3, count: 1, value: short(f.width, order) },
            Tag { tag: 257, typ: 3, count: 1, value: short(f.height, order) },
            bits_tag,
            Tag { tag: 259, typ: 3, count: 1, value: short(f.compression, order) },
            Tag { tag: 277, typ: 3, count: 1, value: short(f.bands, order) },
            format_tag,
        ];
        if f.tiled {
            tags.extend([
                Tag { tag: 322, typ: 3, count: 1, value: short(f.tile_w, order) },
                Tag { tag: 323, typ: 3, count: 1, value: short(f.tile_h, order) },
                Tag { tag: 324, typ: 4, count: offsets.len() as u32, value: offsets_tag },
                Tag { tag: 325, typ: 4, count: counts.len() as u32, value: counts_tag },
            ]);
        } else {
            tags.extend([
                Tag { tag: 273, typ: 4, count: offsets.len() as u32, value: offsets_tag },
                Tag { tag: 278, typ: 3, count: 1, value: short(f.rows_per_strip, order) },
                Tag { tag: 279, typ: 4, count: counts.len() as u32, value: counts_tag },
            ]);
        }
        if let Some(off) = transform_off {
            tags.push(Tag { tag: 34264, typ: 12, count: 16, value: order.u32(off) });
        }
        if let Some(off) = scale_off {
            tags.push(Tag { tag: 33550, typ: 12, count: 3, value: order.u32(off) });
        }
        if let Some(off) = tiepoint_off {
            tags.push(Tag { tag: 33922, typ: 12, count: 6, value: order.u32(off) });
        }
        tags.sort_by_key(|tag| tag.tag);
        let entry_count = tags.len();
        assert!(entry_count <= entry_capacity);

        let mut out = Vec::new();
        match order {
            ByteOrder::Little => out.extend_from_slice(b"II"),
            ByteOrder::Big => out.extend_from_slice(b"MM"),
        }
        out.extend_from_slice(&order.u16(42));
        out.extend_from_slice(&order.u32(ifd_offset));
        out.extend_from_slice(&order.u16(entry_count as u16));
        for tag in tags {
            out.extend_from_slice(&order.u16(tag.tag));
            out.extend_from_slice(&order.u16(tag.typ));
            out.extend_from_slice(&order.u32(tag.count));
            out.extend_from_slice(&tag.value);
        }
        for _ in entry_count..entry_capacity {
            out.extend_from_slice(&[0u8; 12]);
        }
        out.extend_from_slice(&order.u32(0));
        out.extend_from_slice(&data_section);
        out.extend_from_slice(&extra);
        out
    }

    fn fixture(order: ByteOrder, tiled: bool) -> Fixture {
        // 3x2 cells: u and v are linear in col/row so bilinear interpolation
        // can be checked exactly.
        let pairs = [
            (10.0, 1.0), (20.0, 2.0), (30.0, 3.0),
            (40.0, 4.0), (50.0, 5.0), (60.0, 6.0),
        ];
        let samples = pairs.into_iter().flat_map(|(u, v)| [u, v]).collect();
        Fixture {
            order,
            width: 3,
            height: 2,
            bands: 2,
            bits: 64,
            samples,
            tiled,
            tile_w: 4,
            tile_h: 4,
            rows_per_strip: 2,
            compression: 1,
            transform: Some([
                0.25, 0.0, 0.0, 10.0,
                0.0, -0.25, 0.0, 50.0,
                0.0, 0.0, 0.0, 0.0,
                0.0, 0.0, 0.0, 1.0,
            ]),
            scale: None,
            tiepoint: None,
        }
    }

    fn scalar_fixture(
        order: ByteOrder,
        values: Vec<f32>,
        width: u16,
        height: u16,
        west: f64,
        north: f64,
        scale: f64,
    ) -> Fixture {
        Fixture {
            order,
            width,
            height,
            bands: 1,
            bits: 32,
            samples: values,
            tiled: false,
            tile_w: 0,
            tile_h: 0,
            rows_per_strip: height,
            compression: 1,
            transform: None,
            scale: Some([scale, scale, 0.0]),
            tiepoint: Some([0.0, 0.0, 0.0, west, north, 0.0]),
        }
    }

    #[test]
    fn big_endian_tiled_f64_parses_and_trims_padding() {
        let bytes = build_tiff(&fixture(ByteOrder::Big, true));
        let grid = parse_geotiff(&bytes).unwrap();
        assert_eq!((grid.width, grid.height), (3, 2));
        assert!((grid.west - 10.0).abs() < 1e-12);
        assert!((grid.east - 10.75).abs() < 1e-12);
        assert!((grid.north - 50.0).abs() < 1e-12);
        assert!((grid.south - 49.5).abs() < 1e-12);
        assert_eq!(grid.u, vec![10.0, 20.0, 30.0, 40.0, 50.0, 60.0]);
        assert_eq!(grid.v, vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    }

    #[test]
    fn little_endian_striped_f32_with_scale_tiepoint_parses() {
        let mut f = fixture(ByteOrder::Little, false);
        f.bits = 32;
        f.transform = None;
        f.scale = Some([0.25, 0.25, 0.0]);
        f.tiepoint = Some([0.0, 0.0, 0.0, 10.0, 50.0, 0.0]);
        f.rows_per_strip = 1;
        let grid = parse_geotiff(&build_tiff(&f)).unwrap();
        assert_eq!((grid.width, grid.height), (3, 2));
        assert!((grid.west - 10.0).abs() < 1e-12);
        assert!((grid.north - 50.0).abs() < 1e-12);
        assert_eq!(grid.u, vec![10.0, 20.0, 30.0, 40.0, 50.0, 60.0]);
        assert_eq!(grid.v, vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
        assert_eq!(grid.sample(49.875, 10.125), Some((10.0, 1.0)));
        // Midpoint of the four surrounding cell centres.
        assert_eq!(grid.sample(49.75, 10.25), Some((30.0, 3.0)));
        assert_eq!(grid.sample(49.75, 10.375), Some((35.0, 3.5)));
    }

    #[test]
    fn multi_tile_geotiffs_decode_all_tiles_in_order() {
        let mut f = fixture(ByteOrder::Big, true);
        f.width = 5;
        f.height = 2;
        f.tile_w = 4;
        f.tile_h = 2;
        f.samples = (0..10)
            .flat_map(|i| [(i * 10 + 10) as f32, (i + 1) as f32])
            .collect();
        let grid = parse_geotiff(&build_tiff(&f)).unwrap();
        assert_eq!((grid.width, grid.height), (5, 2));
        assert_eq!(
            grid.u,
            (0..10).map(|i| (i * 10 + 10) as f32).collect::<Vec<_>>()
        );
        assert_eq!(grid.v, (0..10).map(|i| (i + 1) as f32).collect::<Vec<_>>());
        assert!((grid.east - 11.25).abs() < 1e-12);
    }

    #[test]
    fn deflated_tiles_are_supported() {
        let mut f = fixture(ByteOrder::Big, true);
        f.compression = 8;
        let grid = parse_geotiff(&build_tiff(&f)).unwrap();
        assert_eq!(grid.sample(49.875, 10.125), Some((10.0, 1.0)));
    }

    #[test]
    fn bilinear_sampling_clamps_and_rejects_outside_points() {
        let grid = parse_geotiff(&build_tiff(&fixture(ByteOrder::Big, true))).unwrap();
        assert_eq!(grid.sample(50.0, 10.0), Some((10.0, 1.0)));
        assert_eq!(grid.sample(49.5, 10.75), Some((60.0, 6.0)));
        assert_eq!(grid.sample(49.875, 10.125), Some((10.0, 1.0)));
        assert_eq!(grid.sample(49.875, 10.125 + 0.25), Some((20.0, 2.0)));
        assert_eq!(grid.sample(49.75, 10.25), Some((30.0, 3.0)));
        assert_eq!(grid.sample(49.75, 10.375), Some((35.0, 3.5)));
        assert_eq!(grid.sample(50.1, 10.0), None);
        assert_eq!(grid.sample(50.0, 9.9), None);
        assert_eq!(grid.sample(f64::NAN, 10.0), None);
    }

    #[test]
    fn overlap_bounds_returns_intersection_and_rejects_invalid_bounds() {
        let grid = parse_geotiff(&build_tiff(&fixture(ByteOrder::Big, true))).unwrap();
        assert_eq!(
            grid.overlap_bounds(50.25, 49.6, 10.1, 11.0),
            Some((50.0, 49.6, 10.1, 10.75)),
        );
        assert_eq!(
            grid.overlap_bounds(60.0, 49.8, 10.1, 10.7),
            Some((50.0, 49.8, 10.1, 10.7)),
        );
        // Disjoint on latitude or longitude.
        assert_eq!(grid.overlap_bounds(49.0, 48.0, 10.0, 10.5), None);
        assert_eq!(grid.overlap_bounds(50.0, 49.5, 12.0, 13.0), None);
        // Touching edges do not count as overlap.
        assert_eq!(grid.overlap_bounds(49.5, 49.0, 10.0, 10.5), None);
        // NaN or infinite view/grid bounds are rejected.
        assert_eq!(grid.overlap_bounds(f64::NAN, 49.6, 10.1, 10.6), None);
        assert_eq!(grid.overlap_bounds(50.0, 49.6, 10.1, f64::INFINITY), None);
        let mut broken = grid.clone();
        broken.north = f64::NAN;
        assert_eq!(broken.overlap_bounds(50.0, 49.6, 10.1, 10.6), None);
        broken.north = 50.0;
        broken.west = f64::NEG_INFINITY;
        assert_eq!(broken.overlap_bounds(50.0, 49.6, 10.1, 10.6), None);
    }

    #[test]
    fn non_finite_and_extreme_values_are_normalized_to_zero() {
        let mut f = fixture(ByteOrder::Big, true);
        f.samples[0] = f32::NAN;
        f.samples[1] = 2.0;
        f.samples[2] = f32::INFINITY;
        f.samples[3] = 999.0;
        f.samples[4] = 10.0;
        f.samples[5] = -500.0;
        let grid = parse_geotiff(&build_tiff(&f)).unwrap();
        assert_eq!((grid.u[0], grid.v[0]), (0.0, 2.0));
        assert_eq!((grid.u[1], grid.v[1]), (0.0, 0.0));
        assert_eq!((grid.u[2], grid.v[2]), (10.0, 0.0));
    }

    #[test]
    fn corrupt_or_oversized_geotiffs_are_rejected() {
        let bytes = build_tiff(&fixture(ByteOrder::Big, true));
        assert!(parse_geotiff(&bytes[..bytes.len() / 2]).is_err());
        assert!(parse_geotiff(b"not a tiff at all").is_err());
        let mut oversized = fixture(ByteOrder::Big, true);
        oversized.width = (MAX_GRID_SIDE + 1) as u16;
        oversized.samples = vec![0.0; oversized.width as usize * oversized.height as usize * 2];
        assert!(parse_geotiff(&build_tiff(&oversized)).is_err());
        let mut rotated = fixture(ByteOrder::Big, true);
        if let Some(matrix) = rotated.transform.as_mut() {
            matrix[1] = 0.1;
        }
        assert!(parse_geotiff(&build_tiff(&rotated)).is_err());
        let mut raw = build_tiff(&fixture(ByteOrder::Big, true));
        // Corrupt the TIFF magic.
        raw[2] = 0;
        raw[3] = 0;
        assert!(parse_geotiff(&raw).is_err());
    }

    #[test]
    fn wind_flow_legend_follows_selected_wind_unit() {
        for (unit_key, expected_unit, expected_label) in [
            ("kmh", "km/h", "40"),
            ("ms", "m/s", "11"),
            ("mph", "mph", "25"),
            ("kn", "kn", "22"),
            ("bft", "Bft", "6"),
        ] {
            let units = Units::from_keys("c", unit_key, "hpa", "mm", "m", false, false);
            let legend = wind_flow_legend(&units);
            assert_eq!(legend.unit, expected_unit);
            assert_eq!(legend.stops.len(), 7);
            assert!(legend.stops.iter().any(|stop| stop.label == expected_label));
            assert_eq!(legend.style, MapLayerLegendStyle::ColorScale);
            assert!(!legend.period_key.is_empty());
        }
    }

    #[test]
    fn speed_colors_match_legend_thresholds() {
        assert_eq!(speed_color_rgba(0.0), [0x93, 0xC5, 0xFD, 220]);
        assert_eq!(speed_color_rgba(1.0), [0x93, 0xC5, 0xFD, 220]);
        assert_eq!(speed_color_rgba(5.0), [0x38, 0xBD, 0xF8, 220]);
        assert_eq!(speed_color_rgba(10.0), [0x34, 0xD3, 0x99, 220]);
        assert_eq!(speed_color_rgba(20.0), [0xF9, 0x73, 0x16, 220]);
        assert_eq!(speed_color_rgba(30.0), [0xEF, 0x44, 0x44, 220]);
        assert_eq!(speed_color_rgba(40.0), [0x99, 0x1B, 0x1B, 220]);
        assert_eq!(speed_color_rgba(f32::NAN), [0x93, 0xC5, 0xFD, 220]);
    }

    #[test]
    fn hour_key_converts_offsets_to_utc_hour() {
        assert_eq!(
            hour_key(Some("2026-11-22T23:35:00+01:00")),
            "2026-11-22T22:00:00Z"
        );
    }

    #[test]
    fn wind_fetch_is_gated_to_supported_providers() {
        // Paris resolves to a provider without wind flow and must fail before HTTP.
        assert!(fetch(48.8566, 2.3522, 100_000.0, None).is_err());
    }

    static WIND_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn failed_wind_fetch_backoff_is_keyed_and_only_trips_on_transport_errors() {
        let _guard = WIND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_backoff();
        let (lat, lon, radius) = (52.52, 13.405, 100_000.0);
        let slot0 = Some("2026-01-01T00:00:00Z");
        let slot1 = Some("2026-01-01T01:00:00Z");
        let slot2 = Some("2026-01-01T02:00:00Z");
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let count = || calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // A 5xx failure opens the cooldown for this exact request only.
        let error = fetch_with(lat, lon, radius, slot0, |_, _| {
            count();
            Err(ureq::Error::StatusCode(503))
        })
        .unwrap_err();
        assert!(error.contains("request failed"), "{error}");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let error = fetch_with(lat, lon, radius, slot0, |_, _| {
            count();
            Ok(Vec::new())
        })
        .unwrap_err();
        assert!(error.contains("backoff"), "{error}");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);

        // A 4xx rejection and a corrupt GeoTIFF do not open the cooldown.
        let error = fetch_with(lat, lon, radius, slot1, |_, _| {
            count();
            Err(ureq::Error::StatusCode(400))
        })
        .unwrap_err();
        assert!(error.contains("request failed"), "{error}");
        let error = fetch_with(lat, lon, radius, slot1, |_, _| {
            count();
            Ok(b"not a tiff".to_vec())
        })
        .unwrap_err();
        assert!(error.contains("TIFF"), "{error}");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);

        // A manual reset clears the cooldown for the failed request.
        reset_backoff();
        let grid = fetch_with(lat, lon, radius, slot0, |_, _| {
            count();
            Ok(build_tiff(&fixture(ByteOrder::Big, true)))
        })
        .unwrap();
        assert_eq!(grid.width, 3);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 4);

        // Another hour keeps failing fast only for its own failed request.
        let error = fetch_with(lat, lon, radius, slot2, |_, _| Err(ureq::Error::StatusCode(500)))
            .unwrap_err();
        assert!(error.contains("request failed"), "{error}");
        assert!(fetch_with(lat, lon, radius, slot2, |_, _| Ok(Vec::new()))
            .unwrap_err()
            .contains("backoff"));
        reset_backoff();
    }

    #[test]
    fn concurrent_wind_fetches_share_one_download() {
        let _guard = WIND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (lat, lon, radius) = (52.52, 13.405, 100_000.0);
        let slot = Some("2031-03-01T00:00:00Z");
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let bytes = Arc::new(build_tiff(&fixture(ByteOrder::Big, true)));
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Mutex::new(release_rx);
        let leader = {
            let calls = Arc::clone(&calls);
            let bytes = Arc::clone(&bytes);
            std::thread::spawn(move || {
                fetch_with(lat, lon, radius, slot, |_, _| {
                    calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    started_tx.send(()).unwrap();
                    release_rx.lock().unwrap().recv().unwrap();
                    Ok(bytes.as_ref().clone())
                })
                .unwrap()
                .width
            })
        };
        // Hold the leader inside the download until the second call has joined
        // the in-flight request, so a cache hit cannot mask missing sharing.
        started_rx.recv().unwrap();
        let waiter = {
            let calls = Arc::clone(&calls);
            let bytes = Arc::clone(&bytes);
            std::thread::spawn(move || {
                fetch_with(lat, lon, radius, slot, |_, _| {
                    calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(bytes.as_ref().clone())
                })
                .unwrap()
                .width
            })
        };
        let mut joined = false;
        for _ in 0..1000 {
            let state = STATE.lock().unwrap_or_else(|e| e.into_inner());
            if state
                .flights
                .values()
                .any(|f| f.waiters.load(std::sync::atomic::Ordering::SeqCst) > 0)
            {
                joined = true;
                break;
            }
            drop(state);
            std::thread::sleep(Duration::from_millis(1));
        }
        let _ = release_tx.send(());
        assert!(joined, "second call did not wait on the in-flight request");
        assert_eq!(leader.join().unwrap(), 3);
        assert_eq!(waiter.join().unwrap(), 3);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn speed_and_direction_geotiffs_convert_cardinals_to_uv() {
        let speed = build_tiff(&scalar_fixture(
            ByteOrder::Little,
            vec![10.0; 4],
            4,
            1,
            10.0,
            50.0,
            1.0,
        ));
        let dir = build_tiff(&scalar_fixture(
            ByteOrder::Little,
            vec![0.0, 90.0, 180.0, 270.0],
            4,
            1,
            10.0,
            50.0,
            1.0,
        ));
        let grid = parse_speed_dir_geotiffs(&speed, &dir).unwrap();
        assert_eq!((grid.width, grid.height), (4, 1));
        assert!((grid.west - 10.0).abs() < 1e-12);
        assert!((grid.east - 14.0).abs() < 1e-12);
        assert!((grid.north - 50.0).abs() < 1e-12);
        assert!((grid.south - 49.0).abs() < 1e-12);
        let expected = [(0.0, -10.0), (-10.0, 0.0), (0.0, 10.0), (10.0, 0.0)];
        for (i, (expected_u, expected_v)) in expected.into_iter().enumerate() {
            assert!((grid.u[i] - expected_u).abs() < 1e-4, "u{i}={}", grid.u[i]);
            assert!((grid.v[i] - expected_v).abs() < 1e-4, "v{i}={}", grid.v[i]);
        }
    }

    #[test]
    fn speed_direction_nodata_and_invalid_values_become_zero() {
        let speeds = vec![
            10.0,
            -3.4028e38,
            9.999e20,
            -1.0,
            10.0,
            10.0,
            f32::NAN,
            10.0,
        ];
        let dirs = vec![
            0.0,
            0.0,
            90.0,
            180.0,
            -3.4028e38,
            9.999e20,
            0.0,
            f32::NAN,
        ];
        let speed = build_tiff(&scalar_fixture(
            ByteOrder::Little,
            speeds,
            4,
            2,
            10.0,
            50.0,
            1.0,
        ));
        let dir = build_tiff(&scalar_fixture(
            ByteOrder::Little,
            dirs,
            4,
            2,
            10.0,
            50.0,
            1.0,
        ));
        let grid = parse_speed_dir_geotiffs(&speed, &dir).unwrap();
        assert!(grid.u[0].abs() < 1e-4);
        assert!((grid.v[0] + 10.0).abs() < 1e-4);
        for i in 1..8 {
            assert_eq!((grid.u[i], grid.v[i]), (0.0, 0.0), "cell {i}");
        }
    }

    #[test]
    fn speed_direction_geotiffs_must_match() {
        let speed = build_tiff(&scalar_fixture(
            ByteOrder::Little,
            vec![10.0; 4],
            2,
            2,
            10.0,
            50.0,
            1.0,
        ));
        let wrong_dims = build_tiff(&scalar_fixture(
            ByteOrder::Little,
            vec![0.0; 4],
            1,
            4,
            10.0,
            50.0,
            1.0,
        ));
        assert!(parse_speed_dir_geotiffs(&speed, &wrong_dims).is_err());
        let wrong_bounds = build_tiff(&scalar_fixture(
            ByteOrder::Little,
            vec![0.0; 4],
            2,
            2,
            10.1,
            50.0,
            1.0,
        ));
        assert!(parse_speed_dir_geotiffs(&speed, &wrong_bounds).is_err());
        let two_band = build_tiff(&fixture(ByteOrder::Big, true));
        assert!(parse_speed_dir_geotiffs(&two_band, &two_band).is_err());
    }

    #[test]
    fn wind_attribution_is_provider_specific() {
        assert_eq!(attribution_for_provider(ProviderId::Dwd), Some(ATTRIBUTION));
        assert_eq!(attribution_for_provider(ProviderId::Eccc), Some(ECCC_ATTRIBUTION));
        assert_eq!(attribution_for_provider(ProviderId::OpenMeteo), None);
        assert_eq!(attribution_for(52.52, 13.405), Some(ATTRIBUTION));
        assert_eq!(attribution_for(43.6532, -79.3832), Some(ECCC_ATTRIBUTION));
        assert_eq!(attribution_for(48.8566, 2.3522), None);
        assert_eq!(attribution_for(82.5018, -62.3481), None);
    }

    fn eccc_fixture_pair() -> (Vec<u8>, Vec<u8>) {
        let speed = build_tiff(&scalar_fixture(
            ByteOrder::Little,
            vec![10.0; 64 * 64],
            64,
            64,
            -80.0,
            44.0,
            1.0 / 64.0,
        ));
        let dir = build_tiff(&scalar_fixture(
            ByteOrder::Little,
            vec![0.0; 64 * 64],
            64,
            64,
            -80.0,
            44.0,
            1.0 / 64.0,
        ));
        (speed, dir)
    }

    #[test]
    fn eccc_fetch_sends_wcs_requests_for_speed_and_direction() {
        let _guard = WIND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_backoff();
        let (lat, lon, radius) = (43.6532, -79.3832, 150_000.0);
        let slot = Some("2032-04-01T00:00:00Z");
        let (speed_tiff, dir_tiff) = eccc_fixture_pair();
        let calls = Mutex::new(Vec::<(String, Vec<(String, String)>)>::new());
        let (_, _, _, _, north, south, west, east) = wms_mercator_box(lat, lon, radius);
        let expected_south = (south - 1.0).clamp(ECCC_DOMAIN_SOUTH, ECCC_DOMAIN_NORTH);
        let expected_north = (north + 1.0).clamp(ECCC_DOMAIN_SOUTH, ECCC_DOMAIN_NORTH);
        let expected_west = (west - 1.0).clamp(ECCC_DOMAIN_WEST, ECCC_DOMAIN_EAST);
        let expected_east = (east + 1.0).clamp(ECCC_DOMAIN_WEST, ECCC_DOMAIN_EAST);
        let grid = fetch_with(lat, lon, radius, slot, |url, params| {
            calls.lock().unwrap().push((
                url.to_string(),
                params
                    .iter()
                    .map(|(key, value)| (key.to_string(), value.clone()))
                    .collect(),
            ));
            let coverage = params
                .iter()
                .find(|(key, _)| *key == "coverageId")
                .map(|(_, value)| value.as_str());
            Ok(if coverage == Some(ECCC_WSPD_COVERAGE) {
                speed_tiff.clone()
            } else {
                dir_tiff.clone()
            })
        })
        .unwrap();
        assert_eq!((grid.width, grid.height), (64, 64));
        assert!(grid.u[0].abs() < 1e-4);
        assert!((grid.v[0] + 10.0).abs() < 1e-4);

        let calls = calls.into_inner().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(calls.iter().all(|(url, _)| url == ECCC_WCS_URL));
        let coverage_ids: Vec<&str> = calls
            .iter()
            .filter_map(|(_, params)| {
                params
                    .iter()
                    .find(|(key, _)| key == "coverageId")
                    .map(|(_, value)| value.as_str())
            })
            .collect();
        assert!(coverage_ids.contains(&ECCC_WSPD_COVERAGE));
        assert!(coverage_ids.contains(&ECCC_WD_COVERAGE));
        let x_subset = format!("x({expected_west:.4},{expected_east:.4})");
        let y_subset = format!("y({expected_south:.4},{expected_north:.4})");
        for (_, params) in &calls {
            let values = |key: &str| -> Vec<&str> {
                params
                    .iter()
                    .filter(|(k, _)| k == key)
                    .map(|(_, value)| value.as_str())
                    .collect()
            };
            assert_eq!(values("service"), vec!["WCS"]);
            assert_eq!(values("version"), vec!["2.0.1"]);
            assert_eq!(values("request"), vec!["GetCoverage"]);
            assert_eq!(values("subsettingCrs"), vec![ECCC_CRS]);
            assert_eq!(values("outputCrs"), vec![ECCC_CRS]);
            assert_eq!(values("scaleSize"), vec!["x(64),y(64)"]);
            assert_eq!(values("TIME"), vec!["2032-04-01T00:00:00Z"]);
            assert_eq!(values("format"), vec!["image/tiff"]);
            let subsets = values("subset");
            assert_eq!(subsets.len(), 2);
            assert!(subsets.contains(&x_subset.as_str()));
            assert!(subsets.contains(&y_subset.as_str()));
            assert!(!params
                .iter()
                .any(|(key, value)| key == "subset" && value.contains("time")));
        }
    }

    #[test]
    fn eccc_fetch_clamps_to_hrdps_domain() {
        let _guard = WIND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_backoff();
        // Yellowknife with a large radius reaches past the 70.6°N HRDPS edge.
        let (lat, lon, radius) = (62.4540, -114.3718, 1_500_000.0);
        let slot = Some("2032-04-02T00:00:00Z");
        let (speed_tiff, dir_tiff) = eccc_fixture_pair();
        let (_, _, _, _, north, south, west, east) = wms_mercator_box(lat, lon, radius);
        assert!(north + 1.0 > ECCC_DOMAIN_NORTH);
        let expected_south = (south - 1.0).clamp(ECCC_DOMAIN_SOUTH, ECCC_DOMAIN_NORTH);
        let expected_west = (west - 1.0).clamp(ECCC_DOMAIN_WEST, ECCC_DOMAIN_EAST);
        let expected_east = (east + 1.0).clamp(ECCC_DOMAIN_WEST, ECCC_DOMAIN_EAST);
        let subsets = Mutex::new(Vec::<String>::new());
        fetch_with(lat, lon, radius, slot, |_, params| {
            for (key, value) in params {
                if *key == "subset" {
                    subsets.lock().unwrap().push(value.clone());
                }
            }
            let coverage = params
                .iter()
                .find(|(key, _)| *key == "coverageId")
                .map(|(_, value)| value.as_str());
            Ok(if coverage == Some(ECCC_WSPD_COVERAGE) {
                speed_tiff.clone()
            } else {
                dir_tiff.clone()
            })
        })
        .unwrap();
        let subsets = subsets.into_inner().unwrap();
        assert!(
            subsets.contains(&format!("y({expected_south:.4},{:.4})", ECCC_DOMAIN_NORTH)),
            "{subsets:?}"
        );
        assert!(
            subsets.contains(&format!("x({expected_west:.4},{expected_east:.4})")),
            "{subsets:?}"
        );
        assert!(subsets
            .iter()
            .any(|subset| subset.starts_with("y(") && subset.ends_with(",70.6000)")));
    }

    #[test]
    fn eccc_fetch_rejects_out_of_domain_without_downloading() {
        let _guard = WIND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_backoff();
        let (lat, lon) = (82.5018, -62.3481); // Alert, Nunavut
        assert_eq!(crate::provider::resolve(lat, lon), ProviderId::Eccc);
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let error = fetch_with(
            lat,
            lon,
            150_000.0,
            Some("2032-04-03T00:00:00Z"),
            |_, _| {
                calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(Vec::new())
            },
        )
        .unwrap_err();
        assert!(error.contains("empty wind grid request box"), "{error}");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[test]
    fn eccc_download_failures_trip_backoff_only_for_the_request() {
        let _guard = WIND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_backoff();
        let (lat, lon, radius) = (43.6532, -79.3832, 150_000.0);
        let slot0 = Some("2032-05-01T00:00:00Z");
        let slot1 = Some("2032-05-01T01:00:00Z");
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let error = fetch_with(lat, lon, radius, slot0, |_, params| {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if params
                .iter()
                .any(|(key, value)| *key == "coverageId" && value == ECCC_WD_COVERAGE)
            {
                Err(ureq::Error::StatusCode(503))
            } else {
                Ok(eccc_fixture_pair().0)
            }
        })
        .unwrap_err();
        assert!(error.contains("request failed"), "{error}");
        let first_calls = calls.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(first_calls, 2);
        let error = fetch_with(lat, lon, radius, slot0, |_, _| {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Vec::new())
        })
        .unwrap_err();
        assert!(error.contains("backoff"), "{error}");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), first_calls);

        // Another hour is independent and a 4xx/corrupt body does not open the cooldown.
        let error = fetch_with(lat, lon, radius, slot1, |_, _| {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(ureq::Error::StatusCode(400))
        })
        .unwrap_err();
        assert!(error.contains("request failed"), "{error}");
        let error = fetch_with(lat, lon, radius, slot1, |_, _| Ok(Vec::new())).unwrap_err();
        assert!(error.contains("TIFF"), "{error}");
        reset_backoff();
    }

    #[test]
    fn concurrent_eccc_wind_fetches_share_one_download_pair() {
        let _guard = WIND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_backoff();
        let (lat, lon, radius) = (43.6532, -79.3832, 150_000.0);
        let slot = Some("2032-06-01T00:00:00Z");
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (speed_tiff, dir_tiff) = eccc_fixture_pair();
        let speed_tiff = Arc::new(speed_tiff);
        let dir_tiff = Arc::new(dir_tiff);
        let started = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let leader = {
            let calls = Arc::clone(&calls);
            let speed_tiff = Arc::clone(&speed_tiff);
            let dir_tiff = Arc::clone(&dir_tiff);
            let started = Arc::clone(&started);
            let release = Arc::clone(&release);
            std::thread::spawn(move || {
                fetch_with(lat, lon, radius, slot, |_, params| {
                    calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    {
                        let (lock, cv) = &*started;
                        *lock.lock().unwrap() = true;
                        cv.notify_all();
                    }
                    {
                        let (lock, cv) = &*release;
                        let mut go = lock.lock().unwrap();
                        while !*go {
                            go = cv.wait(go).unwrap();
                        }
                    }
                    let coverage = params
                        .iter()
                        .find(|(key, _)| *key == "coverageId")
                        .map(|(_, value)| value.as_str());
                    Ok(if coverage == Some(ECCC_WSPD_COVERAGE) {
                        speed_tiff.as_ref().clone()
                    } else {
                        dir_tiff.as_ref().clone()
                    })
                })
                .unwrap()
                .width
            })
        };
        {
            let (lock, cv) = &*started;
            let mut seen = lock.lock().unwrap();
            while !*seen {
                seen = cv.wait(seen).unwrap();
            }
        }
        let waiter = {
            let calls = Arc::clone(&calls);
            let speed_tiff = Arc::clone(&speed_tiff);
            let dir_tiff = Arc::clone(&dir_tiff);
            std::thread::spawn(move || {
                fetch_with(lat, lon, radius, slot, |_, params| {
                    calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let coverage = params
                        .iter()
                        .find(|(key, _)| *key == "coverageId")
                        .map(|(_, value)| value.as_str());
                    Ok(if coverage == Some(ECCC_WSPD_COVERAGE) {
                        speed_tiff.as_ref().clone()
                    } else {
                        dir_tiff.as_ref().clone()
                    })
                })
                .unwrap()
                .width
            })
        };
        let mut joined = false;
        for _ in 0..1000 {
            let state = STATE.lock().unwrap_or_else(|e| e.into_inner());
            if state
                .flights
                .values()
                .any(|f| f.waiters.load(std::sync::atomic::Ordering::SeqCst) > 0)
            {
                joined = true;
                break;
            }
            drop(state);
            std::thread::sleep(Duration::from_millis(1));
        }
        {
            let (lock, cv) = &*release;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        assert!(joined, "second call did not wait on the in-flight request");
        assert_eq!(leader.join().unwrap(), 64);
        assert_eq!(waiter.join().unwrap(), 64);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    }
}
