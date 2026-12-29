//! DWD HymecNG hydrometeor classification composite.
//!
//! HymecNG files are small ODIM-H5 files (HDF5 superblock v0) on the same
//! DE1200 polar-stereographic grid as the DWD radar, decoded here with a
//! focused pure-Rust HDF5 reader on top of `flate2`. The class grid is
//! rendered directly into Web-Mercator RGBA overlays for the map; future radar
//! slots have no HymecNG counterpart and return `Ok(None)`.

use crate::api::{get_bytes_url_optional, parse_ts, ApiResult};
use crate::map_layers::{LegendStop, MapLayerLegend, MapLayerLegendStyle};
use crate::provider::ProviderId;
use crate::radar::RadarOverlayImage;
use chrono::{DateTime, Duration, Utc};
use std::collections::{HashSet, VecDeque};
use std::io::Read;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration as StdDuration, Instant};

pub const BASE_URL: &str = "https://opendata.dwd.de/weather/radar/composite/hymecng/";
pub const ATTRIBUTION: &str = "DWD HymecNG";
pub const MAX_BODY_BYTES: u64 = 1024 * 1024;
pub const MAX_GRID_BYTES: usize = 2 * 1024 * 1024;
const MAX_DECOMPRESSED_BYTES: usize = MAX_GRID_BYTES * 4;
const CACHE_MAX_ENTRIES: usize = 12;
// Twelve real 1.32 MB grids are ~15.8 MB; this keeps the cache near that cap.
const CACHE_MAX_BYTES: usize = 16 * 1024 * 1024;
const CACHE_TTL: StdDuration = StdDuration::from_secs(10 * 60);
const WEB_MERCATOR_R: f64 = 6378137.0;

pub const LEGEND_STOPS: &[LegendStop] = &[
    LegendStop { color_hex: "#2563EB", label: "Drizzle / Rain" },
    LegendStop { color_hex: "#DB2777", label: "Freezing rain" },
    LegendStop { color_hex: "#14B8A6", label: "Sleet" },
    LegendStop { color_hex: "#A78BFA", label: "Snow" },
    LegendStop { color_hex: "#F59E0B", label: "Graupel" },
    LegendStop { color_hex: "#EF4444", label: "Hail" },
];

/// Legend metadata shared by the desktop and Android frontends.
pub fn legend() -> MapLayerLegend {
    MapLayerLegend {
        style: MapLayerLegendStyle::ColorScale,
        unit: "",
        period_key: "Precipitation type",
        description_key: "Precipitation type from DWD HymecNG (past and current radar only)",
        stops: LEGEND_STOPS,
    }
}

/// Decoded HymecNG class grid. Dimension order is `[row (north -> south),
/// column (west -> east)]`, matching the DWD grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HymecGrid {
    pub width: usize,
    pub height: usize,
    pub classes: Vec<u8>,
}

/// Straight RGBA colour for one HymecNG raw class.
pub fn class_rgba(code: u8) -> [u8; 4] {
    match code {
        0 | 254 | 255 => [0, 0, 0, 0],
        1 => [0x94, 0xA3, 0xB8, 150],
        2 => [0x7D, 0xD3, 0xFC, 200],
        3 => [0x25, 0x63, 0xEB, 215],
        4 => [0xF4, 0x72, 0xB6, 230],
        5 => [0xDB, 0x27, 0x77, 240],
        6 => [0x14, 0xB8, 0xA6, 220],
        7 => [0xA7, 0x8B, 0xFA, 220],
        8 => [0xF5, 0x9E, 0x0B, 230],
        9 => [0xEF, 0x44, 0x44, 240],
        10 => [0x99, 0x1B, 0x1B, 250],
        _ => [0, 0, 0, 0],
    }
}

fn read_u16(bytes: &[u8], off: usize) -> Result<u16, String> {
    let end = off.checked_add(2).ok_or("HymecNG offset overflow")?;
    let raw = bytes.get(off..end).ok_or("HymecNG truncated")?;
    Ok(u16::from_le_bytes([raw[0], raw[1]]))
}

fn read_u32(bytes: &[u8], off: usize) -> Result<u32, String> {
    let end = off.checked_add(4).ok_or("HymecNG offset overflow")?;
    let raw = bytes.get(off..end).ok_or("HymecNG truncated")?;
    Ok(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

fn read_u64(bytes: &[u8], off: usize) -> Result<u64, String> {
    let end = off.checked_add(8).ok_or("HymecNG offset overflow")?;
    let raw = bytes.get(off..end).ok_or("HymecNG truncated")?;
    Ok(u64::from_le_bytes(raw.try_into().map_err(|_| "HymecNG truncated")?))
}

fn align8(value: usize) -> usize {
    (value + 7) & !7
}

#[derive(Debug, Clone, Copy)]
struct Group {
    btree: u64,
    heap: u64,
}

#[derive(Debug, Clone)]
struct Symbol {
    name: String,
    oh_addr: u64,
    cache_type: u32,
    btree: u64,
    heap: u64,
}

fn object_messages(bytes: &[u8], addr: u64) -> Result<Vec<(u16, Vec<u8>)>, String> {
    let start = usize::try_from(addr).map_err(|_| "HDF5 object address overflow")?;
    let prefix_end = start.checked_add(16).ok_or("HDF5 object header truncated")?;
    let prefix = bytes
        .get(start..prefix_end)
        .ok_or("HDF5 object header truncated")?;
    if prefix[0] != 1 {
        return Err(format!("unsupported HDF5 object header version {}", prefix[0]));
    }
    let chunk0_size = read_u32(prefix, 8)? as usize;
    let mut out = Vec::new();
    let mut visited = HashSet::new();
    visited.insert(addr);
    parse_message_block(
        bytes,
        prefix_end,
        chunk0_size,
        0,
        &mut visited,
        &mut out,
    )?;
    Ok(out)
}

fn parse_message_block(
    bytes: &[u8],
    start: usize,
    length: usize,
    depth: usize,
    visited: &mut HashSet<u64>,
    out: &mut Vec<(u16, Vec<u8>)>,
) -> Result<(), String> {
    if depth > 16 {
        return Err("HDF5 object header continuation too deep".into());
    }
    if out.len() > 4096 {
        return Err("too many HDF5 object header messages".into());
    }
    let end = start
        .checked_add(length)
        .ok_or("HDF5 message block overflow")?;
    if end > bytes.len() {
        return Err("HDF5 object header message block truncated".into());
    }
    let mut pos = start;
    while pos + 8 <= end {
        let msg_type = read_u16(bytes, pos)?;
        let size = read_u16(bytes, pos + 2)? as usize;
        let data_start = pos + 8;
        let data_end = data_start
            .checked_add(size)
            .ok_or("HDF5 message size overflow")?;
        if data_end > end {
            return Err("HDF5 object header message exceeds chunk".into());
        }
        if msg_type == 0 && size == 0 {
            break;
        }
        if msg_type == 0x0010 {
            if size < 16 {
                return Err("HDF5 continuation message too short".into());
            }
            let next_addr = read_u64(bytes, data_start)?;
            let next_len = read_u64(bytes, data_start + 8)?;
            let next_len = usize::try_from(next_len).map_err(|_| "HDF5 continuation too long")?;
            let next_start = usize::try_from(next_addr).map_err(|_| "HDF5 continuation address overflow")?;
            if next_start
                .checked_add(next_len)
                .is_none_or(|next_end| next_end > bytes.len())
            {
                return Err("HDF5 continuation out of bounds".into());
            }
            if visited.insert(next_addr) {
                parse_message_block(bytes, next_start, next_len, depth + 1, visited, out)?;
            }
        } else if msg_type != 0 {
            out.push((msg_type, bytes[data_start..data_end].to_vec()));
        }
        pos = data_end;
    }
    Ok(())
}

fn read_heap(bytes: &[u8], heap_addr: u64) -> Result<(usize, usize), String> {
    let addr = usize::try_from(heap_addr).map_err(|_| "HDF5 heap address overflow")?;
    let header_end = addr.checked_add(8).ok_or("HDF5 local heap truncated")?;
    let header = bytes.get(addr..header_end).ok_or("HDF5 local heap truncated")?;
    if &header[..4] != b"HEAP" || header[4] != 0 {
        return Err("invalid HDF5 local heap".into());
    }
    let size_off = addr.checked_add(8).ok_or("HDF5 local heap truncated")?;
    let size = usize::try_from(read_u64(bytes, size_off)?).map_err(|_| "HDF5 heap size overflow")?;
    let data_off = addr.checked_add(24).ok_or("HDF5 local heap truncated")?;
    let data_addr = usize::try_from(read_u64(bytes, data_off)?).map_err(|_| "HDF5 heap data overflow")?;
    if data_addr
        .checked_add(size)
        .is_none_or(|end| end > bytes.len())
    {
        return Err("HDF5 local heap data out of bounds".into());
    }
    Ok((data_addr, size))
}

fn heap_string(bytes: &[u8], data_addr: usize, data_size: usize, offset: u64) -> Result<String, String> {
    let offset = usize::try_from(offset).map_err(|_| "HDF5 heap string offset overflow")?;
    if offset >= data_size {
        return Err("HDF5 heap string offset out of bounds".into());
    }
    let start = data_addr.checked_add(offset).ok_or("HDF5 heap data overflow")?;
    let end = data_addr.checked_add(data_size).ok_or("HDF5 heap data overflow")?;
    let slice = bytes.get(start..end).ok_or("HDF5 heap data out of bounds")?;
    let end = slice.iter().position(|&b| b == 0).ok_or("unterminated HDF5 heap string")?;
    std::str::from_utf8(&slice[..end])
        .map(str::to_string)
        .map_err(|_| "invalid UTF-8 in HDF5 heap string".into())
}

fn parse_snod(
    bytes: &[u8],
    snod_addr: u64,
    heap_data: usize,
    heap_size: usize,
    out: &mut Vec<Symbol>,
) -> Result<(), String> {
    let addr = usize::try_from(snod_addr).map_err(|_| "HDF5 SNOD address overflow")?;
    let header_end = addr.checked_add(8).ok_or("HDF5 symbol table node truncated")?;
    let header = bytes.get(addr..header_end).ok_or("HDF5 symbol table node truncated")?;
    if &header[..4] != b"SNOD" || header[4] != 1 {
        return Err("invalid HDF5 symbol table node".into());
    }
    let count = u16::from_le_bytes([header[6], header[7]]) as usize;
    if out.len() + count > 4096 {
        return Err("too many HDF5 group symbols".into());
    }
    let entries_start = addr.checked_add(8).ok_or("HDF5 symbol table node truncated")?;
    let entries_len = count.checked_mul(40).ok_or("HDF5 symbol table node truncated")?;
    let entries_end = entries_start
        .checked_add(entries_len)
        .ok_or("HDF5 symbol table node truncated")?;
    let entries = bytes
        .get(entries_start..entries_end)
        .ok_or("HDF5 symbol table node truncated")?;
    for entry in entries.as_chunks::<40>().0 {
        let name_off = read_u64(entry, 0)?;
        let oh_addr = read_u64(entry, 8)?;
        let cache_type = read_u32(entry, 16)?;
        let btree = if cache_type == 1 { read_u64(entry, 24)? } else { 0 };
        let heap = if cache_type == 1 { read_u64(entry, 32)? } else { 0 };
        let name = heap_string(bytes, heap_data, heap_size, name_off)?;
        out.push(Symbol { name, oh_addr, cache_type, btree, heap });
    }
    Ok(())
}

fn group_symbols(bytes: &[u8], group: Group) -> Result<Vec<Symbol>, String> {
    let (heap_data, heap_size) = read_heap(bytes, group.heap)?;
    let mut symbols = Vec::new();
    let mut stack = vec![(group.btree, 0usize)];
    let mut visited = HashSet::new();
    while let Some((node_addr, depth)) = stack.pop() {
        if depth > 16 {
            return Err("HDF5 group B-tree too deep".into());
        }
        if !visited.insert(node_addr) {
            continue;
        }
        let addr = usize::try_from(node_addr).map_err(|_| "HDF5 B-tree address overflow")?;
        let header_end = addr.checked_add(24).ok_or("HDF5 group B-tree node truncated")?;
        let header = bytes.get(addr..header_end).ok_or("HDF5 group B-tree node truncated")?;
        if &header[..4] != b"TREE" || header[4] != 0 {
            return Err("invalid HDF5 group B-tree node".into());
        }
        let level = header[5];
        let entries = u16::from_le_bytes([header[6], header[7]]) as usize;
        if entries > 4096 {
            return Err("too many entries in HDF5 group B-tree".into());
        }
        let needed = 24 + entries * 16 + 8;
        let node_end = addr
            .checked_add(needed)
            .ok_or("HDF5 group B-tree node truncated")?;
        let node = bytes
            .get(addr..node_end)
            .ok_or("HDF5 group B-tree node truncated")?;
        if level == 0 {
            for index in 0..entries {
                let child = read_u64(node, 24 + index * 16 + 8)?;
                parse_snod(bytes, child, heap_data, heap_size, &mut symbols)?;
            }
        } else {
            for index in 0..entries {
                let child = read_u64(node, 24 + index * 16 + 8)?;
                stack.push((child, depth + 1));
            }
        }
    }
    Ok(symbols)
}

fn group_from_object_header(bytes: &[u8], oh_addr: u64) -> Result<Group, String> {
    let messages = object_messages(bytes, oh_addr)?;
    for (msg_type, data) in messages {
        if msg_type == 0x0011 && data.len() >= 16 {
            return Ok(Group {
                btree: read_u64(&data, 0)?,
                heap: read_u64(&data, 8)?,
            });
        }
    }
    Err("HDF5 group has no symbol table message".into())
}

fn group_for_symbol(bytes: &[u8], symbol: &Symbol) -> Result<Group, String> {
    if symbol.cache_type == 1 && symbol.btree != 0 && symbol.heap != 0 {
        Ok(Group { btree: symbol.btree, heap: symbol.heap })
    } else {
        group_from_object_header(bytes, symbol.oh_addr)
    }
}

fn find_child(bytes: &[u8], group: Group, name: &str) -> Result<Symbol, String> {
    group_symbols(bytes, group)?
        .into_iter()
        .find(|symbol| symbol.name == name)
        .ok_or_else(|| format!("HDF5 path component {name:?} not found"))
}

fn root_group(bytes: &[u8]) -> Result<Group, String> {
    if bytes.len() < 96 || &bytes[..8] != b"\x89HDF\r\n\x1a\n" {
        return Err("not an HDF5 file".into());
    }
    if bytes[8] != 0 {
        return Err(format!("unsupported HDF5 superblock version {}", bytes[8]));
    }
    if bytes[13] != 8 || bytes[14] != 8 {
        return Err("unsupported HDF5 offset/length size".into());
    }
    let oh_addr = read_u64(bytes, 56 + 8)?;
    let cache_type = read_u32(bytes, 56 + 16)?;
    if cache_type == 1 {
        let btree = read_u64(bytes, 56 + 24)?;
        let heap = read_u64(bytes, 56 + 32)?;
        if btree == 0 || heap == 0 {
            return Err("invalid HDF5 root symbol table entry".into());
        }
        Ok(Group { btree, heap })
    } else {
        group_from_object_header(bytes, oh_addr)
    }
}

fn parse_dataspace(data: &[u8]) -> Result<(usize, usize), String> {
    if data.len() < 4 {
        return Err("HDF5 dataspace message truncated".into());
    }
    let version = data[0];
    let rank = data[1] as usize;
    if rank != 2 {
        return Err(format!("HymecNG dataspace must have rank 2, got {rank}"));
    }
    let header = match version {
        1 => 8,
        2 => 4,
        _ => return Err(format!("unsupported HDF5 dataspace version {version}")),
    };
    if data.len() < header + rank * 8 {
        return Err("HDF5 dataspace dimensions truncated".into());
    }
    let rows = read_u64(data, header)?;
    let cols = read_u64(data, header + 8)?;
    let rows = usize::try_from(rows).map_err(|_| "HDF5 row count overflow")?;
    let cols = usize::try_from(cols).map_err(|_| "HDF5 column count overflow")?;
    if rows == 0 || cols == 0 {
        return Err("HymecNG grid has an empty dimension".into());
    }
    let bytes = rows
        .checked_mul(cols)
        .ok_or("HymecNG grid size overflow")?;
    if bytes > MAX_GRID_BYTES {
        return Err(format!("HymecNG grid too large: {rows}x{cols}"));
    }
    Ok((rows, cols))
}

fn parse_datatype(data: &[u8]) -> Result<usize, String> {
    if data.len() < 8 {
        return Err("HDF5 datatype message truncated".into());
    }
    let class = data[0] & 0x0f;
    if class != 0 {
        return Err("HymecNG data must be a fixed-point integer".into());
    }
    let bitfield = u32::from_le_bytes([data[1], data[2], data[3], 0]);
    if bitfield & 0x08 != 0 {
        return Err("HymecNG data must be unsigned".into());
    }
    let size = u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as usize;
    if size != 1 {
        return Err(format!("HymecNG data element size must be 1 byte, got {size}"));
    }
    Ok(size)
}

enum DataLayout {
    Compact(Vec<u8>),
    Contiguous { address: u64, size: u64 },
    Chunked { address: u64, chunk_rows: usize, chunk_cols: usize, ndims: usize },
}

fn parse_layout(data: &[u8]) -> Result<DataLayout, String> {
    if data.len() < 2 {
        return Err("HDF5 data layout message truncated".into());
    }
    let version = data[0];
    let class = data[1];
    match class {
        0 => {
            if data.len() < 4 {
                return Err("HDF5 compact layout truncated".into());
            }
            let size = read_u16(data, 2)? as usize;
            let raw = data.get(4..4 + size).ok_or("HDF5 compact data truncated")?;
            Ok(DataLayout::Compact(raw.to_vec()))
        }
        1 => {
            if data.len() < 18 {
                return Err("HDF5 contiguous layout truncated".into());
            }
            Ok(DataLayout::Contiguous {
                address: read_u64(data, 2)?,
                size: read_u64(data, 10)?,
            })
        }
        2 => {
            if version != 3 {
                return Err(format!("unsupported HDF5 chunked layout version {version}"));
            }
            if data.len() < 11 {
                return Err("HDF5 chunked layout truncated".into());
            }
            let ndims = data[2] as usize;
            if ndims < 2 || data.len() < 11 + ndims * 4 {
                return Err("HDF5 chunked layout dimensions truncated".into());
            }
            let address = read_u64(data, 3)?;
            let chunk_rows = read_u32(data, 11)? as usize;
            let chunk_cols = read_u32(data, 15)? as usize;
            if chunk_rows == 0 || chunk_cols == 0 {
                return Err("HDF5 chunk has an empty dimension".into());
            }
            Ok(DataLayout::Chunked { address, chunk_rows, chunk_cols, ndims })
        }
        other => Err(format!("unsupported HDF5 data layout class {other}")),
    }
}

fn parse_filters(data: &[u8]) -> Result<Vec<u16>, String> {
    if data.len() < 2 {
        return Err("HDF5 filter pipeline truncated".into());
    }
    let version = data[0];
    let count = data[1] as usize;
    if version != 1 && version != 2 {
        return Err(format!("unsupported HDF5 filter pipeline version {version}"));
    }
    let mut pos = if version == 1 { 8 } else { 2 };
    let mut ids = Vec::with_capacity(count);
    for _ in 0..count {
        let (id, name_len, cd_count, header) = if version == 1 {
            if pos + 8 > data.len() {
                return Err("HDF5 filter pipeline entry truncated".into());
            }
            (
                read_u16(data, pos)?,
                read_u16(data, pos + 2)? as usize,
                read_u16(data, pos + 6)? as usize,
                8,
            )
        } else {
            if pos + 6 > data.len() {
                return Err("HDF5 filter pipeline entry truncated".into());
            }
            (
                read_u16(data, pos)?,
                0,
                read_u16(data, pos + 4)? as usize,
                6,
            )
        };
        pos += header + align8(name_len) + cd_count * 4;
        if pos > data.len() {
            return Err("HDF5 filter pipeline entry out of bounds".into());
        }
        ids.push(id);
    }
    Ok(ids)
}

struct ChunkEntry {
    size: u32,
    filter_mask: u32,
    offsets: Vec<u64>,
    address: u64,
}

fn chunk_tree_entries(
    bytes: &[u8],
    root: u64,
    ndims: usize,
) -> Result<Vec<ChunkEntry>, String> {
    let key_size = 8 + ndims * 8;
    let mut out = Vec::new();
    let mut stack = vec![(root, 0usize)];
    let mut visited = HashSet::new();
    while let Some((node_addr, depth)) = stack.pop() {
        if depth > 16 {
            return Err("HDF5 chunk B-tree too deep".into());
        }
        if !visited.insert(node_addr) {
            continue;
        }
        let addr = usize::try_from(node_addr).map_err(|_| "HDF5 chunk tree address overflow")?;
        let header_end = addr.checked_add(24).ok_or("HDF5 chunk B-tree node truncated")?;
        let header = bytes.get(addr..header_end).ok_or("HDF5 chunk B-tree node truncated")?;
        if &header[..4] != b"TREE" || header[4] != 1 {
            return Err("invalid HDF5 chunk B-tree node".into());
        }
        let level = header[5];
        let entries = u16::from_le_bytes([header[6], header[7]]) as usize;
        if out.len() + entries > 4096 {
            return Err("too many HDF5 chunks".into());
        }
        let needed = 24 + entries * (key_size + 8) + key_size;
        let node_end = addr
            .checked_add(needed)
            .ok_or("HDF5 chunk B-tree node truncated")?;
        let node = bytes
            .get(addr..node_end)
            .ok_or("HDF5 chunk B-tree node truncated")?;
        for index in 0..entries {
            let key_start = 24 + index * (key_size + 8);
            let child = read_u64(node, key_start + key_size)?;
            if level == 0 {
                let size = read_u32(node, key_start)?;
                let filter_mask = read_u32(node, key_start + 4)?;
                let mut offsets = Vec::with_capacity(ndims);
                for dim in 0..ndims {
                    offsets.push(read_u64(node, key_start + 8 + dim * 8)?);
                }
                out.push(ChunkEntry { size, filter_mask, offsets, address: child });
            } else {
                stack.push((child, depth + 1));
            }
        }
    }
    Ok(out)
}

fn account_chunk_bytes(processed: &mut usize, expected: usize) -> Result<(), String> {
    let next = processed
        .checked_add(expected)
        .filter(|&total| total <= MAX_DECOMPRESSED_BYTES)
        .ok_or("decompressed HymecNG data exceeds limit")?;
    *processed = next;
    Ok(())
}

fn inflate_chunk(compressed: &[u8], expected: usize) -> Result<Vec<u8>, String> {
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(compressed)
        .take(MAX_GRID_BYTES as u64 + 1)
        .read_to_end(&mut raw)
        .map_err(|e| format!("HymecNG zlib: {e}"))?;
    if raw.len() > MAX_GRID_BYTES {
        return Err("decompressed HymecNG grid exceeds limit".into());
    }
    if raw.len() != expected {
        return Err(format!(
            "HymecNG chunk size mismatch: {} for {expected}",
            raw.len()
        ));
    }
    Ok(raw)
}

/// Decode a HymecNG HDF5-v0 file into its class grid.
pub fn parse_hymecng(bytes: &[u8]) -> ApiResult<HymecGrid> {
    let root = root_group(bytes)?;
    let dataset1_symbol = find_child(bytes, root, "dataset1")?;
    let dataset1_group = group_for_symbol(bytes, &dataset1_symbol)?;
    let data1_symbol = find_child(bytes, dataset1_group, "data1")?;
    let data1_group = group_for_symbol(bytes, &data1_symbol)?;
    let data_symbol = find_child(bytes, data1_group, "data")?;

    let messages = object_messages(bytes, data_symbol.oh_addr)?;
    let mut dataspace = None;
    let mut datatype = None;
    let mut layout = None;
    let mut filters = Vec::new();
    for (msg_type, data) in messages {
        match msg_type {
            0x0001 => dataspace = Some(parse_dataspace(&data)?),
            0x0003 => datatype = Some(parse_datatype(&data)?),
            0x0008 => layout = Some(parse_layout(&data)?),
            0x000b => filters = parse_filters(&data)?,
            _ => {}
        }
    }
    let (rows, cols) = dataspace.ok_or("HymecNG dataset has no dataspace")?;
    let element_size = datatype.ok_or("HymecNG dataset has no datatype")?;
    let layout = layout.ok_or("HymecNG dataset has no data layout")?;
    let expected_total = rows
        .checked_mul(cols)
        .and_then(|cells| cells.checked_mul(element_size))
        .ok_or("HymecNG grid size overflow")?;
    if expected_total > MAX_GRID_BYTES {
        return Err("HymecNG grid too large".into());
    }
    if filters.iter().any(|&id| id != 1) {
        return Err("unsupported HymecNG filter".into());
    }
    if filters.len() > 1 {
        return Err("unsupported HymecNG filter chain".into());
    }

    let mut classes = vec![0u8; rows * cols];
    match layout {
        DataLayout::Compact(data) => {
            if data.len() < expected_total {
                return Err("HymecNG compact data too short".into());
            }
            classes.copy_from_slice(&data[..expected_total]);
        }
        DataLayout::Contiguous { address, size } => {
            let start = usize::try_from(address).map_err(|_| "HymecNG data address overflow")?;
            if size < expected_total as u64 {
                return Err("HymecNG contiguous data too short".into());
            }
            let end = start
                .checked_add(expected_total)
                .ok_or("HymecNG contiguous data out of bounds")?;
            let raw = bytes
                .get(start..end)
                .ok_or("HymecNG contiguous data out of bounds")?;
            classes.copy_from_slice(raw);
        }
        DataLayout::Chunked { address, chunk_rows, chunk_cols, ndims } => {
            let chunk_entries = chunk_tree_entries(bytes, address, ndims)?;
            if chunk_entries.is_empty() {
                return Err("HymecNG has no data chunks".into());
            }
            let chunk_cells = chunk_rows
                .checked_mul(chunk_cols)
                .ok_or("HymecNG chunk size overflow")?;
            let expected_chunk = chunk_cells
                .checked_mul(element_size)
                .ok_or("HymecNG chunk size overflow")?;
            if expected_chunk > MAX_GRID_BYTES {
                return Err("HymecNG chunk too large".into());
            }
            let max_chunks = rows.div_ceil(chunk_rows)
                .checked_mul(cols.div_ceil(chunk_cols))
                .ok_or("HymecNG chunk grid overflow")?;
            if chunk_entries.len() > max_chunks {
                return Err("too many HymecNG chunks for grid".into());
            }
            let mut processed = 0usize;
            for chunk in chunk_entries {
                account_chunk_bytes(&mut processed, expected_chunk)?;
                let start = usize::try_from(chunk.address).map_err(|_| "HymecNG chunk address overflow")?;
                let end = start
                    .checked_add(chunk.size as usize)
                    .ok_or("HymecNG chunk size overflow")?;
                let compressed = bytes
                    .get(start..end)
                    .ok_or("HymecNG chunk out of bounds")?;
                let raw = if filters.is_empty() || chunk.filter_mask & 1 != 0 {
                    if compressed.len() < expected_chunk {
                        return Err("HymecNG chunk too short".into());
                    }
                    compressed[..expected_chunk].to_vec()
                } else {
                    inflate_chunk(compressed, expected_chunk)?
                };
                let chunk_row = usize::try_from(chunk.offsets[0]).map_err(|_| "HymecNG chunk offset overflow")?;
                let chunk_col = usize::try_from(chunk.offsets[1]).map_err(|_| "HymecNG chunk offset overflow")?;
                for local_row in 0..chunk_rows {
                    let row = chunk_row
                        .checked_add(local_row)
                        .ok_or("HymecNG chunk offset overflow")?;
                    if row >= rows { continue; }
                    for local_col in 0..chunk_cols {
                        let col = chunk_col
                            .checked_add(local_col)
                            .ok_or("HymecNG chunk offset overflow")?;
                        if col >= cols { continue; }
                        classes[row * cols + col] = raw[local_row * chunk_cols + local_col];
                    }
                }
            }
        }
    }

    Ok(HymecGrid { width: cols, height: rows, classes })
}

struct CacheEntry {
    key: String,
    grid: Arc<HymecGrid>,
    fetched: Instant,
}

static CACHE: LazyLock<Mutex<VecDeque<CacheEntry>>> = LazyLock::new(|| Mutex::new(VecDeque::new()));

fn cache_get(key: &str) -> Option<Arc<HymecGrid>> {
    let mut cache = CACHE.lock().ok()?;
    let pos = cache.iter().position(|entry| entry.key == key)?;
    if cache[pos].fetched.elapsed() >= CACHE_TTL {
        cache.remove(pos);
        return None;
    }
    let entry = cache.remove(pos)?;
    let grid = entry.grid.clone();
    cache.push_back(entry);
    Some(grid)
}

fn cache_put(key: String, grid: Arc<HymecGrid>) {
    let Ok(mut cache) = CACHE.lock() else { return; };
    cache.retain(|entry| entry.fetched.elapsed() < CACHE_TTL);
    let grid_bytes = grid.classes.len();
    while !cache.is_empty()
        && (cache.len() >= CACHE_MAX_ENTRIES
            || cache.iter().map(|entry| entry.grid.classes.len()).sum::<usize>() + grid_bytes
                > CACHE_MAX_BYTES)
    {
        cache.pop_front();
    }
    if grid_bytes <= CACHE_MAX_BYTES {
        cache.push_back(CacheEntry { key, grid, fetched: Instant::now() });
    }
}

fn fetch_grid(filename: &str) -> ApiResult<Option<Arc<HymecGrid>>> {
    let url = format!("{BASE_URL}{filename}");
    let Some(bytes) = get_bytes_url_optional(&url, &[], MAX_BODY_BYTES)? else {
        return Ok(None);
    };
    let grid = Arc::new(parse_hymecng(&bytes)?);
    Ok(Some(grid))
}

fn cached_grid(key: &str, filename: &str) -> ApiResult<Option<Arc<HymecGrid>>> {
    if let Some(grid) = cache_get(key) {
        return Ok(Some(grid));
    }
    let Some(grid) = fetch_grid(filename)? else {
        return Ok(None);
    };
    cache_put(key.to_string(), grid.clone());
    Ok(Some(grid))
}

fn latest_grid() -> ApiResult<Option<Arc<HymecGrid>>> {
    cached_grid("LATEST", "composite_HymecNG_LATEST_000-hd5")
}

/// A rendered precipitation-type overlay. `fallback` is true when the exact
/// slot file was missing and the current LATEST grid was used instead.
pub struct HymecFrame {
    pub image: RadarOverlayImage,
    pub fallback: bool,
}

/// Render a HymecNG grid into a Web-Mercator RGBA overlay around `(lat, lon)`.
/// Categorical class IDs are sampled nearest-neighbour so borders between
/// classes stay crisp.
pub fn render_overlay(
    grid: &HymecGrid,
    lat: f64,
    lon: f64,
    radius_m: f64,
    max_dim: u32,
) -> RadarOverlayImage {
    let dim = max_dim.clamp(1, 1024);
    let (min_x, min_y, max_x, max_y, north, south, west, east) =
        crate::provider::wms_mercator_box(lat, lon, radius_m);
    let width = dim as usize;
    let height = dim as usize;
    let mut rgba = vec![0u8; width * height * 4];
    if grid.width == 0 || grid.height == 0 || grid.classes.len() != grid.width * grid.height {
        return RadarOverlayImage {
            width: dim,
            height: dim,
            north, south, west, east,
            rgba,
        };
    }
    let gw = grid.width as i64;
    let gh = grid.height as i64;
    for py in 0..height {
        // EPSG:3857 y grows north; image rows run north -> south.
        let my = max_y - (py as f64 + 0.5) / height as f64 * (max_y - min_y);
        let lat_p = (my / WEB_MERCATOR_R).sinh().atan().to_degrees();
        let row_off = py * width;
        for px in 0..width {
            let mx = min_x + (px as f64 + 0.5) / width as f64 * (max_x - min_x);
            let lon_p = (mx / WEB_MERCATOR_R).to_degrees();
            let (cf, rf) = crate::radar::full_pixel(lat_p, lon_p);
            let col = cf.round() as i64;
            let row = rf.round() as i64;
            if col >= 0 && row >= 0 && col < gw && row < gh {
                let offset = (row_off + px) * 4;
                rgba[offset..offset + 4].copy_from_slice(&class_rgba(
                    grid.classes[row as usize * grid.width + col as usize],
                ));
            }
        }
    }
    RadarOverlayImage { width: dim, height: dim, north, south, west, east, rgba }
}

fn rounded_filename(ts: DateTime<Utc>) -> String {
    let bucket = ts.timestamp().div_euclid(300) * 300;
    let rounded = DateTime::<Utc>::from_timestamp(bucket, 0).unwrap_or(ts);
    format!("composite_HymecNG_{}_000-hd5", rounded.format("%Y%m%d_%H%M"))
}

/// Fetch and render the HymecNG overlay for a radar slot. Future slots (more
/// than 30 seconds ahead) have no HymecNG data and yield `Ok(None)`.
pub fn fetch_for_timestamp(
    lat: f64,
    lon: f64,
    radius_m: f64,
    time_iso: Option<&str>,
    max_dim: u32,
) -> ApiResult<Option<HymecFrame>> {
    if !lat.is_finite() || !lon.is_finite()
        || crate::provider::resolve(lat, lon) != ProviderId::Dwd
    {
        return Ok(None);
    }
    let now = Utc::now();
    let Some(raw) = time_iso else {
        let Some(grid) = latest_grid()? else { return Ok(None); };
        return Ok(Some(HymecFrame {
            image: render_overlay(&grid, lat, lon, radius_m, max_dim),
            fallback: false,
        }));
    };
    let Some(parsed) = parse_ts(raw) else { return Ok(None); };
    let ts = parsed.with_timezone(&Utc);
    if ts > now + Duration::seconds(30) {
        return Ok(None);
    }
    let filename = rounded_filename(ts);
    let key = filename.trim_end_matches("_000-hd5").to_string();
    if let Some(grid) = cache_get(&key) {
        return Ok(Some(HymecFrame {
            image: render_overlay(&grid, lat, lon, radius_m, max_dim),
            fallback: false,
        }));
    }
    match fetch_grid(&filename)? {
        Some(grid) => {
            cache_put(key, grid.clone());
            Ok(Some(HymecFrame {
                image: render_overlay(&grid, lat, lon, radius_m, max_dim),
                fallback: false,
            }))
        }
        None => {
            // Around the current time the newest 5-minute file may not be
            // published yet; fall back to LATEST for past/current slots.
            let age = (now - ts).num_seconds();
            if age <= 600 {
                let Some(grid) = latest_grid()? else { return Ok(None); };
                Ok(Some(HymecFrame {
                    image: render_overlay(&grid, lat, lon, radius_m, max_dim),
                    fallback: true,
                }))
            } else {
                Ok(None)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const TEST_CLASSES: [u8; 15] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 254, 255, 3, 7];

    fn zlib(data: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    struct HdfTestBuilder {
        buf: Vec<u8>,
        pos: usize,
        labels: HashMap<String, u64>,
        patches: Vec<(usize, String)>,
    }

    impl HdfTestBuilder {
        fn new() -> Self {
            Self { buf: Vec::new(), pos: 0, labels: HashMap::new(), patches: Vec::new() }
        }

        fn put(&mut self, bytes: &[u8]) -> usize {
            let pos = self.pos;
            if self.buf.len() < pos + bytes.len() {
                self.buf.resize(pos + bytes.len(), 0);
            }
            self.buf[pos..pos + bytes.len()].copy_from_slice(bytes);
            self.pos += bytes.len();
            pos
        }

        fn put_u16(&mut self, value: u16) -> usize {
            self.put(&value.to_le_bytes())
        }

        fn put_u32(&mut self, value: u32) -> usize {
            self.put(&value.to_le_bytes())
        }

        fn put_u64(&mut self, value: u64) -> usize {
            self.put(&value.to_le_bytes())
        }

        fn put_placeholder_u64(&mut self, label: &str) -> usize {
            let at = self.put_u64(0);
            self.patches.push((at, label.to_string()));
            at
        }

        fn label(&mut self, name: &str) {
            self.labels.insert(name.to_string(), self.pos as u64);
        }

        fn align8(&mut self) {
            let next = align8(self.pos);
            if next > self.pos {
                self.put(&vec![0u8; next - self.pos]);
            }
        }

        fn message(&mut self, msg_type: u16, data: &[u8]) {
            let padded = align8(data.len());
            self.put_u16(msg_type);
            self.put_u16(padded as u16);
            self.put(&[0u8; 4]);
            self.put(data);
            if padded > data.len() {
                self.put(&vec![0u8; padded - data.len()]);
            }
        }

        fn write_group(
            &mut self,
            prefix: &str,
            link_name: &str,
            target_oh: &str,
            target_tree: Option<&str>,
            target_heap: Option<&str>,
        ) {
            self.label(&format!("{prefix}_oh"));
            self.put(&[1, 0]);
            self.put_u16(1);
            self.put_u32(1);
            self.put_u32(24);
            self.put_u32(0);
            self.put_u16(0x0011);
            self.put_u16(16);
            self.put(&[0u8; 4]);
            self.put_placeholder_u64(&format!("{prefix}_tree"));
            self.put_placeholder_u64(&format!("{prefix}_heap"));
            self.align8();

            self.label(&format!("{prefix}_heap"));
            self.put(b"HEAP");
            self.put(&[0, 0, 0, 0]);
            let data_len = 8 + align8(link_name.len() + 1);
            self.put_u64(data_len as u64);
            self.put_u64(0);
            self.put_placeholder_u64(&format!("{prefix}_heap_data"));
            self.label(&format!("{prefix}_heap_data"));
            let mut data = vec![0u8; data_len];
            data[8..8 + link_name.len()].copy_from_slice(link_name.as_bytes());
            self.put(&data);
            self.align8();

            self.label(&format!("{prefix}_tree"));
            self.put(b"TREE");
            self.put(&[0, 0]);
            self.put_u16(1);
            self.put_u64(u64::MAX);
            self.put_u64(u64::MAX);
            self.put_u64(0);
            self.put_placeholder_u64(&format!("{prefix}_snod"));
            self.put_u64(8);
            self.align8();

            self.label(&format!("{prefix}_snod"));
            self.put(b"SNOD");
            self.put(&[1, 0]);
            self.put_u16(1);
            self.put_u64(8);
            self.put_placeholder_u64(target_oh);
            let cache_type = if target_tree.is_some() { 1 } else { 0 };
            self.put_u32(cache_type);
            self.put_u32(0);
            if let (Some(tree), Some(heap)) = (target_tree, target_heap) {
                self.put_placeholder_u64(tree);
                self.put_placeholder_u64(heap);
            } else {
                self.put(&[0u8; 16]);
            }
            self.align8();
        }

        #[allow(clippy::too_many_arguments)]
        fn write_data(
            &mut self,
            width: usize,
            height: usize,
            classes: &[u8],
            chunked: bool,
            chunk_cols: usize,
            chunk_rows: usize,
            compress: bool,
            bomb: bool,
        ) {
            self.label("data_oh");
            let use_filter = chunked && compress;
            let mut chunk_payloads: Vec<Vec<u8>> = Vec::new();
            if chunked {
                let across = width.div_ceil(chunk_cols);
                let down = height.div_ceil(chunk_rows);
                for cy in 0..down {
                    for cx in 0..across {
                        if bomb {
                            chunk_payloads.push(zlib(&vec![0u8; MAX_GRID_BYTES + 1]));
                            continue;
                        }
                        let mut raw = vec![0u8; chunk_cols * chunk_rows];
                        for ly in 0..chunk_rows {
                            for lx in 0..chunk_cols {
                                let y = cy * chunk_rows + ly;
                                let x = cx * chunk_cols + lx;
                                if y < height && x < width {
                                    raw[ly * chunk_cols + lx] = classes[y * width + x];
                                }
                            }
                        }
                        chunk_payloads.push(if compress { zlib(&raw) } else { raw });
                    }
                }
            }
            let chunk1_len = 48 + 24 + if use_filter { 40 } else { 0 } + 32;
            let message_count = if use_filter { 5 } else { 4 };
            self.put(&[1, 0]);
            self.put_u16(message_count);
            self.put_u32(1);
            self.put_u32(24);
            self.put_u32(0);
            self.put_u16(0x0010);
            self.put_u16(16);
            self.put(&[0u8; 4]);
            self.put_placeholder_u64("data_messages");
            self.put_u64(chunk1_len as u64);

            self.label("data_messages");
            let mut dataspace = vec![1, 2, 1, 0, 0, 0, 0, 0];
            dataspace.extend_from_slice(&(height as u64).to_le_bytes());
            dataspace.extend_from_slice(&(width as u64).to_le_bytes());
            dataspace.extend_from_slice(&(height as u64).to_le_bytes());
            dataspace.extend_from_slice(&(width as u64).to_le_bytes());
            self.message(0x0001, &dataspace);

            let mut datatype = vec![0x10, 0, 0, 0, 1, 0, 0, 0, 0, 0, 8, 0, 0, 0, 0, 0];
            datatype.truncate(16);
            self.message(0x0003, &datatype);

            if use_filter {
                let mut filter = vec![1, 1, 0, 0, 0, 0, 0, 0];
                filter.extend_from_slice(&1u16.to_le_bytes());
                filter.extend_from_slice(&8u16.to_le_bytes());
                filter.extend_from_slice(&1u16.to_le_bytes());
                filter.extend_from_slice(&1u16.to_le_bytes());
                filter.extend_from_slice(b"deflate\0");
                filter.extend_from_slice(&6u32.to_le_bytes());
                filter.extend_from_slice(&[0u8; 4]);
                self.message(0x000b, &filter);
            }

            if chunked {
                let mut layout = vec![3, 2, 3];
                let ptr = layout.len();
                layout.extend_from_slice(&[0u8; 8]);
                layout.extend_from_slice(&(chunk_rows as u32).to_le_bytes());
                layout.extend_from_slice(&(chunk_cols as u32).to_le_bytes());
                layout.extend_from_slice(&1u32.to_le_bytes());
                layout.push(0);
                let msg_start = self.pos;
                self.message(0x0008, &layout);
                let patch_at = msg_start + 8 + ptr;
                self.patches.push((patch_at, "chunk_tree".to_string()));
            } else {
                let mut layout = vec![3, 1];
                let ptr = layout.len();
                layout.extend_from_slice(&[0u8; 8]);
                layout.extend_from_slice(&(classes.len() as u64).to_le_bytes());
                layout.extend_from_slice(&[0u8; 6]);
                let msg_start = self.pos;
                self.message(0x0008, &layout);
                let patch_at = msg_start + 8 + ptr;
                self.patches.push((patch_at, "raw_data".to_string()));
            }
            self.align8();

            if chunked {
                let across = width.div_ceil(chunk_cols);
                let chunk_count = chunk_payloads.len();
                self.label("chunk_tree");
                self.put(b"TREE");
                self.put(&[1, 0]);
                self.put_u16(chunk_count as u16);
                self.put_u64(u64::MAX);
                self.put_u64(u64::MAX);
                for (index, payload) in chunk_payloads.iter().enumerate() {
                    let cy = index / across;
                    let cx = index % across;
                    self.put_u32(payload.len() as u32);
                    self.put_u32(0);
                    self.put_u64((cy * chunk_rows) as u64);
                    self.put_u64((cx * chunk_cols) as u64);
                    self.put_u64(0);
                    self.put_placeholder_u64(&format!("chunk_data_{index}"));
                }
                self.put_u32(0);
                self.put_u32(0);
                self.put_u64(height as u64);
                self.put_u64(width as u64);
                self.put_u64(1);
                self.align8();
                for (index, payload) in chunk_payloads.iter().enumerate() {
                    self.align8();
                    self.label(&format!("chunk_data_{index}"));
                    self.put(payload);
                }
            } else {
                self.align8();
                self.label("raw_data");
                self.put(classes);
            }
            self.align8();
        }

        fn finish(mut self) -> Vec<u8> {
            for (at, label) in &self.patches {
                let value = *self.labels.get(label).unwrap_or_else(|| panic!("missing label {label}"));
                self.buf[*at..*at + 8].copy_from_slice(&value.to_le_bytes());
            }
            self.buf.truncate(self.pos);
            self.buf
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_hdf5(
        width: usize,
        height: usize,
        classes: &[u8],
        chunked: bool,
        chunk_cols: usize,
        chunk_rows: usize,
        compress: bool,
        bomb: bool,
    ) -> Vec<u8> {
        let mut b = HdfTestBuilder::new();
        // Superblock v0, 96 bytes including the root symbol table entry.
        let mut superblock = vec![0u8; 96];
        superblock[..8].copy_from_slice(b"\x89HDF\r\n\x1a\n");
        superblock[13] = 8;
        superblock[14] = 8;
        superblock[16..18].copy_from_slice(&4u16.to_le_bytes());
        superblock[18..20].copy_from_slice(&16u16.to_le_bytes());
        superblock[32..40].copy_from_slice(&u64::MAX.to_le_bytes());
        superblock[48..56].copy_from_slice(&u64::MAX.to_le_bytes());
        superblock[56..64].copy_from_slice(&0u64.to_le_bytes());
        superblock[72..76].copy_from_slice(&1u32.to_le_bytes());
        b.put(&superblock);
        // Patch root entry (object header, btree, heap) via labels.
        b.patches.push((64, "root_oh".to_string()));
        b.patches.push((80, "root_tree".to_string()));
        b.patches.push((88, "root_heap".to_string()));

        b.write_group("root", "dataset1", "dataset1_oh", Some("dataset1_tree"), Some("dataset1_heap"));
        b.write_group("dataset1", "data1", "data1_oh", Some("data1_tree"), Some("data1_heap"));
        b.write_group("data1", "data", "data_oh", None, None);
        b.write_data(width, height, classes, chunked, chunk_cols, chunk_rows, compress, bomb);
        b.finish()
    }

    #[test]
    fn parses_chunked_zlib_fixture() {
        let bytes = build_hdf5(5, 3, &TEST_CLASSES, true, 5, 3, true, false);
        let grid = parse_hymecng(&bytes).expect("synthetic HDF5 parses");
        assert_eq!((grid.width, grid.height), (5, 3));
        assert_eq!(grid.classes, TEST_CLASSES);
    }

    #[test]
    fn parses_multi_chunk_fixture_and_copies_offsets() {
        // 5x3 with 4x2 chunks = 4 chunks including clipped edge chunks.
        let bytes = build_hdf5(5, 3, &TEST_CLASSES, true, 4, 2, true, false);
        let grid = parse_hymecng(&bytes).expect("multi-chunk HDF5 parses");
        assert_eq!((grid.width, grid.height), (5, 3));
        assert_eq!(grid.classes, TEST_CLASSES);
    }

    #[test]
    fn parses_contiguous_fixture() {
        let bytes = build_hdf5(5, 3, &TEST_CLASSES, false, 5, 3, false, false);
        let grid = parse_hymecng(&bytes).expect("contiguous HDF5 parses");
        assert_eq!(grid.classes, TEST_CLASSES);
    }

    #[test]
    fn rejects_truncated_corrupt_and_zip_bomb_files() {
        let bytes = build_hdf5(5, 3, &TEST_CLASSES, true, 5, 3, true, false);
        assert!(parse_hymecng(&bytes[..bytes.len() / 2]).is_err());
        assert!(parse_hymecng(b"").is_err());
        assert!(parse_hymecng(b"not hdf5").is_err());
        let mut corrupt = bytes.clone();
        corrupt[0] = 0;
        assert!(parse_hymecng(&corrupt).is_err());

        let bomb = build_hdf5(4, 4, &[0u8; 16], true, 4, 4, true, true);
        let error = parse_hymecng(&bomb).expect_err("zip bomb must be rejected");
        assert!(error.contains("exceeds limit") || error.contains("size mismatch"), "{error}");

        // A corrupt u64 offset must return an error instead of panicking.
        let mut huge_addr = build_hdf5(5, 3, &TEST_CLASSES, false, 5, 3, false, false);
        huge_addr[64..72].copy_from_slice(&u64::MAX.to_le_bytes());
        huge_addr[72..76].copy_from_slice(&0u32.to_le_bytes());
        assert!(parse_hymecng(&huge_addr).is_err());
        let mut huge_btree = build_hdf5(5, 3, &TEST_CLASSES, false, 5, 3, false, false);
        huge_btree[80..88].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(parse_hymecng(&huge_btree).is_err());
    }

    #[test]
    fn rejects_total_chunk_work_above_cap() {
        let mut processed = 0usize;
        let mut chunks = 0;
        while account_chunk_bytes(&mut processed, 4096).is_ok() {
            chunks += 1;
            assert!(chunks <= MAX_DECOMPRESSED_BYTES / 4096);
        }
        assert_eq!(processed, MAX_DECOMPRESSED_BYTES);
        let error = account_chunk_bytes(&mut processed, 1).unwrap_err();
        assert!(error.contains("exceeds limit"), "{error}");
    }

    #[test]
    fn class_colors_cover_all_hydrometeor_classes() {
        assert_eq!(class_rgba(0), [0, 0, 0, 0]);
        assert_eq!(class_rgba(254), [0, 0, 0, 0]);
        assert_eq!(class_rgba(255), [0, 0, 0, 0]);
        assert_eq!(class_rgba(1), [0x94, 0xA3, 0xB8, 150]);
        assert_eq!(class_rgba(2), [0x7D, 0xD3, 0xFC, 200]);
        assert_eq!(class_rgba(3), [0x25, 0x63, 0xEB, 215]);
        assert_eq!(class_rgba(4), [0xF4, 0x72, 0xB6, 230]);
        assert_eq!(class_rgba(5), [0xDB, 0x27, 0x77, 240]);
        assert_eq!(class_rgba(6), [0x14, 0xB8, 0xA6, 220]);
        assert_eq!(class_rgba(7), [0xA7, 0x8B, 0xFA, 220]);
        assert_eq!(class_rgba(8), [0xF5, 0x9E, 0x0B, 230]);
        assert_eq!(class_rgba(9), [0xEF, 0x44, 0x44, 240]);
        assert_eq!(class_rgba(10), [0x99, 0x1B, 0x1B, 250]);
        assert_eq!(class_rgba(11), [0, 0, 0, 0]);
    }

    #[test]
    fn de1200_projection_corners_match_dwd_grid() {
        let (ul_x, ul_y) = crate::radar::full_pixel(55.8621, 1.4633);
        assert!((ul_x - (-0.5)).abs() < 0.05, "UL x={ul_x}");
        assert!((ul_y - (-0.5)).abs() < 0.05, "UL y={ul_y}");
        let (lr_x, lr_y) = crate::radar::full_pixel(45.6846, 16.5809);
        assert!((lr_x - 1099.5).abs() < 0.05, "LR x={lr_x}");
        assert!((lr_y - 1199.5).abs() < 0.05, "LR y={lr_y}");
    }

    #[test]
    fn render_overlay_samples_nearest_class_and_rejects_future_slots() {
        let grid = HymecGrid {
            width: 1100,
            height: 1200,
            classes: vec![3; 1100 * 1200],
        };
        let image = render_overlay(&grid, 52.52, 13.405, 100_000.0, 32);
        assert_eq!((image.width, image.height), (32, 32));
        assert!(image.rgba.as_chunks::<4>().0.contains(&[0x25, 0x63, 0xEB, 215]));

        let future = (Utc::now() + Duration::hours(2)).to_rfc3339();
        assert!(fetch_for_timestamp(52.52, 13.405, 100_000.0, Some(&future), 32)
            .expect("future slot is not an error")
            .is_none());
        let next_slot = (Utc::now() + Duration::minutes(3)).to_rfc3339();
        assert!(fetch_for_timestamp(52.52, 13.405, 100_000.0, Some(&next_slot), 32)
            .expect("next nowcast slot is not an error")
            .is_none());
        // Non-DWD coordinates are ignored before any network request.
        assert!(fetch_for_timestamp(48.8566, 2.3522, 100_000.0, None, 32)
            .expect("non-DWD is not an error")
            .is_none());
    }

    #[test]
    fn render_overlay_keeps_north_at_the_top() {
        let (_, center_row) = crate::radar::full_pixel(52.0, 10.0);
        let split = center_row.round() as usize;
        let mut classes = vec![2u8; 1100 * 1200];
        for row in 0..split {
            classes[row * 1100..(row + 1) * 1100].fill(3);
        }
        let grid = HymecGrid { width: 1100, height: 1200, classes };
        let image = render_overlay(&grid, 52.0, 10.0, 100_000.0, 16);
        let pixel = |x: usize, y: usize| &image.rgba[(y * 16 + x) * 4..][..4];
        assert_eq!(pixel(8, 3), class_rgba(3), "north half belongs at the top");
        assert_eq!(pixel(8, 12), class_rgba(2), "south half belongs at the bottom");
    }

    #[test]
    fn rounded_filenames_follow_five_minute_grid() {
        let ts = DateTime::parse_from_rfc3339("2026-12-28T15:47:31Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(
            rounded_filename(ts),
            "composite_HymecNG_20261228_1545_000-hd5"
        );
    }

    #[test]
    fn cache_evicts_lru_entries_past_the_cap() {
        let make = |value: u8| Arc::new(HymecGrid {
            width: 1,
            height: 1,
            classes: vec![value],
        });
        for index in 0..CACHE_MAX_ENTRIES {
            cache_put(format!("test-lru-{index}"), make(index as u8));
        }
        // Touch the oldest entry so it becomes most recently used.
        assert!(cache_get("test-lru-0").is_some());
        cache_put(format!("test-lru-{CACHE_MAX_ENTRIES}"), make(99));
        assert!(cache_get("test-lru-0").is_some(), "recently used entry stays");
        assert!(cache_get("test-lru-1").is_none(), "oldest untouched entry is evicted");
        assert!(cache_get(&format!("test-lru-{CACHE_MAX_ENTRIES}")).is_some());
    }
}
