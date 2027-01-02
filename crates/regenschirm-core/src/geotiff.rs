//! Shared classic TIFF / GeoTIFF decoder for float wind grids and integer
//! weather-radar composites, without any image-format crate.

use crate::api::ApiResult;
use std::cmp::Ordering;
use std::collections::HashMap;

const MAX_BLOCK_BYTES: usize = 16 * 1024 * 1024;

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

impl<'a> Tiff<'a> {
    fn parse(bytes: &'a [u8]) -> ApiResult<Self> {
        let le = match bytes.get(..2) {
            Some(b"II") => true,
            Some(b"MM") => false,
            _ => return Err("not a TIFF file".into()),
        };
        if bytes.len() < 8 {
            return Err("TIFF header truncated".into());
        }
        let magic = if le {
            u16::from_le_bytes([bytes[2], bytes[3]])
        } else {
            u16::from_be_bytes([bytes[2], bytes[3]])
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
        Ok(tiff)
    }

    fn u16_at(&self, off: usize) -> ApiResult<u16> {
        let raw = self.bytes.get(off..off + 2).ok_or("GeoTIFF truncated")?;
        Ok(if self.le {
            u16::from_le_bytes([raw[0], raw[1]])
        } else {
            u16::from_be_bytes([raw[0], raw[1]])
        })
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
            4 | 9 | 11 | 13 => 4,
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
            .get(offset..offset.checked_add(total).ok_or("TIFF field offset overflow")?)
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
            5 => decode_tiff_lzw(block, expected).ok_or_else(|| "GeoTIFF LZW decode failed".into()),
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
}

/// TIFF 6.0 MSB-first LZW with early change (+1 code width), bounded by
/// `expected` output bytes so a hostile file cannot inflate past the tile.
fn decode_tiff_lzw(input: &[u8], expected: usize) -> Option<Vec<u8>> {
    if expected == 0 {
        return Some(Vec::new());
    }
    let total_bits = input.len().checked_mul(8)?;
    let mut prefix = vec![0u16; 4096];
    let mut suffix = vec![0u8; 4096];
    let mut scratch = Vec::with_capacity(4096);
    let mut out = Vec::with_capacity(expected.min(1_048_576));
    let mut bit_pos = 0usize;
    let mut code_size = 9u8;
    let mut table_len = 258u16;
    let mut prev: Option<u16> = None;
    let read_code = |bit_pos: usize, width: u8| -> u16 {
        let mut code = 0u16;
        for i in 0..width as usize {
            let pos = bit_pos + i;
            let bit = input
                .get(pos / 8)
                .map_or(0, |byte| (byte >> (7 - pos % 8)) & 1);
            code = (code << 1) | bit as u16;
        }
        code
    };
    loop {
        if bit_pos.checked_add(code_size as usize)? > total_bits {
            return None;
        }
        let code = read_code(bit_pos, code_size);
        bit_pos += code_size as usize;
        if code == 257 {
            break;
        }
        if code == 256 {
            table_len = 258;
            code_size = 9;
            prev = None;
            continue;
        }
        if code > table_len || code >= 4096 {
            return None;
        }
        let kwkwk = code == table_len;
        let mut cur = if kwkwk { prev? } else { code };
        scratch.clear();
        loop {
            if cur >= table_len || cur >= 4096 {
                return None;
            }
            if cur < 256 {
                break;
            }
            scratch.push(suffix[cur as usize]);
            cur = prefix[cur as usize];
        }
        let first_byte = cur as u8;
        scratch.push(first_byte);
        let extra = usize::from(kwkwk);
        if out.len().checked_add(scratch.len() + extra)? > expected {
            return None;
        }
        for &byte in scratch.iter().rev() {
            out.push(byte);
        }
        if kwkwk {
            out.push(first_byte);
        }
        if let Some(p) = prev
            && table_len < 4096
        {
            prefix[table_len as usize] = p;
            suffix[table_len as usize] = first_byte;
            table_len += 1;
            if table_len == (1 << code_size) - 1 && code_size < 12 {
                code_size += 1;
            }
        }
        prev = Some(code);
    }
    (out.len() == expected).then_some(out)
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

fn read_i32(raw: &[u8], offset: usize, le: bool) -> ApiResult<i32> {
    let chunk = raw.get(offset..offset + 4).ok_or("GeoTIFF sample out of bounds")?;
    let arr: [u8; 4] = chunk.try_into().map_err(|_| "bad i32 sample")?;
    Ok(if le { i32::from_le_bytes(arr) } else { i32::from_be_bytes(arr) })
}

fn georeference(tiff: &Tiff) -> ApiResult<(f64, f64, f64, f64)> {
    if let Some(transform) = tiff.doubles_opt(34264)? {
        if transform.len() < 16 || transform.iter().any(|v| !v.is_finite()) {
            return Err("invalid GeoTIFF ModelTransformation".into());
        }
        let dx = transform[0];
        let dy = transform[5];
        if dx.partial_cmp(&0.0) != Some(Ordering::Greater)
            || dy.partial_cmp(&0.0) != Some(Ordering::Less)
            || transform[1].abs() > 1e-9
            || transform[4].abs() > 1e-9
        {
            return Err("GeoTIFF must be north-up and axis-aligned".into());
        }
        Ok((dx, dy, transform[3], transform[7]))
    } else {
        let scale = tiff.doubles_opt(33550)?.ok_or("GeoTIFF missing georeference")?;
        let tiepoint = tiff.doubles_opt(33922)?.ok_or("GeoTIFF missing ModelTiepoint")?;
        if scale.len() < 2
            || tiepoint.len() < 6
            || scale[0] <= 0.0
            || scale[1] <= 0.0
            || scale[0..2].iter().chain(tiepoint.iter()).any(|v| !v.is_finite())
        {
            return Err("invalid GeoTIFF scale/tiepoint".into());
        }
        let dx = scale[0];
        let dy = -scale[1];
        let west = tiepoint[3] - tiepoint[0] * dx;
        let north = tiepoint[4] + tiepoint[1] * scale[1];
        Ok((dx, dy, west, north))
    }
}

fn bounds(width: usize, height: usize, georef: (f64, f64, f64, f64)) -> ApiResult<(f64, f64, f64, f64)> {
    let (dx, dy, west, north) = georef;
    let east = west + width as f64 * dx;
    let south = north + height as f64 * dy;
    if !west.is_finite()
        || !north.is_finite()
        || !east.is_finite()
        || !south.is_finite()
        || east.partial_cmp(&west) != Some(Ordering::Greater)
        || north.partial_cmp(&south) != Some(Ordering::Greater)
    {
        return Err("invalid GeoTIFF bounds".into());
    }
    Ok((west, east, north, south))
}

fn decode_blocks(
    tiff: &Tiff,
    width: usize,
    height: usize,
    pixel_bytes: usize,
    compression: u16,
    mut fill: impl FnMut(usize, &[u8], usize) -> ApiResult<()>,
) -> ApiResult<()> {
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
            let raw = tiff.decode_block(offset, byte_count, compression, expected)?;
            let tile_x = tile_index % across;
            let tile_y = tile_index / across;
            for local_y in 0..tile_h {
                let y = tile_y * tile_h + local_y;
                if y >= height { continue; }
                for local_x in 0..tile_w {
                    let x = tile_x * tile_w + local_x;
                    if x >= width { continue; }
                    let pos = (local_y * tile_w + local_x) * pixel_bytes;
                    fill(y * width + x, &raw, pos)?;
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
            let raw = tiff.decode_block(offset, byte_count, compression, expected)?;
            for local_y in 0..rows {
                let y = row0 + local_y;
                for x in 0..width {
                    let pos = (local_y * width + x) * pixel_bytes;
                    fill(y * width + x, &raw, pos)?;
                }
            }
        }
    }
    Ok(())
}

pub(crate) struct FloatGeoTiff {
    pub width: usize,
    pub height: usize,
    pub north: f64,
    pub south: f64,
    pub west: f64,
    pub east: f64,
    pub values: Vec<f64>,
}

/// Decode a two-or-more-band IEEE-float GeoTIFF with a north-up georeference.
pub(crate) fn decode_float_geotiff(
    bytes: &[u8],
    expected_bands: usize,
    max_side: u32,
) -> ApiResult<FloatGeoTiff> {
    let tiff = Tiff::parse(bytes)?;
    let width = tiff.scalar_opt(256)?.ok_or("GeoTIFF missing ImageWidth")?;
    let height = tiff.scalar_opt(257)?.ok_or("GeoTIFF missing ImageLength")?;
    if width == 0 || height == 0 || width > max_side as u64 || height > max_side as u64 {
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
    let sample_bytes = bits[0] as usize / 8;
    let pixel_bytes = sample_bytes * bands;

    let compression = tiff.scalar_opt(259)?.unwrap_or(1);
    if !matches!(compression, 1 | 5 | 8 | 32946) {
        return Err(format!("unsupported GeoTIFF compression {compression}"));
    }
    if tiff.scalar_opt(284)?.unwrap_or(1) != 1 {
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

    let georef = georeference(&tiff)?;
    let (west, east, north, south) = bounds(width, height, georef)?;
    let cells = width.checked_mul(height).ok_or("GeoTIFF dimensions overflow")?;
    let total = cells.checked_mul(bands).ok_or("GeoTIFF sample count overflow")?;
    let mut values = vec![0.0f64; total];
    let le = tiff.le;
    decode_blocks(&tiff, width, height, pixel_bytes, compression as u16, |dst, raw, pos| {
        for band in 0..bands {
            values[dst * bands + band] = read_float(
                raw,
                pos + band * sample_bytes,
                sample_bytes,
                le,
            )?;
        }
        Ok(())
    })?;

    Ok(FloatGeoTiff { width, height, north, south, west, east, values })
}

pub(crate) struct I32GeoTiff {
    pub width: usize,
    pub height: usize,
    pub north: f64,
    pub south: f64,
    pub west: f64,
    pub east: f64,
    pub values: Vec<i32>,
}

/// Decode a single-band 32-bit integer GeoTIFF with a north-up georeference.
pub(crate) fn decode_i32_geotiff(bytes: &[u8], max_pixels: u64) -> ApiResult<I32GeoTiff> {
    let tiff = Tiff::parse(bytes)?;
    let width = tiff.scalar_opt(256)?.ok_or("GeoTIFF missing ImageWidth")?;
    let height = tiff.scalar_opt(257)?.ok_or("GeoTIFF missing ImageLength")?;
    if width == 0 || height == 0 {
        return Err("GeoTIFF has zero dimensions".into());
    }
    let total_pixels = width
        .checked_mul(height)
        .ok_or("GeoTIFF dimensions overflow")?;
    if total_pixels > max_pixels {
        return Err("GeoTIFF too large".into());
    }
    let width = width as usize;
    let height = height as usize;

    if tiff.scalar_opt(277)?.unwrap_or(1) != 1 {
        return Err("GeoTIFF must have one sample per pixel".into());
    }
    let bits = tiff.ints_opt(258)?.ok_or("GeoTIFF missing BitsPerSample")?;
    if bits.is_empty() || bits.iter().any(|&b| b != 32) {
        return Err("GeoTIFF samples must be 32-bit integers".into());
    }
    if let Some(formats) = tiff.ints_opt(339)?
        && formats.iter().any(|&f| f != 1 && f != 2)
    {
        return Err("GeoTIFF samples must be integers".into());
    }
    if tiff.scalar_opt(317)?.unwrap_or(1) != 1 {
        return Err("unsupported GeoTIFF predictor".into());
    }
    if tiff.scalar_opt(284)?.unwrap_or(1) != 1 {
        return Err("planar GeoTIFF layout is not supported".into());
    }
    let compression = tiff.scalar_opt(259)?.unwrap_or(1);
    if !matches!(compression, 1 | 5 | 8 | 32946) {
        return Err(format!("unsupported GeoTIFF compression {compression}"));
    }

    let georef = georeference(&tiff)?;
    let (west, east, north, south) = bounds(width, height, georef)?;
    let cells = width.checked_mul(height).ok_or("GeoTIFF dimensions overflow")?;
    let mut values = vec![0i32; cells];
    let le = tiff.le;
    decode_blocks(&tiff, width, height, 4, compression as u16, |dst, raw, pos| {
        values[dst] = read_i32(raw, pos, le)?;
        Ok(())
    })?;

    Ok(I32GeoTiff { width, height, north, south, west, east, values })
}

#[cfg(test)]
struct BitWriter {
    bytes: Vec<u8>,
    bit_len: usize,
}

#[cfg(test)]
impl BitWriter {
    fn new() -> Self {
        Self { bytes: Vec::new(), bit_len: 0 }
    }
    fn write(&mut self, code: u16, width: u8) {
        for i in (0..width).rev() {
            if self.bit_len.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if (code >> i) & 1 != 0 {
                let idx = self.bytes.len() - 1;
                self.bytes[idx] |= 1 << (7 - self.bit_len % 8);
            }
            self.bit_len += 1;
        }
    }
    fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

/// Minimal TIFF 6.0 LZW encoder for round-trip tests (early-change widths).
#[cfg(test)]
pub(crate) fn encode_tiff_lzw(data: &[u8], clear_every: Option<usize>) -> Vec<u8> {
    let mut writer = BitWriter::new();
    let mut code_size = 9u8;
    let mut next_code = 258u16;
    let mut table: std::collections::HashMap<Vec<u8>, u16> =
        std::collections::HashMap::new();
    let mut emitted = 0usize;
    writer.write(256, code_size);
    if data.is_empty() {
        writer.write(257, code_size);
        return writer.finish();
    }
    let mut w = vec![data[0]];
    for &b in &data[1..] {
        let mut wb = w.clone();
        wb.push(b);
        if table.contains_key(&wb) {
            w = wb;
            continue;
        }
        let code = if w.len() == 1 { w[0] as u16 } else { table[&w] };
        writer.write(code, code_size);
        emitted += 1;
        if next_code < 4096 {
            table.insert(wb, next_code);
            next_code += 1;
            if next_code == (1 << code_size) && code_size < 12 {
                code_size += 1;
            }
        }
        if clear_every.is_some_and(|limit| emitted >= limit) {
            writer.write(256, code_size);
            emitted = 0;
            table.clear();
            next_code = 258;
            code_size = 9;
        }
        w = vec![b];
    }
    let code = if w.len() == 1 { w[0] as u16 } else { table[&w] };
    writer.write(code, code_size);
    writer.write(257, code_size);
    writer.finish()
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiff_lzw_round_trips_clear_kwkwk_and_width_growth() {
        let kwkwk = vec![b'A'; 7];
        let encoded = encode_tiff_lzw(&kwkwk, None);
        assert_eq!(decode_tiff_lzw(&encoded, kwkwk.len()).unwrap(), kwkwk);

        let data: Vec<u8> = (0..900)
            .map(|i| ((i * 73 + (i / 7) * 19) % 251) as u8)
            .collect();
        let with_clear = encode_tiff_lzw(&data, Some(70));
        assert_eq!(decode_tiff_lzw(&with_clear, data.len()).unwrap(), data);
        let grown = encode_tiff_lzw(&data, None);
        assert_eq!(decode_tiff_lzw(&grown, data.len()).unwrap(), data);

        assert!(decode_tiff_lzw(&[], 4).is_none());
        let small = encode_tiff_lzw(b"hello world", None);
        assert!(decode_tiff_lzw(&small, 5).is_none());
        assert!(decode_tiff_lzw(&small[..small.len() / 2], 11).is_none());
        let mut invalid = BitWriter::new();
        invalid.write(256, 9);
        invalid.write(300, 9);
        assert!(decode_tiff_lzw(&invalid.finish(), 1).is_none());
        let mut no_prev = BitWriter::new();
        no_prev.write(256, 9);
        no_prev.write(258, 9);
        assert!(decode_tiff_lzw(&no_prev.finish(), 1).is_none());
    }
}
