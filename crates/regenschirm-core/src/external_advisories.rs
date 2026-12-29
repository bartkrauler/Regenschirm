//! Contextual links to official storm-surge and avalanche services.
//!
//! These are deliberately not scraped or re-interpreted: the app only points
//! to the responsible official service where one applies to the selected
//! place and season. Inland places without an applicable service return an
//! empty list, so no UI space is spent on irrelevant links.

use crate::storms::point_in_ring;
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

fn avalanche_season(now: DateTime<Utc>) -> bool {
    matches!(now.month(), 11 | 12 | 1 | 2 | 3 | 4 | 5)
}

// Coarse coastal strips: coast and tidal rivers only, not the inland plains.
const NORTH_SEA_COAST: &[(f64, f64)] = &[
    (53.30, 6.50),
    (55.20, 6.50),
    (55.20, 8.65),
    (54.90, 8.70),
    (54.45, 9.15),
    (54.15, 9.10),
    (53.95, 9.60),
    (53.85, 9.80),
    (53.65, 10.15),
    (53.52, 10.30),
    (53.38, 10.25),
    (53.42, 9.80),
    (53.45, 9.30),
    (53.45, 9.00),
    (53.14, 8.88),
    (53.06, 8.86),
    (53.06, 8.58),
    (53.40, 8.30),
    (53.35, 7.90),
    (53.35, 7.60),
    (53.05, 7.55),
    (53.05, 7.30),
    (53.30, 7.20),
    (53.30, 7.00),
];

const BALTIC_COAST: &[(f64, f64)] = &[
    (54.55, 9.30),
    (55.15, 9.30),
    (55.15, 14.50),
    (53.95, 14.50),
    (53.90, 14.35),
    (53.72, 14.20),
    (53.72, 13.80),
    (53.95, 13.55),
    (54.00, 13.50),
    (54.05, 13.15),
    (54.08, 12.70),
    (54.05, 12.30),
    (54.08, 11.85),
    (53.85, 11.72),
    (53.85, 10.65),
    (54.25, 10.02),
    (54.35, 9.90),
    (54.50, 9.55),
    (54.58, 9.28),
];

// Swiss Alps plus the Jura arc, excluding the Mittelland lowlands.
const SWISS_ALPS: &[(f64, f64)] = &[
    (45.82, 6.75),
    (45.82, 9.05),
    (46.10, 9.15),
    (46.15, 10.30),
    (46.45, 10.55),
    (47.00, 10.55),
    (47.47, 9.69),
    (47.40, 9.34),
    (47.29, 9.13),
    (47.15, 9.00),
    (47.16, 8.82),
    (47.10, 8.60),
    (47.00, 8.37),
    (47.02, 8.10),
    (46.98, 7.80),
    (46.86, 7.70),
    (46.73, 7.62),
    (46.76, 7.50),
    (46.88, 7.42),
    (46.83, 7.30),
    (46.76, 7.20),
    (46.72, 7.08),
    (46.68, 6.97),
    (46.55, 6.85),
    (46.42, 6.86),
    (46.30, 6.85),
];

const SWISS_JURA: &[(f64, f64)] = &[
    (47.52, 7.00),
    (47.53, 7.72),
    (47.46, 7.86),
    (47.30, 7.72),
    (47.15, 7.28),
    (47.05, 7.02),
    (46.94, 6.78),
    (46.80, 6.62),
    (46.70, 6.48),
    (46.65, 6.42),
    (46.58, 6.37),
    (46.50, 6.30),
    (46.44, 6.24),
    (46.40, 6.12),
    (46.50, 5.95),
    (46.75, 5.90),
    (47.05, 6.65),
    (47.35, 6.75),
];

const LIECHTENSTEIN: &[(f64, f64)] = &[
    (47.1105, 9.6214),
    (47.1017, 9.6346),
    (47.0840, 9.6338),
    (47.0800, 9.6117),
    (47.0651, 9.6119),
    (47.0548, 9.5913),
    (47.0474, 9.5616),
    (47.0584, 9.5550),
    (47.0637, 9.5421),
    (47.0486, 9.4870),
    (47.0569, 9.4737),
    (47.0664, 9.4738),
    (47.0823, 9.5144),
    (47.0942, 9.5233),
    (47.1348, 9.5138),
    (47.1613, 9.4927),
    (47.1818, 9.4864),
    (47.1975, 9.4897),
    (47.2460, 9.5227),
    (47.2689, 9.5306),
    (47.2425, 9.5674),
    (47.2243, 9.5520),
    (47.2204, 9.5688),
    (47.2059, 9.5851),
    (47.1914, 9.5728),
    (47.1762, 9.5733),
    (47.1708, 9.5648),
    (47.1717, 9.5797),
    (47.1635, 9.5970),
    (47.1498, 9.6055),
    (47.1522, 9.6209),
    (47.1332, 9.6249),
    (47.1287, 9.6352),
    (47.1151, 9.6249),
];

const CLIVIO_EXCLUSION: &[(f64, f64)] = &[
    (45.84478, 8.90406),
    (45.84418, 8.90469),
    (45.84204, 8.90412),
    (45.84182, 8.90831),
    (45.84252, 8.90879),
    (45.84289, 8.91002),
    (45.84329, 8.91026),
    (45.84418, 8.91127),
    (45.84461, 8.91261),
    (45.84455, 8.91289),
    (45.84362, 8.91353),
    (45.84339, 8.91530),
    (45.84935, 8.92069),
    (45.85292, 8.92463),
    (45.86096, 8.93254),
    (45.86268, 8.93488),
    (45.86241, 8.93541),
    (45.86322, 8.93710),
    (45.86347, 8.93868),
    (45.86408, 8.94038),
    (45.86560, 8.94354),
    (45.86698, 8.94530),
    (45.86824, 8.94433),
    (45.86906, 8.94289),
    (45.86958, 8.94238),
    (45.86986, 8.94249),
    (45.87034, 8.94206),
    (45.87016, 8.94177),
    (45.87027, 8.94161),
    (45.86859, 8.93941),
    (45.86738, 8.93743),
    (45.86731, 8.93703),
    (45.86976, 8.93514),
    (45.87013, 8.93460),
    (45.87033, 8.93377),
    (45.86971, 8.93353),
    (45.86977, 8.93286),
    (45.86920, 8.93238),
    (45.86878, 8.93224),
    (45.86773, 8.93227),
    (45.86715, 8.93178),
    (45.86576, 8.93125),
    (45.86578, 8.93024),
    (45.86634, 8.92912),
    (45.86622, 8.92886),
    (45.86584, 8.92875),
    (45.86525, 8.92815),
    (45.86511, 8.92782),
    (45.86566, 8.92588),
    (45.86570, 8.92514),
    (45.86499, 8.92243),
    (45.86344, 8.91851),
    (45.86310, 8.91841),
    (45.86246, 8.91872),
    (45.86176, 8.91814),
    (45.86094, 8.91830),
    (45.85965, 8.91884),
    (45.85912, 8.91883),
    (45.85867, 8.91863),
    (45.85833, 8.91808),
    (45.85825, 8.91752),
    (45.85838, 8.91711),
    (45.85911, 8.91631),
    (45.85925, 8.91505),
    (45.85892, 8.91430),
    (45.85770, 8.91385),
    (45.85731, 8.91406),
    (45.85669, 8.91498),
    (45.85424, 8.91642),
    (45.85369, 8.91637),
    (45.85334, 8.91692),
    (45.85300, 8.91697),
    (45.85279, 8.91600),
    (45.85286, 8.91402),
    (45.85281, 8.91308),
    (45.85259, 8.91302),
    (45.85272, 8.91235),
    (45.85263, 8.91155),
    (45.84681, 8.90753),
    (45.84481, 8.90411),
];

const TICINO_BORDER_PATCHES: &[&[(f64, f64)]] = &[
    &[
        (45.84160, 8.95618),
        (45.83903, 8.96202),
        (45.83637, 8.96146),
        (45.83492, 8.96397),
        (45.83542, 8.96524),
        (45.83437, 8.96625),
        (45.83475, 8.96687),
        (45.83318, 8.96891),
        (45.83283, 8.96850),
        (45.83235, 8.96998),
        (45.83304, 8.97421),
        (45.83456, 8.97604),
        (45.83572, 8.97499),
        (45.83663, 8.97617),
        (45.83574, 8.98166),
        (45.83818, 8.98600),
        (45.84200, 8.98600),
        (45.84173, 8.95631),
    ],
    &[
        (46.11500, 8.74806),
        (46.10331, 8.75705),
        (46.10300, 8.75825),
        (46.10237, 8.75861),
        (46.10157, 8.76002),
        (46.10051, 8.76595),
        (46.10040, 8.76733),
        (46.10081, 8.76803),
        (46.09952, 8.77000),
        (46.11500, 8.77000),
    ],
];

const GERMAN_ISLANDS: &[(f64, f64, f64, f64)] = &[
    (53.54, 53.62, 6.62, 6.84),   // Borkum
    (53.62, 53.72, 6.88, 7.16),   // Juist
    (53.76, 53.81, 7.84, 7.96),   // Wangerooge
    (54.15, 54.21, 7.83, 7.95),   // Helgoland
    (54.47, 54.57, 8.59, 8.71),   // Pellworm
    (54.53, 54.59, 8.51, 8.59),   // Hooge
    (54.22, 54.28, 13.87, 13.96), // Greifswalder Oie
];

// Alpine part of Austria; the province comes from the packed EMMA district
// outlines (AT01-AT09), while this mask keeps lowland cities out.
const AUSTRIAN_ALPS: &[(f64, f64)] = &[
    (46.40, 9.50),
    (47.55, 9.50),
    (47.75, 10.50),
    (47.75, 12.20),
    (47.72, 12.60),
    (47.74, 13.10),
    (47.95, 13.70),
    (47.98, 14.20),
    (48.00, 14.80),
    (48.00, 15.40),
    (47.98, 15.95),
    (47.40, 16.10),
    (47.25, 16.10),
    (47.12, 15.32),
    (46.40, 15.32),
];

const BAVARIAN_ALPS: &[(f64, f64)] = &[
    (47.20, 9.80),
    (47.66, 9.80),
    (47.66, 10.00),
    (47.70, 10.10),
    (47.78, 10.16),
    (47.86, 10.30),
    (47.86, 13.15),
    (47.20, 13.15),
];

fn austrian_service(lat: f64, lon: f64) -> Option<(&'static str, &'static str)> {
    let code = crate::provider::emma::codes_for_point("AT", lat, lon)
        .into_iter()
        .next()?;
    match code {
        "AT08" => Some(("Lawinenwarndienst Vorarlberg", LAWINE_VORARLBERG_URL)),
        "AT07" => Some(("lawinen.report", LAWINEN_REPORT_URL)),
        "AT05" => Some(("Lawinenwarndienst Salzburg", LAWINE_SALZBURG_URL)),
        "AT02" => Some(("Lawinenwarndienst Kärnten", LAWINE_CARINTHIA_URL)),
        "AT06" => Some(("Lawinenwarndienst Steiermark", LAWINE_STEIERMARK_URL)),
        "AT04" => Some(("Lawinenwarndienst Oberösterreich", LAWINE_UPPER_AUSTRIA_URL)),
        "AT03" => Some(("Lawinenwarndienst Niederösterreich", LAWINE_LOWER_AUSTRIA_URL)),
        _ => None,
    }
}

fn german_north_sea(lat: f64, lon: f64) -> bool {
    point_in_ring(lat, lon, NORTH_SEA_COAST)
}

fn german_baltic_sea(lat: f64, lon: f64) -> bool {
    point_in_ring(lat, lon, BALTIC_COAST)
}

fn bavarian_alps(lat: f64, lon: f64) -> bool {
    point_in_ring(lat, lon, BAVARIAN_ALPS)
}

fn swiss_alps(lat: f64, lon: f64) -> bool {
    point_in_ring(lat, lon, SWISS_ALPS) || point_in_ring(lat, lon, SWISS_JURA)
}

fn liechtenstein(lat: f64, lon: f64) -> bool {
    point_in_ring(lat, lon, LIECHTENSTEIN)
}

fn ticino_border_patch(lat: f64, lon: f64) -> bool {
    TICINO_BORDER_PATCHES
        .iter()
        .any(|ring| point_in_ring(lat, lon, ring))
}

fn german_island(lat: f64, lon: f64) -> bool {
    GERMAN_ISLANDS
        .iter()
        .any(|&(min_lat, max_lat, min_lon, max_lon)| {
            (min_lat..=max_lat).contains(&lat) && (min_lon..=max_lon).contains(&lon)
        })
}

fn austrian_alps(lat: f64, lon: f64) -> bool {
    point_in_ring(lat, lon, AUSTRIAN_ALPS)
}

fn south_tyrol_trentino(lat: f64, lon: f64) -> bool {
    crate::provider::emma::exact_codes_for_point("IT", lat, lon).contains(&"IT002")
}

fn advisory_country(lat: f64, lon: f64) -> Option<&'static str> {
    if !crate::provider::emma::exact_codes_for_point("AT", lat, lon).is_empty() {
        return Some("AT");
    }
    if crate::provider::emma::exact_codes_for_point("IT", lat, lon).contains(&"IT002") {
        return Some("IT");
    }
    if liechtenstein(lat, lon) || ticino_border_patch(lat, lon) {
        return Some("CH");
    }
    if german_island(lat, lon) {
        return Some("DE");
    }
    let country = crate::provider::geo::country_code(lat, lon);
    match crate::provider::resolve(lat, lon) {
        crate::provider::ProviderId::Dwd => Some("DE"),
        crate::provider::ProviderId::MeteoSwiss
            if country == Some("CH") && !point_in_ring(lat, lon, CLIVIO_EXCLUSION) =>
        {
            Some("CH")
        }
        // The coarse Natural Earth AT ring catches some German and Swiss
        // border towns; exact EMMA AT above already handled Austria.
        crate::provider::ProviderId::GeoSphere if bavarian_alps(lat, lon) => Some("DE"),
        crate::provider::ProviderId::GeoSphere if swiss_alps(lat, lon) => Some("CH"),
        // Small German islands fall outside the weather-routing ring or are
        // claimed by a neighbouring country's coarse coast.
        crate::provider::ProviderId::OpenMeteo
            if country == Some("DE")
                && (german_north_sea(lat, lon)
                    || german_baltic_sea(lat, lon)
                    || bavarian_alps(lat, lon)) =>
        {
            Some("DE")
        }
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

/// Official advisories relevant to a coordinate and date.
pub fn advisories_for(lat: f64, lon: f64, now: DateTime<Utc>) -> Vec<ExternalAdvisory> {
    if !lat.is_finite() || !lon.is_finite() {
        return Vec::new();
    }
    let country = advisory_country(lat, lon);
    let mut out = Vec::new();
    match country {
        Some("DE") => {
            if german_north_sea(lat, lon) {
                out.push(advisory(
                    AdvisoryKind::StormSurge,
                    "Official storm surge forecast",
                    &crate::i18n::tr("BSH North Sea"),
                    BSH_NORTH_SEA_URL,
                ));
            } else if german_baltic_sea(lat, lon) {
                out.push(advisory(
                    AdvisoryKind::StormSurge,
                    "Official storm surge forecast",
                    &crate::i18n::tr("BSH Baltic Sea"),
                    BSH_BALTIC_SEA_URL,
                ));
            }
            if bavarian_alps(lat, lon) && avalanche_season(now) {
                out.push(advisory(
                    AdvisoryKind::Avalanche,
                    "Official avalanche bulletin",
                    "LfU Bayern",
                    LFU_BAVARIA_URL,
                ));
            }
        }
        Some("CH") if swiss_alps(lat, lon) && avalanche_season(now) => {
            out.push(advisory(
                AdvisoryKind::Avalanche,
                "Official avalanche bulletin",
                "SLF",
                SLF_URL,
            ));
        }
        Some("AT") if austrian_alps(lat, lon) && avalanche_season(now) => {
            if let Some((provider, url)) = austrian_service(lat, lon) {
                out.push(advisory(
                    AdvisoryKind::Avalanche,
                    "Official avalanche bulletin",
                    provider,
                    url,
                ));
            }
        }
        Some("IT") if south_tyrol_trentino(lat, lon) && avalanche_season(now) => {
            out.push(advisory(
                AdvisoryKind::Avalanche,
                "Official avalanche bulletin",
                "lawinen.report",
                LAWINEN_REPORT_URL,
            ));
        }
        _ => {}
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
            ("Papenburg", 53.1080, 7.3660, BSH_NORTH_SEA_URL),
            ("Leerort", 53.2150, 7.4260, BSH_NORTH_SEA_URL),
            ("Leda-Sperrwerk", 53.2140, 7.4740, BSH_NORTH_SEA_URL),
            ("Zollenspieker", 53.3990, 10.1850, BSH_NORTH_SEA_URL),
            ("Rostock", 54.0924, 12.0991, BSH_BALTIC_SEA_URL),
            ("Rügen", 54.4200, 13.4000, BSH_BALTIC_SEA_URL),
            ("Kiel", 54.3233, 10.1228, BSH_BALTIC_SEA_URL),
            ("Schleswig", 54.5110, 9.5690, BSH_BALTIC_SEA_URL),
            ("Lübeck", 53.8655, 10.6866, BSH_BALTIC_SEA_URL),
            ("Wismar", 53.8917, 11.4649, BSH_BALTIC_SEA_URL),
            ("Boltenhagen", 53.9883, 11.2089, BSH_BALTIC_SEA_URL),
            ("Usedom", 53.8750, 13.9240, BSH_BALTIC_SEA_URL),
            ("Karnin", 53.8440, 13.8590, BSH_BALTIC_SEA_URL),
            ("Ueckermünde", 53.7500, 14.0670, BSH_BALTIC_SEA_URL),
            ("Grambin", 53.7530, 14.0240, BSH_BALTIC_SEA_URL),
            ("Greifswalder Oie", 54.2500, 13.9200, BSH_BALTIC_SEA_URL),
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
        let garmisch = (47.4917, 11.0955);
        let winter_list = single(garmisch.0, garmisch.1, winter());
        assert_eq!(winter_list.len(), 1);
        assert_eq!(winter_list[0].kind, AdvisoryKind::Avalanche);
        assert_eq!(winter_list[0].url, LFU_BAVARIA_URL);
        assert!(single(garmisch.0, garmisch.1, summer()).is_empty());

        for (name, lat, lon) in [
            ("Scheidegg", 47.5830, 9.8420),
            ("Lindenberg", 47.6020, 9.8870),
            ("Marktschellenberg", 47.6960, 13.0463),
            ("Kiefersfelden", 47.6138, 12.1888),
        ] {
            let list = single(lat, lon, winter());
            assert_eq!(list.len(), 1, "{name}");
            assert_eq!(list[0].url, LFU_BAVARIA_URL, "{name}");
        }

        let zermatt = single(46.0207, 7.7491, winter());
        assert_eq!(zermatt.len(), 1);
        assert_eq!(zermatt[0].url, SLF_URL);

        let liestal = single(47.4843, 7.7351, winter());
        assert_eq!(liestal.len(), 1);
        assert_eq!(liestal[0].url, SLF_URL);

        for (name, lat, lon) in [
            ("Samnaun", 46.9538, 10.3620),
            ("Müstair", 46.6260, 10.4460),
            ("Poschiavo", 46.3242, 10.0575),
            ("Brusio", 46.2582, 10.1238),
            ("Vicosoprano", 46.3511, 9.6235),
            ("Appenzell", 47.3308, 9.4086),
            ("Stans", 46.9580, 8.3660),
            ("Schwyz", 47.0200, 8.6500),
            ("Einsiedeln", 47.1280, 8.7500),
            ("Muotathal", 46.9740, 8.7660),
            ("Altstätten", 47.3780, 9.5480),
            ("Ebnat-Kappel", 47.2610, 9.1240),
            ("Langnau", 46.9390, 7.7870),
            ("Schwarzenburg", 46.8180, 7.3420),
            ("Schüpfheim", 46.9510, 8.0160),
            ("Bulle", 46.6190, 7.0570),
            ("Charmey", 46.6200, 7.1600),
            ("Montreux", 46.4300, 6.9100),
            ("Le Sentier", 46.6000, 6.2300),
            ("L'Abbaye", 46.6500, 6.3200),
            ("Saint-Cergue", 46.4440, 6.1580),
            ("La Roche", 46.6967, 7.1393),
            ("Vaulruz", 46.6208, 6.9883),
            ("Entlebuch", 46.9922, 8.0646),
            ("Hundwil", 47.3657, 9.3183),
            ("Waldstatt", 47.3571, 9.2813),
            ("Stein AR", 47.3780, 9.3417),
            ("Oberriet", 47.3209, 9.5681),
            ("Diepoldsau", 47.3860, 9.6556),
            ("Widnau", 47.4083, 9.6332),
            ("Heerbrugg", 47.4149, 9.6268),
            ("Au SG", 47.4309, 9.6345),
            ("Sankt Margrethen", 47.4525, 9.6374),
            ("Partnun", 46.9956, 9.8575),
            ("Martina", 46.8846, 10.4632),
            ("Berneck", 47.4256, 9.6162),
            ("Balgach", 47.4056, 9.6070),
            ("Rebstein", 47.3981, 9.5850),
            ("Chiasso", 45.8320, 9.0312),
            ("Balerna", 45.8464, 9.0072),
            ("Morbio Inferiore", 45.8492, 9.0191),
            ("Vacallo", 45.8447, 9.0334),
            ("Novazzano", 45.8407, 8.9824),
            ("Stabio", 45.8485, 8.9364),
            ("Mendrisio", 45.8700, 8.9800),
            ("Boncourt", 47.4976, 7.0152),
            ("Vaduz", 47.1410, 9.5210),
            ("Schaan", 47.1660, 9.5100),
            ("Balzers", 47.0667, 9.5028),
            ("Malbun", 47.1017, 9.6083),
            ("Ruggell", 47.2380, 9.5254),
            ("Gamprin", 47.2204, 9.5094),
            ("Schellenberg", 47.2312, 9.5468),
            ("Pauzella", 45.83328, 8.9710),
            ("Dirinella", 46.10421, 8.75752),
            ("Arzo", 45.8750, 8.9450),
            ("Besazio", 45.8732, 8.9531),
            ("Colombera", 45.8600, 8.9500),
            ("Arzo Via al Federale", 45.86880, 8.93956),
            ("Arzo Via Còst e Vái", 45.86955, 8.94256),
            ("Novazzano Via Pauzella", 45.83446, 8.97591),
        ] {
            let list = single(lat, lon, winter());
            assert_eq!(list.len(), 1, "{name}");
            assert_eq!(list[0].url, SLF_URL, "{name}");
        }

        for (name, lat, lon, url) in [
            ("Innsbruck", 47.2692, 11.4041, LAWINEN_REPORT_URL),
            ("Jungholz", 47.5709, 10.4530, LAWINEN_REPORT_URL),
            ("Lienz", 46.8289, 12.7694, LAWINEN_REPORT_URL),
            ("Schladming", 47.3923, 13.6889, LAWINE_STEIERMARK_URL),
            ("Villach", 46.6103, 13.8558, LAWINE_CARINTHIA_URL),
            ("Birnbaum", 46.729, 12.779, LAWINE_CARINTHIA_URL),
            ("Maria Luggau", 46.705, 12.735, LAWINE_CARINTHIA_URL),
            ("Rennweg", 47.017, 13.617, LAWINE_CARINTHIA_URL),
            ("Wolfsberg", 46.84, 14.84, LAWINE_CARINTHIA_URL),
            ("St. Andrä", 46.77, 14.82, LAWINE_CARINTHIA_URL),
            ("St. Paul", 46.70, 14.87, LAWINE_CARINTHIA_URL),
            ("Lavamünd", 46.64, 14.95, LAWINE_CARINTHIA_URL),
            ("Predlitz", 47.067, 13.916, LAWINE_STEIERMARK_URL),
            ("Turracher Höhe", 46.92, 13.87, LAWINE_STEIERMARK_URL),
            ("Vorau", 47.406, 15.890, LAWINE_STEIERMARK_URL),
            ("Pöllau", 47.302, 15.834, LAWINE_STEIERMARK_URL),
            ("Birkfeld", 47.355, 15.694, LAWINE_STEIERMARK_URL),
            ("Bad Schwanberg", 46.757, 15.196, LAWINE_STEIERMARK_URL),
            ("Ligist", 46.996, 15.207, LAWINE_STEIERMARK_URL),
            ("Köflach", 47.064, 15.089, LAWINE_STEIERMARK_URL),
            ("Zell am See", 47.3233, 12.7967, LAWINE_SALZBURG_URL),
            ("Hallstatt", 47.5622, 13.6493, LAWINE_UPPER_AUSTRIA_URL),
            ("Bad Ischl", 47.7115, 13.6217, LAWINE_UPPER_AUSTRIA_URL),
            ("Gmunden", 47.918, 13.799, LAWINE_UPPER_AUSTRIA_URL),
            ("Altmünster", 47.901, 13.764, LAWINE_UPPER_AUSTRIA_URL),
            ("Ebensee", 47.81, 13.77, LAWINE_UPPER_AUSTRIA_URL),
            ("Windischgarsten", 47.721, 14.325, LAWINE_UPPER_AUSTRIA_URL),
            ("Mürzzuschlag", 47.605, 15.673, LAWINE_STEIERMARK_URL),
            ("Semmering", 47.633, 15.83, LAWINE_LOWER_AUSTRIA_URL),
            ("Lunz am See", 47.86, 15.04, LAWINE_LOWER_AUSTRIA_URL),
            ("Türnitz", 47.931, 15.491, LAWINE_LOWER_AUSTRIA_URL),
            ("Annaberg", 47.872, 15.377, LAWINE_LOWER_AUSTRIA_URL),
            ("Puchberg", 47.787, 15.911, LAWINE_LOWER_AUSTRIA_URL),
            ("Bludenz", 47.1547, 9.8223, LAWINE_VORARLBERG_URL),
        ] {
            let list = single(lat, lon, winter());
            assert_eq!(list.len(), 1, "{name}");
            assert_eq!(list[0].url, url, "{name}");
        }

        // South Tyrol uses lawinen.report too, but only in season.
        for (lat, lon) in [
            (46.6713, 11.1594),
            (46.7025, 12.3511),
            (45.8497, 10.5797),
        ] {
            let list = single(lat, lon, winter());
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].url, LAWINEN_REPORT_URL);
            assert!(single(lat, lon, summer()).is_empty());
        }
    }

    #[test]
    fn inland_and_lowland_places_have_no_extra_links() {
        for (lat, lon) in [
            (52.5200, 13.4050), // Berlin
            (50.9375, 6.9603),  // Cologne
            (50.1109, 8.6821),  // Frankfurt
            (48.1351, 11.5820), // Munich
            (48.2082, 16.3738), // Vienna (outside the alpine box)
            (51.2277, 6.7735),  // Düsseldorf
            (53.1435, 8.2146),  // Oldenburg (inland behind the North Sea coast)
            (53.0508, 8.6308),  // Delmenhorst (inland west of Bremen)
            (53.0330, 8.7500),  // Stuhr (inland south of Bremen)
            (53.9378, 10.3616), // Bad Segeberg (inland behind the Baltic coast)
            (47.3769, 8.5417),  // Zurich (Swiss Mittelland)
            (47.1660, 8.5150),  // Zug (Swiss Mittelland)
            (47.4245, 9.3767),  // St. Gallen (Swiss Mittelland)
            (46.7580, 7.6280),  // Thun (Swiss Mittelland)
            (46.8060, 7.1620),  // Fribourg (Swiss Mittelland)
            (46.7780, 6.6410),  // Yverdon-les-Bains (Lake Neuchâtel lowland)
            (46.3830, 6.2390),  // Nyon (Lake Geneva lowland)
            (47.6850, 9.8320),  // Wangen im Allgäu (Baden-Württemberg)
            (47.6900, 10.0390), // Isny im Allgäu (Baden-Württemberg)
            (47.8250, 10.0200), // Leutkirch im Allgäu (Baden-Württemberg)
            (47.8095, 13.0550), // Salzburg (outside the Austrian Alps)
            (48.3060, 14.2860), // Linz (outside the Austrian Alps)
            (48.2000, 15.6300), // St. Pölten (outside the Austrian Alps)
            (47.0700, 15.4400), // Graz (lowland east)
            (46.2585, 10.5085), // Ponte di Legno (Lombardy)
            (46.5369, 12.1357), // Cortina d'Ampezzo (Veneto)
            (46.1425, 12.2167), // Belluno (Veneto)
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
            ("Chamonix (FR, inside Swiss Alps)", 45.9237, 6.8694),
            ("Jougne (FR, inside Swiss Jura)", 46.7630, 6.3884),
            ("Bois-d'Amont (FR, inside Swiss Jura)", 46.5372, 6.1364),
            ("Goumois (FR, inside Swiss Jura)", 47.26156, 6.94929),
            ("Lucelle (FR, inside Swiss Jura)", 47.4228, 7.2476),
            ("Les Ébourbettes (FR, inside Swiss Jura)", 47.44039, 7.22945),
            ("Clivio (IT, inside Swiss Alps)", 45.86809, 8.94395),
            ("Ronago (IT, inside Ticino patch)", 45.83228, 8.98364),
            ("Uggiate con Ronago (IT, inside Ticino patch)", 45.82697, 8.97173),
            ("Bizzarone (IT, inside Ticino patch)", 45.83587, 8.94386),
            ("Zenna (IT, inside Ticino patch)", 46.1000, 8.7500),
            ("Bassano (IT, inside Ticino patch)", 46.0950, 8.7500),
            ("Chorzelin (PL, inside Baltic coast)", 53.9500, 14.3000),
            ("Biała Góra (PL, inside Baltic coast)", 53.9500, 14.4500),
            ("Clivio Ost (IT, inside Swiss Alps)", 45.86780, 8.94456),
            ("Clivio West (IT, inside Swiss Alps)", 45.87005, 8.93456),
            ("Uggiate Via Somazzo (IT)", 45.83460, 8.96543),
            ("Zenna Via ai Monti (IT)", 46.10330, 8.75388),
            ("Zenna Nord (IT)", 46.10800, 8.75000),
            ("Delfzijl (NL, inside North Sea coast)", 53.3311, 6.9246),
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
    }
}
