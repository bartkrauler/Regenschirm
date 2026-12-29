use chrono::{DateTime, Datelike, FixedOffset, Timelike};

use crate::api::{self, WeatherRecord};
use crate::daily::PrecipKind;
use crate::i18n::{tr, tr_fmt};
use crate::radar::Nowcast;
use crate::storms::StormNowcast;
use crate::units::Units;

/// Translate a Bright Sky `condition` value.
pub fn condition_text(condition: Option<&str>) -> String {
    let key = match condition.unwrap_or("") {
        "dry" => "Dry",
        "fog" => "Fog",
        "rain" => "Rain",
        "sleet" => "Sleet",
        "snow" => "Snow",
        "hail" => "Hail",
        "thunderstorm" => "Thunderstorm",
        _ => "Unknown",
    };
    crate::i18n::tr(key)
}

/// Short translated weekday name.
pub fn weekday_short(w: chrono::Weekday) -> String {
    let key = match w {
        chrono::Weekday::Mon => "Mon",
        chrono::Weekday::Tue => "Tue",
        chrono::Weekday::Wed => "Wed",
        chrono::Weekday::Thu => "Thu",
        chrono::Weekday::Fri => "Fri",
        chrono::Weekday::Sat => "Sat",
        chrono::Weekday::Sun => "Sun",
    };
    crate::i18n::tr(key)
}

pub fn storm_nowcast_text(nc: Option<&StormNowcast>, units: &Units) -> Option<String> {
    let clock = |ts: &DateTime<FixedOffset>| units.clock(ts);
    match nc? {
        StormNowcast::Active { ends_at } => Some(match ends_at {
            Some(end) => tr_fmt("Thunderstorm nearby · until about {time}", &[("time", &clock(end))]),
            None => tr("Thunderstorm in your area"),
        }),
        StormNowcast::Approaching { starts_in_min, ends_at } => {
            let mut text = if *starts_in_min <= 5 {
                tr("Thunderstorm in the next few minutes")
            } else {
                tr_fmt(
                    "Thunderstorm in about {minutes} minutes",
                    &[("minutes", &starts_in_min.to_string())],
                )
            };
            if let Some(end) = ends_at {
                text.push_str(" · ");
                text.push_str(&tr_fmt("until about {time}", &[("time", &clock(end))]));
            }
            Some(text)
        }
    }
}

/// The chart's next 48 hours, counted from the current hour. The forecast also
/// holds today's hours already past (the daily list needs them), so they are
/// skipped here. A record with an unreadable timestamp is kept.
pub fn next_48(records: &[WeatherRecord], now: DateTime<FixedOffset>) -> Vec<WeatherRecord> {
    let hour = now
        - chrono::Duration::minutes(now.minute() as i64)
        - chrono::Duration::seconds(now.second() as i64)
        - chrono::Duration::nanoseconds(now.nanosecond() as i64);
    let end = hour + chrono::Duration::hours(48);
    records.iter()
        .filter(|r| api::parse_ts(&r.timestamp).is_none_or(|ts| ts >= hour && ts < end))
        .take(48)
        .cloned()
        .collect()
}

/// One-line chart tooltip summary for one hourly record (time, temperature
/// and feels-like, precipitation/probability, wind and gusts). Missing fields
/// are omitted.
pub fn hour_summary(record: &WeatherRecord, units: &Units) -> String {
    let mut parts = Vec::new();
    if let Some(ts) = api::parse_ts(&record.timestamp) {
        parts.push(format!("{} {}", weekday_short(ts.weekday()), units.clock(&ts)));
    }
    if let Some(temperature) = record.temperature {
        let feels = crate::units::apparent_temperature(
            temperature,
            record.relative_humidity,
            record.wind_speed,
        );
        parts.push(format!(
            "{} ({})",
            units.temperature(temperature),
            tr_fmt("feels like {temp}", &[("temp", &units.temperature(feels))]),
        ));
    }
    let kind = PrecipKind::from_record(record.condition.as_deref(), record.icon.as_deref());
    let precip_str = |amount: f64| {
        if amount > 0.0 && kind != PrecipKind::Rain {
            format!("{} {}", units.precip(amount), kind.label())
        } else {
            units.precip(amount)
        }
    };
    match (record.precipitation, record.precipitation_probability) {
        (Some(precipitation), Some(probability)) => parts.push(format!(
            "{} ({})",
            precip_str(precipitation),
            units.percent(probability)
        )),
        (Some(precipitation), None) => parts.push(precip_str(precipitation)),
        (None, Some(probability)) => parts.push(units.percent(probability)),
        (None, None) => {}
    }
    if let Some(speed) = record.wind_speed {
        let mut wind = match record.wind_direction {
            Some(direction) => format!("{} {}", crate::units::direction(direction), units.wind(speed)),
            None => units.wind(speed),
        };
        if let Some(gust) = record.wind_gust_speed {
            wind.push_str(&format!(" ({})", units.wind(gust)));
        }
        parts.push(wind);
    }
    parts.join(" · ")
}

/// Fritsch–Carlson tangents for a run of points, limited so the cubic never
/// overshoots the neighbouring values.
pub fn monotone_tangents(xs: &[f64], ys: &[f64]) -> Vec<f64> {
    let n = xs.len().min(ys.len());
    if n < 2 {
        return vec![0.0; n];
    }
    let mut slopes = Vec::with_capacity(n - 1);
    for i in 0..n - 1 {
        let dx = xs[i + 1] - xs[i];
        slopes.push(if dx == 0.0 { 0.0 } else { (ys[i + 1] - ys[i]) / dx });
    }
    let mut m = vec![0.0; n];
    m[0] = slopes[0];
    m[n - 1] = slopes[n - 2];
    for i in 1..n - 1 {
        m[i] = if slopes[i - 1] * slopes[i] <= 0.0 {
            0.0
        } else {
            (slopes[i - 1] + slopes[i]) / 2.0
        };
    }
    for i in 0..n - 1 {
        if slopes[i] == 0.0 {
            m[i] = 0.0;
            m[i + 1] = 0.0;
            continue;
        }
        let a = m[i] / slopes[i];
        let b = m[i + 1] / slopes[i];
        let s = a * a + b * b;
        if s > 9.0 {
            let t = 3.0 / s.sqrt();
            m[i] = t * a * slopes[i];
            m[i + 1] = t * b * slopes[i];
        }
    }
    m
}


/// Human readable radar nowcast, `None` when it is dry or unknown so the row
/// stays hidden.
pub fn nowcast_text(nc: Option<&Nowcast>, units: &Units) -> Option<String> {
    let clock = |ts: &DateTime<FixedOffset>| units.clock(ts);
    match nc? {
        Nowcast::Dry => None,
        Nowcast::Raining { ends_at } => Some(match ends_at {
            Some(end) => tr_fmt("Raining · until about {time}", &[("time", &clock(end))]),
            None => tr("Currently raining"),
        }),
        Nowcast::Starting { starts_in_min, ends_at } => {
            let mut text = if *starts_in_min <= 5 {
                tr("Rain in the next few minutes")
            } else {
                tr_fmt(
                    "Rain in about {minutes} minutes",
                    &[("minutes", &starts_in_min.to_string())],
                )
            };
            if let Some(end) = ends_at {
                text.push_str(" · ");
                text.push_str(&tr_fmt("until about {time}", &[("time", &clock(end))]));
            }
            Some(text)
        }
    }
}

/// Short watchface label for a rain nowcast ("now" or "20 min").
pub fn nowcast_short(nc: Option<&Nowcast>) -> Option<String> {
    match nc? {
        Nowcast::Dry => None,
        Nowcast::Raining { .. } => Some(tr("now")),
        Nowcast::Starting { starts_in_min, .. } => {
            if *starts_in_min <= 5 {
                Some(tr("now"))
            } else {
                Some(format!("{starts_in_min} min"))
            }
        }
    }
}

/// Short watchface label for a storm nowcast ("now" or "20 min").
pub fn storm_nowcast_short(nc: Option<&StormNowcast>) -> Option<String> {
    match nc? {
        StormNowcast::Active { .. } => Some(tr("now")),
        StormNowcast::Approaching { starts_in_min, .. } => {
            if *starts_in_min <= 5 {
                Some(tr("now"))
            } else {
                Some(format!("{starts_in_min} min"))
            }
        }
    }
}

/// One-line summary for a run of hourly records: wind maxima in wind mode,
/// otherwise peak precipitation and temperature range.
pub fn hourly_overview(records: &[WeatherRecord], wind_mode: bool, units: &Units) -> String {
    if wind_mode {
        let winds: Vec<f64> = records.iter().filter_map(|r| r.wind_speed).collect();
        if winds.is_empty() {
            return String::new();
        }
        let max_w = winds.into_iter().fold(0.0_f64, f64::max);
        let max_g = records.iter().filter_map(|r| r.wind_gust_speed).fold(0.0_f64, f64::max);
        let mut text = tr_fmt("Wind up to {wind}", &[("wind", &units.wind(max_w))]);
        if max_g > 0.0 {
            text.push_str(" \u{00B7} ");
            text.push_str(&tr_fmt("Gusts up to {gusts}", &[("gusts", &units.wind(max_g))]));
        }
        return text;
    }
    let precs: Vec<f64> = records.iter().filter_map(|r| r.precipitation).collect();
    let temps: Vec<f64> = records.iter().filter_map(|r| r.temperature).collect();
    if precs.is_empty() && temps.is_empty() {
        return String::new();
    }
    let max_p = precs.iter().copied().fold(0.0_f64, f64::max);
    let mut text = if precs.is_empty() {
        String::new()
    } else {
        tr_fmt("Peak precipitation {peak}", &[("peak", &units.precip(max_p))])
    };
    if let (Some(tmin), Some(tmax)) = (
        temps.iter().copied().reduce(f64::min),
        temps.iter().copied().reduce(f64::max),
    ) {
        if !text.is_empty() {
            text.push_str(" \u{00B7} ");
        }
        text.push_str(&tr_fmt(
            "temperature {min} to {max}",
            &[("min", &units.temperature(tmin)), ("max", &units.temperature(tmax))],
        ));
    }
    text
}

pub(super) fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

pub(super) fn visibility_key(meters: f64) -> &'static str {
    let limits = crate::tone::VISIBILITY_LIMITS;
    if meters >= limits[0] {
        "excellent visibility"
    } else if meters >= limits[1] {
        "good visibility"
    } else if meters >= limits[2] {
        "limited visibility"
    } else {
        "poor visibility"
    }
}

pub(super) fn precipitation_key(mm: f64) -> &'static str {
    let limits = crate::tone::PRECIPITATION_LIMITS;
    if mm <= 0.0 {
        "dry"
    } else if mm < limits[0] {
        "light precipitation"
    } else if mm < limits[1] {
        "moderate precipitation"
    } else {
        "heavy precipitation"
    }
}

pub(super) fn sunshine_key(minutes: f64) -> &'static str {
    let limits = crate::tone::SUNSHINE_LIMITS;
    if minutes <= 0.0 {
        "no sunshine"
    } else if minutes < limits[0] {
        "little sunshine"
    } else if minutes < limits[1] {
        "some sunshine"
    } else {
        "much sunshine"
    }
}

pub(super) fn cloud_cover_key(percent: f64) -> &'static str {
    if percent < 20.0 {
        "almost cloudless"
    } else if percent < 40.0 {
        "mostly clear"
    } else if percent < 60.0 {
        "partly cloudy"
    } else if percent < 80.0 {
        "mostly cloudy"
    } else {
        "completely overcast"
    }
}

/// Short visibility band ("Sehr gute Sicht"), shared by all frontends.
pub fn visibility_label(meters: f64) -> String {
    capitalize_first(&tr(visibility_key(meters)))
}

/// Short cloud-cover band ("Überwiegend klar"), shared by all frontends.
pub fn cloud_cover_label(percent: f64) -> String {
    capitalize_first(&tr(cloud_cover_key(percent)))
}

/// Short precipitation band ("Leichter Niederschlag"), shared by all frontends.
pub fn precipitation_label(mm: f64) -> String {
    capitalize_first(&tr(precipitation_key(mm)))
}

/// Short sunshine band ("Etwas Sonnenschein"), shared by all frontends.
pub fn sunshine_label(minutes: f64) -> String {
    capitalize_first(&tr(sunshine_key(minutes)))
}

/// Logarithmic clarity for the visibility horizon: 0 m = 0, 1 km ~ 0.21,
/// 4 km ~ 0.49, 10 km ~ 0.74, >= 25 km = 1.
pub fn visibility_clarity(meters: f64) -> f64 {
    if !meters.is_finite() {
        return 0.0;
    }
    ((1.0 + meters.max(0.0) / 1000.0).ln() / 26.0_f64.ln()).clamp(0.0, 1.0)
}
