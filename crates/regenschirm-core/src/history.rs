//! Historical weather: the last five occurrences of a calendar day, or one
//! past year, fetched from the active provider (with Open-Meteo archive
//! fallback on errors) and cached one day at a time.

use crate::api;
use crate::cache::Cache;
use crate::daily::{self, Day};
use chrono::{Datelike, NaiveDate};

/// Bright Sky's DWD observations start here.
pub const MIN_YEAR: i32 = 2010;
pub const LOOKBACK_YEARS: usize = 5;
/// DWD counts a day as wet from 0.1 mm.
pub const RAINY_DAY_MM: f64 = 0.1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YearChoice {
    LastFive,
    Year(i32),
}

#[derive(Debug, Clone)]
pub struct HistoryEntry {
    pub date: NaiveDate,
    pub day: Option<Day>,
    /// Open-Meteo supplied this day because the national provider failed.
    pub fallback: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub days_with_data: usize,
    pub avg_tmin: Option<f64>,
    pub avg_tmax: Option<f64>,
    pub min_temp: Option<f64>,
    pub max_temp: Option<f64>,
    pub rainy_days: usize,
    pub avg_precip: Option<f64>,
    pub avg_sunshine_h: Option<f64>,
    pub min_sunshine_h: Option<f64>,
    pub max_sunshine_h: Option<f64>,
    pub sunshine_days: usize,
}

/// Number of selectable days for a month; `LastFive` uses 29 for February so
/// leap-day lookups can still pick leap years.
pub fn days_in_month(month: u32, choice: YearChoice) -> u32 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 => match choice {
            YearChoice::Year(year) if NaiveDate::from_ymd_opt(year, 2, 29).is_none() => 28,
            _ => 29,
        },
        _ => 31,
    }
}

/// Dates strictly before `today`, newest first. A concrete future date yields
/// no dates; 29 February only yields leap years.
pub fn target_dates(
    month: u32,
    day: u32,
    choice: YearChoice,
    today: NaiveDate,
) -> Vec<NaiveDate> {
    match choice {
        YearChoice::Year(year) => NaiveDate::from_ymd_opt(year, month, day)
            .filter(|&date| year >= MIN_YEAR && date < today)
            .into_iter()
            .collect(),
        YearChoice::LastFive => {
            let mut dates = Vec::with_capacity(LOOKBACK_YEARS);
            for year in (MIN_YEAR..=today.year()).rev() {
                let Some(date) = NaiveDate::from_ymd_opt(year, month, day) else {
                    continue;
                };
                if date < today {
                    dates.push(date);
                    if dates.len() == LOOKBACK_YEARS {
                        break;
                    }
                }
            }
            dates
        }
    }
}

/// One request per uncached date over the shared keep-alive client. HTTP 404
/// counts as "no data" for that year; a request error fails the whole lookup so
/// the dialog shows Retry instead of pretending the station has no records.
pub fn fetch_dates(
    cache: &Cache,
    lat: f64,
    lon: f64,
    tz: &str,
    dates: &[NaiveDate],
) -> Result<Vec<HistoryEntry>, String> {
    std::thread::scope(|scope| {
        let handles: Vec<_> = dates
            .iter()
            .map(|&date| scope.spawn(move || fetch_date(cache, lat, lon, tz, date)))
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|_| Err("history worker failed".to_string()))
            })
            .collect()
    })
}

fn fetch_date(cache: &Cache, lat: f64, lon: f64, tz: &str, date: NaiveDate) -> Result<HistoryEntry, String> {
    let iso = date.format("%Y-%m-%d").to_string();
    let key = format!("history_{iso}");
    let response = match cache.load::<api::WeatherResponse>(
        &key,
        lat,
        lon,
        crate::cache::HISTORY_MAX_AGE_SECS,
    ) {
        Some((response, _)) => Some(response),
        None => {
            let response = api::weather_optional(
                cache,
                lat,
                lon,
                &format!("{iso}T00:00:00"),
                &format!("{iso}T23:59:59"),
                tz,
            )?;
            // Only real days are cached. A 404, an empty answer or an Open-Meteo
            // fallback must not freeze the day for a year: fallback happens when
            // the provider is briefly down and should be replaced once it recovers.
            if should_cache_day(&response, date)
                && let Some(response) = &response {
                    cache.save(&key, lat, lon, response);
                }
            response
        }
    };
    let day = response
        .as_ref()
        .and_then(|r| daily::days_for(r).into_iter().find(|d| d.date == date));
    let fallback = response.as_ref().is_some_and(|r| r.fallback);
    Ok(HistoryEntry { date, day, fallback })
}

/// True when the answer really contains the requested calendar day.
fn has_requested_day(response: &Option<api::WeatherResponse>, date: NaiveDate) -> bool {
    response.as_ref().is_some_and(|r| daily::days_for(r).into_iter().any(|d| d.date == date))
}

/// Cache only real provider days, never Open-Meteo fallback answers.
fn should_cache_day(response: &Option<api::WeatherResponse>, date: NaiveDate) -> bool {
    let fallback = response.as_ref().is_some_and(|r| r.fallback);
    has_requested_day(response, date) && !fallback
}

impl Summary {
    /// Averages over days that have data (sunshine only over days with a
    /// sensor); returns `None` when no entry carries a day payload.
    pub fn from_entries(entries: &[HistoryEntry]) -> Option<Self> {
        let days: Vec<&Day> = entries.iter().filter_map(|e| e.day.as_ref()).collect();
        if days.is_empty() {
            return None;
        }
        let average = |values: Vec<f64>| {
            (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
        };
        let tmin: Vec<f64> = days.iter().filter_map(|d| d.tmin).collect();
        let tmax: Vec<f64> = days.iter().filter_map(|d| d.tmax).collect();
        let sunshine: Vec<f64> = days.iter().filter_map(|d| d.sunshine_min).collect();
        Some(Self {
            days_with_data: days.len(),
            avg_tmin: average(tmin.clone()),
            avg_tmax: average(tmax.clone()),
            min_temp: tmin.iter().copied().reduce(f64::min),
            max_temp: tmax.iter().copied().reduce(f64::max),
            rainy_days: days.iter().filter(|d| d.precip_sum >= RAINY_DAY_MM).count(),
            // Days without amounts must not count as 0 mm.
            avg_precip: average(days.iter().filter(|d| d.precip_known).map(|d| d.precip_sum).collect()),
            avg_sunshine_h: average(sunshine.iter().map(|m| m / 60.0).collect()),
            min_sunshine_h: sunshine.iter().map(|m| m / 60.0).reduce(f64::min),
            max_sunshine_h: sunshine.iter().map(|m| m / 60.0).reduce(f64::max),
            sunshine_days: sunshine.len(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
    }

    fn today() -> NaiveDate {
        date("2026-12-06")
    }

    fn day(text: &str, tmin: f64, tmax: f64, precip: f64, sunshine: Option<f64>) -> Day {
        Day {
            date: date(text),
            tmin: Some(tmin),
            tmax: Some(tmax),
            precip_sum: precip,
            precip_known: true,
            prob_max: 0.0,
            prob_known: false,
            icon: None,
            wind_max: None,
            gust_max: None,
            sunshine_min: sunshine,
            periods: [None, None, None],
            precip_q10: None,
            precip_q90: None,
        }
    }

    #[test]
    fn only_answers_with_the_requested_day_are_cached() {
        let empty = api::WeatherResponse {
            weather: Vec::new(), fallback: false, days4_10_open_meteo: false,
            daily: Vec::new(), hourly_open_meteo: false, confidence: Vec::new(),
            confidence_open_meteo: false,
        };
        assert!(!has_requested_day(&Some(empty.clone()), date("2025-05-15")));
        assert!(!has_requested_day(&None, date("2025-05-15")));
        let record = api::WeatherRecord {
            timestamp: "2025-05-15T12:00:00+01:00".into(), temperature: Some(10.0),
            precipitation: None, precipitation_probability: None, relative_humidity: None,
            condition: None, icon: None, solar: None, sunshine: None,
            wind_speed: None, wind_direction: None, wind_gust_speed: None,
        };
        let with_day = Some(api::WeatherResponse { weather: vec![record], ..empty });
        assert!(has_requested_day(&with_day, date("2025-05-15")));
        assert!(!has_requested_day(&with_day, date("2025-05-14")));
        assert!(should_cache_day(&with_day, date("2025-05-15")));
        // A provider outage answer from Open-Meteo must not be frozen for a year.
        let fallback_day = Some(api::WeatherResponse { fallback: true, ..with_day.clone().unwrap() });
        assert!(has_requested_day(&fallback_day, date("2025-05-15")));
        assert!(!should_cache_day(&fallback_day, date("2025-05-15")));
    }

    #[test]
    fn last_five_are_strictly_in_the_past() {
        let may = target_dates(5, 15, YearChoice::LastFive, today());
        assert_eq!(may, vec![date("2026-05-15"), date("2025-05-15"), date("2024-05-15"), date("2023-05-15"), date("2022-05-15")]);

        // Today itself is not history yet.
        let today_choice = target_dates(12, 6, YearChoice::LastFive, today());
        assert_eq!(today_choice.first(), Some(&date("2025-12-06")));
        assert_eq!(today_choice.len(), LOOKBACK_YEARS);

        let leafless = target_dates(2, 29, YearChoice::LastFive, today());
        assert_eq!(leafless, vec![date("2024-02-29"), date("2020-02-29"), date("2016-02-29"), date("2012-02-29")]);
    }

    #[test]
    fn a_concrete_year_is_just_that_day() {
        assert_eq!(target_dates(5, 15, YearChoice::Year(2016), today()), vec![date("2016-05-15")]);
        assert!(target_dates(5, 15, YearChoice::Year(2027), today()).is_empty());
        assert!(target_dates(5, 15, YearChoice::Year(2009), today()).is_empty());
    }

    #[test]
    fn month_lengths_follow_the_year() {
        assert_eq!(days_in_month(2, YearChoice::LastFive), 29);
        assert_eq!(days_in_month(2, YearChoice::Year(2024)), 29);
        assert_eq!(days_in_month(2, YearChoice::Year(2025)), 28);
        assert_eq!(days_in_month(4, YearChoice::LastFive), 30);
        assert_eq!(days_in_month(5, YearChoice::LastFive), 31);
    }

    #[test]
    fn summary_averages_only_measured_days() {
        let entries = vec![
            HistoryEntry { date: date("2025-05-15"), day: Some(day("2025-05-15", 5.0, 15.0, 2.0, Some(120.0))), fallback: false },
            HistoryEntry { date: date("2024-05-15"), day: Some(day("2024-05-15", 7.0, 17.0, 0.05, Some(60.0))), fallback: false },
            HistoryEntry { date: date("2023-05-15"), day: Some(day("2023-05-15", 9.0, 19.0, 0.1, None)), fallback: false },
            HistoryEntry { date: date("2022-05-15"), day: None, fallback: false },
        ];
        let s = Summary::from_entries(&entries).expect("summary");
        assert_eq!(s.days_with_data, 3);
        assert_eq!(s.avg_tmin, Some(7.0));
        assert_eq!(s.avg_tmax, Some(17.0));
        assert_eq!(s.min_temp, Some(5.0));
        assert_eq!(s.max_temp, Some(19.0));
        assert_eq!(s.rainy_days, 2);
        assert!((s.avg_precip.unwrap() - 2.15 / 3.0).abs() < 1e-9);
        assert_eq!(s.avg_sunshine_h, Some(1.5));
        assert_eq!(s.min_sunshine_h, Some(1.0));
        assert_eq!(s.max_sunshine_h, Some(2.0));
        assert_eq!(s.sunshine_days, 2);
    }

    #[test]
    fn summary_ignores_unknown_precipitation_days() {
        let mut unknown = day("2024-05-15", 7.0, 17.0, 0.0, None);
        unknown.precip_known = false;
        let entries = vec![
            HistoryEntry { date: date("2025-05-15"), day: Some(day("2025-05-15", 5.0, 15.0, 4.0, None)), fallback: false },
            HistoryEntry { date: date("2024-05-15"), day: Some(unknown), fallback: false },
        ];
        let s = Summary::from_entries(&entries).expect("summary");
        assert_eq!(s.avg_precip, Some(4.0));
        // No day carries an amount at all: no average instead of a fake zero.
        let mut none = day("2024-05-15", 7.0, 17.0, 0.0, None);
        none.precip_known = false;
        let only_unknown = vec![HistoryEntry { date: date("2024-05-15"), day: Some(none), fallback: false }];
        assert_eq!(Summary::from_entries(&only_unknown).expect("summary").avg_precip, None);
    }

    #[test]
    fn summary_needs_at_least_one_day() {
        assert!(Summary::from_entries(&[]).is_none());
        assert!(Summary::from_entries(&[HistoryEntry { date: date("2025-05-15"), day: None, fallback: false }]).is_none());
    }
}
