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
    (53.45, 8.80),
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
    (53.85, 10.72),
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
    (46.45, 9.60),
    (46.50, 10.15),
    (46.80, 10.55),
    (47.05, 10.10),
    (47.10, 9.55),
    (47.05, 9.05),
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
    (45.7..=47.1).contains(&lat) && (10.4..=12.5).contains(&lon)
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
            out.push(advisory(
                AdvisoryKind::Avalanche,
                "Official avalanche bulletin",
                "lawinen.report",
                LAWINEN_REPORT_URL,
            ));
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
            ("Rostock", 54.0924, 12.0991, BSH_BALTIC_SEA_URL),
            ("Rügen", 54.4200, 13.4000, BSH_BALTIC_SEA_URL),
            ("Kiel", 54.3233, 10.1228, BSH_BALTIC_SEA_URL),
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

        let innsbruck = single(47.2692, 11.4041, winter());
        assert_eq!(innsbruck.len(), 1);
        assert_eq!(innsbruck[0].url, LAWINEN_REPORT_URL);

        let schladming = single(47.3923, 13.6889, winter());
        assert_eq!(schladming.len(), 1);
        assert_eq!(schladming[0].url, LAWINEN_REPORT_URL);

        // South Tyrol uses lawinen.report too, but only in season.
        let meran = single(46.6713, 11.1594, winter());
        assert_eq!(meran.len(), 1);
        assert_eq!(meran[0].url, LAWINEN_REPORT_URL);
        assert!(single(46.6713, 11.1594, summer()).is_empty());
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
            (47.8095, 13.0550), // Salzburg (outside the Austrian Alps)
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
