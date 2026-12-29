//! DWD pollen hazard index (`s31fg.json`, no key). One JSON document covers
//! every German region; the location is matched to the nearest part-region.
//! `PollenKind` and `PollenReport` are also used for MeteoSwiss pollen data,
//! which adds beech and oak to DWD's eight species.

use crate::api::{get_json_url, ApiResult};
use crate::i18n::tr;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const URL: &str = "https://opendata.dwd.de/climate_environment/health/alerts/s31fg.json";

/// DWD index values, from "no load" to "high"; variant order follows load and
/// drives `max_by_key` comparisons.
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

/// Pollen types in canonical display order. DWD publishes the first eight;
/// `Buche` and `Eiche` come from MeteoSwiss / Sweden; `Olive` comes from
/// Open-Meteo / CAMS in Europe.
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
    Buche,
    Eiche,
    Olive,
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
            Self::Buche => tr("Beech"),
            Self::Eiche => tr("Oak"),
            Self::Olive => tr("Olive"),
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
            Self::Buche => "Buche",
            Self::Eiche => "Eiche",
            Self::Olive => "Olive",
        }
    }

    pub fn from_keys(keys: &[String]) -> Vec<Self> {
        keys.iter().filter_map(|k| Self::from_key(k)).collect()
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "Hasel" => Some(Self::Hasel),
            "Erle" => Some(Self::Erle),
            "Esche" => Some(Self::Esche),
            "Birke" => Some(Self::Birke),
            "Graeser" => Some(Self::Graeser),
            "Roggen" => Some(Self::Roggen),
            "Beifuss" => Some(Self::Beifuss),
            "Ambrosia" => Some(Self::Ambrosia),
            "Buche" => Some(Self::Buche),
            "Eiche" => Some(Self::Eiche),
            "Olive" => Some(Self::Olive),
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
    /// Optional source tag (`"dwd"`, `"meteoswiss"`, `"pollenrapporten"`, `"open-meteo"`).
    #[serde(default)]
    pub source: Option<String>,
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

/// Haversine distance in km on the mean Earth radius; shared by all regional
/// matchers (pollen, biowetter, UV, fire danger, flood, storms, report).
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

pub fn fetch(lat: f64, lon: f64) -> ApiResult<Option<PollenReport>> {
    let Some((region_id, partregion_id)) = nearest_region(lat, lon) else {
        return Ok(None);
    };
    let response: Response = get_json_url(URL, &[])?;
    Ok(report_for(response, region_id, partregion_id))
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
        source: Some("dwd".to_string()),
    })
}

/// True inside Open-Meteo's CAMS European pollen domain (rough bounding box
/// matching `air-quality-api.open-meteo.com` European coverage).
pub fn is_europe_pollen_point(lat: f64, lon: f64) -> bool {
    (34.0..=72.0).contains(&lat) && (-25.0..=45.0).contains(&lon)
}

#[derive(Debug, Deserialize)]
struct OmPollenResponse {
    #[serde(default)]
    hourly: Option<OmPollenHourly>,
}

#[derive(Debug, Default, Deserialize)]
struct OmPollenHourly {
    #[serde(default)]
    time: Vec<String>,
    #[serde(default)]
    alder_pollen: Vec<Option<f64>>,
    #[serde(default)]
    birch_pollen: Vec<Option<f64>>,
    #[serde(default)]
    grass_pollen: Vec<Option<f64>>,
    #[serde(default)]
    mugwort_pollen: Vec<Option<f64>>,
    #[serde(default)]
    olive_pollen: Vec<Option<f64>>,
    #[serde(default)]
    ragweed_pollen: Vec<Option<f64>>,
}

/// Map grains/m³ concentration (CAMS Europe) to `PollenLevel` using standard
/// orientation thresholds (species-specific high thresholds for trees vs weeds).
fn cams_concentration_level(kind: PollenKind, grains_m3: f64) -> PollenLevel {
    if grains_m3 <= 0.0 {
        return PollenLevel::None;
    }
    let (low, moderate, high) = match kind {
        PollenKind::Birke | PollenKind::Erle | PollenKind::Olive => (10.0, 50.0, 200.0),
        PollenKind::Graeser => (5.0, 25.0, 100.0),
        PollenKind::Beifuss | PollenKind::Ambrosia => (2.0, 10.0, 50.0),
        _ => (10.0, 50.0, 200.0),
    };
    if grains_m3 < low * 0.5 {
        PollenLevel::NoneToLow
    } else if grains_m3 < low {
        PollenLevel::Low
    } else if grains_m3 < moderate * 0.6 {
        PollenLevel::LowToModerate
    } else if grains_m3 < moderate {
        PollenLevel::Moderate
    } else if grains_m3 < high * 0.7 {
        PollenLevel::ModerateToHigh
    } else {
        PollenLevel::High
    }
}

fn parse_open_meteo_pollen(resp: OmPollenResponse) -> Option<PollenReport> {
    let h = resp.hourly?;
    let mut dates: Vec<String> = Vec::new();
    for ts in &h.time {
        if let Some(d) = ts.get(..10)
            && dates.last().is_none_or(|last| last != d) && !dates.iter().any(|x| x == d) {
                dates.push(d.to_string());
                if dates.len() == 3 {
                    break;
                }
            }
    }
    if dates.is_empty() {
        return None;
    }
    let cols: [(PollenKind, &[Option<f64>]); 6] = [
        (PollenKind::Erle, &h.alder_pollen),
        (PollenKind::Birke, &h.birch_pollen),
        (PollenKind::Graeser, &h.grass_pollen),
        (PollenKind::Beifuss, &h.mugwort_pollen),
        (PollenKind::Olive, &h.olive_pollen),
        (PollenKind::Ambrosia, &h.ragweed_pollen),
    ];
    let mut series = Vec::new();
    let mut any_data = false;
    for (kind, vals) in cols {
        let mut day_max = |idx: usize| -> Option<PollenLevel> {
            let target = dates.get(idx)?;
            let mut max_val: Option<f64> = None;
            for (ts, v) in h.time.iter().zip(vals.iter()) {
                if ts.get(..10) == Some(target.as_str())
                    && let Some(x) = (*v).filter(|x| x.is_finite() && *x >= 0.0) {
                        max_val = Some(max_val.map_or(x, |m| m.max(x)));
                    }
            }
            max_val.map(|v| {
                any_data = true;
                cams_concentration_level(kind, v)
            })
        };
        let s = PollenSeries {
            today: day_max(0),
            tomorrow: day_max(1),
            dayafter: day_max(2),
        };
        if s.today.is_some() || s.tomorrow.is_some() || s.dayafter.is_some() {
            series.push((kind, s));
        }
    }
    if !any_data {
        return None;
    }
    series.sort_by_key(|(kind, _)| *kind);
    Some(PollenReport {
        last_update: dates[0].clone(),
        region: "Europe".to_string(),
        partregion: "Open-Meteo / CAMS".to_string(),
        series,
        source: Some("open-meteo".to_string()),
    })
}

/// Fallback European pollen forecast from Open-Meteo / CAMS (`CC BY 4.0`).
/// Returns `Ok(None)` outside Europe or when all values are null.
pub fn fetch_open_meteo(lat: f64, lon: f64) -> ApiResult<Option<PollenReport>> {
    if !is_europe_pollen_point(lat, lon) {
        return Ok(None);
    }
    let resp: OmPollenResponse = get_json_url(
        crate::air::URL,
        &[
            ("latitude", lat.to_string()),
            ("longitude", lon.to_string()),
            (
                "hourly",
                "alder_pollen,birch_pollen,grass_pollen,mugwort_pollen,olive_pollen,ragweed_pollen"
                    .to_string(),
            ),
            ("forecast_days", "3".to_string()),
            ("timezone", "auto".to_string()),
        ],
    )?;
    Ok(parse_open_meteo_pollen(resp))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Response {
        serde_json::from_str(include_str!("../../../tests/fixtures/pollen.json")).expect("fixture")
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

    #[test]
    fn open_meteo_pollen_parses_daily_max_and_europe_bounds() {
        assert!(is_europe_pollen_point(48.85, 2.35)); // Paris
        assert!(!is_europe_pollen_point(35.68, 139.69)); // Tokyo
        assert!(!is_europe_pollen_point(-6.2, 106.8)); // Jakarta
        let resp: OmPollenResponse = serde_json::from_str(
            r#"{"hourly":{"time":["2026-04-01T00:00","2026-04-01T12:00","2026-04-02T12:00"],"birch_pollen":[10.0,60.0,0.0],"olive_pollen":[5.0,12.0,null]}}"#,
        )
        .unwrap();
        let report = parse_open_meteo_pollen(resp).expect("report");
        assert_eq!(report.source.as_deref(), Some("open-meteo"));
        let birch = report.series.iter().find(|(k, _)| *k == PollenKind::Birke).unwrap();
        assert_eq!(birch.1.today, Some(PollenLevel::ModerateToHigh));
        assert_eq!(birch.1.tomorrow, Some(PollenLevel::None));
        assert!(report.series.iter().any(|(k, _)| *k == PollenKind::Olive));
    }
}
