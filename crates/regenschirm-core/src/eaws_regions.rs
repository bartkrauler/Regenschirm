//! Official EAWS avalanche micro-regions (CC0 1.0) used to look up the
//! regional bulletin for a coordinate without a network request.
//!
//! Packed gzip data generated from the EAWS `eaws-regions` GeoJSON files,
//! keeping only active features (`end_date` absent or null):
//! `CH`, `DE-BY`, `AT-02`..`AT-08`, `IT-32-BZ` and `IT-32-TN`.
//! Format: magic `EAW1`, u16 version 1, u16 region count, then per region a
//! u8 service id, u8 id length + UTF-8 region id, u16 polygon count and per
//! polygon a u16 ring count and per ring a u16 point count of `(i32 lat,
//! i32 lon)` at 1/100000 degrees.

use crate::advisory_data::{
    Cursor, Poly, dist_km, in_bbox, in_poly, poly_from_rings, read_ring,
};
use std::io::Read;
use std::sync::OnceLock;

const DATA: &[u8] = include_bytes!("eaws_regions.bin");
const BORDER_FALLBACK_KM: f64 = 5.0;

struct Region {
    service: u8,
    id: String,
    bbox: (f64, f64, f64, f64),
    centroid: (f64, f64),
    polys: Vec<Poly>,
}

#[derive(Default)]
struct Data {
    regions: Vec<Region>,
}

fn union_bbox(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
    (a.0.min(b.0), a.1.max(b.1), a.2.min(b.2), a.3.max(b.3))
}

fn parse(raw: &[u8]) -> Option<Data> {
    let mut cur = Cursor::new(raw);
    if cur.take(4)? != b"EAW1" || cur.u16()? != 1 {
        return None;
    }
    let region_count = cur.u16()? as usize;
    let mut regions = Vec::with_capacity(region_count);
    for _ in 0..region_count {
        let service = cur.u8()?;
        let id_len = cur.u8()? as usize;
        let id = std::str::from_utf8(cur.take(id_len)?).ok()?.to_string();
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
        if polys.is_empty() {
            return None;
        }
        let mut bbox = polys[0].bbox;
        for poly in &polys[1..] {
            bbox = union_bbox(bbox, poly.bbox);
        }
        let centroid = ((bbox.0 + bbox.1) * 0.5, (bbox.2 + bbox.3) * 0.5);
        regions.push(Region {
            service,
            id,
            bbox,
            centroid,
            polys,
        });
    }
    if cur.pos() != raw.len() {
        return None;
    }
    Some(Data { regions })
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

fn bbox_distance_km(bbox: (f64, f64, f64, f64), lat: f64, lon: f64) -> f64 {
    let dlat = (bbox.0 - lat).max(lat - bbox.1).max(0.0);
    let dlon = (bbox.2 - lon).max(lon - bbox.3).max(0.0);
    dist_km(lat, lon, lat + dlat, lon + dlon)
}

/// Official EAWS micro-region id for a service id and coordinate.
pub(crate) fn micro_region_for(service: u8, lat: f64, lon: f64) -> Option<&'static str> {
    if !lat.is_finite() || !lon.is_finite() {
        return None;
    }
    let data = load();
    for region in &data.regions {
        if region.service != service || !in_bbox(region.bbox, lat, lon, 0.0, 0.0) {
            continue;
        }
        if region.polys.iter().any(|poly| in_poly(poly, lat, lon)) {
            return Some(region.id.as_str());
        }
    }
    // Border patches (e.g. SLF near Chiasso) can sit just outside an edge;
    // only fall back when the packed service polygons confirm the service.
    if crate::advisory_data::avalanche_service(lat, lon) != Some(service) {
        return None;
    }
    let mut best: Option<(&Region, f64, f64)> = None;
    for region in &data.regions {
        if region.service != service {
            continue;
        }
        let bbox_km = bbox_distance_km(region.bbox, lat, lon);
        if bbox_km > BORDER_FALLBACK_KM {
            continue;
        }
        let centroid_km = dist_km(lat, lon, region.centroid.0, region.centroid.1);
        if best.is_none_or(|(_, best_bbox, best_centroid)| {
            (bbox_km, centroid_km) < (best_bbox, best_centroid)
        }) {
            best = Some((region, bbox_km, centroid_km));
        }
    }
    best.map(|(region, _, _)| region.id.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn micro_regions_cover_all_ten_alpine_services() {
        for (name, lat, lon, service, prefix) in [
            ("Zermatt", 46.0207, 7.7491, 0, "CH-"),
            ("Vaduz", 47.1410, 9.5210, 0, "CH-"),
            ("Garmisch", 47.4917, 11.0955, 1, "DE-BY-"),
            ("Meran", 46.6713, 11.1594, 2, "IT-32-BZ-"),
            ("Birnbaum", 46.729, 12.779, 3, "AT-02-"),
            ("Semmering", 47.633, 15.83, 4, "AT-03-"),
            ("Hallstatt", 47.5622, 13.6493, 5, "AT-04-"),
            ("Zell am See", 47.3233, 12.7967, 6, "AT-05-"),
            ("Schladming", 47.3923, 13.6889, 7, "AT-06-"),
            ("Innsbruck", 47.2692, 11.4041, 8, "AT-07-"),
            ("Bludenz", 47.1547, 9.8223, 9, "AT-08-"),
        ] {
            let region = micro_region_for(service, lat, lon)
                .unwrap_or_else(|| panic!("{name}: no micro-region"));
            assert!(region.starts_with(prefix), "{name}: got {region}");
        }
    }

    #[test]
    fn micro_regions_handle_border_patches_and_bad_inputs() {
        assert!(micro_region_for(0, 45.8320, 9.0312).is_some_and(|r| r.starts_with("CH-")));
        assert!(micro_region_for(0, 52.52, 13.405).is_none());
        assert!(micro_region_for(0, f64::NAN, 9.0).is_none());
        assert!(micro_region_for(99, 46.0207, 7.7491).is_none());
    }
}
