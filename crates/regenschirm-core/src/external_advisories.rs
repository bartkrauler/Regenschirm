//! Contextual links to official storm-surge and avalanche services.
//!
//! These are deliberately not scraped or re-interpreted: the app only points
//! to the responsible official service where one applies to the selected
//! place and season. Coverage comes from packed official warning regions,
//! BSH gauges, OpenStreetMap coastlines and borders in `advisory_data`.

use chrono::{DateTime, Datelike, Utc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdvisoryKind {
    StormSurge,
    Avalanche,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalAdvisory {
    pub kind: AdvisoryKind,
    pub title: String,
    pub provider: String,
    pub url: &'static str,
}

pub const BSH_NORTH_SEA_URL: &str =
    "https://www.bsh.de/DE/DATEN/Wasserstand_Nordsee/wasserstand_nordsee_node.html";
pub const BSH_BALTIC_SEA_URL: &str =
    "https://www.bsh.de/DE/DATEN/Wasserstand_Ostsee/wasserstand_ostsee_node.html";
pub const LFU_BAVARIA_URL: &str = "https://www.lawinenwarndienst-bayern.de/";
pub const SLF_URL: &str = "https://www.slf.ch/";
pub const LAWINEN_REPORT_URL: &str = "https://lawinen.report/";
pub const LAWINE_VORARLBERG_URL: &str = "https://vorarlberg.at/lawine";
pub const LAWINE_SALZBURG_URL: &str = "https://lawine.salzburg.at/";
pub const LAWINE_STEIERMARK_URL: &str = "https://lawine-steiermark.at/";
pub const LAWINE_CARINTHIA_URL: &str = "https://lawinenwarndienst.ktn.gv.at/";
pub const LAWINE_UPPER_AUSTRIA_URL: &str = "https://oberoesterreich.avalanche-warnings.eu/";
pub const LAWINE_LOWER_AUSTRIA_URL: &str = "https://lawinenwarndienst-niederoesterreich.at/";
pub const AVALANCHE_ORG_URL: &str = "https://avalanche.org/";
pub const NOAA_COOPS_URL: &str = "https://tidesandcurrents.noaa.gov/map/";

pub(crate) fn in_avalanche_season(now: DateTime<Utc>) -> bool {
    matches!(now.month(), 11 | 12 | 1 | 2 | 3 | 4 | 5)
}

pub(crate) fn avalanche_advisory(service: u8) -> Option<(&'static str, &'static str)> {
    match service {
        0 => Some(("SLF", SLF_URL)),
        1 => Some(("LfU Bayern", LFU_BAVARIA_URL)),
        2 | 8 => Some(("lawinen.report", LAWINEN_REPORT_URL)),
        3 => Some(("Lawinenwarndienst Kärnten", LAWINE_CARINTHIA_URL)),
        4 => Some(("Lawinenwarndienst Niederösterreich", LAWINE_LOWER_AUSTRIA_URL)),
        5 => Some(("Lawinenwarndienst Oberösterreich", LAWINE_UPPER_AUSTRIA_URL)),
        6 => Some(("Lawinenwarndienst Salzburg", LAWINE_SALZBURG_URL)),
        7 => Some(("Lawinenwarndienst Steiermark", LAWINE_STEIERMARK_URL)),
        9 => Some(("Lawinenwarndienst Vorarlberg", LAWINE_VORARLBERG_URL)),
        _ => None,
    }
}

/// Licence attribution for a structured Alpine CAAML bulletin.
pub(crate) fn alpine_attribution(service: u8) -> Option<(&'static str, &'static str)> {
    match service {
        0 => Some(("SLF / WSL (CC BY 4.0)", "https://www.slf.ch")),
        1 => Some((
            "LfU Bayern (CC BY 4.0)",
            "https://www.lawinenwarndienst-bayern.de",
        )),
        2 | 8 => Some(("lawinen.report (CC BY 4.0)", "https://lawinen.report")),
        3 => Some((
            "Lawinenwarndienst Kärnten (CC BY 4.0)",
            "https://lawinenwarndienst.ktn.gv.at",
        )),
        4 => Some((
            "Lawinenwarndienst Niederösterreich",
            "https://lawinenwarndienst-niederoesterreich.at",
        )),
        5 => Some((
            "Lawinenwarndienst Oberösterreich",
            "https://oberoesterreich.avalanche-warnings.eu",
        )),
        6 => Some((
            "Lawinenwarndienst Salzburg",
            "https://lawine.salzburg.at",
        )),
        7 => Some((
            "Lawinenwarndienst Steiermark",
            "https://lawine-steiermark.at",
        )),
        9 => Some((
            "Lawinenwarndienst Vorarlberg",
            "https://vorarlberg.at/lawine",
        )),
        _ => None,
    }
}

// Provider names are official proper names; only BSH's sea qualifier is
// passed through tr().
fn advisory(
    kind: AdvisoryKind,
    title_key: &str,
    provider: &str,
    url: &'static str,
) -> ExternalAdvisory {
    ExternalAdvisory {
        kind,
        title: crate::i18n::tr(title_key),
        provider: provider.to_string(),
        url,
    }
}

/// Link-only alpine avalanche advisory for coordinates during the winter
/// season; served by the avalanche metric tile instead of the alerts list.
pub fn alpine_avalanche_advisory(
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> Option<ExternalAdvisory> {
    if !lat.is_finite() || !lon.is_finite() || !in_avalanche_season(now) {
        return None;
    }
    let service = crate::advisory_data::avalanche_service(lat, lon)?;
    let (provider, url) = avalanche_advisory(service)?;
    Some(advisory(
        AdvisoryKind::Avalanche,
        "Official avalanche bulletin",
        provider,
        url,
    ))
}

// Compact offline zones for US avalanche centers and NOAA CO-OPS coasts.
const US_AVALANCHE_RINGS: &[&[(f64, f64)]] = &[
    // Cascades (WA/OR)
    &[
        (43.55, -122.05),
        (44.80, -122.20),
        (45.45, -122.20),
        (45.90, -122.15),
        (46.80, -122.05),
        (47.25, -122.00),
        (47.61, -121.95),
        (48.50, -122.10),
        (48.98, -122.15),
        (48.98, -120.85),
        (48.20, -120.70),
        (47.50, -120.80),
        (46.50, -120.95),
        (45.00, -121.05),
        (43.55, -121.20),
    ],
    // Olympic Mountains
    &[
        (46.95, -124.70),
        (48.35, -124.70),
        (48.35, -122.95),
        (46.95, -122.95),
    ],
    // Sierra Nevada & Shasta (CA/NV)
    &[
        (36.80, -119.40),
        (37.50, -119.60),
        (38.20, -120.30),
        (38.60, -120.90),
        (39.00, -120.90),
        (39.60, -121.00),
        (41.60, -122.45),
        (41.60, -119.80),
        (40.00, -118.80),
        (37.80, -118.20),
        (36.80, -118.50),
    ],
    // Northern Rockies (ID/MT/WY)
    &[
        (42.80, -117.10),
        (49.00, -117.10),
        (49.00, -109.80),
        (42.80, -109.80),
    ],
    // Wasatch (UT)
    &[
        (39.50, -111.75),
        (41.50, -111.75),
        (41.50, -110.30),
        (39.50, -110.30),
    ],
    // San Juan / Colorado Rockies & Sangre de Cristo (CO/NM)
    &[
        (35.90, -108.60),
        (35.90, -105.10),
        (36.80, -105.00),
        (39.80, -105.20),
        (39.90, -107.50),
        (38.50, -108.60),
    ],
    // Southcentral Alaska (Anchorage / Turnagain / Valdez)
    &[
        (60.30, -150.20),
        (61.80, -150.20),
        (61.80, -145.50),
        (60.30, -145.50),
    ],
    // Southeast Alaska (Juneau)
    &[
        (57.50, -136.00),
        (59.50, -136.00),
        (59.50, -133.00),
        (57.50, -133.00),
    ],
    // White Mountains (NH/ME)
    &[
        (43.90, -72.00),
        (45.00, -72.00),
        (45.00, -70.80),
        (43.90, -70.80),
    ],
];

const US_COAST_LINES: &[&[(f64, f64)]] = &[
    // Atlantic: Maine -> Florida Keys
    &[
        (44.80, -67.00),
        (44.00, -69.00),
        (43.00, -70.60),
        (42.36, -71.05),
        (41.50, -70.60),
        (41.30, -71.90),
        (40.80, -73.00),
        (40.71, -74.01),
        (40.00, -74.00),
        (39.00, -74.80),
        (38.00, -75.40),
        (36.85, -76.29),
        (35.20, -75.50),
        (34.00, -77.90),
        (32.78, -79.93),
        (31.10, -81.30),
        (30.30, -81.40),
        (28.50, -80.50),
        (27.00, -80.10),
        (25.76, -80.19),
        (25.00, -80.50),
        (24.56, -81.78),
    ],
    // Gulf: Florida Keys -> Texas
    &[
        (24.56, -81.78),
        (25.50, -81.80),
        (27.00, -82.30),
        (27.95, -82.60),
        (29.00, -83.00),
        (29.70, -84.00),
        (30.20, -85.70),
        (30.30, -87.20),
        (30.30, -88.10),
        (29.95, -90.07),
        (29.20, -91.00),
        (29.30, -94.80),
        (27.80, -97.00),
        (26.00, -97.15),
    ],
    // Pacific: San Diego -> Washington + Puget Sound
    &[
        (32.72, -117.16),
        (34.05, -118.24),
        (34.40, -119.70),
        (36.60, -121.90),
        (37.77, -122.42),
        (39.40, -123.80),
        (40.80, -124.20),
        (43.40, -124.40),
        (44.60, -124.10),
        (46.20, -124.00),
        (47.00, -122.90),
        (47.61, -122.33),
        (48.75, -122.50),
    ],
    // Alaska south/southeast: Ketchikan -> Juneau -> Valdez -> Anchorage -> Kodiak
    &[
        (55.34, -131.65),
        (56.80, -133.00),
        (58.30, -134.42),
        (59.50, -139.00),
        (60.50, -145.50),
        (61.13, -146.35),
        (60.90, -148.50),
        (61.22, -149.90),
        (60.55, -151.26),
        (59.00, -152.50),
        (57.79, -152.41),
    ],
];

pub(crate) fn in_us_avalanche_zone(lat: f64, lon: f64) -> bool {
    if !lat.is_finite() || !lon.is_finite() {
        return false;
    }
    if crate::provider::resolve(lat, lon) != crate::provider::ProviderId::Nws {
        return false;
    }
    US_AVALANCHE_RINGS
        .iter()
        .any(|ring| crate::storms::point_in_ring(lat, lon, ring))
}

pub fn us_avalanche_advisory(
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> Option<ExternalAdvisory> {
    if !in_avalanche_season(now) || !in_us_avalanche_zone(lat, lon) {
        return None;
    }
    Some(advisory(
        AdvisoryKind::Avalanche,
        "Official avalanche bulletin",
        "avalanche.org",
        AVALANCHE_ORG_URL,
    ))
}

fn point_to_polyline_km(lat: f64, lon: f64, line: &[(f64, f64)]) -> f64 {
    let cos_lat = lat.to_radians().cos().abs().max(1e-6);
    let mut best = f64::INFINITY;
    for pair in line.windows(2) {
        let (ay, ax) = pair[0];
        let (by, bx) = pair[1];
        let dx = (bx - ax) * cos_lat;
        let dy = by - ay;
        let px = (lon - ax) * cos_lat;
        let py = lat - ay;
        let denom = dx * dx + dy * dy;
        let t = if denom <= f64::EPSILON {
            0.0
        } else {
            ((px * dx + py * dy) / denom).clamp(0.0, 1.0)
        };
        let (cx, cy) = (px - t * dx, py - t * dy);
        best = best.min((cx * cx + cy * cy).sqrt());
    }
    best * 111.32
}

pub(crate) fn in_us_coastal_zone(lat: f64, lon: f64) -> bool {
    if !lat.is_finite() || !lon.is_finite() {
        return false;
    }
    if crate::provider::resolve(lat, lon) != crate::provider::ProviderId::Nws {
        return false;
    }
    if ((18.8..=22.4).contains(&lat) && (-160.5..=-154.7).contains(&lon))
        || ((17.6..=18.6).contains(&lat) && (-67.4..=-64.5).contains(&lon))
        || ((13.2..=15.4).contains(&lat) && (144.6..=145.9).contains(&lon))
    {
        return true;
    }
    US_COAST_LINES
        .iter()
        .any(|line| point_to_polyline_km(lat, lon, line) <= 45.0)
}

/// Official advisories relevant to a coordinate and date.
pub fn advisories_for(lat: f64, lon: f64, _now: DateTime<Utc>) -> Vec<ExternalAdvisory> {
    if !lat.is_finite() || !lon.is_finite() {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Some(region) = crate::advisory_data::bsh_region(lat, lon) {
        let provider = if region == crate::advisory_data::COAST_NORTH_SEA {
            crate::i18n::tr("BSH North Sea")
        } else {
            crate::i18n::tr("BSH Baltic Sea")
        };
        let url = if region == crate::advisory_data::COAST_NORTH_SEA {
            BSH_NORTH_SEA_URL
        } else {
            BSH_BALTIC_SEA_URL
        };
        out.push(advisory(
            AdvisoryKind::StormSurge,
            "Official storm surge forecast",
            &provider,
            url,
        ));
    }
    if in_us_coastal_zone(lat, lon) {
        out.push(advisory(
            AdvisoryKind::StormSurge,
            "Official storm surge forecast",
            "NOAA CO-OPS",
            NOAA_COOPS_URL,
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn winter() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 15, 12, 0, 0).single().unwrap()
    }

    fn summer() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 7, 15, 12, 0, 0).single().unwrap()
    }

    fn single(lat: f64, lon: f64, now: DateTime<Utc>) -> Vec<ExternalAdvisory> {
        advisories_for(lat, lon, now)
    }

    #[test]
    fn german_coasts_link_to_the_matching_bsh_page() {
        for (name, lat, lon, expected) in [
            ("Hamburg", 53.5511, 9.9937, BSH_NORTH_SEA_URL),
            ("Norderney", 53.7066, 7.1499, BSH_NORTH_SEA_URL),
            ("Borkum", 53.5809, 6.6915, BSH_NORTH_SEA_URL),
            ("Borkum Oststrand", 53.60207, 6.77619, BSH_NORTH_SEA_URL),
            ("Borkum Hooge Hörn", 53.60685, 6.80246, BSH_NORTH_SEA_URL),
            ("Juist", 53.6779, 6.9958, BSH_NORTH_SEA_URL),
            ("Helgoland", 54.1814, 7.8863, BSH_NORTH_SEA_URL),
            ("Pellworm", 54.5161, 8.6451, BSH_NORTH_SEA_URL),
            ("Pellworm Bupheverkoog", 54.55382, 8.69133, BSH_NORTH_SEA_URL),
            ("Wangerooge", 53.7905, 7.9007, BSH_NORTH_SEA_URL),
            ("Hooge", 54.5700, 8.5481, BSH_NORTH_SEA_URL),
            ("Cuxhaven", 53.8593, 8.6879, BSH_NORTH_SEA_URL),
            ("Bremen", 53.0793, 8.8017, BSH_NORTH_SEA_URL),
            ("Vegesack", 53.1706, 8.6214, BSH_NORTH_SEA_URL),
            ("Elsfleth", 53.2300, 8.4600, BSH_NORTH_SEA_URL),
            ("Oldenburg", 53.1390, 8.2146, BSH_NORTH_SEA_URL),
            ("Huntebrück", 53.1973, 8.4458, BSH_NORTH_SEA_URL),
            ("Wehrder", 53.2121, 8.4443, BSH_NORTH_SEA_URL),
            ("Papenburg", 53.1080, 7.3660, BSH_NORTH_SEA_URL),
            ("Leerort", 53.2150, 7.4260, BSH_NORTH_SEA_URL),
            ("Leda-Sperrwerk", 53.2140, 7.4740, BSH_NORTH_SEA_URL),
            ("Zollenspieker", 53.3990, 10.1850, BSH_NORTH_SEA_URL),
            ("Geesthacht", 53.4375, 10.3678, BSH_NORTH_SEA_URL),
            ("Rönne", 53.4196, 10.3403, BSH_NORTH_SEA_URL),
            ("Norddeich", 54.9108, 8.6763, BSH_NORTH_SEA_URL),
            ("Rostock", 54.0924, 12.0991, BSH_BALTIC_SEA_URL),
            ("Rügen", 54.4200, 13.4000, BSH_BALTIC_SEA_URL),
            ("Kiel", 54.3233, 10.1228, BSH_BALTIC_SEA_URL),
            ("Schleswig", 54.5110, 9.5690, BSH_BALTIC_SEA_URL),
            ("Busdorf", 54.4921, 9.5502, BSH_BALTIC_SEA_URL),
            ("Selk", 54.4722, 9.5703, BSH_BALTIC_SEA_URL),
            ("Hüsby", 54.4973, 9.4852, BSH_BALTIC_SEA_URL),
            ("Dannewerk", 54.4851, 9.5018, BSH_BALTIC_SEA_URL),
            ("Schuby", 54.5158, 9.4800, BSH_BALTIC_SEA_URL),
            ("Niehuus", 54.8262, 9.3802, BSH_BALTIC_SEA_URL),
            ("Karlsberg", 54.8373, 9.3932, BSH_BALTIC_SEA_URL),
            ("Schausende", 54.8597, 9.5736, BSH_BALTIC_SEA_URL),
            ("Drei", 54.8560, 9.5896, BSH_BALTIC_SEA_URL),
            ("Holnis", 54.8718, 9.6044, BSH_BALTIC_SEA_URL),
            ("Kobellück", 54.8516, 9.5842, BSH_BALTIC_SEA_URL),
            ("Schiedenhohlweg", 54.8517, 9.5559, BSH_BALTIC_SEA_URL),
            ("Lübeck", 53.8655, 10.6866, BSH_BALTIC_SEA_URL),
            ("Wismar", 53.8917, 11.4649, BSH_BALTIC_SEA_URL),
            ("Boltenhagen", 53.9883, 11.2089, BSH_BALTIC_SEA_URL),
            ("Usedom", 53.8750, 13.9240, BSH_BALTIC_SEA_URL),
            ("Karnin", 53.8440, 13.8590, BSH_BALTIC_SEA_URL),
            ("Ueckermünde", 53.7500, 14.0670, BSH_BALTIC_SEA_URL),
            ("Grambin", 53.7530, 14.0240, BSH_BALTIC_SEA_URL),
            ("Greifswalder Oie", 54.2500, 13.9200, BSH_BALTIC_SEA_URL),
            ("Knock gauge", 53.3272, 7.0306, BSH_NORTH_SEA_URL),
            ("Alte Weser gauge", 53.8633, 8.1275, BSH_NORTH_SEA_URL),
            ("Dwarsgat gauge", 53.7186, 8.3075, BSH_NORTH_SEA_URL),
            ("Scharhörn gauge", 53.9700, 8.4681, BSH_NORTH_SEA_URL),
            ("Scharhörnriff gauge", 53.9844, 8.3153, BSH_NORTH_SEA_URL),
            ("FINO2 gauge", 55.0070, 13.1542, BSH_BALTIC_SEA_URL),
        ] {
            let list = single(lat, lon, winter());
            let surge: Vec<_> = list
                .iter()
                .filter(|a| a.kind == AdvisoryKind::StormSurge)
                .collect();
            assert_eq!(surge.len(), 1, "{name}: {list:?}");
            assert_eq!(surge[0].url, expected, "{name}");
        }
    }

    #[test]
    fn alpine_regions_are_seasonal_and_use_the_national_service() {
        let mut failures = Vec::new();
        for (name, lat, lon, url) in [
            ("Garmisch", 47.4917, 11.0955, LFU_BAVARIA_URL),
            ("Marktschellenberg", 47.6960, 13.0463, LFU_BAVARIA_URL),
            ("Kiefersfelden", 47.6138, 12.1888, LFU_BAVARIA_URL),
            ("Zermatt", 46.0207, 7.7491, SLF_URL),
            ("Liestal", 47.4843, 7.7351, SLF_URL),
            ("Samnaun", 46.9538, 10.3620, SLF_URL),
            ("Müstair", 46.6260, 10.4460, SLF_URL),
            ("Poschiavo", 46.3242, 10.0575, SLF_URL),
            ("Brusio", 46.2582, 10.1238, SLF_URL),
            ("Vicosoprano", 46.3511, 9.6235, SLF_URL),
            ("Appenzell", 47.3308, 9.4086, SLF_URL),
            ("Stans", 46.9580, 8.3660, SLF_URL),
            ("Schwyz", 47.0200, 8.6500, SLF_URL),
            ("Einsiedeln", 47.1280, 8.7500, SLF_URL),
            ("Muotathal", 46.9740, 8.7660, SLF_URL),
            ("Altstätten", 47.3780, 9.5480, SLF_URL),
            ("Ebnat-Kappel", 47.2610, 9.1240, SLF_URL),
            ("Langnau", 46.9390, 7.7870, SLF_URL),
            ("Schwarzenburg", 46.8180, 7.3420, SLF_URL),
            ("Schüpfheim", 46.9510, 8.0160, SLF_URL),
            ("Bulle", 46.6190, 7.0570, SLF_URL),
            ("Charmey", 46.6200, 7.1600, SLF_URL),
            ("Montreux", 46.4300, 6.9100, SLF_URL),
            ("Le Sentier", 46.6000, 6.2300, SLF_URL),
            ("L'Abbaye", 46.6500, 6.3200, SLF_URL),
            ("Saint-Cergue", 46.4440, 6.1580, SLF_URL),
            ("La Roche", 46.6967, 7.1393, SLF_URL),
            ("Vaulruz", 46.6208, 6.9883, SLF_URL),
            ("Entlebuch", 46.9922, 8.0646, SLF_URL),
            ("Hundwil", 47.3657, 9.3183, SLF_URL),
            ("Waldstatt", 47.3571, 9.2813, SLF_URL),
            ("Stein AR", 47.3780, 9.3417, SLF_URL),
            ("Oberriet", 47.3209, 9.5681, SLF_URL),
            ("Diepoldsau", 47.3860, 9.6556, SLF_URL),
            ("Widnau", 47.4083, 9.6332, SLF_URL),
            ("Heerbrugg", 47.4149, 9.6268, SLF_URL),
            ("Au SG", 47.4309, 9.6345, SLF_URL),
            ("Partnun", 46.9956, 9.8575, SLF_URL),
            ("Martina", 46.8846, 10.4632, SLF_URL),
            ("Berneck", 47.4256, 9.6162, SLF_URL),
            ("Balgach", 47.4056, 9.6070, SLF_URL),
            ("Rebstein", 47.3981, 9.5850, SLF_URL),
            ("Chiasso", 45.8320, 9.0312, SLF_URL),
            ("Balerna", 45.8464, 9.0072, SLF_URL),
            ("Morbio Inferiore", 45.8492, 9.0191, SLF_URL),
            ("Vacallo", 45.8447, 9.0334, SLF_URL),
            ("Novazzano", 45.8407, 8.9824, SLF_URL),
            ("Stabio", 45.8485, 8.9364, SLF_URL),
            ("Mendrisio", 45.8700, 8.9800, SLF_URL),
            ("Boncourt", 47.4976, 7.0152, SLF_URL),
            ("Vaduz", 47.1410, 9.5210, SLF_URL),
            ("Schaan", 47.1660, 9.5100, SLF_URL),
            ("Balzers", 47.0667, 9.5028, SLF_URL),
            ("Malbun", 47.1017, 9.6083, SLF_URL),
            ("Ruggell", 47.2380, 9.5254, SLF_URL),
            ("Gamprin", 47.2204, 9.5094, SLF_URL),
            ("Schellenberg", 47.2312, 9.5468, SLF_URL),
            ("Arzo", 45.8750, 8.9450, SLF_URL),
            ("Besazio", 45.8732, 8.9531, SLF_URL),
            ("Colombera", 45.8600, 8.9500, SLF_URL),
            ("Arzo Via al Federale", 45.86880, 8.93956, SLF_URL),
            ("Arzo Via Còst e Vái", 45.86955, 8.94256, SLF_URL),
            ("Novazzano Via Pauzella", 45.83446, 8.97591, SLF_URL),
            ("Pauzella", 45.83328, 8.9710, SLF_URL),
            ("Dirinella", 46.10421, 8.75752, SLF_URL),
            ("Molinazzo", 45.9891, 8.8204, SLF_URL),
            ("Ronco Regina", 45.9727, 8.8516, SLF_URL),
            ("Déridez", 47.5004, 7.0059, SLF_URL),
            ("Val Müstair border", 46.5471, 10.4663, SLF_URL),
            ("Val S-charl border", 46.7132, 10.4158, SLF_URL),
            ("Triesen border 1", 47.0934, 9.5217, SLF_URL),
            ("Triesen border 2", 47.0984, 9.5217, SLF_URL),
            ("Olten", 47.3497, 7.9038, SLF_URL),
            ("Basel", 47.5581, 7.5878, SLF_URL),
            ("Rheinfelden", 47.5544, 7.7923, SLF_URL),
            ("Gelterkinden", 47.4640, 7.8544, SLF_URL),
            ("Neuchâtel", 46.9896, 6.9293, SLF_URL),
            ("Oensingen", 47.2875, 7.7110, SLF_URL),
            ("La Neuveville", 47.0638, 7.0928, SLF_URL),
            ("Colombier NE", 46.9665, 6.8599, SLF_URL),
            ("Vevey", 46.4603, 6.8419, SLF_URL),
            ("Le Bouveret", 46.3829, 6.8540, SLF_URL),
            ("Chéserex", 46.3998, 6.1738, SLF_URL),
            ("Gingins", 46.4095, 6.1779, SLF_URL),
            ("Bevaix", 46.9303, 6.8146, SLF_URL),
            ("Cortaillod", 46.9432, 6.8459, SLF_URL),
            ("Orbe", 46.7241, 6.5318, SLF_URL),
            ("Marly", 46.7748, 7.1602, SLF_URL),
            ("Thun", 46.7583, 7.6281, SLF_URL),
            ("Steffisburg", 46.7775, 7.6354, SLF_URL),
            ("Muri bei Bern", 46.9290, 7.4871, SLF_URL),
            ("Münsingen", 46.8740, 7.5632, SLF_URL),
            ("Belp", 46.8898, 7.4984, SLF_URL),
            ("Konolfingen", 46.8794, 7.6210, SLF_URL),
            ("Grosshöchstetten", 46.9075, 7.6381, SLF_URL),
            ("Signau", 46.9189, 7.7256, SLF_URL),
            ("Luzern", 47.0521, 8.3058, SLF_URL),
            ("Kriens", 47.0341, 8.2808, SLF_URL),
            ("Horw", 47.0185, 8.3108, SLF_URL),
            ("Küssnacht", 47.0838, 8.4386, SLF_URL),
            ("Oberägeri", 47.1347, 8.6133, SLF_URL),
            ("Unterägeri", 47.1374, 8.5845, SLF_URL),
            ("Walchwil", 47.1005, 8.5148, SLF_URL),
            ("Ussbüel", 47.1628, 8.9975, SLF_URL),
            ("Jona", 47.2300, 8.8377, SLF_URL),
            ("Lachen SZ", 47.1924, 8.8524, SLF_URL),
            ("Uznach", 47.2251, 8.9856, SLF_URL),
            ("Schübelbach", 47.1727, 8.9287, SLF_URL),
            ("Eschenbach SG", 47.2402, 8.9217, SLF_URL),
            ("Innsbruck", 47.2692, 11.4041, LAWINEN_REPORT_URL),
            ("Jungholz", 47.5709, 10.4530, LAWINEN_REPORT_URL),
            ("Lienz", 46.8289, 12.7694, LAWINEN_REPORT_URL),
            ("Schladming", 47.3923, 13.6889, LAWINE_STEIERMARK_URL),
            ("Villach", 46.6103, 13.8558, LAWINE_CARINTHIA_URL),
            ("Birnbaum", 46.729, 12.779, LAWINE_CARINTHIA_URL),
            ("Maria Luggau", 46.705, 12.735, LAWINE_CARINTHIA_URL),
            ("Rennweg", 47.017, 13.617, LAWINE_CARINTHIA_URL),
            ("Lavamünd", 46.64, 14.95, LAWINE_CARINTHIA_URL),
            ("Predlitz", 47.067, 13.916, LAWINE_STEIERMARK_URL),
            ("Turracher Höhe", 46.92, 13.87, LAWINE_STEIERMARK_URL),
            ("Vorau", 47.406, 15.890, LAWINE_STEIERMARK_URL),
            ("Pöllau", 47.302, 15.834, LAWINE_STEIERMARK_URL),
            ("Birkfeld", 47.355, 15.694, LAWINE_STEIERMARK_URL),
            ("Bad Schwanberg", 46.757, 15.196, LAWINE_STEIERMARK_URL),
            ("Ligist", 46.996, 15.207, LAWINE_STEIERMARK_URL),
            ("Schäffern", 47.4778, 16.1096, LAWINE_STEIERMARK_URL),
            ("Sinnersdorf", 47.4007, 16.1018, LAWINE_STEIERMARK_URL),
            ("Anger", 47.4746, 16.0812, LAWINE_STEIERMARK_URL),
            ("Elsenau", 47.4432, 16.1238, LAWINE_STEIERMARK_URL),
            ("Götzendorf", 47.4355, 16.1433, LAWINE_STEIERMARK_URL),
            ("Hochgreit", 47.1319, 15.4346, LAWINE_STEIERMARK_URL),
            ("Ursprung", 47.1331, 15.4230, LAWINE_STEIERMARK_URL),
            ("Zösenberg", 47.1375, 15.4491, LAWINE_STEIERMARK_URL),
            ("Zell am See", 47.3233, 12.7967, LAWINE_SALZBURG_URL),
            ("Hallstatt", 47.5622, 13.6493, LAWINE_UPPER_AUSTRIA_URL),
            ("Bad Ischl", 47.7115, 13.6217, LAWINE_UPPER_AUSTRIA_URL),
            ("Gmunden", 47.918, 13.799, LAWINE_UPPER_AUSTRIA_URL),
            ("Altmünster", 47.901, 13.764, LAWINE_UPPER_AUSTRIA_URL),
            ("Ebensee", 47.81, 13.77, LAWINE_UPPER_AUSTRIA_URL),
            ("Schörfling am Attersee", 47.9464, 13.6036, LAWINE_UPPER_AUSTRIA_URL),
            ("Windischgarsten", 47.721, 14.325, LAWINE_UPPER_AUSTRIA_URL),
            ("Mürzzuschlag", 47.605, 15.673, LAWINE_STEIERMARK_URL),
            ("Semmering", 47.633, 15.83, LAWINE_LOWER_AUSTRIA_URL),
            ("Lunz am See", 47.86, 15.04, LAWINE_LOWER_AUSTRIA_URL),
            ("Türnitz", 47.931, 15.491, LAWINE_LOWER_AUSTRIA_URL),
            ("Annaberg", 47.872, 15.377, LAWINE_LOWER_AUSTRIA_URL),
            ("Puchberg", 47.787, 15.911, LAWINE_LOWER_AUSTRIA_URL),
            ("Scheibbs", 48.0054, 15.1675, LAWINE_LOWER_AUSTRIA_URL),
            ("Lilienfeld", 48.0150, 15.5966, LAWINE_LOWER_AUSTRIA_URL),
            ("Hainfeld", 48.0348, 15.7712, LAWINE_LOWER_AUSTRIA_URL),
            ("Aspang Markt", 47.5558, 16.0924, LAWINE_LOWER_AUSTRIA_URL),
            ("Ebenau", 47.7907, 13.1756, LAWINE_SALZBURG_URL),
            ("Grödig", 47.7382, 13.0395, LAWINE_SALZBURG_URL),
            ("Koppl", 47.8078, 13.1554, LAWINE_SALZBURG_URL),
            ("Bludenz", 47.1547, 9.8223, LAWINE_VORARLBERG_URL),
            ("Meran", 46.6713, 11.1594, LAWINEN_REPORT_URL),
            ("Sexten", 46.7025, 12.3511, LAWINEN_REPORT_URL),
            ("Storo", 45.8497, 10.5797, LAWINEN_REPORT_URL),
            ("Lusérn", 45.9214, 11.3245, LAWINEN_REPORT_URL),
            ("Roa", 46.0591, 11.6913, LAWINEN_REPORT_URL),
            ("Case Celeste", 45.9689, 11.6701, LAWINEN_REPORT_URL),
        ] {
            let advisory = alpine_avalanche_advisory(lat, lon, winter());
            let list = single(lat, lon, winter());
            let ok = advisory.as_ref().is_some_and(|a| {
                a.kind == AdvisoryKind::Avalanche && a.url == url
            }) && alpine_avalanche_advisory(lat, lon, summer()).is_none()
                && !list.iter().any(|a| a.kind == AdvisoryKind::Avalanche);
            if !ok {
                failures.push(format!("{name}: expected {url}, got {advisory:?} / {list:?}"));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn inland_and_lowland_places_have_no_extra_links() {
        for (lat, lon) in [
            (52.5200, 13.4050), // Berlin
            (50.9375, 6.9603),  // Cologne
            (50.1109, 8.6821),  // Frankfurt
            (48.1351, 11.5820), // Munich
            (48.2082, 16.3738), // Vienna
            (51.2277, 6.7735),  // Düsseldorf
            (52.7260, 8.2860),  // Vechta
            (53.0508, 8.6308),  // Delmenhorst
            (53.0330, 8.7500),  // Stuhr
            (53.9378, 10.3616), // Bad Segeberg
            (47.3769, 8.5417),  // Zurich
            (47.1660, 8.5150),  // Zug
            (47.4245, 9.3767),  // St. Gallen
            (46.8060, 7.1620),  // Fribourg
            (46.7780, 6.6410),  // Yverdon-les-Bains
            (46.3830, 6.2390),  // Nyon
            (47.1402, 7.2439),  // Biel/Bienne
            (47.1911, 7.3967),  // Grenchen
            (47.4525, 9.6374),  // Sankt Margrethen
            (47.4080, 9.4651),  // Trogen
            (47.4126, 9.4425),  // Speicher
            (46.5740, 6.9291),  // Semsales
            (47.6850, 9.8320),  // Wangen im Allgäu
            (47.6900, 10.0390), // Isny im Allgäu
            (47.8250, 10.0200), // Leutkirch im Allgäu
            (47.6591, 9.9251),  // Eglofstal (BW)
            (47.6531, 9.8063),  // Obermooweiler (BW)
            (47.6737, 10.1132), // Bolsternang (BW)
            (47.6796, 10.0848), // Großholzleute (BW)
            (47.6663, 10.0911), // Argen (BW)
            (47.7161, 10.1175), // Eisenbach (BW)
            (47.5830, 9.8420),  // Scheidegg (outside DE-BY regions)
            (47.6020, 9.8870),  // Lindenberg (outside DE-BY regions)
            (47.8095, 13.0550), // Salzburg
            (48.3060, 14.2860), // Linz
            (48.2000, 15.6300), // St. Pölten
            (47.0700, 15.4400), // Graz
            (46.6239, 14.3076), // Klagenfurt
            (46.6604, 14.6341), // Völkermarkt
            (46.7229, 14.0965), // Feldkirchen
            (46.7673, 14.3577), // Sankt Veit an der Glan
            (46.84, 14.84),     // Wolfsberg (outside active AT regions)
            (46.77, 14.82),     // St. Andrä
            (46.70, 14.87),     // St. Paul
            (47.0494, 15.1502), // Voitsberg
            (46.8146, 15.2138), // Deutschlandsberg
            (47.2809, 15.9692), // Hartberg
            (47.2174, 15.6222), // Weiz
            (46.2029, 11.9467), // i Nori (Veneto)
            (46.2115, 11.9326), // Faustin (Veneto)
            (46.1031, 11.7338), // Rifugio Crosét (Veneto)
            (45.8227, 10.5291), // Ponte Caffaro (Lombardy)
            (53.7090, 9.9892),  // Norderstedt
            (53.7329, 9.9029),  // Quickborn
            (53.5099, 10.2511), // Reinbek
            (53.5411, 10.2136), // Glinde
            (53.4114, 7.7309),  // Wiesmoor
            (53.4696, 7.4824),  // Aurich
            (53.4341, 8.8183),  // Beverstedt
            (53.8456, 10.9336), // Schönberg
            (53.9977, 9.2567),  // Burg in Dithmarschen
            (54.1581, 10.4177), // Plön
            (54.1365, 10.6159), // Eutin
            (54.2359, 10.2818), // Preetz
            (54.1708, 10.5593), // Bad Malente-Gremsmühlen
            (54.1129, 13.0430), // Grimmen
            (54.0946, 12.7584), // Tribsees
            (54.1120, 12.6581), // Bad Sülze
            (54.0766, 12.3770), // Sanitz
        ] {
            assert!(
                single(lat, lon, winter()).is_empty(),
                "unexpected advisories at {lat},{lon}"
            );
        }
    }

    #[test]
    fn foreign_places_inside_zone_shapes_are_ignored() {
        for (name, lat, lon) in [
            ("Chamonix (FR)", 45.9237, 6.8694),
            ("Jougne (FR)", 46.7630, 6.3884),
            ("Bois-d'Amont (FR)", 46.5372, 6.1364),
            ("Goumois (FR)", 47.26156, 6.94929),
            ("Goumois center (FR)", 47.26161, 6.95078),
            ("Lucelle (FR)", 47.42151, 7.24655),
            ("Brémoncourt (FR)", 47.34702, 7.04786),
            ("Weisskirch (FR)", 47.50364, 7.50767),
            ("Chalet des Prés (FR)", 46.83824, 6.44737),
            ("Les Piquets (FR)", 46.73136, 6.37822),
            ("Petit Scholis (FR)", 47.42491, 7.24560),
            ("Kloesterle (FR)", 47.43253, 7.38010),
            ("Bei der Muehle (FR)", 47.47385, 7.44754),
            ("Hameau de Tannenwald (FR)", 47.48469, 7.49036),
            ("Greuze (FR)", 47.32579, 7.01449),
            ("Les Ébourbettes (FR)", 47.44039, 7.22945),
            ("Clivio (IT)", 45.86809, 8.94395),
            ("Clivio Ost (IT)", 45.86780, 8.94456),
            ("Clivio West (IT)", 45.87005, 8.93456),
            ("Ronago (IT)", 45.83228, 8.98364),
            ("Uggiate (IT)", 45.83460, 8.96543),
            ("Uggiate 2 (IT)", 45.82697, 8.97173),
            ("Bizzarone (IT)", 45.83587, 8.94386),
            ("Zenna (IT)", 46.10330, 8.75388),
            ("Zenna Nord (IT)", 46.10800, 8.75000),
            ("Piaggio Valmara (IT)", 46.10095, 8.69536),
            ("Chorzelin (PL)", 53.9500, 14.3000),
            ("Biała Góra (PL)", 53.9500, 14.4500),
            ("Delfzijl (NL)", 53.3311, 6.9246),
        ] {
            assert!(
                single(lat, lon, winter()).is_empty(),
                "{name} returned an advisory"
            );
        }
    }

    #[test]
    fn non_finite_coordinates_are_ignored() {
        assert!(advisories_for(f64::NAN, 10.0, winter()).is_empty());
        assert!(advisories_for(54.0, f64::INFINITY, winter()).is_empty());
        assert!(alpine_avalanche_advisory(f64::NAN, 10.0, winter()).is_none());
        assert!(!in_us_avalanche_zone(f64::NAN, -106.0));
        assert!(!in_us_coastal_zone(40.0, f64::INFINITY));
    }

    #[test]
    fn us_coastal_cities_link_to_noaa_coops_and_inland_places_do_not() {
        for (name, lat, lon) in [
            ("Miami", 25.7617, -80.1918),
            ("Key West", 24.5551, -81.7800),
            ("Tampa", 27.9506, -82.4572),
            ("New Orleans", 29.9511, -90.0715),
            ("Galveston", 29.3013, -94.7977),
            ("Charleston", 32.7765, -79.9311),
            ("Norfolk", 36.8508, -76.2859),
            ("New York", 40.7128, -74.0060),
            ("Boston", 42.3601, -71.0589),
            ("San Diego", 32.7157, -117.1611),
            ("Los Angeles", 34.0522, -118.2437),
            ("San Francisco", 37.7749, -122.4194),
            ("Seattle", 47.6062, -122.3321),
            ("Anchorage", 61.2181, -149.9003),
            ("Juneau", 58.3019, -134.4197),
            ("Honolulu", 21.3069, -157.8583),
            ("San Juan", 18.4655, -66.1057),
            ("Guam", 13.4443, 144.7937),
        ] {
            let list = single(lat, lon, winter());
            let surge: Vec<_> = list
                .iter()
                .filter(|a| {
                    a.kind == AdvisoryKind::StormSurge
                        && a.provider == "NOAA CO-OPS"
                        && a.url == NOAA_COOPS_URL
                })
                .collect();
            assert_eq!(surge.len(), 1, "{name}: {list:?}");
        }
        for (name, lat, lon) in [
            ("Topeka", 39.0473, -95.6752),
            ("Denver", 39.7392, -104.9903),
            ("Dallas", 32.7767, -96.7970),
            ("Atlanta", 33.7490, -84.3880),
            ("Phoenix", 33.4484, -112.0740),
            ("Las Vegas", 36.1699, -115.1398),
            ("Salt Lake City", 40.7608, -111.8910),
            ("Minneapolis", 44.9778, -93.2650),
            ("Chicago", 41.8781, -87.6298),
            ("Pittsburgh", 40.4406, -79.9959),
            ("Vail", 39.6403, -106.3742),
        ] {
            assert!(
                !single(lat, lon, winter())
                    .iter()
                    .any(|a| a.kind == AdvisoryKind::StormSurge && a.provider == "NOAA CO-OPS"),
                "{name} unexpectedly linked NOAA CO-OPS"
            );
        }
    }

    #[test]
    fn us_avalanche_centers_link_to_avalanche_org_in_winter_only() {
        for (name, lat, lon) in [
            ("Vail", 39.6403, -106.3742),
            ("Aspen", 39.1911, -106.8175),
            ("Jackson", 43.4799, -110.7624),
            ("Park City", 40.6461, -111.4980),
            ("Lake Tahoe", 39.0968, -120.0324),
            ("Mammoth Lakes", 37.6485, -118.9721),
            ("Mt. Hood", 45.3735, -121.6959),
            ("Mt. Rainier", 46.8523, -121.7603),
            ("Mt. Washington", 44.2706, -71.3033),
            ("Girdwood", 60.9420, -149.1690),
        ] {
            let winter_adv = us_avalanche_advisory(lat, lon, winter());
            assert_eq!(
                winter_adv.as_ref().map(|a| (
                    a.kind,
                    a.provider.as_str(),
                    a.url,
                )),
                Some((AdvisoryKind::Avalanche, "avalanche.org", AVALANCHE_ORG_URL)),
                "{name}"
            );
            assert!(us_avalanche_advisory(lat, lon, summer()).is_none(), "{name}");
        }
        for (name, lat, lon) in [
            ("Topeka", 39.0473, -95.6752),
            ("Denver", 39.7392, -104.9903),
            ("Seattle", 47.6062, -122.3321),
            ("Portland OR", 45.5152, -122.6784),
            ("Sacramento", 38.5816, -121.4944),
            ("Fresno", 36.7378, -119.7871),
            ("New York", 40.7128, -74.0060),
            ("Miami", 25.7617, -80.1918),
            ("Phoenix", 33.4484, -112.0740),
            ("Boston", 42.3601, -71.0589),
            ("Whistler BC", 50.1163, -122.9574),
            ("Banff AB", 51.1784, -115.5708),
        ] {
            assert!(us_avalanche_advisory(lat, lon, winter()).is_none(), "{name}");
        }
    }
}
