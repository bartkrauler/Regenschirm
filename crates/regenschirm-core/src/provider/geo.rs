//! Offline country resolution for the active weather provider.
//!
//! Natural Earth 1:50m country rings (public domain, packed in
//! `geo_regions.bin`) are checked first. A coarse coastline can cut a harbour
//! by a few km, so a point no ring contains falls back to the nearest ring
//! within a per-country tolerance (`COAST_FALLBACK_KM` or the tighter
//! `border_fallback_km` for countries with exact borders). Everything else
//! uses the Open-Meteo fallback.
//!
//! Coordinates in this module are `(lat, lon)`; region bboxes are
//! `(min_lat, min_lon, max_lat, max_lon)`. `country_code` additionally reads
//! the coarser `eu_countries` rings for MeteoAlarm/flood lookups and uses a
//! wider 10 km fallback so islands and coastal cities keep their feed.
//!
//! Routing is pure and offline. Changing the tables or tolerances changes
//! the golden grid hash test at the bottom of this file; review the new
//! routing before updating that hash.

use crate::provider::geo_regions;
use crate::provider::ProviderId;
use crate::storms::point_in_ring;

/// A 1:50m coastline can sit a few km inland of a harbour city (Copenhagen,
/// Miami); accept land that close before giving up.
const COAST_FALLBACK_KM: f64 = 3.5;
/// Near-exact national boundaries (swisstopo for CH, OSI for IE, OSM for PL)
/// only tolerate their simplification error; the coastline fallback would
/// pull neighbouring towns into the wrong country. PL rings are accurate
/// enough that all Polish border towns lie inside, so only a tiny tolerance
/// is needed.
fn border_fallback_km(code: &str) -> Option<f64> {
    match code {
        "CH" | "IE" | "HK" | "SG" => Some(0.2),
        "LT" | "LU" | "CZ" | "HR" | "IS" | "SI" | "BE" | "EE" | "RO" | "IT" => Some(0.3),
        "PL" => Some(0.1),
        _ => None,
    }
}
/// Feed lookup only: the 0.01-degree European rings are coarser than the
/// provider polygons and small islands lose their coast; weather routing
/// keeps the tighter tolerance above.
const FEED_FALLBACK_KM: f64 = 10.0;
const KM_PER_DEG_LAT: f64 = 111.32;

/// ISO 3166-1 alpha-2 code -> national provider; everything else uses
/// Open-Meteo. Keep in sync with `ProviderId`, `capabilities.rs`,
/// `fetch.rs`, `attribution.rs` and `time::local_offset`, and ensure the
/// packed `countries` table has a ring for every code mapped here.
pub(crate) fn provider_for(code: &str) -> ProviderId {
    match code {
        "DE" => ProviderId::Dwd,
        "AT" => ProviderId::GeoSphere,
        "SE" => ProviderId::Smhi,
        "NO" => ProviderId::MetNo,
        "DK" | "GL" | "FO" => ProviderId::Dmi,
        "FI" => ProviderId::Fmi,
        "CH" => ProviderId::MeteoSwiss,
        "IE" => ProviderId::MetEireann,
        "PL" => ProviderId::Imgw,
        "LT" => ProviderId::Lhmt,
        "LU" => ProviderId::MeteoLux,
        "HK" => ProviderId::Hko,
        "SG" => ProviderId::Nea,
        "CZ" => ProviderId::Chmi,
        "HR" => ProviderId::Dhmz,
        "SI" => ProviderId::Arso,
        "IS" => ProviderId::Imo,
        "BE" => ProviderId::Rmi,
        "EE" => ProviderId::Ilmateenistus,
        "RO" => ProviderId::Anm,
        "IT" => ProviderId::Dpc,
        "CA" => ProviderId::Eccc,
        "JP" => ProviderId::Jma,
        "HU" => ProviderId::HungaroMet,
        "NL" => ProviderId::Knmi,
        "PT" => ProviderId::Ipma,
        "LV" => ProviderId::Lvgmc,
        "ID" => ProviderId::Bmkg,
        "IL" => ProviderId::Ims,
        "US" | "PR" | "VI" | "GU" | "MP" => ProviderId::Nws,
        _ => ProviderId::OpenMeteo,
    }
}

fn in_bbox(lat: f64, lon: f64, bbox: (f64, f64, f64, f64), pad: f64) -> bool {
    let (min_lat, min_lon, max_lat, max_lon) = bbox;
    (min_lat - pad..=max_lat + pad).contains(&lat)
        && (min_lon - pad..=max_lon + pad).contains(&lon)
}

/// Distance in km from a coordinate to a closed `(lat, lon)` ring. Rings do not
/// repeat their first vertex, so the closing edge is included explicitly.
pub(crate) fn ring_distance_km(lat: f64, lon: f64, ring: &[(f64, f64)]) -> f64 {
    if ring.is_empty() {
        return f64::INFINITY;
    }
    let cos_lat = lat.to_radians().cos().abs().max(1e-6);
    let mut best = f64::INFINITY;
    for i in 0..ring.len() {
        let (ay, ax) = ring[i];
        let (by, bx) = ring[(i + 1) % ring.len()];
        let (dx, dy) = (bx - ax, by - ay);
        let denom = dx * dx + dy * dy;
        let t = if denom <= f64::EPSILON {
            0.0
        } else {
            (((lon - ax) * dx + (lat - ay) * dy) / denom).clamp(0.0, 1.0)
        };
        let (px, py) = (ax + t * dx, ay + t * dy);
        let distance = ((lon - px) * cos_lat).hypot(lat - py);
        best = best.min(distance);
    }
    best * KM_PER_DEG_LAT
}

/// ISO 3166-1 alpha-2 code of the country containing `(lat, lon)`.
///
/// Provider countries come first (they define routing); the African CAP and
/// European rings only exist for warning/feed lookup. If no ring contains the
/// point, the nearest ring within `FEED_FALLBACK_KM` (10 km) supplies the
/// country, so harbour cities and small islands do not lose their feed.
pub fn country_code(lat: f64, lon: f64) -> Option<&'static str> {
    let all = || {
        geo_regions::countries()
            .iter()
            .chain(geo_regions::cap_countries())
            .chain(geo_regions::eu_countries())
    };
    for region in all() {
        if !in_bbox(lat, lon, region.bbox, 0.0) {
            continue;
        }
        if region.rings.iter().any(|ring| point_in_ring(lat, lon, ring)) {
            return Some(region.code.as_str());
        }
    }
    let mut best: Option<(&'static str, f64)> = None;
    for region in all() {
        if !in_bbox(lat, lon, region.bbox, 0.05) {
            continue;
        }
        for ring in region.rings.iter() {
            let distance = ring_distance_km(lat, lon, ring);
            if best.is_none_or(|(_, best_km)| distance < best_km) {
                best = Some((region.code.as_str(), distance));
            }
        }
    }
    best.filter(|(_, distance)| *distance <= FEED_FALLBACK_KM).map(|(code, _)| code)
}

/// Resolve a coordinate to its weather provider: an inside-ring match wins,
/// otherwise the nearest provider ring within its border/coast tolerance,
/// otherwise Open-Meteo. `country_code` and `resolve` intentionally use
/// different tolerances and ring tables.
pub fn resolve(lat: f64, lon: f64) -> ProviderId {
    for region in geo_regions::countries() {
        if !in_bbox(lat, lon, region.bbox, 0.0) {
            continue;
        }
        if region.rings.iter().any(|ring| point_in_ring(lat, lon, ring)) {
            return provider_for(&region.code);
        }
    }
    let mut best_provider = ProviderId::OpenMeteo;
    let mut best_km = COAST_FALLBACK_KM;
    for region in geo_regions::countries() {
        if !in_bbox(lat, lon, region.bbox, 0.05) {
            continue;
        }
        let limit = border_fallback_km(&region.code).unwrap_or(COAST_FALLBACK_KM);
        for ring in region.rings.iter() {
            let distance = ring_distance_km(lat, lon, ring);
            if distance < best_km && distance <= limit {
                best_km = distance;
                best_provider = provider_for(&region.code);
            }
        }
    }
    best_provider
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_capitals_coasts_and_falls_back() {
        let cases = [
            ((52.52, 13.405), ProviderId::Dwd),
            ((48.137, 11.575), ProviderId::Dwd),
            ((54.784, 9.437), ProviderId::Dwd),   // Flensburg, coast
            ((53.868, 8.699), ProviderId::Dwd),   // Cuxhaven
            ((47.663, 9.175), ProviderId::Dwd),   // Konstanz, border
            ((48.21, 16.37), ProviderId::GeoSphere),
            ((47.503, 9.749), ProviderId::GeoSphere), // Bregenz
            ((59.329, 18.069), ProviderId::Smhi), // Stockholm, islands
            ((55.605, 13.0), ProviderId::Smhi),   // Malmö
            ((57.639, 18.296), ProviderId::Smhi), // Visby
            ((59.914, 10.752), ProviderId::MetNo),
            ((69.649, 18.956), ProviderId::MetNo), // Tromsø
            ((78.223, 15.646), ProviderId::MetNo), // Svalbard
            ((55.676, 12.568), ProviderId::Dmi),  // Copenhagen
            ((55.099, 14.706), ProviderId::Dmi),  // Bornholm
            ((64.181, -51.694), ProviderId::Dmi), // Nuuk
            ((60.169, 24.938), ProviderId::Fmi),
            ((68.656, 27.54), ProviderId::Fmi),
            ((43.653, -79.383), ProviderId::Eccc),
            ((42.314, -83.036), ProviderId::Eccc), // Windsor
            ((44.648, -63.575), ProviderId::Eccc), // Halifax
            ((47.561, -52.712), ProviderId::Eccc), // St. John's
            ((40.713, -74.006), ProviderId::Nws),
            ((25.762, -80.192), ProviderId::Nws),  // Miami
            ((42.331, -83.046), ProviderId::Nws),  // Detroit
            ((21.307, -157.858), ProviderId::Nws), // Honolulu
            ((61.218, -149.9), ProviderId::Nws),   // Anchorage
            ((48.85, 2.35), ProviderId::OpenMeteo),
            ((47.377, 8.542), ProviderId::MeteoSwiss), // Zurich
            ((47.559, 7.588), ProviderId::MeteoSwiss), // Basel
            ((46.004, 8.960), ProviderId::MeteoSwiss), // Lugano
            ((47.646, 9.178), ProviderId::MeteoSwiss), // Kreuzlingen
            ((53.349, -6.260), ProviderId::MetEireann), // Dublin
            ((51.898, -8.475), ProviderId::MetEireann), // Cork
            ((54.009, -6.405), ProviderId::MetEireann), // Dundalk
            ((54.833, -7.479), ProviderId::MetEireann), // Lifford, border
            ((54.997, -7.309), ProviderId::OpenMeteo),  // Derry, Northern Ireland
            ((54.175, -6.340), ProviderId::OpenMeteo),  // Newry, Northern Ireland
            ((54.823, -7.469), ProviderId::OpenMeteo),  // Strabane, Northern Ireland
            ((54.597, -5.930), ProviderId::OpenMeteo),  // Belfast, Northern Ireland
            ((56.5428, 16.6643), ProviderId::Smhi), // 0.88 km off Öland, across the ring seam
            ((54.0033, 14.1303), ProviderId::Dwd),  // 1.25 km off Usedom, across the ring seam
            ((52.230, 21.011), ProviderId::Imgw), // Warsaw
            ((50.062, 19.937), ProviderId::Imgw), // Kraków
            ((49.749, 18.633), ProviderId::Imgw), // Cieszyn, border
            ((53.827, 14.336), ProviderId::Imgw), // Świnoujście
            ((51.148, 15.008), ProviderId::Imgw), // Zgorzelec, border
            ((51.155, 14.988), ProviderId::Dwd),  // Görlitz, Germany
            ((47.141, 9.521), ProviderId::OpenMeteo), // Vaduz
            ((64.146, -21.942), ProviderId::Imo), // Reykjavik
            ((35.68, 139.69), ProviderId::Jma), // Tokyo
            ((34.6937, 135.5023), ProviderId::Jma), // Osaka
            ((43.0642, 141.3469), ProviderId::Jma), // Sapporo
            ((26.2124, 127.6809), ProviderId::Jma), // Naha, Okinawa island
            ((52.370, 4.900), ProviderId::Knmi), // Amsterdam
            ((52.0907, 5.1214), ProviderId::Knmi), // Utrecht
            ((51.9225, 4.4792), ProviderId::Knmi), // Rotterdam
            ((53.2194, 6.5665), ProviderId::Knmi), // Groningen
            ((50.8514, 5.6910), ProviderId::Knmi), // Maastricht
            ((47.4979, 19.0402), ProviderId::HungaroMet), // Budapest
            ((47.5317, 21.6273), ProviderId::HungaroMet), // Debrecen
            ((46.2530, 20.1414), ProviderId::HungaroMet), // Szeged
            ((47.6543, 17.2499), ProviderId::HungaroMet), // Győr, border region
            // African CAP warning countries stay on the Open-Meteo forecast fallback.
            ((-1.286, 36.817), ProviderId::OpenMeteo), // Nairobi
            ((36.753, 3.058), ProviderId::OpenMeteo),  // Algiers
            // Lithuania and its neighbours.
            ((54.687, 25.283), ProviderId::Lhmt), // Vilnius
            ((54.897, 23.886), ProviderId::Lhmt), // Kaunas
            ((55.703, 21.144), ProviderId::Lhmt), // Klaipėda
            ((55.303, 21.005), ProviderId::Lhmt), // Nida
            ((54.020, 23.970), ProviderId::Lhmt), // Druskininkai, border
            ((56.950, 24.110), ProviderId::Lvgmc), // Riga
            ((38.722, -9.139), ProviderId::Ipma),  // Lisbon
            ((-6.209, 106.846), ProviderId::Bmkg), // Jakarta
            ((31.768, 35.214), ProviderId::Ims),   // Jerusalem
            ((62.010, -6.774), ProviderId::Dmi),   // Tórshavn, Faroe Islands
            ((13.444, 144.794), ProviderId::Nws),  // Guam
            ((15.185, 145.747), ProviderId::Nws),  // Saipan, N. Mariana Islands
            ((18.338, -64.894), ProviderId::Nws),  // St. Thomas, USVI
            ((43.942, 12.458), ProviderId::Dpc),   // San Marino
            ((54.100, 22.930), ProviderId::Imgw), // Suwałki
            ((54.710, 20.510), ProviderId::OpenMeteo), // Kaliningrad
            // Luxembourg and its neighbours.
            ((49.612, 6.132), ProviderId::MeteoLux), // Luxembourg City
            ((49.495, 5.981), ProviderId::MeteoLux), // Esch-sur-Alzette
            ((49.965, 5.932), ProviderId::MeteoLux), // Wiltz
            ((49.812, 6.421), ProviderId::MeteoLux), // Echternach
            ((49.750, 6.640), ProviderId::Dwd), // Trier
            ((49.680, 5.820), ProviderId::Rmi), // Arlon
            ((49.520, 5.760), ProviderId::OpenMeteo), // Longwy
            // Czechia, Croatia, Slovenia and Iceland.
            ((50.0755, 14.4378), ProviderId::Chmi), // Prague
            ((49.1951, 16.6068), ProviderId::Chmi), // Brno
            ((49.8209, 18.2625), ProviderId::Chmi), // Ostrava
            ((50.0796, 12.374), ProviderId::Chmi),  // Cheb, border
            ((50.8744, 14.2367), ProviderId::Chmi), // Hřensko, border
            ((49.7461, 18.6261), ProviderId::Chmi), // Český Těšín, border
            ((51.0504, 13.7373), ProviderId::Dwd),  // Dresden
            ((51.1506, 14.9879), ProviderId::Dwd),  // Görlitz
            ((48.3069, 14.2858), ProviderId::GeoSphere), // Linz
            ((50.2649, 19.0238), ProviderId::Imgw), // Katowice
            ((45.815, 15.9819), ProviderId::Dhmz),  // Zagreb
            ((43.5081, 16.4402), ProviderId::Dhmz), // Split
            ((45.3267, 14.4422), ProviderId::Dhmz), // Rijeka
            ((42.6507, 18.0944), ProviderId::Dhmz), // Dubrovnik
            ((43.1729, 16.4419), ProviderId::Dhmz), // Hvar
            ((46.5547, 15.6446), ProviderId::Arso), // Maribor
            ((46.0569, 14.5058), ProviderId::Arso), // Ljubljana
            ((45.5481, 13.7302), ProviderId::Arso), // Koper
            ((46.6894, 15.9886), ProviderId::GeoSphere), // Bad Radkersburg, Austria
            ((45.6495, 13.7768), ProviderId::Dpc), // Trieste
            ((46.6247, 14.3053), ProviderId::GeoSphere), // Klagenfurt
            ((46.3044, 16.3378), ProviderId::Dhmz), // Varaždin
            ((64.1466, -21.9426), ProviderId::Imo), // Reykjavik
            ((65.6885, -18.1262), ProviderId::Imo), // Akureyri
            ((63.4427, -20.2734), ProviderId::Imo), // Vestmannaeyjar
            // Belgium, Estonia, Romania and Italy.
            ((50.8503, 4.3517), ProviderId::Rmi), // Brussels
            ((51.2194, 4.4025), ProviderId::Rmi), // Antwerp
            ((50.6326, 5.5797), ProviderId::Rmi), // Liege
            ((51.0543, 3.7174), ProviderId::Rmi), // Ghent
            ((51.2093, 3.2247), ProviderId::Rmi), // Bruges
            ((51.2154, 2.9286), ProviderId::Rmi), // Ostend
            ((49.6833, 5.8167), ProviderId::Rmi), // Arlon, border
            ((50.7753, 6.0839), ProviderId::Dwd), // Aachen
            ((50.6292, 3.0573), ProviderId::OpenMeteo), // Lille
            ((49.6116, 6.1319), ProviderId::MeteoLux), // Luxembourg
            ((59.4370, 24.7536), ProviderId::Ilmateenistus), // Tallinn
            ((58.3776, 26.7290), ProviderId::Ilmateenistus), // Tartu
            ((58.3859, 24.4971), ProviderId::Ilmateenistus), // Pärnu
            ((59.3772, 28.1903), ProviderId::Ilmateenistus), // Narva, border
            ((58.2481, 22.5039), ProviderId::Ilmateenistus), // Kuressaare, Saaremaa
            ((58.9989, 22.7469), ProviderId::Ilmateenistus), // Kärdla, Hiiumaa
            ((57.7778, 26.0473), ProviderId::Ilmateenistus), // Valga, border
            ((56.9496, 24.1052), ProviderId::Lvgmc), // Riga
            ((57.8194, 28.3318), ProviderId::OpenMeteo), // Pskov
            ((57.8636, 24.3586), ProviderId::Lvgmc), // Ainaži, Latvia
            ((44.4268, 26.1025), ProviderId::Anm), // Bucharest
            ((46.7712, 23.6236), ProviderId::Anm), // Cluj-Napoca
            ((45.7489, 21.2087), ProviderId::Anm), // Timișoara
            ((47.1585, 27.6014), ProviderId::Anm), // Iași, border
            ((44.1598, 28.6348), ProviderId::Anm), // Constanța, coast
            ((45.6427, 25.5887), ProviderId::Anm), // Brașov
            ((47.0465, 21.9189), ProviderId::Anm), // Oradea
            ((43.9037, 25.9699), ProviderId::Anm), // Giurgiu, border
            ((47.0105, 28.8638), ProviderId::OpenMeteo), // Chișinău
            ((47.4979, 19.0402), ProviderId::HungaroMet), // Budapest
            ((44.7866, 20.4489), ProviderId::OpenMeteo), // Belgrade
            ((42.6977, 23.3219), ProviderId::OpenMeteo), // Sofia
            ((48.2921, 25.9358), ProviderId::OpenMeteo), // Chernivtsi
            ((41.9028, 12.4964), ProviderId::Dpc), // Rome
            ((45.4642, 9.1900), ProviderId::Dpc), // Milan
            ((40.8518, 14.2681), ProviderId::Dpc), // Naples
            ((45.0703, 7.6869), ProviderId::Dpc), // Turin
            ((38.1157, 13.3615), ProviderId::Dpc), // Palermo, Sicily
            ((39.2238, 9.1217), ProviderId::Dpc), // Cagliari, Sardinia
            ((41.1171, 16.8719), ProviderId::Dpc), // Bari
            ((45.4408, 12.3155), ProviderId::Dpc), // Venice
            ((43.7696, 11.2558), ProviderId::Dpc), // Florence
            ((45.6495, 13.7768), ProviderId::Dpc), // Trieste, border
            ((45.5481, 13.7302), ProviderId::Arso), // Koper
            ((43.7102, 7.2620), ProviderId::OpenMeteo), // Nice
            ((46.0037, 8.9511), ProviderId::MeteoSwiss), // Lugano
            ((45.8320, 9.0240), ProviderId::MeteoSwiss), // Chiasso, border
            ((46.23315, 10.14168), ProviderId::MeteoSwiss), // Campocologno, border
            ((45.970, 8.971), ProviderId::Dpc), // Campione d'Italia, Italian enclave
            ((47.2692, 11.4041), ProviderId::GeoSphere), // Innsbruck
            ((59.3736, 28.2153), ProviderId::OpenMeteo), // Ivangorod, Russia
            ((35.8989, 14.5146), ProviderId::OpenMeteo), // Valletta
            // Hong Kong and Singapore.
            ((22.282, 114.158), ProviderId::Hko), // Central
            ((22.298, 114.172), ProviderId::Hko), // Tsim Sha Tsui
            ((22.402, 114.210), ProviderId::Hko), // Sha Tin
            ((22.446, 114.183), ProviderId::Hko), // Tai Po
            ((22.409, 113.965), ProviderId::Hko), // Tuen Mun
            ((22.289, 113.942), ProviderId::Hko), // Tung Chung
            ((22.214, 114.215), ProviderId::Hko), // Stanley
            ((22.376, 114.274), ProviderId::Hko), // Sai Kung
            ((22.543, 114.058), ProviderId::OpenMeteo), // Shenzhen
            ((22.199, 113.544), ProviderId::OpenMeteo), // Macau
            ((1.352, 103.820), ProviderId::Nea), // Singapore
            ((1.326, 103.737), ProviderId::Nea), // Jurong East
            ((1.357, 103.987), ProviderId::Nea), // Changi
            ((1.249, 103.830), ProviderId::Nea), // Sentosa
            ((1.294, 103.618), ProviderId::Nea), // Tuas
            ((1.401, 103.904), ProviderId::Nea), // Punggol
            ((1.493, 103.741), ProviderId::OpenMeteo), // Johor Bahru
            ((1.120, 104.030), ProviderId::Bmkg), // Batam
        ];
        for ((lat, lon), want) in cases {
            assert_eq!(resolve(lat, lon), want, "{lat},{lon}");
        }
    }

    #[test]
    fn ocean_far_from_land_falls_back() {
        assert_eq!(resolve(0.0, -30.0), ProviderId::OpenMeteo);
        assert_eq!(resolve(-45.0, 90.0), ProviderId::OpenMeteo);
    }

    #[test]
    fn country_code_covers_meteoalarm_countries() {
        let cases = [
            ((48.857, 2.352), Some("FR")),   // Paris
            ((52.370, 4.900), Some("NL")),   // Amsterdam
            ((40.417, -3.704), Some("ES")),  // Madrid
            ((41.900, 12.500), Some("IT")),  // Rome
            ((51.507, -0.128), Some("GB")),  // London
            ((50.075, 14.437), Some("CZ")),  // Prague
            ((45.815, 15.982), Some("HR")),  // Zagreb
            ((46.057, 14.506), Some("SI")),  // Ljubljana
            ((64.147, -21.943), Some("IS")), // Reykjavik
            ((52.230, 21.010), Some("PL")),  // Warsaw
            ((47.377, 8.542), Some("CH")),   // Zurich
            ((53.350, -6.260), Some("IE")),  // Dublin
            ((55.676, 12.568), Some("DK")),  // Copenhagen (provider ring)
            ((64.181, -51.694), Some("GL")), // Nuuk (provider ring, no feed)
            ((40.713, -74.006), Some("US")), // provider ring
            ((37.740, -25.670), Some("PT")), // Ponta Delgada, coast tolerance
            ((54.687, 25.283), Some("LT")),  // Vilnius
            ((49.612, 6.132), Some("LU")),   // Luxembourg City
            ((50.850, 4.352), Some("BE")),   // Brussels
            ((59.437, 24.754), Some("EE")),  // Tallinn
            ((44.427, 26.103), Some("RO")),  // Bucharest
            ((41.903, 12.496), Some("IT")),  // Rome
            ((22.282, 114.158), Some("HK")), // Hong Kong
            ((1.352, 103.820), Some("SG")),  // Singapore
            ((35.680, 139.690), Some("JP")), // Tokyo, provider ring
            ((47.498, 19.040), Some("HU")),  // Budapest, provider ring
            // African CAP v1.2 warning countries (Open-Meteo providers).
            ((12.371, -1.519), Some("BF")),  // Ouagadougou
            ((-3.382, 29.362), Some("BI")),  // Bujumbura
            ((6.365, 2.418), Some("BJ")),    // Cotonou
            ((-4.325, 15.322), Some("CD")),  // Kinshasa
            ((11.589, 43.145), Some("DJ")),  // Djibouti
            ((9.030, 38.740), Some("ET")),   // Addis Ababa
            ((5.603, -0.187), Some("GH")),   // Accra
            ((13.454, -16.579), Some("GM")), // Banjul
            ((9.641, -13.578), Some("GN")),  // Conakry
            ((11.863, -15.598), Some("GW")), // Bissau
            ((-1.286, 36.817), Some("KE")),  // Nairobi
            ((-11.702, 43.255), Some("KM")), // Moroni
            ((6.300, -10.797), Some("LR")),  // Monrovia
            ((12.639, -8.003), Some("ML")),  // Bamako
            ((18.086, -15.978), Some("MR")), // Nouakchott
            ((-4.619, 55.451), Some("SC")),  // Victoria, Mahé
            ((15.500, 32.560), Some("SD")),  // Khartoum
            ((8.484, -13.234), Some("SL")),  // Freetown
            ((2.047, 45.318), Some("SO")),   // Mogadishu
            ((4.859, 31.582), Some("SS")),   // Juba
            ((12.134, 15.055), Some("TD")),  // N'Djamena
            ((6.172, 1.231), Some("TG")),    // Lomé
            ((-15.387, 28.323), Some("ZM")), // Lusaka
            ((-17.825, 31.052), Some("ZW")), // Harare
            ((36.753, 3.058), Some("DZ")),   // Algiers
            ((0.0, -30.0), None),            // mid-Atlantic
        ];
        for ((lat, lon), want) in cases {
            assert_eq!(country_code(lat, lon), want, "{lat},{lon}");
        }
    }

    /// Full 0.05 degree grid over Europe. Slow, so it runs on demand after
    /// regenerating `geo_regions.bin`:
    /// `cargo test --release -p regenschirm-core --lib grid_hash -- --ignored`
    #[test]
    #[ignore = "full 0.05 degree grid; run after regenerating geo_regions.bin"]
    fn grid_hash_matches_recorded_resolution() {
        // FNV-1a over the provider key of every grid point (plus a separator).
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let lat_steps = ((72.0 - 34.0) / 0.05) as i32;
        let lon_steps = ((45.0 - -25.0) / 0.05) as i32;
        for i in 0..=lat_steps {
            let lat = 34.0 + f64::from(i) * 0.05;
            for j in 0..=lon_steps {
                let lon = -25.0 + f64::from(j) * 0.05;
                for byte in resolve(lat, lon).as_key().bytes().chain([0])
                    .chain(country_code(lat, lon).unwrap_or("").bytes()).chain([1]) {
                    hash ^= u64::from(byte);
                    hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
                }
            }
        }
        // Updated after adding Hungary and the Netherlands as provider rings,
        // adding the new national providers and folding San Marino/Vatican
        // into the Italy ring.
        assert_eq!(
            hash, 10_029_408_193_999_785_303,
            "resolution changed; review the new geo_regions.bin and update the hash"
        );
    }
}
