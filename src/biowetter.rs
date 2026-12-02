//! DWD biometeorological hazard index (`biowetter.json`, no API key).
//! Covers 11 German zones with health effects and recommendations.

use crate::api::{get_json_url, ApiResult};
use crate::i18n::tr;
use crate::pollen::distance_km;
use serde::{Deserialize, Serialize};

pub const URL: &str = "https://opendata.dwd.de/climate_environment/health/alerts/biowetter.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum BioLevel {
    Positive,
    None,
    Low,
    High,
}

impl BioLevel {
    pub fn from_value(v: &str) -> Self {
        let lower = v.trim().to_ascii_lowercase();
        if lower.contains("positiv") {
            Self::Positive
        } else if lower.contains("hohe") || lower.contains("starke") || lower.contains("extreme") || lower.contains("mäßige") {
            Self::High
        } else if lower.contains("geringe") {
            Self::Low
        } else {
            // "kein Einfluss", "keine", and "schwache Kältereize" alone do not trigger a hazard tile.
            Self::None
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Positive => tr("Positive influence"),
            Self::None => tr("No influence"),
            Self::Low => tr("Low risk"),
            Self::High => tr("High risk"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BioSubEffect {
    pub name: String,
    pub level: BioLevel,
    pub raw_value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BioEffect {
    pub name: String,
    pub level: BioLevel,
    pub raw_value: String,
    pub subeffects: Vec<BioSubEffect>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BioPeriod {
    pub label: String,
    pub date: String,
    pub effects: Vec<BioEffect>,
    pub recomms: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BiowetterReport {
    pub last_update: String,
    pub zone_id: String,
    pub zone_name: String,
    pub today: Option<BioPeriod>,
    pub tomorrow_morning: Option<BioPeriod>,
    pub tomorrow_afternoon: Option<BioPeriod>,
    pub dayafter_morning: Option<BioPeriod>,
    pub dayafter_afternoon: Option<BioPeriod>,
}

impl BiowetterReport {
    /// Highest active health risk today (`Low` or `High`). Returns `None` when
    /// there are no hazards today, keeping the dashboard tile hidden.
    pub fn highest_today(&self) -> Option<(&BioEffect, BioLevel)> {
        self.today
            .as_ref()?
            .effects
            .iter()
            .filter(|e| e.level >= BioLevel::Low)
            .max_by_key(|e| e.level)
            .map(|e| (e, e.level))
    }
}

/// Short, tile-friendly label for a DWD Biowetter effect name.
pub fn short_effect_name(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower.contains("allgemeine") {
        tr("General well-being")
    } else if lower.contains("hypotone") {
        tr("Circulation (low BP)")
    } else if lower.contains("hypertone") {
        tr("Circulation (high BP)")
    } else if lower.contains("herz") || lower.contains("kreislauf") {
        tr("Circulation")
    } else if lower.contains("entzündliche") {
        tr("Rheumatism (inflamm.)")
    } else if lower.contains("degenerative") {
        tr("Rheumatism (degen.)")
    } else if lower.contains("rheuma") {
        tr("Rheumatism")
    } else if lower.contains("asthma") {
        tr("Asthma")
    } else if lower.contains("thermische") {
        tr("Thermal stress")
    } else {
        name.to_string()
    }
}

pub fn tile_effect_name(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower.contains("allgemeine") {
        tr("Well-being")
    } else if lower.contains("herz") || lower.contains("kreislauf") {
        tr("Circulation")
    } else if lower.contains("rheuma") {
        tr("Rheumatism")
    } else if lower.contains("asthma") {
        tr("Asthma")
    } else if lower.contains("thermische") {
        tr("Thermal")
    } else {
        name.to_string()
    }
}

/// Approximate centres of the 11 DWD Biowetter zones (`dwd:Biowettergebiete`).
#[rustfmt::skip]
const ZONES: [(&str, f64, f64); 11] = [
    ("A", 53.93, 8.98),
    ("B", 53.90, 12.50),
    ("C", 51.75, 7.70),
    ("D", 52.34, 10.28),
    ("E", 52.46, 12.66),
    ("F", 50.31, 8.17),
    ("G", 50.95, 12.46),
    ("H", 48.60, 8.56),
    ("I", 49.07, 10.28),
    ("J", 49.32, 12.51),
    ("K", 48.18, 11.35),
];

pub fn nearest_zone(lat: f64, lon: f64) -> Option<&'static str> {
    if !(47.2..=55.1).contains(&lat) || !(5.8..=15.1).contains(&lon) {
        return None;
    }
    ZONES
        .iter()
        .map(|(id, z_lat, z_lon)| (distance_km(lat, lon, *z_lat, *z_lon), *id))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .filter(|(d, _)| *d <= 220.0)
        .map(|(_, id)| id)
}

#[derive(Deserialize)]
struct RawResponse {
    #[serde(default)]
    last_update: String,
    #[serde(default)]
    zone: Vec<RawZone>,
}

#[derive(Deserialize)]
struct RawZone {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    today_morning: Option<RawPeriod>,
    today_afternoon: Option<RawPeriod>,
    tomorrow_morning: Option<RawPeriod>,
    tomorrow_afternoon: Option<RawPeriod>,
    dayafter_to_morning: Option<RawPeriod>,
    dayafter_to_afternoon: Option<RawPeriod>,
}

#[derive(Deserialize)]
struct RawPeriod {
    #[serde(default)]
    date: String,
    #[serde(default)]
    effect: Vec<RawEffect>,
    #[serde(default)]
    recomms: Vec<RawRecomm>,
}

#[derive(Deserialize)]
struct RawEffect {
    #[serde(default)]
    name: String,
    #[serde(default)]
    value: String,
    #[serde(default)]
    subeffect: Vec<RawSubEffect>,
}

#[derive(Deserialize)]
struct RawSubEffect {
    #[serde(default)]
    name: String,
    #[serde(default)]
    value: String,
}

#[derive(Deserialize)]
struct RawRecomm {
    #[serde(default)]
    name: String,
    #[serde(default)]
    value: String,
}

pub fn fetch(lat: f64, lon: f64) -> ApiResult<BiowetterReport> {
    let Some(zone_id) = nearest_zone(lat, lon) else {
        return Err("outside the DWD bioweather regions".into());
    };
    let resp: RawResponse = get_json_url(URL, &[])?;
    report_for(resp, zone_id).ok_or_else(|| format!("bioweather zone '{zone_id}' missing"))
}

fn convert_period(raw: RawPeriod, label: String) -> BioPeriod {
    let effects = raw
        .effect
        .into_iter()
        .map(|e| BioEffect {
            name: e.name,
            level: BioLevel::from_value(&e.value),
            raw_value: e.value,
            subeffects: e
                .subeffect
                .into_iter()
                .map(|s| BioSubEffect {
                    name: s.name,
                    level: BioLevel::from_value(&s.value),
                    raw_value: s.value,
                })
                .collect(),
        })
        .collect();
    let recomms = raw
        .recomms
        .into_iter()
        .filter(|r| !r.value.trim().is_empty() && r.value.trim().to_ascii_lowercase() != "keine")
        .map(|r| (r.name, r.value))
        .collect();
    BioPeriod {
        label,
        date: raw.date,
        effects,
        recomms,
    }
}

fn report_for(resp: RawResponse, zone_id: &str) -> Option<BiowetterReport> {
    let z = resp.zone.into_iter().find(|z| z.id == zone_id)?;
    let today = z
        .today_afternoon
        .or(z.today_morning)
        .map(|p| convert_period(p, tr("Today")));
    Some(BiowetterReport {
        last_update: resp.last_update,
        zone_id: z.id,
        zone_name: z.name,
        today,
        tomorrow_morning: z
            .tomorrow_morning
            .map(|p| convert_period(p, tr("Tomorrow morning"))),
        tomorrow_afternoon: z
            .tomorrow_afternoon
            .map(|p| convert_period(p, tr("Tomorrow afternoon"))),
        dayafter_morning: z
            .dayafter_to_morning
            .map(|p| convert_period(p, tr("Day after tomorrow morning"))),
        dayafter_afternoon: z
            .dayafter_to_afternoon
            .map(|p| convert_period(p, tr("Day after tomorrow afternoon"))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> RawResponse {
        serde_json::from_str(include_str!("../tests/fixtures/biowetter.json"))
            .expect("biowetter fixture")
    }

    #[test]
    fn matches_zones_and_rejects_abroad() {
        assert_eq!(nearest_zone(52.52, 13.405), Some("E")); // Berlin
        assert_eq!(nearest_zone(48.14, 11.58), Some("K")); // Munich
        assert_eq!(nearest_zone(53.55, 9.99), Some("A")); // Hamburg
        assert_eq!(nearest_zone(48.85, 2.35), None); // Paris
    }

    #[test]
    fn parses_levels_and_reports() {
        assert_eq!(BioLevel::from_value("positiver Einfluss"), BioLevel::Positive);
        assert_eq!(BioLevel::from_value("kein Einfluss"), BioLevel::None);
        assert_eq!(BioLevel::from_value("geringe Gefährdung"), BioLevel::Low);
        assert_eq!(BioLevel::from_value("hohe Gefährdung"), BioLevel::High);

        let report = report_for(fixture(), "E").expect("zone E");
        assert_eq!(report.zone_id, "E");
        assert!(report.today.is_some());
        assert!(report.tomorrow_morning.is_some());
        for id in ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K"] {
            assert!(report_for(fixture(), id).is_some(), "missing zone {id}");
        }
    }
}
