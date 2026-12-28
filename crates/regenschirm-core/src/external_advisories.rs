//! Contextual links to official storm-surge and avalanche services.
//!
//! These are deliberately not scraped or re-interpreted: the app only points
//! to the responsible official service where one applies to the selected
//! place and season. Inland places without an applicable service return an
//! empty list, so no UI space is spent on irrelevant links.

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

fn german_north_sea(lat: f64, lon: f64) -> bool {
    if !(52.9..=55.2).contains(&lat) || !(6.5..=10.3).contains(&lon) {
        return false;
    }
    // West of the Elbe/Hamburg the North Sea coast reaches further east;
    // north of the Elbe only Schleswig-Holstein's west coast and islands do.
    if lat < 53.75 {
        lon <= 10.3
    } else {
        lon <= 9.2
    }
}

fn german_baltic_sea(lat: f64, lon: f64) -> bool {
    if !(53.75..=55.2).contains(&lat) || !(9.3..=14.5).contains(&lon) {
        return false;
    }
    // Flensburg sits on the Baltic side of Schleswig-Holstein, just west of
    // the 10° meridian used by the rest of the Baltic coast.
    lon >= 10.0 || lat >= 54.4
}

fn bavarian_alps(lat: f64, lon: f64) -> bool {
    (47.2..=47.85).contains(&lat) && (9.8..=13.15).contains(&lon)
}

fn swiss_alps(lat: f64, lon: f64) -> bool {
    (45.7..=47.9).contains(&lat) && (5.8..=10.6).contains(&lon)
}

fn austrian_alps(lat: f64, lon: f64) -> bool {
    (46.3..=47.9).contains(&lat) && (9.5..=13.2).contains(&lon)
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

        let innsbruck = single(47.2692, 11.4041, winter());
        assert_eq!(innsbruck.len(), 1);
        assert_eq!(innsbruck[0].url, LAWINEN_REPORT_URL);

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
        ] {
            assert!(
                single(lat, lon, winter()).is_empty(),
                "unexpected advisories at {lat},{lon}"
            );
        }
    }

    #[test]
    fn non_finite_coordinates_are_ignored() {
        assert!(advisories_for(f64::NAN, 10.0, winter()).is_empty());
        assert!(advisories_for(54.0, f64::INFINITY, winter()).is_empty());
    }
}
