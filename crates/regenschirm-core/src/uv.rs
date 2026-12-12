//! DWD UV hazard index (`uvi.json`, no API key).
//! Covers 38 German stations with official today / tomorrow / day-after peaks.

use crate::api::{get_json_url, ApiResult};
use crate::pollen::distance_km;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

pub const URL: &str = "https://opendata.dwd.de/climate_environment/health/alerts/uvi.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DwdUvReport {
    pub last_update: String,
    pub forecast_day: String,
    pub station: String,
    pub today: u8,
    pub tomorrow: Option<u8>,
    pub dayafter: Option<u8>,
}

impl DwdUvReport {
    /// Align DWD's `today` / `tomorrow` / `dayafter` fields with the actual
    /// calendar date (e.g. before DWD's 07:30 update or when read from cache).
    /// Returns `(today, tomorrow, dayafter)` or `None` if older than 2 days.
    pub fn for_date(&self, date: NaiveDate) -> Option<(u8, Option<u8>, Option<u8>)> {
        let Ok(issued) = NaiveDate::parse_from_str(self.forecast_day.trim(), "%Y-%m-%d") else {
            return Some((self.today, self.tomorrow, self.dayafter));
        };
        match date.signed_duration_since(issued).num_days() {
            0 => Some((self.today, self.tomorrow, self.dayafter)),
            // A missing slot must not become a fake 0 for the aligned day.
            1 => self.tomorrow.map(|today| (today, self.dayafter, None)),
            2 => self.dayafter.map(|today| (today, None, None)),
            _ => None,
        }
    }

    pub fn effective_forecast_day(&self, date: NaiveDate) -> String {
        if self.for_date(date).is_some()
            && NaiveDate::parse_from_str(self.forecast_day.trim(), "%Y-%m-%d").is_ok()
        {
            date.to_string()
        } else {
            self.forecast_day.clone()
        }
    }
}

#[derive(Deserialize)]
struct Response {
    #[serde(default)]
    last_update: String,
    #[serde(default)]
    forecast_day: String,
    #[serde(default)]
    content: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(default)]
    city: String,
    forecast: Option<Forecast>,
}

#[derive(Deserialize)]
struct Forecast {
    #[serde(default)]
    today: Option<u8>,
    #[serde(default)]
    tomorrow: Option<u8>,
    #[serde(default)]
    dayafter_to: Option<u8>,
}

/// Coordinates from `dwd:Uv_Stationen` for all 38 cities in `uvi.json`.
#[rustfmt::skip]
const STATIONS: [(&str, f64, f64); 38] = [
    ("Arkona", 54.6817, 13.4367),
    ("Berlin", 52.5656, 13.3108),
    ("Bonn", 50.7000, 7.0333),
    ("Bremen", 53.0464, 8.7994),
    ("Cottbus", 51.7686, 14.3169),
    ("Dresden", 51.1292, 13.7561),
    ("Düsseldorf", 51.2972, 6.7700),
    ("Frankfurt/Main", 50.0464, 8.5986),
    ("Freiburg", 48.0017, 7.8461),
    ("Großer Arber", 49.1139, 13.1353),
    ("Hahn", 49.9475, 7.2647),
    ("Hamburg", 53.6350, 9.9900),
    ("Hannover", 52.4658, 9.6797),
    ("Kahler Asten", 51.1814, 8.4897),
    ("Kassel", 51.2978, 9.4436),
    ("Kiel", 54.3778, 10.1447),
    ("Konstanz", 47.6781, 9.1911),
    ("Leipzig", 51.4358, 12.2408),
    ("List auf Sylt", 55.0125, 8.4125),
    ("Magdeburg", 52.1033, 11.5844),
    ("Marienleuchte", 54.5000, 11.2333),
    ("München", 48.1642, 11.5442),
    ("Neubrandenburg", 53.5483, 13.1931),
    ("Norderney", 53.7139, 7.1525),
    ("Nürnberg", 49.5044, 11.0569),
    ("Osnabrück", 52.2572, 8.0544),
    ("Regensburg", 49.0428, 12.1044),
    ("Rostock", 54.1817, 12.0822),
    ("Sankt Peter-Ording", 54.3297, 8.6028),
    ("Seehausen", 52.8928, 11.7306),
    ("Stuttgart", 48.8294, 9.2011),
    ("Ulm", 48.3847, 9.9539),
    ("Waren", 53.5228, 12.6669),
    ("Weimar", 50.9756, 11.3094),
    ("Weinbiet", 49.3769, 8.1225),
    ("Wernigerode", 51.8478, 10.7697),
    ("Würzburg", 49.7717, 9.9586),
    ("Zugspitze", 47.4222, 10.9867),
];

/// Nearest DWD UV station within Germany, or `None` abroad.
pub fn nearest_station(lat: f64, lon: f64) -> Option<&'static str> {
    if !(47.2..=55.1).contains(&lat) || !(5.8..=15.1).contains(&lon) {
        return None;
    }
    STATIONS
        .iter()
        .map(|(name, s_lat, s_lon)| (distance_km(lat, lon, *s_lat, *s_lon), *name))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .filter(|(d, _)| *d <= 200.0)
        .map(|(_, name)| name)
}

pub fn fetch(lat: f64, lon: f64) -> ApiResult<Option<DwdUvReport>> {
    let Some(station) = nearest_station(lat, lon) else {
        return Ok(None);
    };
    let resp: Response = get_json_url(URL, &[])?;
    Ok(report_for(resp, station))
}

fn report_for(resp: Response, station: &str) -> Option<DwdUvReport> {
    let entry = resp.content.into_iter().find(|e| e.city == station)?;
    let f = entry.forecast?;
    Some(DwdUvReport {
        last_update: resp.last_update,
        forecast_day: resp.forecast_day,
        station: entry.city,
        today: f.today?,
        tomorrow: f.tomorrow,
        dayafter: f.dayafter_to,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Response {
        serde_json::from_str(include_str!("../../../tests/fixtures/uvi.json")).expect("uvi fixture")
    }

    #[test]
    fn matches_german_cities_and_rejects_abroad() {
        assert_eq!(nearest_station(52.52, 13.405), Some("Berlin"));
        assert_eq!(nearest_station(48.137, 11.575), Some("München"));
        assert_eq!(nearest_station(53.55, 9.99), Some("Hamburg"));
        assert_eq!(nearest_station(48.85, 2.35), None);
    }

    #[test]
    fn parses_fixture_for_matched_station() {
        let r = report_for(fixture(), "Berlin").expect("Berlin UV");
        assert_eq!(r.station, "Berlin");
        assert!(!r.forecast_day.is_empty());
        // Every station in the fixture must resolve cleanly.
        let raw = fixture();
        for name in STATIONS.iter().map(|(n, _, _)| *n) {
            assert!(
                raw.content.iter().any(|e| e.city == name),
                "station {name} missing from live fixture"
            );
        }
    }

    #[test]
    fn aligns_forecast_across_midnight_and_rejects_stale() {
        let rep = DwdUvReport {
            last_update: "2026-06-21T07:30:00".into(),
            forecast_day: "2026-06-21".into(),
            station: "Berlin".into(),
            today: 6,
            tomorrow: Some(7),
            dayafter: Some(5),
        };
        let d0 = NaiveDate::from_ymd_opt(2026, 6, 21).unwrap();
        assert_eq!(rep.for_date(d0), Some((6, Some(7), Some(5))));
        assert_eq!(rep.for_date(d0 + chrono::Duration::days(1)), Some((7, Some(5), None)));
        assert_eq!(rep.for_date(d0 + chrono::Duration::days(2)), Some((5, None, None)));
        assert_eq!(rep.for_date(d0 + chrono::Duration::days(3)), None);
        assert_eq!(rep.for_date(d0 - chrono::Duration::days(1)), None);

        // A missing slot stays missing; it must not align onto the next day as 0.
        let partial = DwdUvReport { tomorrow: None, ..rep.clone() };
        assert_eq!(partial.for_date(d0), Some((6, None, Some(5))));
        assert_eq!(partial.for_date(d0 + chrono::Duration::days(1)), None);
    }
}
