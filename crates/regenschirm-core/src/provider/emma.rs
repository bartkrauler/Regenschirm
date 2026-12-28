//! Offline EMMA_ID region outlines for MeteoAlarm warning feeds (CC BY 4.0).
//!
//! Generated from MeteoAlarm's `MeteoAlarm_Geocodes_2026_11_13.json`
//! (Redistribution Hub, meteoalarm.org). The unmodified region outlines are
//! kept for point lookup (fixed point at 1/4000 degree, ~28 m); a simplified
//! copy (Douglas-Peucker 0.008 degrees) drives map rendering.
//! The unmodified source archive lives in `crates/regenschirm-core/data/`
//! (shipped in the repository and GitHub's release source archives, not as
//! an app package) to satisfy the MeteoAlarm terms.
//! The table is packed as one gzip chunk per country with a small index so
//! each country is decoded only when a lookup needs it.
//! Only the countries whose warnings come from MeteoAlarm are included;
//! DE, SE, NO, FI, IE and PL have their own national warning providers.
//! AT is included as nine state-level regions (AT01-AT09) grouped from its
//! district outlines, used only to route provincial avalanche-service links.
//!
//! Packed format (`emma_regions.bin`, version 4): `EMMA` magic, u16 version,
//! u16 country count, then per country a 10-byte index entry (2-byte ISO,
//! u32 offset, u32 length) pointing at a gzip stream. A country chunk holds
//! a region count; per region a length-prefixed code, i32 origin lat/lon and
//! two polygon lists (exact then simplified), each starting with a u16
//! polygon count and using i16 point deltas from the previous point.
//! `Region::bbox` is `(min_lat, max_lat, min_lon, max_lon)`,
//! unlike `geo_regions::Region::bbox` (`min_lat, min_lon, max_lat, max_lon`).
//!
//! shortcut: region codes added by MeteoAlarm after 2026-11-13 are unknown
//! until `emma_regions.bin` is regenerated; those warnings are skipped rather
//! than shown country-wide.

use std::collections::HashMap;
use std::io::Read;
use std::sync::{Mutex, OnceLock};

const DATA: &[u8] = include_bytes!("emma_regions.bin");
const VERSION: u16 = 4;
const SCALE: f64 = 4000.0;
/// Coastal fallback radius for points just outside coarse region outlines;
/// sea zones (8xx codes) are never picked by this fallback.
const COAST_FALLBACK_KM: f64 = 5.0;
const KM_PER_DEG_LAT: f64 = 111.32;
const EMPTY_REGIONS: &[Region] = &[];

pub(crate) struct Region {
    pub code: String,
    pub country: [u8; 2],
    /// `(min_lat, max_lat, min_lon, max_lon)`.
    pub bbox: (f64, f64, f64, f64),
    /// Simplified polygons for map rendering.
    pub polys: Vec<Vec<Vec<(f64, f64)>>>,
    /// Unmodified polygons for point lookup; each polygon is an outer ring
    /// followed by its holes.
    pub exact_polys: Vec<Vec<Vec<(f64, f64)>>>,
}

impl Region {
    /// Coastal and sea zones use 8xx codes (e.g. NL804 Texel, LV801 Gulf of
    /// Riga); they are never picked as a coastline fallback for a land point.
    fn is_sea(&self) -> bool {
        self.code.as_bytes().get(2) == Some(&b'8')
    }
}

struct CountryChunk {
    iso: [u8; 2],
    offset: usize,
    len: usize,
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        let slice = self.data.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u16(&mut self) -> Option<u16> {
        let b = self.take(2)?;
        Some(u16::from_le_bytes([b[0], b[1]]))
    }

    fn i16(&mut self) -> Option<i16> {
        let b = self.take(2)?;
        Some(i16::from_le_bytes([b[0], b[1]]))
    }

    fn i32(&mut self) -> Option<i32> {
        let b = self.take(4)?;
        Some(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

/// Parse the top-level index: magic, version, then 10-byte entries of
/// 2-byte ISO, u32 offset and u32 length with bounds validation.
fn parse_index(data: &[u8]) -> Option<Vec<CountryChunk>> {
    if data.get(0..4)? != b"EMMA" {
        return None;
    }
    if u16::from_le_bytes(data.get(4..6)?.try_into().ok()?) != VERSION {
        return None;
    }
    let count = u16::from_le_bytes(data.get(6..8)?.try_into().ok()?) as usize;
    let mut pos = 8;
    let mut chunks = Vec::with_capacity(count);
    for _ in 0..count {
        let iso: [u8; 2] = data.get(pos..pos + 2)?.try_into().ok()?;
        let offset = u32::from_le_bytes(data.get(pos + 2..pos + 6)?.try_into().ok()?) as usize;
        let len = u32::from_le_bytes(data.get(pos + 6..pos + 10)?.try_into().ok()?) as usize;
        if offset.checked_add(len)? > data.len() {
            return None;
        }
        chunks.push(CountryChunk { iso, offset, len });
        pos += 10;
    }
    Some(chunks)
}

/// Lazily parsed index, cached process-wide; a corrupt index yields an
/// empty list so lookups simply miss instead of panicking.
fn country_chunks() -> &'static [CountryChunk] {
    static CHUNKS: OnceLock<Vec<CountryChunk>> = OnceLock::new();
    CHUNKS.get_or_init(|| parse_index(DATA).unwrap_or_default())
}

/// Read a polygon list: u16 polygon count; each polygon has a u16 ring
/// count; each ring has a u16 point count followed by cumulative i16 lat/lon
/// deltas relative to the previous point (starting from 0, scaled by `SCALE`
/// and offset by the region origin).
fn read_polys(
    cur: &mut Cursor, origin_lat: i32, origin_lon: i32,
) -> Option<Vec<Vec<Vec<(f64, f64)>>>> {
    let poly_count = cur.u16()?;
    let mut polys = Vec::with_capacity(poly_count as usize);
    for _ in 0..poly_count {
        let ring_count = cur.u16()?;
        let mut rings = Vec::with_capacity(ring_count as usize);
        for _ in 0..ring_count {
            let point_count = cur.u16()?;
            let mut ring = Vec::with_capacity(point_count as usize);
            let mut prev_lat: i16 = 0;
            let mut prev_lon: i16 = 0;
            for _ in 0..point_count {
                let dlat = cur.i16()?;
                let dlon = cur.i16()?;
                prev_lat = prev_lat.wrapping_add(dlat);
                prev_lon = prev_lon.wrapping_add(dlon);
                let lat = f64::from(origin_lat + i32::from(prev_lat)) / SCALE;
                let lon = f64::from(origin_lon + i32::from(prev_lon)) / SCALE;
                ring.push((lat, lon));
            }
            rings.push(ring);
        }
        polys.push(rings);
    }
    Some(polys)
}

/// Decode one decompressed country chunk: u16 region count; per region a
/// length-prefixed code, i32 origin lat/lon, then the exact polygon list and
/// the simplified polygon list. The bbox is derived from exact polygons, and
/// truncated/trailing data rejects the whole chunk.
fn parse_country(data: &[u8], country: [u8; 2]) -> Option<Vec<Region>> {
    let mut cur = Cursor { data, pos: 0 };
    let count = cur.u16()?;
    let mut out = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let code_len = cur.u8()?;
        let code = std::str::from_utf8(cur.take(code_len as usize)?).ok()?;
        let origin_lat = cur.i32()?;
        let origin_lon = cur.i32()?;
        let exact_polys = read_polys(&mut cur, origin_lat, origin_lon)?;
        let polys = read_polys(&mut cur, origin_lat, origin_lon)?;
        let (mut min_lat, mut max_lat) = (f64::INFINITY, f64::NEG_INFINITY);
        let (mut min_lon, mut max_lon) = (f64::INFINITY, f64::NEG_INFINITY);
        for &(lat, lon) in exact_polys.iter().flat_map(|poly| poly.iter().flatten()) {
            min_lat = min_lat.min(lat);
            max_lat = max_lat.max(lat);
            min_lon = min_lon.min(lon);
            max_lon = max_lon.max(lon);
        }
        if !min_lat.is_finite() {
            return None;
        }
        out.push(Region {
            code: code.to_string(),
            country,
            bbox: (min_lat, max_lat, min_lon, max_lon),
            polys,
            exact_polys,
        });
    }
    if cur.pos != data.len() {
        return None;
    }
    Some(out)
}

/// Decode and cache the gzip chunk for one ISO country on first use. The
/// parsed regions are leaked for a `'static` slice; missing or corrupt
/// chunks return an empty slice.
fn load_country(iso: [u8; 2]) -> &'static [Region] {
    static LOADED: OnceLock<Mutex<HashMap<[u8; 2], &'static [Region]>>> = OnceLock::new();
    let loaded = LOADED.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = loaded.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(regions) = guard.get(&iso) {
        return *regions;
    }
    let Some(chunk) = country_chunks().iter().find(|chunk| chunk.iso == iso) else {
        return EMPTY_REGIONS;
    };
    let compressed = &DATA[chunk.offset..chunk.offset + chunk.len];
    let mut decoder = flate2::read::GzDecoder::new(compressed);
    let mut raw = Vec::new();
    if decoder.read_to_end(&mut raw).is_err() {
        return EMPTY_REGIONS;
    }
    let regions: &'static [Region] =
        Box::leak(parse_country(&raw, iso).unwrap_or_default().into_boxed_slice());
    guard.insert(iso, regions);
    regions
}

/// Look up one EMMA region by full code; the first two characters select
/// the lazily loaded country chunk. Returns `None` for unknown codes.
pub(crate) fn region(code: &str) -> Option<&'static Region> {
    let iso: [u8; 2] = code.as_bytes().get(..2)?.try_into().ok()?;
    load_country(iso).iter().find(|region| region.code == code)
}

/// Bbox prefilter with `pad` degrees of latitude; longitude padding expands
/// by 1/cos(lat) so the same ground radius applies at high latitudes.
fn in_bbox(region: &Region, lat: f64, lon: f64, pad: f64) -> bool {
    let (min_lat, max_lat, min_lon, max_lon) = region.bbox;
    let pad_lon = pad / lat.to_radians().cos().abs().max(0.1);
    (min_lat - pad..=max_lat + pad).contains(&lat)
        && (min_lon - pad_lon..=max_lon + pad_lon).contains(&lon)
}

fn inside_poly(lat: f64, lon: f64, rings: &[Vec<(f64, f64)>]) -> bool {
    // Even-odd across every ring of one polygon handles holes and separate
    // outer rings alike.
    rings
        .iter()
        .filter(|ring| crate::storms::point_in_ring(lat, lon, ring))
        .count()
        % 2
        == 1
}

fn region_contains(region: &Region, lat: f64, lon: f64) -> bool {
    region.exact_polys.iter().any(|rings| inside_poly(lat, lon, rings))
}

/// EMMA_ID region codes whose unmodified polygon contains `(lat, lon)`,
/// without the coastal fallback.
pub(crate) fn exact_codes_for_point(iso: &str, lat: f64, lon: f64) -> Vec<&'static str> {
    let Ok(country) = <[u8; 2]>::try_from(iso.as_bytes()) else {
        return Vec::new();
    };
    load_country(country)
        .iter()
        .filter(|region| in_bbox(region, lat, lon, 0.0))
        .filter(|region| region_contains(region, lat, lon))
        .map(|region| region.code.as_str())
        .collect()
}

/// EMMA_ID region codes of country `iso` containing `(lat, lon)`.
///
/// Exact matches return every region whose unmodified polygon contains the
/// point (overlapping land/sea zones can both match if the source polygons
/// overlap). When none match, a point just outside a coarse coastline takes
/// the nearest non-sea land region within 5 km, so coastal cities keep their
/// region while sea zones are never invented for land points.
pub(crate) fn codes_for_point(iso: &str, lat: f64, lon: f64) -> Vec<&'static str> {
    let exact = exact_codes_for_point(iso, lat, lon);
    if !exact.is_empty() {
        return exact;
    }
    let Ok(country) = <[u8; 2]>::try_from(iso.as_bytes()) else {
        return Vec::new();
    };
    let regions = load_country(country);
    let pad = COAST_FALLBACK_KM / KM_PER_DEG_LAT;
    let mut best: Option<(&'static str, f64)> = None;
    for region in regions
        .iter()
        .filter(|region| !region.is_sea() && in_bbox(region, lat, lon, pad))
    {
        let distance = region
            .exact_polys
            .iter()
            .flatten()
            .map(|ring| crate::provider::geo::ring_distance_km(lat, lon, ring))
            .fold(f64::INFINITY, f64::min);
        if distance <= COAST_FALLBACK_KM && best.is_none_or(|(_, best_km)| distance < best_km) {
            best = Some((region.code.as_str(), distance));
        }
    }
    best.map(|(code, _)| vec![code]).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_land_regions_for_major_cities() {
        assert!(codes_for_point("IT", 41.9028, 12.4964).contains(&"IT012"), "Rome -> Lazio");
        // Toscana has a separate island polygon (Elba) and mainland polygon;
        // both must match.
        assert!(codes_for_point("IT", 43.7696, 11.2558).contains(&"IT009"), "Florence -> Toscana");
        assert!(codes_for_point("IT", 42.8136, 10.3278).contains(&"IT009"), "Portoferraio -> Toscana");
        assert!(codes_for_point("FR", 48.8566, 2.3522).iter().any(|c| c.starts_with("FR")));
        assert!(codes_for_point("DK", 55.6761, 12.5683).contains(&"DK008"), "Copenhagen");
        assert!(codes_for_point("NL", 52.3676, 4.9041).contains(&"NL011"), "Amsterdam");
        assert!(codes_for_point("ES", 40.4168, -3.7038).iter().any(|c| c.starts_with("ES")));
        // Sali sits on the coast of Dugi Otok: the original land region
        // HR023 must win over the overlapping sea zone HR804.
        let sali = codes_for_point("HR", 43.937, 15.165);
        assert!(sali.contains(&"HR023"), "Sali -> Zadarska: {sali:?}");
        assert!(!sali.contains(&"HR804"), "Sali must not get the sea zone: {sali:?}");
        // Dubrovnik is inside the HR806 outer ring but outside a small hole
        // in the original source; only HR029 applies.
        let dubrovnik = codes_for_point("HR", 42.627640, 18.120152);
        assert!(dubrovnik.contains(&"HR029"), "Dubrovnik -> Dubrovacko-neretvanska: {dubrovnik:?}");
        assert!(!dubrovnik.contains(&"HR806"), "Dubrovnik must not get the sea zone: {dubrovnik:?}");
    }

    #[test]
    fn coastal_fallback_keeps_land_regions_and_skips_sea_zones() {
        // Reykjavik sits 3.2 km outside the coarse IS001 outline.
        assert!(codes_for_point("IS", 64.1466, -21.9426).contains(&"IS001"));
        // Gerpir is 2.8 km outside IS009 at 65°N; longitude padding must
        // shrink with latitude so the bounding-box prefilter does not drop it.
        assert!(codes_for_point("IS", 65.076, -13.450).contains(&"IS009"));
        // Ajaccio sits 0.3 km outside Corse-du-Sud.
        assert!(codes_for_point("FR", 41.9192, 8.7386).contains(&"FR090"));
        // Riga has no land EMMA region in the table (Latvia's land warnings
        // carry inline polygons); sea zones must not be used as a fallback.
        assert!(codes_for_point("LV", 56.9496, 24.1052).is_empty());
        // Far outside Europe matches nothing.
        assert!(codes_for_point("IT", 35.68, 139.69).is_empty());
        assert!(codes_for_point("AT", 47.2692, 11.4041).contains(&"AT07"));
        assert!(codes_for_point("AT", 46.729, 12.779).contains(&"AT02"));
        assert!(codes_for_point("AT", 47.067, 13.916).contains(&"AT06"));
        assert!(exact_codes_for_point("AT", 47.5709, 10.4530).contains(&"AT07"));
        assert!(exact_codes_for_point("AT", 47.6960, 13.0463).is_empty());
    }

    #[test]
    fn sea_zones_still_match_exactly() {
        // Texel island warning zone.
        assert!(codes_for_point("NL", 52.90, 4.70).contains(&"NL804"));
        assert!(region("IT012").is_some());
        assert!(region("ZZ999").is_none());
    }
}
