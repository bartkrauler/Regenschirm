//! Local wall clocks and DWD day windows, without a bundled tz database.
//!
//! Most national providers return UTC timestamps, while the UI displays
//! local wall time and groups daily rows by the local calendar date.
//! Offsets are therefore computed from fixed per-provider rules and the
//! EU/NA DST switches in this module. DWD and Open-Meteo timestamps already
//! carry the location's offset, so `local_offset` returns UTC for them;
//! `place_offset` still computes their wall-clock offset for local-date and
//! sun-time calculations.
//!
//! Offline regional rules cover the major non-European Open-Meteo zones;
//! observed Open-Meteo offsets are reused for nearby dates so provider-exact
//! DST wins where available.

use super::registry::TzRule;
use super::{cap_feed, geo, meteoalarm, resolve, ProviderId};
use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, Timelike, Utc, Weekday};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// German places use German local time regardless of the device time zone:
/// Bright Sky timestamps and daily grouping depend on it.
pub(crate) const DWD_TZ: &str = "Europe/Berlin";

/// `(start, end)` RFC 3339 window for Bright Sky's 10-day request, starting
/// at local midnight in Berlin (not UTC) so DWD daily rows line up.
pub(super) fn dwd_day_window(now: DateTime<Utc>) -> (String, String) {
    let current_offset = zone_minutes(60, is_eu_dst(now));
    let local_date = now.with_timezone(&current_offset).date_naive();
    // Use the offset in effect at local midnight: on the autumn DST changeover
    // day midnight is still summer time even though `now` may already be winter.
    let midnight_utc_guess = local_date.and_hms_opt(0, 0, 0).expect("midnight").and_utc();
    let offset = zone_minutes(60, is_eu_dst(midnight_utc_guess));
    let start = local_date
        .and_hms_opt(0, 0, 0)
        .and_then(|naive| naive.and_local_timezone(offset).single())
        .unwrap_or(now.with_timezone(&offset));
    (
        start.to_rfc3339(),
        (start + chrono::Duration::days(10)).to_rfc3339(),
    )
}

/// Local calendar date of a place at an instant, using the same timezone
/// rule as `place_offset`.
pub fn local_date(lat: f64, lon: f64, utc: DateTime<Utc>) -> NaiveDate {
    utc.with_timezone(&place_offset(lat, lon, utc)).date_naive()
}

/// Local UTC offset for a place at an instant, for local calculations such as
/// sun times that cannot take an offset from a provider timestamp.
pub fn place_offset(lat: f64, lon: f64, utc: DateTime<Utc>) -> FixedOffset {
    let id = resolve(lat, lon);
    match id {
        ProviderId::Dwd => zone_minutes(60, is_eu_dst(utc)),
        ProviderId::OpenMeteo => {
            if let Some(offset) = observed_offset(lat, lon, utc) {
                return offset;
            }
            if let Some(iso) = geo::country_code(lat, lon) {
                if meteoalarm::feed_slug(iso).is_some() {
                    return meteoalarm::country_offset(iso, lon, utc);
                }
                if let Some(minutes) = cap_feed::fixed_offset_minutes(iso, lon) {
                    return FixedOffset::east_opt(minutes * 60)
                        .unwrap_or_else(|| FixedOffset::east_opt(0).expect("UTC"));
                }
            }
            if let Some(offset) = offline_global_offset(lat, lon, utc) {
                return offset;
            }
            let hours = (lon / 15.0).round().clamp(-12.0, 14.0) as i32;
            FixedOffset::east_opt(hours * 3600)
                .unwrap_or_else(|| FixedOffset::east_opt(0).expect("UTC"))
        }
        _ => local_offset(id, lat, lon, utc),
    }
}

const MAX_OBSERVED_OFFSETS: usize = 256;

#[derive(Clone, Copy)]
struct ObservedOffset {
    offset_secs: i32,
    observed_at: DateTime<Utc>,
}

static OBSERVED_OFFSETS: OnceLock<Mutex<HashMap<(i32, i32), ObservedOffset>>> = OnceLock::new();

fn offset_key(lat: f64, lon: f64) -> (i32, i32) {
    ((lat * 100.0).round() as i32, (lon * 100.0).round() as i32)
}

fn observed_offsets() -> &'static Mutex<HashMap<(i32, i32), ObservedOffset>> {
    OBSERVED_OFFSETS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Remember an Open-Meteo `utc_offset_seconds` for this rounded place at the
/// instant its data describes.
pub(crate) fn record_observed_offset_at(
    lat: f64,
    lon: f64,
    utc_offset_seconds: i64,
    observed_at: DateTime<Utc>,
) {
    if !lat.is_finite() || !lon.is_finite() {
        return;
    }
    if !(-12 * 3600..=14 * 3600).contains(&utc_offset_seconds) {
        return;
    }
    let Ok(offset_secs) = i32::try_from(utc_offset_seconds) else { return };
    let mut map = observed_offsets().lock().unwrap_or_else(|e| e.into_inner());
    let key = offset_key(lat, lon);
    if map.len() >= MAX_OBSERVED_OFFSETS
        && !map.contains_key(&key)
        && let Some(oldest) = map
            .iter()
            .min_by_key(|(_, entry)| entry.observed_at)
            .map(|(key, _)| *key)
    {
        map.remove(&oldest);
    }
    map.insert(key, ObservedOffset { offset_secs, observed_at });
}

fn observed_offset(lat: f64, lon: f64, utc: DateTime<Utc>) -> Option<FixedOffset> {
    if !lat.is_finite() || !lon.is_finite() {
        return None;
    }
    let map = observed_offsets().lock().unwrap_or_else(|e| e.into_inner());
    let entry = map.get(&offset_key(lat, lon))?;
    if (utc - entry.observed_at).num_days().abs() <= 15 {
        FixedOffset::east_opt(entry.offset_secs)
    } else {
        None
    }
}

// ---- local wall clocks for providers that deliver UTC timestamps ----
//
// DWD and Open-Meteo attach the location's offset themselves; the national
// services below send UTC, so the UI would show UTC and group daily rows by
// the wrong calendar date. The switches are computed without a tz database.

/// Last `weekday` of a month, used for the EU DST switch Sundays.
fn last_weekday_of_month(year: i32, month: u32, weekday: Weekday) -> NaiveDate {
    let first_next = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)
    }
    .expect("valid month");
    let mut day = first_next.pred_opt().expect("valid date");
    while day.weekday() != weekday {
        day = day.pred_opt().expect("weekday in month");
    }
    day
}

/// `n`-th `weekday` of a month (1-based), used for the North American
/// DST switch Sundays.
fn nth_weekday_of_month(year: i32, month: u32, weekday: Weekday, n: u32) -> NaiveDate {
    let first = NaiveDate::from_ymd_opt(year, month, 1).expect("valid month");
    let offset = (weekday.num_days_from_monday() as i64
        - first.weekday().num_days_from_monday() as i64)
        .rem_euclid(7);
    first + Duration::days(offset + (n as i64 - 1) * 7)
}

/// EU summer time: last Sunday in March 01:00 UTC to last Sunday in October
/// 01:00 UTC. Drives DST for European providers and MeteoAlarm countries
/// except explicit exceptions (Iceland, non-EU members).
pub(crate) fn is_eu_dst(utc: DateTime<Utc>) -> bool {
    let year = utc.year();
    let start = last_weekday_of_month(year, 3, Weekday::Sun)
        .and_hms_opt(1, 0, 0).expect("01:00")
        .and_utc();
    let end = last_weekday_of_month(year, 10, Weekday::Sun)
        .and_hms_opt(1, 0, 0).expect("01:00")
        .and_utc();
    utc >= start && utc < end
}

/// Israeli summer time: Friday before the last Sunday in March 02:00 IST
/// (00:00 UTC) to the Saturday before the last Sunday in October 02:00 IDT
/// (23:00 UTC). Differs from the EU rule by 2 days in March and 2 hours in
/// October.
pub(crate) fn is_israel_dst(utc: DateTime<Utc>) -> bool {
    let year = utc.year();
    let start = last_weekday_of_month(year, 3, Weekday::Sun)
        .checked_sub_signed(Duration::days(2))
        .and_then(|day| day.and_hms_opt(0, 0, 0))
        .expect("Israel DST start")
        .and_utc();
    let end = last_weekday_of_month(year, 10, Weekday::Sun)
        .checked_sub_signed(Duration::days(1))
        .and_then(|day| day.and_hms_opt(23, 0, 0))
        .expect("Israel DST end")
        .and_utc();
    utc >= start && utc < end
}

/// North American summer time: 2nd Sunday in March to 1st Sunday in
/// November. `std_minutes` is the standard offset (negative west of UTC);
/// switch times are defined in local standard time, hence the subtraction.
fn is_na_dst(utc: DateTime<Utc>, std_minutes: i32) -> bool {
    let year = utc.year();
    let start = nth_weekday_of_month(year, 3, Weekday::Sun, 2)
        .and_hms_opt(2, 0, 0).expect("02:00")
        - Duration::minutes(std_minutes as i64);
    let end = nth_weekday_of_month(year, 11, Weekday::Sun, 1)
        .and_hms_opt(1, 0, 0).expect("01:00")
        - Duration::minutes(std_minutes as i64);
    utc >= start.and_utc() && utc < end.and_utc()
}

/// Fixed offset from standard offset in minutes, adding one hour for DST.
fn zone_minutes(base_minutes: i32, dst: bool) -> FixedOffset {
    FixedOffset::east_opt((base_minutes + if dst { 60 } else { 0 }) * 60)
        .unwrap_or_else(|| FixedOffset::east_opt(0).expect("UTC"))
}

/// Australian summer time: 1st Sunday in October 02:00 to 1st Sunday in
/// April 02:00 local standard time.
fn is_au_dst(utc: DateTime<Utc>, std_minutes: i32) -> bool {
    let year = utc.year();
    let start = nth_weekday_of_month(year, 10, Weekday::Sun, 1)
        .and_hms_opt(2, 0, 0)
        .expect("02:00")
        - Duration::minutes(std_minutes as i64);
    let end = nth_weekday_of_month(year, 4, Weekday::Sun, 1)
        .and_hms_opt(2, 0, 0)
        .expect("02:00")
        - Duration::minutes(std_minutes as i64);
    utc >= start.and_utc() || utc < end.and_utc()
}

/// New Zealand summer time: last Sunday in September 02:00 to 1st Sunday in
/// April 02:00 NZST (UTC+12).
fn is_nz_dst(utc: DateTime<Utc>) -> bool {
    let year = utc.year();
    let start = last_weekday_of_month(year, 9, Weekday::Sun)
        .and_hms_opt(2, 0, 0)
        .expect("02:00")
        - Duration::hours(12);
    let end = nth_weekday_of_month(year, 4, Weekday::Sun, 1)
        .and_hms_opt(2, 0, 0)
        .expect("02:00")
        - Duration::hours(12);
    utc >= start.and_utc() || utc < end.and_utc()
}

fn in_region(lat: f64, lon: f64, min_lat: f64, max_lat: f64, min_lon: f64, max_lon: f64) -> bool {
    (min_lat..=max_lat).contains(&lat) && (min_lon..=max_lon).contains(&lon)
}

/// Offline timezone rules for major non-European Open-Meteo regions where
/// rounded longitude is off by a half/full hour or ignores DST.
fn offline_global_offset(lat: f64, lon: f64, utc: DateTime<Utc>) -> Option<FixedOffset> {
    if in_region(lat, lon, 26.3, 30.5, 80.0, 88.2) {
        return Some(zone_minutes(345, false)); // Nepal
    }
    if in_region(lat, lon, 20.7, 26.6, 88.5, 92.7) {
        return Some(zone_minutes(360, false)); // Bangladesh
    }
    if in_region(lat, lon, 9.5, 28.5, 92.2, 101.2) {
        return Some(zone_minutes(390, false)); // Myanmar
    }
    if in_region(lat, lon, 25.0, 40.0, 44.0, 63.3) {
        return Some(zone_minutes(210, false)); // Iran
    }
    if in_region(lat, lon, 31.0, 38.5, 60.5, 71.0) {
        return Some(zone_minutes(270, false)); // Afghanistan
    }
    if in_region(lat, lon, 23.5, 37.0, 60.8, 70.5)
        || in_region(lat, lon, 29.0, 37.0, 70.5, 74.5)
    {
        return Some(zone_minutes(300, false)); // Pakistan
    }
    if in_region(lat, lon, 5.9, 35.5, 68.1, 97.4) {
        return Some(zone_minutes(330, false)); // India and Sri Lanka
    }
    if in_region(lat, lon, 33.0, 38.6, 124.5, 130.5) {
        return Some(zone_minutes(540, false)); // South Korea
    }
    if in_region(lat, lon, 18.0, 53.5, 73.5, 135.0) {
        return Some(zone_minutes(480, false)); // China
    }
    if in_region(lat, lon, 35.8, 42.2, 26.0, 43.5) {
        return Some(zone_minutes(180, false)); // Turkey
    }
    if in_region(lat, lon, -35.5, -13.5, 112.5, 129.0) {
        return Some(zone_minutes(480, false)); // Western Australia
    }
    if in_region(lat, lon, -26.0, -11.0, 129.0, 138.0) {
        return Some(zone_minutes(570, false)); // Northern Territory
    }
    if in_region(lat, lon, -38.5, -26.0, 129.0, 141.0) {
        return Some(zone_minutes(570, is_au_dst(utc, 570))); // South Australia
    }
    if in_region(lat, lon, -29.0, -10.0, 138.0, 154.0) {
        return Some(zone_minutes(600, false)); // Queensland
    }
    if in_region(lat, lon, -44.0, -29.0, 141.0, 154.0) {
        return Some(zone_minutes(600, is_au_dst(utc, 600))); // NSW/ACT/VIC/TAS
    }
    if in_region(lat, lon, -47.5, -34.0, 166.0, 179.0) {
        return Some(zone_minutes(720, is_nz_dst(utc))); // New Zealand
    }
    if in_region(lat, lon, -55.2, -21.8, -73.6, -53.6) {
        return Some(zone_minutes(-180, false)); // Argentina
    }
    if in_region(lat, lon, -33.8, 5.3, -53.6, -34.5) {
        return Some(zone_minutes(-180, false)); // Eastern Brazil
    }
    None
}

pub(super) fn ipma_offset(_lat: f64, lon: f64, utc: DateTime<Utc>) -> FixedOffset {
    if lon < -24.5 {
        zone_minutes(-60, is_eu_dst(utc))
    } else {
        zone_minutes(0, is_eu_dst(utc))
    }
}

pub(super) fn bmkg_offset(_lat: f64, lon: f64, _utc: DateTime<Utc>) -> FixedOffset {
    zone_minutes(
        cap_feed::fixed_offset_minutes("ID", lon).unwrap_or(420),
        false,
    )
}

pub(super) fn dmi_offset(lat: f64, lon: f64, utc: DateTime<Utc>) -> FixedOffset {
    if lon > -10.0 && lon < -5.0 && lat > 60.0 {
        zone_minutes(0, is_eu_dst(utc)) // Faroe Islands
    } else if lat >= 74.0 && (-25.0..=-10.0).contains(&lon) {
        zone_minutes(0, false) // Danmarkshavn (UTC+0 year-round)
    } else if lat >= 75.5 && lon <= -60.0 {
        zone_minutes(-240, is_na_dst(utc, -240)) // Thule / Pituffik
    } else if lon <= -10.0 {
        zone_minutes(-120, is_eu_dst(utc)) // Nuuk / Scoresbysund (EU DST)
    } else {
        zone_minutes(60, is_eu_dst(utc))
    }
}

pub(super) fn eccc_offset(lat: f64, lon: f64, utc: DateTime<Utc>) -> FixedOffset {
    if in_region(lat, lon, 49.0, 60.0, -110.0, -101.36) {
        zone_minutes(-360, false) // Saskatchewan (CST year-round)
    } else if lat >= 60.0 && (-141.0..=-124.0).contains(&lon) {
        zone_minutes(-420, false) // Yukon (MST year-round)
    } else if lon > -60.0 {
        // Newfoundland: UTC-3:30, DST UTC-2:30.
        zone_minutes(-210, is_na_dst(utc, -210))
    } else if lon > -68.0 {
        zone_minutes(-240, is_na_dst(utc, -240))
    } else if lon > -88.0 {
        zone_minutes(-300, is_na_dst(utc, -300))
    } else if lon > -102.0 {
        zone_minutes(-360, is_na_dst(utc, -360))
    } else if lon > -115.0 {
        zone_minutes(-420, is_na_dst(utc, -420))
    } else {
        zone_minutes(-480, is_na_dst(utc, -480))
    }
}

pub(super) fn nws_offset(lat: f64, lon: f64, utc: DateTime<Utc>) -> FixedOffset {
    // Outlying US zones first, then approximate CONUS bands by longitude.
    // Guam / Northern Mariana Islands use UTC+10; the `lat < 25.0`
    // guard keeps the western Aleutians (52°N, 172°E) out of Guam time.
    if lat < 25.0 && lon > 140.0 {
        zone_minutes(600, false) // Guam / Northern Mariana Islands (ChST)
    } else if lat < 20.0 && lon > -70.0 {
        zone_minutes(-240, false) // Puerto Rico / USVI
    } else if lat < 24.0 && lon < -150.0 {
        zone_minutes(-600, false) // Hawaii
    } else if lat > 51.0 && (lon < -130.0 || lon > 140.0) {
        // Alaska incl. the Aleutians across the antimeridian: west of
        // 169°W (or east of 140°E) uses Hawaii-Aleutian time (UTC-10
        // standard, UTC-9 with DST).
        if lon > 140.0 || lon < -169.0 {
            zone_minutes(-600, is_na_dst(utc, -600))
        } else {
            zone_minutes(-540, is_na_dst(utc, -540))
        }
    } else if in_region(lat, lon, 31.3, 37.0, -114.82, -109.04) {
        if lat >= 35.4 && lon >= -111.4 {
            zone_minutes(-420, is_na_dst(utc, -420)) // Navajo Nation
        } else {
            zone_minutes(-420, false) // Arizona (MST year-round)
        }
    } else if lon > -85.0 {
        zone_minutes(-300, is_na_dst(utc, -300))
    } else if lon > -102.0 {
        zone_minutes(-360, is_na_dst(utc, -360))
    } else if lon > -115.0 {
        zone_minutes(-420, is_na_dst(utc, -420))
    } else {
        zone_minutes(-480, is_na_dst(utc, -480))
    }
}

/// Wall-clock offset for one provider at one instant.
pub(crate) fn local_offset(id: ProviderId, lat: f64, lon: f64, utc: DateTime<Utc>) -> FixedOffset {
    match id.spec().tz {
        // Both already carry the location's offset in their timestamps.
        TzRule::ProviderOwned => FixedOffset::east_opt(0).expect("UTC"),
        TzRule::Fixed(minutes) => zone_minutes(minutes, false),
        TzRule::EuDst(minutes) => zone_minutes(minutes, is_eu_dst(utc)),
        TzRule::IsraelDst => zone_minutes(120, is_israel_dst(utc)),
        TzRule::Custom(offset) => offset(lat, lon, utc),
    }
}

/// Convert a UTC instant to the provider's local wall clock. DWD and
/// Open-Meteo return UTC here because their stamps already carry an offset.
pub(crate) fn to_local_dt(
    dt: DateTime<Utc>,
    id: ProviderId,
    lat: f64,
    lon: f64,
) -> DateTime<FixedOffset> {
    dt.with_timezone(&local_offset(id, lat, lon, dt))
}

/// Rewrite an RFC 3339 stamp (or one without seconds) into the provider's
/// local wall clock. Unreadable stamps stay as they are.
pub(crate) fn to_local_rfc3339(ts: &str, id: ProviderId, lat: f64, lon: f64) -> String {
    match crate::api::parse_ts(ts) {
        Some(parsed) => {
            let utc = parsed.with_timezone(&Utc);
            to_local_dt(utc, id, lat, lon).to_rfc3339()
        }
        None => ts.to_string(),
    }
}

/// Offset for a `YYYY-MM-DD` date, evaluated at noon UTC; invalid dates
/// fall back to UTC. Used for synthetic daily-row timestamps.
pub(crate) fn local_date_offset(
    id: ProviderId,
    lat: f64,
    lon: f64,
    date: &str,
) -> FixedOffset {
    NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .ok()
        .and_then(|day| day.and_hms_opt(12, 0, 0))
        .map(|noon| local_offset(id, lat, lon, noon.and_utc()))
        .unwrap_or_else(|| FixedOffset::east_opt(0).expect("UTC"))
}

/// `date` at `hour` local wall time as RFC 3339; falls back to `+00:00`
/// when the date or local time cannot be resolved.
pub(crate) fn local_stamp(date: &str, hour: u32, offset: FixedOffset) -> String {
    let Ok(day) = NaiveDate::parse_from_str(date, "%Y-%m-%d") else {
        return format!("{date}T{hour:02}:00:00+00:00");
    };
    day.and_hms_opt(hour, 0, 0)
        .and_then(|naive| naive.and_local_timezone(offset).single())
        .map(|dt| dt.to_rfc3339())
        .unwrap_or_else(|| format!("{date}T{hour:02}:00:00+00:00"))
}

/// Rough solar day (07:00–19:00 local solar time) from a UTC hour and
/// rounded longitude offset; ignores DST and real solar equations.
pub(crate) fn is_solar_day(hour_utc: i64, lon: f64) -> bool {
    let local = (hour_utc + (lon / 15.0).round() as i64).rem_euclid(24);
    (7..19).contains(&local)
}

/// Solar-day test for a timestamp string; unparseable stamps use the
/// current UTC hour so a single bad timestamp never drops the icon.
pub(crate) fn is_solar_day_ts(ts: &str, lon: f64) -> bool {
    crate::api::parse_ts(ts)
        .map(|t| is_solar_day(t.with_timezone(&Utc).hour() as i64, lon))
        .unwrap_or_else(|| is_solar_day(Utc::now().hour() as i64, lon))
}
