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
    (53.48, 10.10),
    (53.42, 9.80),
    (53.45, 9.30),
    (53.45, 9.00),
    (53.02, 8.95),
    (53.02, 8.62),
    (53.40, 8.30),
    (53.35, 7.90),
    (53.30, 7.50),
    (53.30, 7.00),
];

const BALTIC_COAST: &[(f64, f64)] = &[
    (54.55, 9.30),
    (55.15, 9.30),
    (55.15, 14.50),
    (53.95, 14.50),
    (53.90, 14.25),
    (53.95, 13.85),
    (54.00, 13.50),
    (54.05, 13.15),
    (54.08, 12.70),
    (54.05, 12.30),
    (54.08, 11.85),
    (53.85, 11.72),
    (53.85, 10.65),
    (54.25, 10.02),
    (54.40, 9.85),
    (54.55, 9.55),
    (54.60, 9.30),
];

// Swiss Alps plus the Jura arc, excluding the Mittelland lowlands.
const SWISS_ALPS: &[(f64, f64)] = &[
    (45.85, 6.75),
    (45.85, 9.05),
    (46.10, 9.15),
    (46.35, 9.60),
    (46.45, 10.55),
    (47.00, 10.55),
    (47.37, 9.42),
    (47.15, 9.05),
    (46.95, 8.65),
    (46.90, 8.15),
    (46.76, 7.80),
    (46.72, 7.55),
    (46.60, 7.25),
    (46.45, 6.95),
    (46.30, 6.85),
];

const SWISS_JURA: &[(f64, f64)] = &[
    (47.50, 7.05),
    (47.53, 7.72),
    (47.46, 7.86),
    (47.30, 7.72),
    (47.15, 7.28),
    (47.05, 7.02),
    (46.94, 6.78),
    (46.75, 6.50),
    (46.65, 6.30),
    (46.60, 6.10),
    (46.75, 6.05),
    (47.05, 6.65),
    (47.35, 6.75),
];

const SOUTH_TYROL_TRENTINO: &[(f64, f64)] = &[
    (46.90, 10.40),
    (47.10, 11.00),
    (47.10, 12.20),
    (46.95, 12.45),
    (46.70, 12.45),
    (46.66, 12.30),
    (46.55, 12.05),
    (46.45, 11.95),
    (46.20, 11.75),
    (45.85, 11.35),
    (45.70, 11.05),
    (45.72, 10.75),
    (45.95, 10.45),
    (46.40, 10.35),
    (46.70, 10.45),
];

// Coarse Austrian province outlines, clipped to the alpine zone, so each
// place links to its own provincial avalanche service.
const VORARLBERG: &[&[(f64, f64)]] = &[
    &[
        (47.03, 10.13), (46.84, 10.11), (47.06, 9.61), (47.27, 9.53), (47.39, 9.67),
        (47.51, 9.56), (47.60, 9.80), (47.36, 10.10), (47.39, 10.23), (47.03, 10.14),
    ],
];
const TYROL: &[&[(f64, f64)]] = &[
    &[
        (46.86, 10.62), (46.86, 10.47), (47.00, 10.39), (46.87, 10.23), (46.92, 10.10),
        (47.27, 10.18), (47.38, 10.44), (47.56, 10.45), (47.40, 11.27), (47.60, 11.64),
        (47.61, 12.20), (47.70, 12.16), (47.70, 12.44), (47.48, 12.70), (47.32, 12.47),
        (47.30, 12.11), (47.08, 12.13), (46.97, 11.16), (46.77, 11.02), (46.87, 10.65),
    ],
    &[
        (46.71, 12.40), (47.01, 12.13), (47.16, 12.48), (47.04, 12.77), (46.79, 12.96),
        (46.66, 12.69), (46.71, 12.40),
    ],
];
const SALZBURG: &[&[(f64, f64)]] = &[
    &[
        (47.00, 13.70), (47.16, 12.48), (47.08, 12.14), (47.31, 12.12), (47.32, 12.47),
        (47.48, 12.70), (47.67, 12.60), (47.67, 12.78), (47.46, 13.00), (47.70, 13.06),
        (47.70, 13.54), (47.53, 13.48), (47.29, 13.60), (47.29, 13.82), (47.13, 14.00),
        (46.95, 13.81), (47.00, 13.70),
    ],
];
const CARINTHIA: &[&[(f64, f64)]] = &[
    &[
        (46.44, 14.44), (46.64, 12.73), (46.74, 12.72), (46.79, 12.97), (46.96, 12.75),
        (47.13, 12.73), (47.01, 13.07), (47.06, 13.64), (46.91, 13.85), (47.08, 14.20),
        (46.98, 14.39), (47.05, 14.85), (46.91, 15.03), (46.65, 15.07), (46.40, 14.59),
        (46.44, 14.44),
    ],
];
const STYRIA: &[&[(f64, f64)]] = &[
    &[
        (47.70, 15.20), (46.65, 15.20), (46.65, 15.08), (46.91, 15.03), (47.05, 14.84),
        (46.98, 14.39), (47.08, 14.20), (46.94, 13.78), (47.13, 14.00), (47.29, 13.82),
        (47.29, 13.60), (47.48, 13.59), (47.52, 13.76), (47.67, 13.71), (47.61, 14.31),
        (47.70, 14.53),
    ],
];
const UPPER_AUSTRIA: &[&[(f64, f64)]] = &[
    &[
        (47.58, 13.71), (47.46, 13.72), (47.51, 13.49), (47.70, 13.54), (47.70, 14.53),
        (47.61, 14.31), (47.70, 13.76), (47.58, 13.70),
    ],
];

fn in_polygons(lat: f64, lon: f64, polygons: &[&[(f64, f64)]]) -> bool {
    polygons.iter().any(|ring| point_in_ring(lat, lon, ring))
}

fn austrian_service(lat: f64, lon: f64) -> Option<(&'static str, &'static str)> {
    [
        (VORARLBERG, "Lawinenwarndienst Vorarlberg", LAWINE_VORARLBERG_URL),
        (TYROL, "lawinen.report", LAWINEN_REPORT_URL),
        (SALZBURG, "Lawinenwarndienst Salzburg", LAWINE_SALZBURG_URL),
        (CARINTHIA, "Lawinenwarndienst Kärnten", LAWINE_CARINTHIA_URL),
        (STYRIA, "Lawinenwarndienst Steiermark", LAWINE_STEIERMARK_URL),
        (UPPER_AUSTRIA, "Lawinenwarndienst Oberösterreich", LAWINE_UPPER_AUSTRIA_URL),
    ]
    .into_iter()
    .find_map(|(polygons, provider, url)| {
        in_polygons(lat, lon, polygons).then_some((provider, url))
    })
}

fn german_north_sea(lat: f64, lon: f64) -> bool {
    point_in_ring(lat, lon, NORTH_SEA_COAST)
}

fn german_baltic_sea(lat: f64, lon: f64) -> bool {
    point_in_ring(lat, lon, BALTIC_COAST)
}

fn bavarian_alps(lat: f64, lon: f64) -> bool {
    (47.2..=47.85).contains(&lat) && (9.8..=13.15).contains(&lon)
}

fn swiss_alps(lat: f64, lon: f64) -> bool {
    point_in_ring(lat, lon, SWISS_ALPS) || point_in_ring(lat, lon, SWISS_JURA)
}

fn austrian_alps(lat: f64, lon: f64) -> bool {
    (46.4..=47.7).contains(&lat) && (9.5..=15.2).contains(&lon)
}

fn south_tyrol_trentino(lat: f64, lon: f64) -> bool {
    point_in_ring(lat, lon, SOUTH_TYROL_TRENTINO)
}

fn advisory(
    kind: AdvisoryKind,
    title_key: &str,
    provider_key: &str,
    url: &'static str,
) -> ExternalAdvisory {
    ExternalAdvisory {
        kind,
        title: crate::i18n::tr(title_key),
        provider: crate::i18n::tr(provider_key),
        url,
    }
}

/// Official advisories relevant to a coordinate and date.
pub fn advisories_for(lat: f64, lon: f64, now: DateTime<Utc>) -> Vec<ExternalAdvisory> {
    if !lat.is_finite() || !lon.is_finite() {
        return Vec::new();
    }
    let country = crate::provider::geo::country_code(lat, lon);
    let mut out = Vec::new();
    match country {
        Some("DE") => {
            if german_north_sea(lat, lon) {
                out.push(advisory(
                    AdvisoryKind::StormSurge,
                    "Official storm surge forecast",
                    "BSH North Sea",
                    BSH_NORTH_SEA_URL,
                ));
            } else if german_baltic_sea(lat, lon) {
                out.push(advisory(
                    AdvisoryKind::StormSurge,
                    "Official storm surge forecast",
                    "BSH Baltic Sea",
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
            ("Cuxhaven", 53.8593, 8.6879, BSH_NORTH_SEA_URL),
            ("Bremen", 53.0793, 8.8017, BSH_NORTH_SEA_URL),
            ("Rostock", 54.0924, 12.0991, BSH_BALTIC_SEA_URL),
            ("Rügen", 54.4200, 13.4000, BSH_BALTIC_SEA_URL),
            ("Kiel", 54.3233, 10.1228, BSH_BALTIC_SEA_URL),
            ("Lübeck", 53.8655, 10.6866, BSH_BALTIC_SEA_URL),
            ("Wismar", 53.8917, 11.4649, BSH_BALTIC_SEA_URL),
            ("Boltenhagen", 53.9883, 11.2089, BSH_BALTIC_SEA_URL),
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

        let zermatt = single(46.0207, 7.7491, winter());
        assert_eq!(zermatt.len(), 1);
        assert_eq!(zermatt[0].url, SLF_URL);

        let liestal = single(47.4843, 7.7351, winter());
        assert_eq!(liestal.len(), 1);
        assert_eq!(liestal[0].url, SLF_URL);

        for (name, lat, lon) in [
            ("Samnaun", 46.9538, 10.3620),
            ("Müstair", 46.6260, 10.4460),
            ("Appenzell", 47.3308, 9.4086),
        ] {
            let list = single(lat, lon, winter());
            assert_eq!(list.len(), 1, "{name}");
            assert_eq!(list[0].url, SLF_URL, "{name}");
        }

        for (name, lat, lon, url) in [
            ("Innsbruck", 47.2692, 11.4041, LAWINEN_REPORT_URL),
            ("Lienz", 46.8289, 12.7694, LAWINEN_REPORT_URL),
            ("Schladming", 47.3923, 13.6889, LAWINE_STEIERMARK_URL),
            ("Villach", 46.6103, 13.8558, LAWINE_CARINTHIA_URL),
            ("Zell am See", 47.3233, 12.7967, LAWINE_SALZBURG_URL),
            ("Hallstatt", 47.5622, 13.6493, LAWINE_UPPER_AUSTRIA_URL),
            ("Bludenz", 47.1547, 9.8223, LAWINE_VORARLBERG_URL),
        ] {
            let list = single(lat, lon, winter());
            assert_eq!(list.len(), 1, "{name}");
            assert_eq!(list[0].url, url, "{name}");
        }

        // South Tyrol uses lawinen.report too, but only in season.
        for (lat, lon) in [(46.6713, 11.1594), (46.7025, 12.3511)] {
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
            (53.9378, 10.3616), // Bad Segeberg (inland behind the Baltic coast)
            (47.3769, 8.5417),  // Zurich (Swiss Mittelland)
            (47.4245, 9.3767),  // St. Gallen (Swiss Mittelland)
            (47.8095, 13.0550), // Salzburg (outside the Austrian Alps)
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
