//! Cache TTLs per data source and the small time helpers the dashboards share.
//! TTLs compare wall-clock `SystemTime`; `retry_after` backdates a timestamp
//! to force an earlier retry without a separate failure flag.

use chrono::{DateTime, TimeZone};
use std::time::SystemTime;

pub const CURRENT_TTL_SECS: u64 = 600;
pub const WEATHER_TTL_SECS: u64 = 1800;
pub const FLOOD_TTL_SECS: u64 = 900;
pub const ALERTS_TTL_SECS: u64 = 600;
pub const RADAR_TTL_SECS: u64 = 300;
pub const STORMS_TTL_SECS: u64 = 300;
pub const WARNING_MAP_TTL_SECS: u64 = 600;
pub const AIR_TTL_SECS: u64 = 3600;
pub const UV_TTL_SECS: u64 = 10800;
/// Sun times additionally go stale at local midnight (see `sun_stale`).
pub const SUN_TTL_SECS: u64 = 21600;
pub const PRESSURE_TTL_SECS: u64 = 3600;
pub const POLLEN_TTL_SECS: u64 = 10800;
pub const BIOWETTER_TTL_SECS: u64 = 10800;
pub const FIRE_DANGER_TTL_SECS: u64 = 21600;
pub const REPORT_TTL_SECS: u64 = 3600;
pub const AURORA_TTL_SECS: u64 = 1800;
pub const AVALANCHE_TTL_SECS: u64 = 10800;
/// Climate normals are immutable per place; this only bounds failure retries.
pub const CLIMATE_TTL_SECS: u64 = 30 * 24 * 3600;
/// Re-resolve the device location this often while automatic mode is active.
pub const LOCATION_TTL_SECS: u64 = 300;
/// A failed fetch retries this much earlier than the full TTL.
pub const RETRY_BACKOFF_SECS: u64 = 120;
/// Fallback responses re-check the national provider sooner than normal TTLs.
pub const FALLBACK_TTL_SECS: u64 = 180;

pub fn is_fresh(saved: Option<SystemTime>, ttl_secs: u64) -> bool {
    saved
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|age| age.as_secs() < ttl_secs)
}

pub fn is_stale(saved: Option<SystemTime>, ttl_secs: u64) -> bool {
    !is_fresh(saved, ttl_secs)
}

/// Pretend the fetch happened `(ttl - backoff)` ago, so the next staleness
/// check after the backoff retries instead of waiting out the whole TTL.
pub fn retry_after(ttl_secs: u64) -> Option<SystemTime> {
    SystemTime::now().checked_sub(std::time::Duration::from_secs(
        ttl_secs.saturating_sub(RETRY_BACKOFF_SECS),
    ))
}

/// Sun data fetched on a previous local day is stale even inside its TTL.
pub fn sun_stale<Tz: TimeZone>(fetched: Option<SystemTime>, now: DateTime<Tz>) -> bool
where
    Tz::Offset: std::fmt::Display,
{
    match fetched {
        Some(t) => {
            let secs = t.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
            DateTime::from_timestamp(secs, 0)
                .map(|dt| dt.with_timezone(&now.timezone()).date_naive() != now.date_naive())
                .unwrap_or(true)
        }
        None => true,
    }
}

/// Midnight at the start of the local day. The forecast starts there so that
/// "Today" in the 10-day list covers the whole day; the hours already past come
/// back as measured values, and the 48-hour chart skips them itself.
pub fn day_start<Tz: TimeZone>(now: DateTime<Tz>) -> DateTime<Tz>
where
    Tz::Offset: std::fmt::Display,
{
    use chrono::Timelike;
    now.date_naive()
        .and_hms_opt(0, 0, 0)
        .and_then(|midnight| midnight.and_local_timezone(now.timezone()).earliest())
        // A zone whose midnight does not exist (a DST gap): start at the current
        // hour, truncated via subtraction because local-time setters can be
        // ambiguous during the repeated hour when DST ends.
        .unwrap_or_else(|| {
            now.clone()
                - chrono::Duration::minutes(now.minute() as i64)
                - chrono::Duration::seconds(now.second() as i64)
                - chrono::Duration::nanoseconds(now.nanosecond() as i64)
        })
}

/// The DWD warning-area name stands in for the place only when the device found
/// the location. A city the user picked keeps its own name instead.
pub fn place_from_alerts(automatic: bool, alerts: &crate::api::AlertsResponse) -> Option<String> {
    if !automatic {
        return None;
    }
    alerts.location.as_ref().and_then(|l| l.name.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn today_starts_at_local_midnight() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-23T15:42:11+01:00").unwrap();
        let start = day_start(now);
        assert_eq!(start.format("%Y-%m-%d %H:%M:%S").to_string(), "2026-11-23 00:00:00");
        assert_eq!(start.timestamp(), now.date_naive().and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp() - 3600);
    }

    #[test]
    fn fresh_and_retry_windows() {
        let now = SystemTime::now();
        assert!(is_fresh(Some(now), 600));
        assert!(!is_fresh(Some(now - std::time::Duration::from_secs(601)), 600));
        assert!(!is_fresh(None, 600));
        assert!(sun_stale(None, chrono::Local::now()));
        assert!(!sun_stale(Some(now), chrono::Local::now()));
        // Backdated by ttl-backoff, so the next check 120 s later sees it stale.
        let retry = retry_after(600).expect("retry point");
        assert!(is_fresh(Some(retry), 600));
        assert!(!is_fresh(Some(retry), 300));
    }
}
