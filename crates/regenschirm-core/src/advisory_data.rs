//! Official advisory coverage data used by `external_advisories`.
//!
//! Packed gzip data generated from:
//! - SLF warning regions (Switzerland/Liechtenstein, CC BY 4.0)
//! - EAWS avalanche micro-regions (AT, DE-BY, IT-32; CC0)
//! - BSH WaterLevelForecast gauges (CC BY 4.0)
//! - OpenStreetMap coastlines and national borders (ODbL)
//!
//! Format: gzip of `ADV1`, u16 version, u16 region count, then per region a
//! u8 service id, u16 polygon count, and per polygon a u16 ring count and
//! per ring a u16 point count of `(i32 lat, i32 lon)` in 1/100000 degrees.
//! Then u16 coastline line count (each u16 point count + points), u16 gauge
//! count (u8 region + point), and u16 country count (u8 code, u16 polygon
//! count, polygons in the same ring format).

use crate::storms::point_in_ring;
use std::io::Read;
use std::sync::OnceLock;

const DATA: &[u8] = include_bytes!("advisory_data.bin");
const SCALE: f64 = 100000.0;
const GAUGE_KM: f64 = 10.0;
const COAST_KM: f64 = 8.0;

pub(crate) const COAST_NORTH_SEA: u8 = 0;

pub(crate) const COUNTRY_AT: u8 = 0;
pub(crate) const COUNTRY_CH: u8 = 1;
pub(crate) const COUNTRY_IT: u8 = 2;
pub(crate) const COUNTRY_DE: u8 = 3;
pub(crate) const COUNTRY_LI: u8 = 5;

pub(crate) struct Poly {
    /// `(min_lat, max_lat, min_lon, max_lon)`.
    pub(crate) bbox: (f64, f64, f64, f64),
    rings: Vec<Vec<(f64, f64)>>,
}

struct Region {
    service: u8,
    polys: Vec<Poly>,
}

struct Line {
    bbox: (f64, f64, f64, f64),
    points: Vec<(f64, f64)>,
}

struct Gauge {
    region: u8,
    lat: f64,
    lon: f64,
}

struct Country {
    code: u8,
    bbox: (f64, f64, f64, f64),
    polys: Vec<Poly>,
}

#[derive(Default)]
struct Data {
    regions: Vec<Region>,
    coastline: Vec<Line>,
    gauges: Vec<Gauge>,
    countries: Vec<Country>,
}


pub(crate) struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub(crate) fn pos(&self) -> usize {
        self.pos
    }

    pub(crate) fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        let slice = self.data.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    pub(crate) fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    pub(crate) fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    pub(crate) fn i32(&mut self) -> Option<i32> {
        Some(i32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
}

fn read_point(cur: &mut Cursor) -> Option<(f64, f64)> {
    let lat = f64::from(cur.i32()?) / SCALE;
    let lon = f64::from(cur.i32()?) / SCALE;
    Some((lat, lon))
}

pub(crate) fn read_ring(cur: &mut Cursor) -> Option<Vec<(f64, f64)>> {
    let n = cur.u16()? as usize;
    let mut ring = Vec::with_capacity(n);
    for _ in 0..n {
        ring.push(read_point(cur)?);
    }
    Some(ring)
}

fn point_bbox(points: impl Iterator<Item = (f64, f64)>) -> (f64, f64, f64, f64) {
    let mut bbox = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
    for (lat, lon) in points {
        bbox.0 = bbox.0.min(lat);
        bbox.1 = bbox.1.max(lat);
        bbox.2 = bbox.2.min(lon);
        bbox.3 = bbox.3.max(lon);
    }
    bbox
}

pub(crate) fn poly_from_rings(rings: Vec<Vec<(f64, f64)>>) -> Poly {
    let bbox = point_bbox(rings.iter().flatten().copied());
    Poly { bbox, rings }
}

fn parse(raw: &[u8]) -> Option<Data> {
    let mut cur = Cursor::new(raw);
    if cur.take(4)? != b"ADV1" || cur.u16()? != 1 {
        return None;
    }
    let region_count = cur.u16()? as usize;
    let mut regions = Vec::with_capacity(region_count);
    for _ in 0..region_count {
        let service = cur.u8()?;
        let poly_count = cur.u16()? as usize;
        let mut polys = Vec::with_capacity(poly_count);
        for _ in 0..poly_count {
            let ring_count = cur.u16()? as usize;
            let mut rings = Vec::with_capacity(ring_count);
            for _ in 0..ring_count {
                rings.push(read_ring(&mut cur)?);
            }
            polys.push(poly_from_rings(rings));
        }
        regions.push(Region { service, polys });
    }
    let line_count = cur.u16()? as usize;
    let mut coastline = Vec::with_capacity(line_count);
    for _ in 0..line_count {
        let points = read_ring(&mut cur)?;
        let bbox = point_bbox(points.iter().copied());
        coastline.push(Line { bbox, points });
    }
    let gauge_count = cur.u16()? as usize;
    let mut gauges = Vec::with_capacity(gauge_count);
    for _ in 0..gauge_count {
        let region = cur.u8()?;
        let (lat, lon) = read_point(&mut cur)?;
        gauges.push(Gauge { region, lat, lon });
    }
    let country_count = cur.u16()? as usize;
    let mut countries = Vec::with_capacity(country_count);
    for _ in 0..country_count {
        let code = cur.u8()?;
        let poly_count = cur.u16()? as usize;
        let mut polys = Vec::with_capacity(poly_count);
        for _ in 0..poly_count {
            let ring_count = cur.u16()? as usize;
            let mut rings = Vec::with_capacity(ring_count);
            for _ in 0..ring_count {
                rings.push(read_ring(&mut cur)?);
            }
            polys.push(poly_from_rings(rings));
        }
        let bbox = point_bbox(polys.iter().map(|p| p.bbox).flat_map(|b| [(b.0, b.2), (b.1, b.3)]));
        countries.push(Country { code, bbox, polys });
    }
    if cur.pos() != raw.len() {
        return None;
    }
    Some(Data { regions, coastline, gauges, countries })
}

fn load() -> &'static Data {
    static LOADED: OnceLock<Data> = OnceLock::new();
    LOADED.get_or_init(|| {
        let mut raw = Vec::new();
        let mut decoder = flate2::read::GzDecoder::new(DATA);
        if decoder.read_to_end(&mut raw).is_err() {
            return Data::default();
        }
        parse(&raw).unwrap_or_default()
    })
}

pub(crate) fn in_bbox(bbox: (f64, f64, f64, f64), lat: f64, lon: f64, pad_lat: f64, pad_lon: f64) -> bool {
    (bbox.0 - pad_lat..=bbox.1 + pad_lat).contains(&lat)
        && (bbox.2 - pad_lon..=bbox.3 + pad_lon).contains(&lon)
}

pub(crate) fn in_poly(poly: &Poly, lat: f64, lon: f64) -> bool {
    if !in_bbox(poly.bbox, lat, lon, 0.0, 0.0) {
        return false;
    }
    poly.rings
        .iter()
        .filter(|ring| point_in_ring(lat, lon, ring))
        .count()
        % 2
        == 1
}

/// OSM country code (see `COUNTRY_*`) containing the point.
pub(crate) fn country(lat: f64, lon: f64) -> Option<u8> {
    let data = load();
    for country in &data.countries {
        if !in_bbox(country.bbox, lat, lon, 0.0, 0.0) {
            continue;
        }
        if country.polys.iter().any(|poly| in_poly(poly, lat, lon)) {
            return Some(country.code);
        }
    }
    None
}

fn service_country_ok(service: u8, country: Option<u8>) -> bool {
    match service {
        0 => matches!(country, Some(COUNTRY_CH | COUNTRY_LI)),
        1 => country == Some(COUNTRY_DE),
        2 => country == Some(COUNTRY_IT),
        3..=9 => country == Some(COUNTRY_AT),
        _ => false,
    }
}

fn slf_border_patch(lat: f64, lon: f64) -> bool {
    ((45.866..=45.872).contains(&lat) && (8.937..=8.941).contains(&lon))
        || ((46.102..=46.107).contains(&lat) && (8.754..=8.760).contains(&lon))
}

/// Avalanche service id for the official warning region containing the point.
pub(crate) fn avalanche_service(lat: f64, lon: f64) -> Option<u8> {
    let country = country(lat, lon);
    if matches!(country, Some(COUNTRY_CH | COUNTRY_LI)) && slf_border_patch(lat, lon) {
        return Some(0);
    }
    let data = load();
    for region in &data.regions {
        if !service_country_ok(region.service, country) {
            continue;
        }
        if region.polys.iter().any(|poly| in_poly(poly, lat, lon)) {
            return Some(region.service);
        }
    }
    None
}

pub(crate) fn dist_km(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let dy = (lat1 - lat2) * 111.32;
    let dx = (lon1 - lon2) * 111.32 * ((lat1 + lat2) * 0.5).to_radians().cos();
    dx.hypot(dy)
}

fn coast_distance_km(lat: f64, lon: f64, lines: &[Line]) -> f64 {
    let mut best = f64::INFINITY;
    for line in lines {
        if !in_bbox(line.bbox, lat, lon, 0.2, 0.3) {
            continue;
        }
        for pair in line.points.windows(2) {
            let (ay, ax) = pair[0];
            let (by, bx) = pair[1];
            let (dx, dy) = (bx - ax, by - ay);
            let denom = dx * dx + dy * dy;
            let t = if denom <= f64::EPSILON {
                0.0
            } else {
                (((lon - ax) * dx + (lat - ay) * dy) / denom).clamp(0.0, 1.0)
            };
            let px = ax + t * dx;
            let py = ay + t * dy;
            let distance = dist_km(lat, lon, py, px);
            best = best.min(distance);
        }
    }
    best
}

/// BSH coast region for places on the German coast or tidal rivers.
pub(crate) fn bsh_region(lat: f64, lon: f64) -> Option<u8> {
    // Inland municipalities near Bremen that are not on the tidal Weser.
    if ((53.02..=53.08).contains(&lat) && (8.58..=8.70).contains(&lon))
        || ((53.00..=53.06).contains(&lat) && (8.70..=8.84).contains(&lon))
    {
        return None;
    }
    let data = load();
    match country(lat, lon) {
        Some(COUNTRY_DE) | None => {}
        Some(_) => return None,
    }
    let mut best: Option<(u8, f64)> = None;
    for gauge in &data.gauges {
        let distance = dist_km(lat, lon, gauge.lat, gauge.lon);
        if distance <= GAUGE_KM && best.is_none_or(|(_, best_km)| distance < best_km) {
            best = Some((gauge.region, distance));
        }
    }
    if let Some((region, _)) = best {
        return Some(region);
    }
    if coast_distance_km(lat, lon, &data.coastline) <= COAST_KM {
        let nearest = data
            .gauges
            .iter()
            .map(|g| (g.region, dist_km(lat, lon, g.lat, g.lon)))
            .min_by(|a, b| a.1.total_cmp(&b.1));
        return nearest.map(|(region, _)| region);
    }
    None
}
