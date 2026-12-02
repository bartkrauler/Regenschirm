//! DWD pollen hazard index (`s31fg.json`, no key). One JSON document covers
//! every German region; the location is matched to the nearest part-region.

use crate::api::{get_json_url, ApiResult};
use crate::i18n::tr;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const URL: &str = "https://opendata.dwd.de/climate_environment/health/alerts/s31fg.json";

/// DWD index values, from "no load" to "high".
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PollenLevel {
    None,
    NoneToLow,
    Low,
    LowToModerate,
    Moderate,
    ModerateToHigh,
    High,
}

impl PollenLevel {
    /// `-1` and unknown strings mean "no data for this region".
    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "0" => Some(Self::None),
            "0-1" => Some(Self::NoneToLow),
            "1" => Some(Self::Low),
            "1-2" => Some(Self::LowToModerate),
            "2" => Some(Self::Moderate),
            "2-3" => Some(Self::ModerateToHigh),
            "3" => Some(Self::High),
            _ => None,
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::None => tr("None"),
            Self::NoneToLow => tr("None to low"),
            Self::Low => tr("Low"),
            Self::LowToModerate => tr("Low to moderate"),
            Self::Moderate => tr("Moderate"),
            Self::ModerateToHigh => tr("Moderate to high"),
            Self::High => tr("High"),
        }
    }
}

/// The eight pollen types in DWD display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PollenKind {
    Hasel,
    Erle,
    Esche,
    Birke,
    Graeser,
    Roggen,
    Beifuss,
    Ambrosia,
}

impl PollenKind {
    pub fn label(self) -> String {
        match self {
            Self::Hasel => tr("Hazel"),
            Self::Erle => tr("Alder"),
            Self::Esche => tr("Ash"),
            Self::Birke => tr("Birch"),
            Self::Graeser => tr("Grasses"),
            Self::Roggen => tr("Rye"),
            Self::Beifuss => tr("Mugwort"),
            Self::Ambrosia => tr("Ragweed"),
        }
    }

    pub fn as_key(self) -> &'static str {
        match self {
            Self::Hasel => "Hasel",
            Self::Erle => "Erle",
            Self::Esche => "Esche",
            Self::Birke => "Birke",
            Self::Graeser => "Graeser",
            Self::Roggen => "Roggen",
            Self::Beifuss => "Beifuss",
            Self::Ambrosia => "Ambrosia",
        }
    }

    pub fn from_keys(keys: &[String]) -> Vec<Self> {
        keys.iter().filter_map(|k| Self::from_key(k)).collect()
    }

    fn from_key(key: &str) -> Option<Self> {
        match key {
            "Hasel" => Some(Self::Hasel),
            "Erle" => Some(Self::Erle),
            "Esche" => Some(Self::Esche),
            "Birke" => Some(Self::Birke),
            "Graeser" => Some(Self::Graeser),
            "Roggen" => Some(Self::Roggen),
            "Beifuss" => Some(Self::Beifuss),
            "Ambrosia" => Some(Self::Ambrosia),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PollenSeries {
    pub today: Option<PollenLevel>,
    pub tomorrow: Option<PollenLevel>,
    pub dayafter: Option<PollenLevel>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PollenReport {
    pub last_update: String,
    pub region: String,
    pub partregion: String,
    pub series: Vec<(PollenKind, PollenSeries)>,
}

impl PollenReport {
    pub fn has_today_data_filtered(&self, selected: &[PollenKind]) -> bool {
        self.series.iter().any(|(kind, series)| {
            (selected.is_empty() || selected.contains(kind)) && series.today.is_some()
        })
    }

    /// Highest active level today; `None` when every type is at zero.
    #[cfg(test)]
    pub fn highest_today(&self) -> Option<(PollenKind, PollenLevel)> {
        self.highest_today_filtered(&[])
    }

    /// Highest active level today restricted to `selected` (or all if `selected` is empty).
    pub fn highest_today_filtered(&self, selected: &[PollenKind]) -> Option<(PollenKind, PollenLevel)> {
        self.series
            .iter()
            .filter(|(kind, _)| selected.is_empty() || selected.contains(kind))
            .filter_map(|(kind, series)| {
                series
                    .today
                    .filter(|level| *level > PollenLevel::None)
                    .map(|level| (*kind, level))
            })
            .max_by_key(|(_, level)| *level)
    }
}

#[derive(Deserialize)]
struct Response {
    #[serde(default)]
    last_update: String,
    #[serde(default)]
    content: Vec<RegionEntry>,
}

#[derive(Deserialize)]
struct RegionEntry {
    #[serde(default)]
    region_id: i32,
    #[serde(default)]
    partregion_id: i32,
    #[serde(default)]
    region_name: String,
    #[serde(default)]
    partregion_name: String,
    #[serde(default, rename = "Pollen")]
    pollen: BTreeMap<String, DayEntry>,
}

#[derive(Deserialize)]
struct DayEntry {
    #[serde(default)]
    today: String,
    #[serde(default)]
    tomorrow: String,
    #[serde(default)]
    dayafter_to: String,
}

/// Approximate centre of each DWD part-region, used to map a coordinate.
#[rustfmt::skip]
const REGIONS: [(i32, i32, f64, f64); 27] = [
    (10, 11, 54.4, 8.9),    // Inseln und Marschen
    (10, 12, 54.0, 9.8),    // Geest, Schleswig-Holstein und Hamburg
    (20, -1, 53.7, 12.7),   // Mecklenburg-Vorpommern
    (30, 31, 53.2, 8.3),    // Westl. Niedersachsen/Bremen
    (30, 32, 52.8, 10.3),   // Östl. Niedersachsen
    (40, 41, 51.3, 6.8),    // Rhein.-Westfäl. Tiefland
    (40, 42, 51.9, 8.6),    // Ostwestfalen
    (40, 43, 51.0, 7.7),    // Mittelgebirge NRW
    (50, -1, 52.4, 13.4),   // Brandenburg und Berlin
    (60, 61, 52.4, 11.9),   // Tiefland Sachsen-Anhalt
    (60, 62, 51.8, 10.6),   // Harz
    (70, 71, 51.0, 10.9),   // Tiefland Thüringen
    (70, 72, 50.6, 10.5),   // Mittelgebirge Thüringen
    (80, 81, 51.3, 13.2),   // Tiefland Sachsen
    (80, 82, 50.6, 12.9),   // Mittelgebirge Sachsen
    (90, 91, 51.3, 9.5),    // Nordhessen und hess. Mittelgebirge
    (90, 92, 50.1, 8.7),    // Rhein-Main
    (100, 101, 50.0, 7.4),  // Rhein, Pfalz, Nahe und Mosel
    (100, 102, 49.7, 7.0),  // Mittelgebirgsbereich Rheinland-Pfalz
    (100, 103, 49.4, 6.9),  // Saarland
    (110, 111, 48.7, 8.4),  // Oberrhein und unteres Neckartal
    (110, 112, 48.5, 9.5),  // Hohenlohe/mittlerer Neckar/Oberschwaben
    (110, 113, 48.2, 8.8),  // Mittelgebirge Baden-Württemberg
    (120, 121, 48.0, 11.5), // Allgäu/Oberbayern/Bay. Wald
    (120, 122, 48.6, 12.4), // Donauniederungen
    (120, 123, 49.5, 11.6), // Bayern nördl. der Donau
    (120, 124, 49.9, 10.0), // Mainfranken
];

pub(crate) fn distance_km(a_lat: f64, a_lon: f64, b_lat: f64, b_lon: f64) -> f64 {
    const R: f64 = 6371.0088;
    let d_lat = (b_lat - a_lat).to_radians();
    let d_lon = (b_lon - a_lon).to_radians();
    let h = (d_lat / 2.0).sin().powi(2)
        + a_lat.to_radians().cos() * b_lat.to_radians().cos() * (d_lon / 2.0).sin().powi(2);
    2.0 * R * h.sqrt().asin()
}

/// Nearest part-region, or `None` outside Germany / the DWD grid.
pub fn nearest_region(lat: f64, lon: f64) -> Option<(i32, i32)> {
    if !(47.2..=55.1).contains(&lat) || !(5.8..=15.1).contains(&lon) {
        return None;
    }
    REGIONS
        .iter()
        .map(|(region, partregion, r_lat, r_lon)| {
            (distance_km(lat, lon, *r_lat, *r_lon), *region, *partregion)
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .filter(|(distance, _, _)| *distance <= 160.0)
        .map(|(_, region, partregion)| (region, partregion))
}

pub fn fetch(lat: f64, lon: f64) -> ApiResult<PollenReport> {
    let Some((region_id, partregion_id)) = nearest_region(lat, lon) else {
        return Err("outside the DWD pollen regions".into());
    };
    let response: Response = get_json_url(URL, &[])?;
    report_for(response, region_id, partregion_id)
        .ok_or_else(|| "pollen region missing from the DWD report".into())
}

fn report_for(response: Response, region_id: i32, partregion_id: i32) -> Option<PollenReport> {
    let entry = response.content.into_iter().find(|entry| {
        entry.region_id == region_id && entry.partregion_id == partregion_id
    })?;
    let mut series: Vec<(PollenKind, PollenSeries)> = entry
        .pollen
        .iter()
        .filter_map(|(key, value)| {
            let kind = PollenKind::from_key(key)?;
            Some((
                kind,
                PollenSeries {
                    today: PollenLevel::from_code(&value.today),
                    tomorrow: PollenLevel::from_code(&value.tomorrow),
                    dayafter: PollenLevel::from_code(&value.dayafter_to),
                },
            ))
        })
        .collect();
    series.sort_by_key(|(kind, _)| *kind);
    Some(PollenReport {
        last_update: response.last_update,
        region: entry.region_name,
        partregion: entry.partregion_name,
        series,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Response {
        serde_json::from_str(include_str!("../tests/fixtures/pollen.json")).expect("fixture")
    }

    #[test]
    fn pollen_levels_parse_and_ignore_missing_data() {
        assert_eq!(PollenLevel::from_code("0"), Some(PollenLevel::None));
        assert_eq!(PollenLevel::from_code("0-1"), Some(PollenLevel::NoneToLow));
        assert_eq!(PollenLevel::from_code("1"), Some(PollenLevel::Low));
        assert_eq!(PollenLevel::from_code("1-2"), Some(PollenLevel::LowToModerate));
        assert_eq!(PollenLevel::from_code("2"), Some(PollenLevel::Moderate));
        assert_eq!(PollenLevel::from_code("2-3"), Some(PollenLevel::ModerateToHigh));
        assert_eq!(PollenLevel::from_code("3"), Some(PollenLevel::High));
        assert_eq!(PollenLevel::from_code("-1"), None);
        assert_eq!(PollenLevel::from_code("n/a"), None);
    }

    #[test]
    fn regions_match_major_cities_and_reject_abroad() {
        assert_eq!(nearest_region(52.52, 13.405), Some((50, -1))); // Berlin
        assert_eq!(nearest_region(53.55, 9.99), Some((10, 12))); // Hamburg
        assert_eq!(nearest_region(48.137, 11.575), Some((120, 121))); // Munich
        assert_eq!(nearest_region(48.85, 2.35), None); // Paris
        assert_eq!(nearest_region(35.68, 139.69), None); // Tokyo
    }

    #[test]
    fn report_keeps_all_types_and_finds_the_highest() {
        let report = report_for(fixture(), 50, -1).expect("Berlin report");
        assert_eq!(report.region, "Brandenburg und Berlin");
        assert_eq!(report.series.len(), 8);
        assert_eq!(report.series[0].0, PollenKind::Hasel);
        let (kind, level) = report.highest_today().expect("birch load");
        assert_eq!(kind, PollenKind::Birke);
        assert_eq!(level, PollenLevel::LowToModerate);
    }

    #[test]
    fn empty_report_has_no_active_pollen() {
        let report = report_for(fixture(), 10, 11).expect("Schleswig-Holstein report");
        assert_eq!(report.highest_today(), None);
    }

    #[test]
    fn filter_selects_only_chosen_pollen_types() {
        let report = report_for(fixture(), 50, -1).expect("Berlin report");
        let alder = PollenKind::from_keys(&["Erle".into(), "invalid".into()]);
        assert_eq!(alder, vec![PollenKind::Erle]);
        assert_eq!(
            report.highest_today_filtered(&alder),
            Some((PollenKind::Erle, PollenLevel::NoneToLow))
        );
        assert_eq!(
            report.highest_today_filtered(&[PollenKind::Hasel]),
            None
        );
        assert_eq!(
            report.highest_today_filtered(&[]),
            Some((PollenKind::Birke, PollenLevel::LowToModerate))
        );
    }
}
