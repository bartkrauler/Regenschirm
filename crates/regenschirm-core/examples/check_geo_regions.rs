//! Verifies `src/provider/geo_regions.bin`: decode it through
//! `provider::geo_regions`, re-encode and compare byte for byte.
//!
//! Run: `cargo run -p regenschirm-core --example check_geo_regions`
//!
//! The file is generated data. The one-time conversion from the readable
//! tables is reproducible from the pre-Batch-2 commit in git history.
//! Format: `GEO1` header, section table, entries with code, optional name,
//! i32 bounding box and rings of i32 origin plus i16 deltas in
//! 1/100000 degree (~1 m); long segments start a new chunk.

use regenschirm_core::provider::geo_regions::{self, Region};
use std::path::PathBuf;

const MAGIC: &[u8; 4] = b"GEO1";
const VERSION: u16 = 1;
const SECTION_COUNT: u16 = 5;
const HEADER_LEN: usize = 8 + SECTION_COUNT as usize * 9;
const SCALE: f64 = 100000.0;

fn main() -> Result<(), String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/provider/geo_regions.bin");
    let packed = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let tables = [
        geo_regions::countries(),
        geo_regions::eu_countries(),
        geo_regions::pl_divisions(),
        geo_regions::ie_counties(),
        geo_regions::cap_countries(),
    ];

    let mut data = vec![0u8; HEADER_LEN];
    let mut sections = Vec::new();
    for table in tables {
        let offset = data.len();
        encode_section(&mut data, table)?;
        sections.push((offset, data.len() - offset));
    }
    data[..4].copy_from_slice(MAGIC);
    data[4..6].copy_from_slice(&VERSION.to_le_bytes());
    data[6..8].copy_from_slice(&SECTION_COUNT.to_le_bytes());
    for (kind, (offset, len)) in sections.iter().enumerate() {
        let at = 8 + kind * 9;
        data[at] = kind as u8;
        data[at + 1..at + 5].copy_from_slice(&(*offset as u32).to_le_bytes());
        data[at + 5..at + 9].copy_from_slice(&(*len as u32).to_le_bytes());
    }

    if data != packed {
        return Err(format!(
            "{} does not round-trip ({} vs {} bytes)",
            path.display(),
            data.len(),
            packed.len()
        ));
    }
    println!(
        "{}: OK ({} bytes, {} regions)",
        path.display(),
        packed.len(),
        tables.iter().map(|table| table.len()).sum::<usize>()
    );
    Ok(())
}

fn fixed(degrees: f64) -> i32 {
    (degrees * SCALE).round() as i32
}

fn encode_section(out: &mut Vec<u8>, regions: &[Region]) -> Result<(), String> {
    out.extend(u16::try_from(regions.len()).map_err(|_| "too many entries")?.to_le_bytes());
    for region in regions {
        for part in [region.code.as_str(), region.name.as_str()] {
            out.push(u8::try_from(part.len()).map_err(|_| "code/name too long")?);
            out.extend(part.as_bytes());
        }
        for value in [region.bbox.0, region.bbox.1, region.bbox.2, region.bbox.3] {
            out.extend(fixed(value).to_le_bytes());
        }
        out.extend(u16::try_from(region.rings.len()).map_err(|_| "too many rings")?.to_le_bytes());
        for ring in &region.rings {
            let chunks = ring_chunks(ring)?;
            out.extend(u16::try_from(chunks.len()).map_err(|_| "too many chunks")?.to_le_bytes());
            for (origin, deltas) in chunks {
                out.extend(
                    u16::try_from(deltas.len() + 1).map_err(|_| "chunk too long")?.to_le_bytes(),
                );
                out.extend(origin.0.to_le_bytes());
                out.extend(origin.1.to_le_bytes());
                for (dlat, dlon) in deltas {
                    out.extend(dlat.to_le_bytes());
                    out.extend(dlon.to_le_bytes());
                }
            }
        }
    }
    Ok(())
}

type RingChunk = ((i32, i32), Vec<(i16, i16)>);

fn ring_chunks(ring: &[(f64, f64)]) -> Result<Vec<RingChunk>, String> {
    let mut chunks = Vec::new();
    let mut origin = (fixed(ring[0].0), fixed(ring[0].1));
    let mut prev = origin;
    let mut deltas: Vec<(i16, i16)> = Vec::new();
    for &(lat, lon) in &ring[1..] {
        let target = (fixed(lat), fixed(lon));
        let (dlat, dlon) = (target.0 - prev.0, target.1 - prev.1);
        let fits = i16::try_from(dlat).is_ok() && i16::try_from(dlon).is_ok();
        if !fits || deltas.len() >= u16::MAX as usize - 1 {
            chunks.push((origin, deltas));
            origin = target;
            deltas = Vec::new();
        } else {
            deltas.push((
                i16::try_from(dlat).map_err(|_| "lat delta")?,
                i16::try_from(dlon).map_err(|_| "lon delta")?,
            ));
        }
        prev = target;
    }
    chunks.push((origin, deltas));
    Ok(chunks)
}
