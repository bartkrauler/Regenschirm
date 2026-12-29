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
//! Shortcuts are marked `shortcut:` where a longitude band approximates a
//! real timezone; upgrade to bundled tz data if exact regional zones matter.

use super::{cap_feed, geo, meteoalarm, resolve, ProviderId};
use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, Timelike, Utc, Weekday};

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
            if let Some(iso) = geo::country_code(lat, lon) {
                if meteoalarm::feed_slug(iso).is_some() {
                    return meteoalarm::country_offset(iso, lon, utc);
                }
                if let Some(minutes) = cap_feed::fixed_offset_minutes(iso, lon) {
                    return FixedOffset::east_opt(minutes * 60)
                        .unwrap_or_else(|| FixedOffset::east_opt(0).expect("UTC"));
                }
            }
            // shortcut: non-European Open-Meteo places use rounded longitude
            // (up to ±0.5 h standard time, DST misses 1 h). upgrade if tz data
            // is bundled.
            let hours = (lon / 15.0).round().clamp(-12.0, 14.0) as i32;
            FixedOffset::east_opt(hours * 3600)
                .unwrap_or_else(|| FixedOffset::east_opt(0).expect("UTC"))
        }
        _ => local_offset(id, lat, lon, utc),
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

/// Wall-clock offset for one provider at one instant.
///
/// shortcut: Canadian/US zones are approximated by longitude bands (e.g.
/// Saskatchewan has no DST, Arizona switches later); upgrade to tz data if
/// exact provincial borders ever matter.
pub(crate) fn local_offset(id: ProviderId, _lat: f64, lon: f64, utc: DateTime<Utc>) -> FixedOffset {
    match id {
        // Both already carry the location's offset in their timestamps.
        ProviderId::Dwd | ProviderId::OpenMeteo => {
            FixedOffset::east_opt(0).expect("UTC")
        }
        ProviderId::GeoSphere | ProviderId::Smhi | ProviderId::MetNo | ProviderId::MeteoSwiss
        | ProviderId::Imgw | ProviderId::MeteoLux | ProviderId::Chmi | ProviderId::Dhmz
        | ProviderId::Arso | ProviderId::Rmi | ProviderId::Dpc | ProviderId::HungaroMet
        | ProviderId::Knmi => {
            zone_minutes(60, is_eu_dst(utc))
        }
        ProviderId::Jma => zone_minutes(540, false),
        // shortcut: the Azores/mainland split is approximated at 25°W;
        // both follow EU DST. upgrade if other Portuguese islands are added.
        ProviderId::Ipma if lon < -25.0 => zone_minutes(-60, is_eu_dst(utc)),
        ProviderId::Ipma => zone_minutes(0, is_eu_dst(utc)),
        ProviderId::Lvgmc => zone_minutes(120, is_eu_dst(utc)),
        ProviderId::Ims => zone_minutes(120, is_israel_dst(utc)),
        ProviderId::Bmkg => zone_minutes(
            cap_feed::fixed_offset_minutes("ID", lon).unwrap_or(420),
            false,
        ),
        ProviderId::Lhmt | ProviderId::Ilmateenistus | ProviderId::Anm => {
            zone_minutes(120, is_eu_dst(utc))
        }
        ProviderId::Hko | ProviderId::Nea => zone_minutes(480, false),
        ProviderId::Imo => zone_minutes(0, false),
        ProviderId::MetEireann => zone_minutes(0, is_eu_dst(utc)),
        // shortcut: Greenland (Nuuk) stays at UTC-2 all year; east/north
        // Greenland uses other zones. upgrade to tz data if needed.
        ProviderId::Dmi if lon > -10.0 && lon < -5.0 && _lat > 60.0 => zone_minutes(0, is_eu_dst(utc)),
        ProviderId::Dmi if lon <= -10.0 => zone_minutes(-120, false),
        ProviderId::Dmi => zone_minutes(60, is_eu_dst(utc)),
        ProviderId::Fmi => zone_minutes(120, is_eu_dst(utc)),
        ProviderId::Eccc => {
            if lon > -60.0 {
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
        // Outlying US zones first, then approximate CONUS bands by longitude.
        ProviderId::Nws => {
            // Guam / Northern Mariana Islands use UTC+10; the `_lat < 25.0`
            // guard keeps the western Aleutians (52°N, 172°E) out of Guam time.
            if _lat < 25.0 && lon > 140.0 {
                zone_minutes(600, false) // Guam / Northern Mariana Islands (ChST)
            } else if _lat < 20.0 && lon > -70.0 {
                zone_minutes(-240, false) // Puerto Rico / USVI
            } else if _lat < 24.0 && lon < -150.0 {
                zone_minutes(-600, false) // Hawaii
            } else if _lat > 51.0 && (lon < -130.0 || lon > 140.0) {
                // Alaska incl. the Aleutians across the antimeridian: west of
                // 169°W (or east of 140°E) uses Hawaii-Aleutian time (UTC-10
                // standard, UTC-9 with DST).
                if lon > 140.0 || lon < -169.0 {
                    zone_minutes(-600, is_na_dst(utc, -600))
                } else {
                    zone_minutes(-540, is_na_dst(utc, -540))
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
