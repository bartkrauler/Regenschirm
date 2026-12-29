//! Pure notification decisions: which events to post and which
//! "already notified" state to persist. Platform adapters (GIO on Linux,
//! Android notifications) only render the returned events.
//!
//! Dedup state is keyed by rounded place id plus alert id, so switching places
//! neither suppresses warnings elsewhere nor re-notifies when switching back.
//! Rain, storm, pollen and aurora channels keep separate cooldown/date fields
//! in `AppSettings`.

use crate::alerts::{alert_validity_text_at, is_civil, severity_rank, visible_alerts, AlertCategory};
use crate::api::{Alert, AlertsResponse};
use crate::i18n::{tr, tr_fmt};
use crate::pollen::{PollenKind, PollenLevel, PollenReport};
use crate::radar::Nowcast;
use crate::settings::AppSettings;
use crate::storms::StormNowcast;
use crate::units::Units;
use chrono::{DateTime, Utc};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationChannel {
    Warnings,
    CivilAlerts,
    Rain,
    Storms,
    Pollen,
    Aurora,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationEvent {
    pub channel: NotificationChannel,
    /// Stable per-event id (also a safe notification tag on Android).
    pub id: String,
    pub title: String,
    pub body: String,
    pub high_priority: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationCheckResult {
    pub events: Vec<NotificationEvent>,
    /// Updated "seen" state to persist (alert keys, rain/storm times, pollen date).
    pub notified_alerts: Vec<String>,
    pub last_rain_notify: i64,
    pub last_storm_notify: i64,
    pub last_pollen_notify_date: String,
    pub last_aurora_notify: i64,
}

/// Stable place id for notification dedup: rounded like the disk cache (~1 km).
pub fn place_id(lat: f64, lon: f64) -> String {
    format!("{lat:.2},{lon:.2}")
}

/// Scope for "already notified" keys. Equals `place_id` unless EMMA warning
/// region codes are available; then the region is appended so two checked
/// points on opposite sides of a border that round to the same place id keep
/// separate seen keys.
pub fn seen_scope(lat: f64, lon: f64) -> String {
    let place = place_id(lat, lon);
    match crate::provider::warning_region_key(lat, lon) {
        Some(region) => format!("{place}~{region}"),
        None => place,
    }
}

/// A saved place this close to the active location is already covered by the
/// active-place checks and must not notify twice.
pub const SAVED_PLACE_MIN_DISTANCE_KM: f64 = 2.0;

const MAX_SEEN_ALERTS: usize = 300;

/// A saved place is covered by the active check only when it is close enough,
/// the active location has warnings at all, and both points share the same
/// warning provider/region so the alert keys match.
fn covered_by_active_check(
    active_lat: f64,
    active_lon: f64,
    place_lat: f64,
    place_lon: f64,
    regions_comparable: bool,
) -> bool {
    crate::pollen::distance_km(active_lat, active_lon, place_lat, place_lon)
        < SAVED_PLACE_MIN_DISTANCE_KM
        && crate::provider::capabilities_for(active_lat, active_lon).warnings
        && regions_comparable
        && !crate::provider::warning_region_changed(active_lat, active_lon, place_lat, place_lon)
}

/// Saved places that are close enough to the active location to be covered by
/// its check, as unique rounded place ids. Their existing saved-place
/// notification tags must stay active alongside the active-place tags.
pub fn skipped_saved_place_ids(
    saved: &[crate::location::SavedLocation],
    active_lat: f64,
    active_lon: f64,
    cache: Option<&crate::cache::Cache>,
) -> Vec<String> {
    let comparable =
        crate::provider::warning_regions_comparable(cache, active_lat, active_lon);
    let mut ids = Vec::new();
    for place in saved {
        if covered_by_active_check(
            active_lat, active_lon, place.lat, place.lon, comparable,
        ) {
            let id = place_id(place.lat, place.lon);
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

/// Filter for a skipped saved place matching `place_key` that is covered by
/// the active check (same warning region and within `SAVED_PLACE_MIN_DISTANCE_KM`).
pub fn skipped_saved_place_filter<'a>(
    saved: &'a [crate::location::SavedLocation],
    active_lat: f64,
    active_lon: f64,
    place_key: &str,
) -> Option<&'a BTreeMap<String, String>> {
    saved
        .iter()
        .find(|p| {
            place_id(p.lat, p.lon) == place_key
                && covered_by_active_check(active_lat, active_lon, p.lat, p.lon, true)
        })
        .and_then(|p| p.alert_filter.as_ref())
}

/// Saved places that are far enough from the active location, or use a
/// different warning region/provider, to need their own warning check.
pub fn saved_places_to_watch(
    saved: &[crate::location::SavedLocation],
    active_lat: f64,
    active_lon: f64,
    cache: Option<&crate::cache::Cache>,
) -> Vec<crate::location::SavedLocation> {
    let comparable =
        crate::provider::warning_regions_comparable(cache, active_lat, active_lon);
    saved
        .iter()
        .filter(|p| !covered_by_active_check(
            active_lat, active_lon, p.lat, p.lon, comparable,
        ))
        .cloned()
        .collect()
}

/// Filter to apply to the active location: prefer an exact saved match (~1 km),
/// else fall back to the nearest saved place covered by the active check when
/// saved-place notifications are enabled.
pub fn active_alert_filter<'a>(
    saved: &'a [crate::location::SavedLocation],
    active_lat: f64,
    active_lon: f64,
    notify_saved_places: bool,
    cache: Option<&crate::cache::Cache>,
) -> Option<&'a BTreeMap<String, String>> {
    if let Some(exact) = saved.iter().find(|p| {
        crate::location::is_same_coords(active_lat, active_lon, p.lat, p.lon)
            && !crate::provider::warning_region_changed(active_lat, active_lon, p.lat, p.lon)
    }) {
        return exact.alert_filter.as_ref();
    }
    if !notify_saved_places {
        return None;
    }
    let comparable =
        crate::provider::warning_regions_comparable(cache, active_lat, active_lon);
    saved
        .iter()
        .filter(|p| {
            covered_by_active_check(active_lat, active_lon, p.lat, p.lon, comparable)
        })
        .min_by(|a, b| {
            let da = crate::pollen::distance_km(active_lat, active_lon, a.lat, a.lon);
            let db = crate::pollen::distance_km(active_lat, active_lon, b.lat, b.lon);
            da.total_cmp(&db)
        })
        .and_then(|p| p.alert_filter.as_ref())
}

/// Dedup key for one alert; severity is included so a severity upgrade notifies
/// again. The `nina:` prefix marks keys that `updated_seen_keys` must keep
/// when the civil endpoint failed.
fn alert_key(a: &Alert) -> String {
    // A severity upgrade is worth a second notification for the same alert.
    match a.external_id.as_deref() {
        Some(external) => format!(
            "nina:{external}:{}:{}",
            a.severity.as_deref().unwrap_or(""),
            a.is_cancel
        ),
        None => format!("{}:{}", a.id, a.severity.as_deref().unwrap_or("")),
    }
}

/// Dedup key scoped to one place: a warning seen at place A must not suppress
/// a warning at place B, and switching back to A must not re-notify.
fn scoped_alert_key(a: &Alert, place: &str) -> String {
    format!("{place}|{}", alert_key(a))
}

/// Whether one alert passes the global minimum severity and optional per-place
/// category overrides (`"off"` mutes a category; unlisted categories fall back
/// to `min_severity`). Civil alerts always pass; cancellations never pass.
pub fn alert_matches_filter(
    a: &Alert,
    min_severity: &str,
    place_filter: Option<&BTreeMap<String, String>>,
) -> bool {
    if a.is_cancel {
        return false;
    }
    if is_civil(a) {
        return true;
    }
    let min_rank = match place_filter
        .and_then(|map| map.get(AlertCategory::classify(a).as_key()))
        .map(|s| s.trim())
    {
        Some(v) if v.eq_ignore_ascii_case("off") => return false,
        Some(v) => {
            let r = severity_rank(Some(v));
            if r >= 0 { r } else { severity_rank(Some(min_severity)) }
        }
        None => severity_rank(Some(min_severity)),
    };
    min_rank <= 0 || severity_rank(a.severity.as_deref()) >= min_rank
}

fn filter_alerts<'a>(
    resp: &'a AlertsResponse,
    min_severity: &str,
    place_filter: Option<&BTreeMap<String, String>>,
    now: DateTime<Utc>,
) -> Vec<&'a Alert> {
    visible_alerts(resp, now)
        .into_iter()
        .filter(|a| alert_matches_filter(a, min_severity, place_filter))
        .collect()
}

fn alert_diff<'a>(active: Vec<&'a Alert>, seen: &[String], place: &str) -> Vec<&'a Alert> {
    let legacy_place = place.split_once('~').map(|(base, _)| base);
    active
        .into_iter()
        .filter(|a| {
            let seen_new = seen.contains(&scoped_alert_key(a, place));
            let seen_legacy = legacy_place
                .is_some_and(|base| seen.contains(&scoped_alert_key(a, base)));
            !seen_new && !seen_legacy
        })
        .collect()
}

/// Keys of every visible alert, before the severity filter. Stored as "seen" so
/// an alert filtered out by the minimum level (or downgraded below it) is not
/// forgotten and re-notified when it qualifies again.
fn all_alert_keys(resp: &AlertsResponse, now: DateTime<Utc>, place: &str) -> Vec<String> {
    visible_alerts(resp, now).iter().map(|a| scoped_alert_key(a, place)).collect()
}

/// Updated seen-key list for one place: this place's visible alerts first,
/// preserved civil keys on a partial endpoint failure, and prior keys of other
/// places. Trimming the tail keeps the list bounded while the current place
/// survives.
fn updated_seen_keys(
    resp: &AlertsResponse,
    prior: &[String],
    now: DateTime<Utc>,
    place: &str,
) -> Vec<String> {
    let mut seen = all_alert_keys(resp, now, place);
    let legacy_prefix = place
        .split_once('~')
        .map(|(base, _)| format!("{base}|"));
    if resp.civil_failed {
        // The civil endpoint failed for this check: keep the civil keys
        // we already saw, otherwise its recovery re-notifies them all.
        let civil_prefix = format!("{place}|nina:");
        let legacy_civil_prefix = legacy_prefix.as_ref().map(|base| format!("{base}nina:"));
        for key in prior {
            let is_civil = key.starts_with(&civil_prefix)
                || legacy_civil_prefix
                    .as_ref()
                    .is_some_and(|legacy| key.starts_with(legacy));
            if is_civil && !seen.contains(key) {
                seen.push(key.clone());
            }
        }
    }
    // Seen keys of other places survive this place's check, so switching back
    // does not notify the same warnings again. Legacy unscoped keys (no '|')
    // are dropped once; old base-place keys are replaced by the region-scoped
    // key on the first complete check.
    let own_prefix = format!("{place}|");
    for key in prior {
        let is_legacy_base = legacy_prefix
            .as_ref()
            .is_some_and(|base| key.starts_with(base));
        if !key.starts_with(&own_prefix) && !is_legacy_base && key.contains('|') {
            seen.push(key.clone());
        }
    }
    seen.truncate(MAX_SEEN_ALERTS);
    seen
}

fn alert_event_id(a: &Alert, id_place: Option<&str>) -> String {
    match id_place {
        Some(place) => format!("alert-{place}-{}", alert_key(a)),
        None => format!("alert-{}", alert_key(a)),
    }
}

/// Notification tags for every currently visible warning that passes the same
/// severity filter as new alert events. Used to remove notifications of ended
/// or cancelled warnings.
pub fn active_alert_ids(
    resp: &AlertsResponse,
    settings: &AppSettings,
    now: DateTime<Utc>,
    id_place: Option<&str>,
) -> Vec<String> {
    active_alert_ids_filtered(resp, settings, None, now, id_place)
}

pub fn active_alert_ids_filtered(
    resp: &AlertsResponse,
    settings: &AppSettings,
    place_filter: Option<&BTreeMap<String, String>>,
    now: DateTime<Utc>,
    id_place: Option<&str>,
) -> Vec<String> {
    filter_alerts(resp, &settings.notify_warning_min_severity, place_filter, now)
        .into_iter()
        .map(|a| alert_event_id(a, id_place))
        .collect()
}

fn alert_events(
    new_alerts: Vec<&Alert>,
    units: &Units,
    now: DateTime<Utc>,
    de: bool,
    place_name: Option<&str>,
    id_place: Option<&str>,
) -> Vec<NotificationEvent> {
    new_alerts
        .into_iter()
        .map(|a| {
            let civil = is_civil(a);
            let mut title = a.event(de);
            if title.is_empty() { title = a.headline(de); }
            if title.is_empty() { title = tr("Weather warning"); }
            if let Some(name) = place_name.map(str::trim).filter(|s| !s.is_empty()) {
                title = format!("{name}: {title}");
            }
            let mut body = a.headline(de);
            if body.is_empty() { body = a.description(de); }
            let validity = alert_validity_text_at(a, units, now);
            if !validity.is_empty() {
                body = if body.is_empty() { validity } else { format!("{}\n{}", body, validity) };
            }
            NotificationEvent {
                channel: if civil { NotificationChannel::CivilAlerts } else { NotificationChannel::Warnings },
                id: alert_event_id(a, id_place),
                title,
                body,
                high_priority: civil || severity_rank(a.severity.as_deref()) >= 2,
            }
        })
        .collect()
}

/// Decide notifications for one saved place, scoped to `place_key` so a
/// warning at one place never suppresses another. Only weather/civil warnings
/// are checked for saved places, and only when both warning notifications and
/// the saved-places opt-in are enabled. `prior_seen` is the caller's current
/// seen-key list; the returned list is the updated full list to persist.
pub fn check_saved_place_alerts(
    resp: &AlertsResponse,
    settings: &AppSettings,
    units: &Units,
    now: DateTime<Utc>,
    place_key: &str,
    place_name: &str,
    prior_seen: &[String],
) -> (Vec<NotificationEvent>, Vec<String>) {
    check_saved_place_alerts_scoped(
        resp, settings, units, now, place_key, place_key, place_name, prior_seen,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn check_saved_place_alerts_scoped(
    resp: &AlertsResponse,
    settings: &AppSettings,
    units: &Units,
    now: DateTime<Utc>,
    place_key: &str,
    seen_scope: &str,
    place_name: &str,
    prior_seen: &[String],
) -> (Vec<NotificationEvent>, Vec<String>) {
    check_saved_place_alerts_filtered(
        resp, settings, None, units, now, place_key, seen_scope, place_name, prior_seen,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn check_saved_place_alerts_filtered(
    resp: &AlertsResponse,
    settings: &AppSettings,
    place_filter: Option<&BTreeMap<String, String>>,
    units: &Units,
    now: DateTime<Utc>,
    place_key: &str,
    seen_scope: &str,
    place_name: &str,
    prior_seen: &[String],
) -> (Vec<NotificationEvent>, Vec<String>) {
    if !(settings.notify_warnings && settings.notify_saved_places) {
        return (Vec::new(), prior_seen.to_vec());
    }
    let active = filter_alerts(resp, &settings.notify_warning_min_severity, place_filter, now);
    let new = alert_diff(active, prior_seen, seen_scope);
    let seen = updated_seen_keys(resp, prior_seen, now, seen_scope);
    let de = crate::i18n::lang().is_german();
    let events = alert_events(new, units, now, de, Some(place_name), Some(place_key));
    (events, seen)
}

/// Rain at 3 a.m. helps nobody (warnings still go out at night), and an event
/// should not re-notify on every 15-minute check.
pub fn rain_notify_allowed(hour: u32, last_notify: i64, now: i64) -> bool {
    // `now < last_notify` also lets a clock moved backwards reset the cooldown.
    (7..22).contains(&hour) && (now < last_notify || now - last_notify >= 2 * 60 * 60)
}

/// Thunderstorms are safety-relevant at night too, with a 2-hour cooldown.
pub fn storm_notify_allowed(last_notify: i64, now: i64) -> bool {
    now < last_notify || now - last_notify >= 2 * 60 * 60
}

/// Pollen alerts fire at most once per local date, not before 08:00.
pub fn pollen_notify_allowed(today: &str, hour: u32, last_date: &str) -> bool {
    hour >= 8 && last_date != today
}

/// Aurora displays come and go overnight; notify at most once every 12 hours.
pub fn aurora_notify_allowed(last_notify: i64, now: i64) -> bool {
    now < last_notify || now - last_notify >= 12 * 60 * 60
}

/// Highest today's pollen matching the filter. Without a personal filter only
/// `ModerateToHigh` or above notifies; with one, `Moderate` suffices.
pub fn pollen_notify_match(report: &PollenReport, selected: &[PollenKind]) -> Option<(PollenKind, PollenLevel)> {
    let min_level = if selected.is_empty() {
        PollenLevel::ModerateToHigh
    } else {
        PollenLevel::Moderate
    };
    report.highest_today_filtered(selected).filter(|(_, level)| *level >= min_level)
}

/// Decide all notifications for one background check. Only sources the caller
/// fetched (`Some`) and the switches in `settings` produce events; the result
/// carries the state the caller must persist even when nothing fired.
#[allow(clippy::too_many_arguments)]
pub fn check_notifications(
    alerts: Option<&AlertsResponse>,
    rain: Option<Nowcast>,
    storm: Option<StormNowcast>,
    pollen: Option<&PollenReport>,
    aurora: Option<&crate::aurora::AuroraReport>,
    settings: &AppSettings,
    units: &Units,
    now: DateTime<Utc>,
    today: &str,
    hour: u32,
    place: &str,
) -> NotificationCheckResult {
    check_notifications_scoped(
        alerts, rain, storm, pollen, aurora, settings, units, now, today, hour, place, place,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn check_notifications_scoped(
    alerts: Option<&AlertsResponse>,
    rain: Option<Nowcast>,
    storm: Option<StormNowcast>,
    pollen: Option<&PollenReport>,
    aurora: Option<&crate::aurora::AuroraReport>,
    settings: &AppSettings,
    units: &Units,
    now: DateTime<Utc>,
    today: &str,
    hour: u32,
    place: &str,
    seen_scope: &str,
) -> NotificationCheckResult {
    check_notifications_filtered(
        alerts, rain, storm, pollen, aurora, settings, None, units, now, today, hour, place, seen_scope,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn check_notifications_filtered(
    alerts: Option<&AlertsResponse>,
    rain: Option<Nowcast>,
    storm: Option<StormNowcast>,
    pollen: Option<&PollenReport>,
    aurora: Option<&crate::aurora::AuroraReport>,
    settings: &AppSettings,
    place_filter: Option<&BTreeMap<String, String>>,
    units: &Units,
    now: DateTime<Utc>,
    today: &str,
    hour: u32,
    place: &str,
    seen_scope: &str,
) -> NotificationCheckResult {
    let now_ts = now.timestamp();
    let de = crate::i18n::lang().is_german();
    let mut result = NotificationCheckResult {
        events: Vec::new(),
        notified_alerts: settings.notified_alerts.clone(),
        last_rain_notify: settings.last_rain_notify,
        last_storm_notify: settings.last_storm_notify,
        last_pollen_notify_date: settings.last_pollen_notify_date.clone(),
        last_aurora_notify: settings.last_aurora_notify,
    };

    if settings.notify_warnings
        && let Some(resp) = alerts {
            // A missing alert answer leaves persisted seen keys untouched.
            let active = filter_alerts(resp, &settings.notify_warning_min_severity, place_filter, now);
            let new = alert_diff(active, &settings.notified_alerts, seen_scope);
            result.notified_alerts = updated_seen_keys(resp, &settings.notified_alerts, now, seen_scope);
            result.events.extend(alert_events(new, units, now, de, None, Some(place)));
        }

    if settings.notify_rain
        && let Some(Nowcast::Starting { starts_in_min, ends_at }) = rain
            && starts_in_min <= 60 && rain_notify_allowed(hour, settings.last_rain_notify, now_ts) {
                let title = if starts_in_min <= 5 {
                    tr("Rain in the next few minutes")
                } else {
                    tr_fmt("Rain in about {minutes} minutes", &[("minutes", &starts_in_min.to_string())])
                };
                let body = ends_at
                    .map(|end| tr_fmt("Rain until about {time}", &[("time", &units.clock(&end))]))
                    .unwrap_or_default();
                result.events.push(NotificationEvent {
                    channel: NotificationChannel::Rain,
                    id: "rain".into(),
                    title,
                    body,
                    high_priority: false,
                });
                result.last_rain_notify = now_ts;
            }

    if settings.notify_storms
        && let Some(nc) = storm {
            let (starts_in_min, ends_at) = match nc {
                StormNowcast::Active { ends_at } => (0, ends_at),
                StormNowcast::Approaching { starts_in_min, ends_at } => (starts_in_min, ends_at),
            };
            if starts_in_min <= 60 && storm_notify_allowed(settings.last_storm_notify, now_ts) {
                let title = if starts_in_min == 0 {
                    tr("Thunderstorm in your area")
                } else if starts_in_min <= 5 {
                    tr("Thunderstorm in the next few minutes")
                } else {
                    tr_fmt("Thunderstorm in about {minutes} minutes", &[("minutes", &starts_in_min.to_string())])
                };
                let body = ends_at
                    .map(|end| tr_fmt("Until about {time}", &[("time", &units.clock(&end))]))
                    .unwrap_or_default();
                result.events.push(NotificationEvent {
                    channel: NotificationChannel::Storms,
                    id: "storm".into(),
                    title,
                    body,
                    high_priority: true,
                });
                result.last_storm_notify = now_ts;
            }
        }

    if settings.notify_aurora
        && let Some(report) = aurora
            && report.score >= crate::aurora::NOTIFY_SCORE
                && aurora_notify_allowed(settings.last_aurora_notify, now_ts)
            {
                let kp = report
                    .kp_now
                    .map(|v| format!("{:.1}", v))
                    .unwrap_or_else(|| "–".into());
                result.events.push(NotificationEvent {
                    channel: NotificationChannel::Aurora,
                    id: "aurora".into(),
                    title: tr("Aurora possible now"),
                    body: tr_fmt(
                        "Chance {chance} · Kp {kp}",
                        &[("chance", &units.percent(report.score as f64)), ("kp", &kp)],
                    ),
                    high_priority: false,
                });
                result.last_aurora_notify = now_ts;
            }

    if settings.notify_pollen
        && let Some(report) = pollen
            && pollen_notify_allowed(today, hour, &settings.last_pollen_notify_date) {
                let selected = PollenKind::from_keys(&settings.pollen_filter);
                if let Some((kind, level)) = pollen_notify_match(report, &selected) {
                    result.events.push(NotificationEvent {
                        channel: NotificationChannel::Pollen,
                        id: "pollen".into(),
                        title: tr_fmt("Pollen alert: {kind}", &[("kind", &kind.label())]),
                        body: tr_fmt("Expected load today: {level}", &[("level", &level.label())]),
                        high_priority: false,
                    });
                    result.last_pollen_notify_date = today.to_string();
                }
            }

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pollen;

    fn units() -> Units {
        Units { temp: crate::units::TempUnit::C, wind: crate::units::WindUnit::Kmh,
                pressure: crate::units::PressureUnit::Hpa, precip: crate::units::PrecipUnit::Mm,
                vis: crate::units::VisUnit::M, comma: false, clock_12h: false }
    }

    #[test]
    fn civil_alerts_fire_below_the_severity_threshold() {
        let mut resp: AlertsResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/alerts.json")).unwrap();
        resp.alerts.truncate(1);
        resp.alerts[0].expires = Some("2099-01-01T00:00:00+01:00".into());
        resp.alerts[0].severity = Some("minor".into());
        resp.alerts[0].source = crate::api::AlertSource::Katwarn;
        resp.alerts[0].external_id = Some("kat.test-1".into());
        let settings = AppSettings {
            notify_warnings: true,
            notify_warning_min_severity: "severe".into(),
            ..Default::default()
        };
        let now = Utc::now();
        let r = check_notifications(Some(&resp), None, None, None, None, &settings, &units(), now, "2026-12-01", 12, "52.52,13.41");
        assert_eq!(r.events.len(), 1, "{:?}", r.events);
        assert_eq!(r.events[0].channel, NotificationChannel::CivilAlerts);
        assert!(r.events[0].high_priority);
        assert_eq!(alert_key(&resp.alerts[0]), alert_key(&resp.alerts[0].clone()));
    }

    #[test]
    fn cancelled_civil_alerts_do_not_notify() {
        let mut resp: AlertsResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/alerts.json")).unwrap();
        resp.alerts.truncate(1);
        resp.alerts[0].expires = Some("2099-01-01T00:00:00+01:00".into());
        resp.alerts[0].severity = Some("extreme".into());
        resp.alerts[0].source = crate::api::AlertSource::Nina;
        resp.alerts[0].external_id = Some("mow.test-1".into());
        resp.alerts[0].is_cancel = true;
        let settings = AppSettings {
            notify_warnings: true,
            notify_warning_min_severity: "minor".into(),
            ..Default::default()
        };
        let now = Utc::now();
        let r = check_notifications(Some(&resp), None, None, None, None, &settings, &units(), now, "2026-12-01", 12, "52.52,13.41");
        assert!(r.events.is_empty(), "{:?}", r.events);
        assert!(r.notified_alerts.iter().any(|k| k.starts_with("52.52,13.41|nina:mow.test-1:")));
    }

    #[test]
    fn cancelled_non_civil_alerts_do_not_notify() {
        let mut resp: AlertsResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/alerts.json")).unwrap();
        resp.alerts.truncate(1);
        resp.alerts[0].expires = Some("2099-01-01T00:00:00+01:00".into());
        resp.alerts[0].severity = Some("severe".into());
        resp.alerts[0].source = crate::api::AlertSource::Dwd;
        resp.alerts[0].external_id = Some("meteoalarm.cancel-1".into());
        resp.alerts[0].is_cancel = true;
        let settings = AppSettings {
            notify_warnings: true,
            notify_warning_min_severity: "minor".into(),
            ..Default::default()
        };
        let r = check_notifications(Some(&resp), None, None, None, None, &settings, &units(), Utc::now(), "2026-12-01", 12, "52.52,13.41");
        assert!(r.events.is_empty(), "{:?}", r.events);
    }

    #[test]
    fn alert_key_changes_with_severity() {
        let mut resp: AlertsResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/alerts.json")).unwrap();
        let alert = resp.alerts.remove(0);
        let base = alert_key(&alert);
        assert!(base.contains(&alert.id.to_string()));
        let mut upgraded = alert.clone();
        upgraded.severity = Some("severe".into());
        assert_ne!(base, alert_key(&upgraded));
    }

    #[test]
    fn rain_quiet_hours_and_cooldown() {
        assert!(!rain_notify_allowed(6, 0, 100_000));
        assert!(rain_notify_allowed(7, 0, 100_000));
        assert!(rain_notify_allowed(21, 0, 100_000));
        assert!(!rain_notify_allowed(22, 0, 100_000));
        assert!(!rain_notify_allowed(12, 100_000, 100_000 + 3_600));
        assert!(rain_notify_allowed(12, 100_000, 100_000 + 7_200));
        assert!(rain_notify_allowed(12, 100_000, 99_000));
    }

    #[test]
    fn min_severity_filters_alerts() {
        let mut resp: AlertsResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/alerts.json")).unwrap();
        resp.alerts[0].expires = Some("2099-01-01T00:00:00+01:00".into());
        resp.alerts[0].severity = Some("minor".into());
        let now = Utc::now();
        assert_eq!(filter_alerts(&resp, "minor", None, now).len(), 1);
        assert!(filter_alerts(&resp, "moderate", None, now).is_empty());
        assert!(filter_alerts(&resp, "severe", None, now).is_empty());

        // Missing severity must still notify when "All (minor)" is selected.
        resp.alerts[0].severity = None;
        assert_eq!(filter_alerts(&resp, "minor", None, now).len(), 1);
        assert!(filter_alerts(&resp, "moderate", None, now).is_empty());
    }

    #[test]
    fn seen_keys_cover_alerts_below_the_minimum_level() {
        let mut resp: AlertsResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/alerts.json")).unwrap();
        resp.alerts[0].expires = Some("2099-01-01T00:00:00+01:00".into());
        resp.alerts[0].severity = Some("minor".into());
        let now = Utc::now();
        assert!(filter_alerts(&resp, "severe", None, now).is_empty());
        let place = "52.52,13.41";
        assert_eq!(all_alert_keys(&resp, now, place), vec![scoped_alert_key(&resp.alerts[0], place)]);
    }

    #[test]
    fn storm_and_pollen_gates() {
        assert!(storm_notify_allowed(0, 100_000));
        assert!(!storm_notify_allowed(100_000, 100_000 + 3_600));
        assert!(storm_notify_allowed(100_000, 100_000 + 7_200));

        assert!(!pollen_notify_allowed("2026-05-01", 7, ""));
        assert!(pollen_notify_allowed("2026-05-01", 8, ""));
        assert!(!pollen_notify_allowed("2026-05-01", 10, "2026-05-01"));
    }

    fn alert(id: i64, severity: &str) -> Alert {
        Alert {
            id,
            severity: Some(severity.into()),
            onset: "2026-12-01T00:00:00+01:00".into(),
            expires: None,
            event_de: None,
            event_en: None,
            headline_de: None,
            headline_en: None,
            description_de: None,
            description_en: None,
            instruction_de: None,
            instruction_en: None,
            source: crate::api::AlertSource::Dwd,
            is_civil: None,
            alert_source_label: None,
            external_id: None,
            area_desc: None,
            sender_name: None,
            url: None,
            is_cancel: false,
            scope: crate::api::WarningScope::Commune,
        }
    }

    #[test]
    fn alert_diff_keeps_upgrades_and_prunes_old_keys() {
        let minor = alert(1, "minor");
        let severe = alert(1, "severe");
        let place = "52.52,13.41";
        let new = alert_diff(vec![&minor, &severe], &[scoped_alert_key(&minor, place)], place);
        assert_eq!(new.len(), 1);
        assert_eq!(new[0].severity.as_deref(), Some("severe"));

        let seen = vec![scoped_alert_key(&minor, place), scoped_alert_key(&severe, place)];
        let new = alert_diff(vec![&minor, &severe], &seen, place);
        assert!(new.is_empty());
    }

    #[test]
    fn place_switch_keeps_seen_keys_and_does_not_renotify() {
        let mut resp: AlertsResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/alerts.json")).unwrap();
        resp.alerts.truncate(1);
        resp.alerts[0].expires = Some("2099-01-01T00:00:00+01:00".into());
        resp.alerts[0].severity = Some("severe".into());
        let mut settings = AppSettings {
            notify_warnings: true,
            ..Default::default()
        };
        let now = Utc::now();
        let (a, b) = ("52.52,13.41", "48.14,11.58");
        let r = check_notifications(Some(&resp), None, None, None, None, &settings, &units(), now, "2026-12-01", 12, a);
        assert_eq!(r.events.len(), 1);
        settings.notified_alerts = r.notified_alerts.clone();
        // A check at another place keeps the first place's seen keys.
        let other = check_notifications(None, None, None, None, None, &settings, &units(), now, "2026-12-01", 12, b);
        assert!(other.notified_alerts.iter().any(|k| k.starts_with("52.52,13.41|")), "{:?}", other.notified_alerts);
        settings.notified_alerts = other.notified_alerts.clone();
        // Returning to the first place does not notify the same warning again.
        let back = check_notifications(Some(&resp), None, None, None, None, &settings, &units(), now, "2026-12-01", 12, a);
        assert!(back.events.is_empty(), "{:?}", back.events);
        // The warning does notify at the other place.
        let there = check_notifications(Some(&resp), None, None, None, None, &settings, &units(), now, "2026-12-01", 12, b);
        assert_eq!(there.events.len(), 1);
    }

    fn pollen_report(today: PollenLevel) -> PollenReport {
        PollenReport {
            last_update: "2026-12-01".into(),
            region: "Berlin".into(),
            partregion: "Berlin".into(),
            series: vec![(
                PollenKind::Birke,
                pollen::PollenSeries { today: Some(today), tomorrow: None, dayafter: None },
            )],
            source: None,
        }
    }

    #[test]
    fn pollen_threshold_depends_on_the_personal_filter() {
        let high = pollen_report(PollenLevel::ModerateToHigh);
        assert_eq!(pollen_notify_match(&high, &[]), Some((PollenKind::Birke, PollenLevel::ModerateToHigh)));
        assert_eq!(pollen_notify_match(&high, &[PollenKind::Birke]), Some((PollenKind::Birke, PollenLevel::ModerateToHigh)));

        let moderate = pollen_report(PollenLevel::Moderate);
        assert_eq!(pollen_notify_match(&moderate, &[]), None);
        assert_eq!(pollen_notify_match(&moderate, &[PollenKind::Birke]), Some((PollenKind::Birke, PollenLevel::Moderate)));
    }

    #[test]
    fn check_notifications_fires_once_and_remembers() {
        let mut resp: AlertsResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/alerts.json")).unwrap();
        resp.alerts[0].expires = Some("2099-01-01T00:00:00+01:00".into());
        resp.alerts[0].severity = Some("severe".into());
        let mut settings = AppSettings {
            notify_warnings: true,
            notify_rain: true,
            ..Default::default()
        };
        let now = Utc::now();
        let rain = Nowcast::Starting { starts_in_min: 20, ends_at: None };
        let r = check_notifications(Some(&resp), Some(rain), None, None, None, &settings, &units(), now, "2026-12-01", 12, "52.52,13.41");
        assert_eq!(r.events.len(), 2);
        assert_eq!(r.events[0].channel, NotificationChannel::Warnings);
        assert!(r.events[0].high_priority);
        assert!(r.events[0].id.starts_with("alert-52.52,13.41-"), "{}", r.events[0].id);
        assert_eq!(r.last_rain_notify, now.timestamp());
        // Second check with persisted state fires nothing.
        settings.notified_alerts = r.notified_alerts.clone();
        settings.last_rain_notify = r.last_rain_notify;
        let r2 = check_notifications(Some(&resp), Some(rain), None, None, None, &settings, &units(), now, "2026-12-01", 12, "52.52,13.41");
        assert!(r2.events.is_empty(), "{:?}", r2.events);
    }

    #[test]
    fn warning_notification_shows_upcoming_onset() {
        let mut resp: AlertsResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/alerts.json")).unwrap();
        resp.alerts[0].onset = "2026-12-18T01:00:00+01:00".into();
        resp.alerts[0].expires = Some("2026-12-18T23:59:00+01:00".into());
        resp.alerts[0].severity = Some("moderate".into());
        let mut settings = AppSettings {
            notify_warnings: true,
            ..Default::default()
        };
        settings.notified_alerts.clear();
        let now = crate::api::parse_ts("2026-12-17T20:00:00Z").unwrap().with_timezone(&Utc);
        let r = check_notifications(
            Some(&resp), None, None, None, None, &settings, &units(),
            now, "2026-12-17", 21, "41.90,12.50",
        );
        assert_eq!(r.events.len(), 1);
        let body = &r.events[0].body;
        assert!(body.contains("01:00") && body.contains("23:59"), "{body}");
        assert!(!body.contains("00:00"), "{body}");
    }

    #[test]
    fn civil_endpoint_failure_keeps_seen_civil_keys() {
        let mut resp: AlertsResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/alerts.json")).unwrap();
        resp.alerts.clear();
        resp.civil_failed = true;
        let settings = AppSettings {
            notify_warnings: true,
            notified_alerts: vec!["52.52,13.41|nina:mow.test-1:severe:false".into()],
            ..Default::default()
        };
        let r = check_notifications(Some(&resp), None, None, None, None, &settings, &units(), Utc::now(), "2026-12-01", 12, "52.52,13.41");
        assert!(
            r.notified_alerts.contains(&"52.52,13.41|nina:mow.test-1:severe:false".to_string()),
            "{:?}",
            r.notified_alerts
        );
    }
    #[test]
    fn alert_keys_of_other_places_are_capped() {
        let alerts = AlertsResponse { alerts: Vec::new(), location: None, civil_failed: false, civil_fetched_at: None };
        let settings = AppSettings {
            notify_warnings: true,
            notified_alerts: (0..400)
                .map(|i| format!("10.00,20.00|alert-{i}:minor"))
                .collect(),
            ..Default::default()
        };
        let r = check_notifications(
            Some(&alerts), None, None, None, None, &settings, &units(),
            Utc::now(), "2026-12-01", 12, "52.52,13.41",
        );
        assert_eq!(r.notified_alerts.len(), 300);
    }

    #[test]
    fn active_alert_ids_match_notification_tags() {
        let mut resp: AlertsResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/alerts.json")).unwrap();
        resp.alerts.truncate(1);
        resp.alerts[0].expires = Some("2099-01-01T00:00:00+01:00".into());
        resp.alerts[0].severity = Some("moderate".into());
        let now = Utc::now();
        let mut settings = AppSettings {
            notify_warnings: true,
            notify_warning_min_severity: "minor".into(),
            ..Default::default()
        };
        let ids = active_alert_ids(&resp, &settings, now, None);
        assert_eq!(ids, vec![format!("alert-{}", alert_key(&resp.alerts[0]))]);
        let saved = active_alert_ids(&resp, &settings, now, Some("53.55,9.99"));
        assert_eq!(saved, vec![format!("alert-53.55,9.99-{}", alert_key(&resp.alerts[0]))]);

        // Below the minimum severity or cancelled: no active tag, so an old
        // notification would be removed.
        settings.notify_warning_min_severity = "severe".into();
        assert!(active_alert_ids(&resp, &settings, now, None).is_empty());
        resp.alerts[0].is_civil = Some(true);
        assert_eq!(active_alert_ids(&resp, &settings, now, None).len(), 1);
        resp.alerts[0].is_cancel = true;
        assert!(active_alert_ids(&resp, &settings, now, None).is_empty());
    }

    #[test]
    fn saved_place_alerts_are_scoped_and_named() {
        let mut resp: AlertsResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/alerts.json")).unwrap();
        resp.alerts[0].expires = Some("2099-01-01T00:00:00+01:00".into());
        resp.alerts[0].severity = Some("moderate".into());
        let mut settings = AppSettings {
            notify_warnings: true,
            notify_saved_places: true,
            ..Default::default()
        };
        let now = Utc::now();
        let units = units();

        let (events, seen) = check_saved_place_alerts(
            &resp, &settings, &units, now, "53.55,9.99", "Hamburg", &[],
        );
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(events[0].title.starts_with("Hamburg: "), "{}", events[0].title);
        assert!(events[0].id.starts_with("alert-53.55,9.99-"), "{}", events[0].id);
        assert_eq!(events[0].channel, NotificationChannel::Warnings);
        assert!(seen.iter().any(|k| k.starts_with("53.55,9.99|")));

        // Same place and seen state stays quiet.
        let (again, _) = check_saved_place_alerts(
            &resp, &settings, &units, now, "53.55,9.99", "Hamburg", &seen,
        );
        assert!(again.is_empty(), "{again:?}");

        // A warning at Berlin is not suppressed by Hamburg's seen keys.
        let (berlin, seen_both) = check_saved_place_alerts(
            &resp, &settings, &units, now, "52.52,13.41", "Berlin", &seen,
        );
        assert_eq!(berlin.len(), 1, "{berlin:?}");
        assert!(berlin[0].title.starts_with("Berlin: "), "{}", berlin[0].title);
        assert!(seen_both.iter().any(|k| k.starts_with("53.55,9.99|")));
        assert!(seen_both.iter().any(|k| k.starts_with("52.52,13.41|")));

        // Without the opt-in no saved-place alert fires.
        settings.notify_saved_places = false;
        let (off, unchanged) = check_saved_place_alerts(
            &resp, &settings, &units, now, "53.55,9.99", "Hamburg", &[],
        );
        assert!(off.is_empty());
        assert!(unchanged.is_empty());

        // Civil alerts use the civil channel.
        let mut civil_resp = resp.clone();
        civil_resp.alerts[0].is_civil = Some(true);
        let (civil, _) = check_saved_place_alerts(
            &civil_resp, &settings_with_saved(), &units, now, "53.55,9.99", "Hamburg", &[],
        );
        assert_eq!(civil.len(), 1);
        assert_eq!(civil[0].channel, NotificationChannel::CivilAlerts);
    }

    fn settings_with_saved() -> AppSettings {
        AppSettings {
            notify_warnings: true,
            notify_saved_places: true,
            ..Default::default()
        }
    }

    #[test]
    fn saved_place_duplicates_near_the_active_place_are_skipped() {
        let base = std::env::temp_dir().join(format!(
            "regenschirm-emma-skip-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let emma_cache = crate::cache::Cache::new(base.join("it"));
        emma_cache.save_named(
            "meteoalarm_feed_IT",
            &include_str!("../../../tests/fixtures/meteoalarm_italy.xml").to_string(),
        );
        let nl_cache = crate::cache::Cache::new(base.join("nl"));
        nl_cache.save_named(
            "meteoalarm_feed_NL",
            &include_str!("../../../tests/fixtures/meteoalarm_netherlands.xml").to_string(),
        );
        assert!(crate::provider::warning_regions_comparable(Some(&emma_cache), 41.9028, 12.4964));
        // Feeds with inline CAP polygons bypass EMMA filtering and are not comparable.
        assert!(!crate::provider::warning_regions_comparable(Some(&nl_cache), 52.90, 4.70));

        let saved = vec![
            crate::location::SavedLocation { name: "Rome".into(), lat: 41.9028, lon: 12.4964, alert_filter: None },
            crate::location::SavedLocation { name: "Rome nearby".into(), lat: 41.90286, lon: 12.4964, alert_filter: None },
            crate::location::SavedLocation { name: "Milan".into(), lat: 45.4642, lon: 9.19, alert_filter: None },
        ];
        let watched = saved_places_to_watch(&saved, 41.9028, 12.4964, Some(&emma_cache));
        assert_eq!(watched.len(), 1);
        assert_eq!(watched[0].name, "Milan");

        // Providers without EMMA outlines (LU, EE, CH, IL) are not comparable.
        assert!(!crate::provider::warning_regions_comparable(Some(&emma_cache), 49.744, 6.13));

        // Across a warning-region border, a nearby saved place needs its own
        // check instead of being skipped by distance.
        let border_saved = vec![
            crate::location::SavedLocation { name: "Swiss side".into(), lat: 47.646, lon: 9.178, alert_filter: None },
        ];
        assert!(
            crate::pollen::distance_km(47.663, 9.175, 47.646, 9.178)
                < SAVED_PLACE_MIN_DISTANCE_KM
        );
        assert_eq!(saved_places_to_watch(&border_saved, 47.663, 9.175, None).len(), 1);
        assert!(skipped_saved_place_ids(&border_saved, 47.663, 9.175, None).is_empty());

        // Without warning coverage on the active side, a nearby saved place
        // is not treated as covered by the active check.
        let no_feed_saved = vec![
            crate::location::SavedLocation { name: "Nearby".into(), lat: 55.750, lon: 37.617, alert_filter: None },
        ];
        assert!(!crate::provider::capabilities_for(55.755, 37.615).warnings);
        assert_eq!(saved_places_to_watch(&no_feed_saved, 55.755, 37.615, None).len(), 1);
        assert!(skipped_saved_place_ids(&no_feed_saved, 55.755, 37.615, None).is_empty());

        // SMHI IBWW warnings are polygons, not EMMA regions: an active point
        // just outside and a saved point just inside the polygon (< 2 km)
        // must not be skipped by the active check.
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/smhi_warnings.json"
        ))
        .unwrap();
        let geometry = &fixture[0]["warningAreas"][0]["area"]["geometry"];
        let polys = crate::warning_map::geojson_polygons(geometry);
        let (active_lat, active_lon) = (55.4, 13.62);
        let inside_lat = 55.4;
        let inside_lon = 13.6;
        assert!(!crate::warning_map::point_in_polys(active_lat, active_lon, &polys));
        assert!(crate::warning_map::point_in_polys(inside_lat, inside_lon, &polys));
        assert!(crate::pollen::distance_km(active_lat, active_lon, inside_lat, inside_lon)
            < SAVED_PLACE_MIN_DISTANCE_KM);
        assert!(!crate::provider::warning_region_changed(
            active_lat, active_lon, inside_lat, inside_lon,
        ));
        let smhi_saved = vec![crate::location::SavedLocation {
            name: "Skåne".into(), lat: inside_lat, lon: inside_lon, alert_filter: None,
        }];
        assert_eq!(saved_places_to_watch(&smhi_saved, active_lat, active_lon, None).len(), 1);
        assert!(skipped_saved_place_ids(&smhi_saved, active_lat, active_lon, None).is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn warning_region_border_same_rounded_place_keeps_separate_seen_keys() {
        let (a_lat, a_lon) = (42.86909, 12.98042);
        let (b_lat, b_lon) = (42.87029, 12.98042);
        assert_eq!(place_id(a_lat, a_lon), place_id(b_lat, b_lon));
        let scope_a = seen_scope(a_lat, a_lon);
        let scope_b = seen_scope(b_lat, b_lon);
        assert_ne!(scope_a, scope_b, "{scope_a} == {scope_b}");
        assert!(scope_a.contains('~') && scope_b.contains('~'));

        let mut resp: AlertsResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/alerts.json")).unwrap();
        resp.alerts.truncate(1);
        resp.alerts[0].expires = Some("2099-01-01T00:00:00+01:00".into());
        resp.alerts[0].severity = Some("moderate".into());
        let settings = settings_with_saved();
        let now = Utc::now();
        let place_key = place_id(a_lat, a_lon);
        let key_a = scoped_alert_key(&resp.alerts[0], &scope_a);
        let prior = vec![key_a.clone()];
        // The separately checked saved point must not drop the active point's key.
        let (_, seen_b) = check_saved_place_alerts_scoped(
            &resp, &settings, &units(), now, &place_key, &scope_b,
            "Border saved", &prior,
        );
        assert!(seen_b.contains(&key_a), "{seen_b:?}");
        assert!(
            seen_b.iter().any(|key| key.starts_with(&format!("{scope_b}|"))),
            "{seen_b:?}",
        );
    }

    #[test]
    fn legacy_key_still_suppresses_warning_after_region_scope() {
        let (lat, lon) = (42.86909, 12.98042);
        let base = place_id(lat, lon);
        let scope = seen_scope(lat, lon);
        assert_ne!(scope, base);
        let mut resp: AlertsResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/alerts.json")).unwrap();
        resp.alerts.truncate(1);
        resp.alerts[0].expires = Some("2099-01-01T00:00:00+01:00".into());
        resp.alerts[0].severity = Some("moderate".into());
        let old_key = scoped_alert_key(&resp.alerts[0], &base);
        let new_key = scoped_alert_key(&resp.alerts[0], &scope);
        let settings = AppSettings {
            notify_warnings: true,
            notify_warning_min_severity: "minor".into(),
            notified_alerts: vec![old_key.clone()],
            ..Default::default()
        };
        let result = check_notifications_scoped(
            Some(&resp), None, None, None, None, &settings, &units(), Utc::now(),
            "2026-12-01", 12, &base, &scope,
        );
        assert!(result.events.is_empty(), "{:?}", result.events);
        assert!(result.notified_alerts.contains(&new_key));
        assert!(!result.notified_alerts.contains(&old_key), "{:?}", result.notified_alerts);
    }

    #[test]
    fn saved_place_alert_keys_stay_bounded() {
        let mut resp: AlertsResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/alerts.json")).unwrap();
        resp.alerts[0].expires = Some("2099-01-01T00:00:00+01:00".into());
        let prior: Vec<String> = (0..400)
            .map(|i| format!("10.00,20.00|alert-{i}:minor"))
            .collect();
        let (_, seen) = check_saved_place_alerts(
            &resp, &settings_with_saved(), &units(), Utc::now(),
            "52.52,13.41", "Berlin", &prior,
        );
        assert_eq!(seen.len(), 300);
        assert!(seen.first().is_some_and(|k| k.starts_with("52.52,13.41|")));
    }

    #[test]
    fn aurora_notification_threshold_and_cooldown() {
        let report = crate::aurora::AuroraReport {
            score: 55,
            probability: Some(70.0),
            kp_now: Some(5.5),
            kp_days: Vec::new(),
            cloud_cover: Some(20.0),
        };
        let mut settings = AppSettings {
            notify_aurora: true,
            ..Default::default()
        };
        let now = Utc::now();
        let r = check_notifications(None, None, None, None, Some(&report), &settings, &units(), now, "2026-12-01", 23, "52.52,13.41");
        assert_eq!(r.events.len(), 1);
        assert_eq!(r.events[0].channel, NotificationChannel::Aurora);
        assert_eq!(r.last_aurora_notify, now.timestamp());
        // Calling again inside the 12-hour cooldown stays quiet.
        settings.last_aurora_notify = r.last_aurora_notify;
        let quiet = check_notifications(None, None, None, None, Some(&report), &settings, &units(), now + chrono::Duration::hours(2), "2026-12-01", 1, "52.52,13.41");
        assert!(quiet.events.is_empty(), "{:?}", quiet.events);
        // A low score never fires, and the gate opens after 12 hours.
        let low = crate::aurora::AuroraReport { score: 20, ..report.clone() };
        let low_r = check_notifications(None, None, None, None, Some(&low), &settings, &units(), now, "2026-12-01", 23, "52.52,13.41");
        assert!(low_r.events.is_empty());
        settings.last_aurora_notify = now.timestamp() - 12 * 3600;
        assert!(aurora_notify_allowed(settings.last_aurora_notify, now.timestamp()));
        let again = check_notifications(None, None, None, None, Some(&report), &settings, &units(), now, "2026-12-01", 23, "52.52,13.41");
        assert_eq!(again.events.len(), 1);
    }

    #[test]
    fn per_place_alert_filters_respect_category_and_severity() {
        let mut frost = alert(1, "moderate");
        frost.event_de = Some("FROST".into());
        frost.expires = Some("2099-01-01T00:00:00+01:00".into());

        let mut wind = alert(2, "moderate");
        wind.event_en = Some("Gale Warning".into());
        wind.expires = Some("2099-01-01T00:00:00+01:00".into());

        let mut rain = alert(3, "Severe");
        rain.event_en = Some("Heavy Rain".into());
        rain.expires = Some("2099-01-01T00:00:00+01:00".into());

        let mut civil = alert(4, "minor");
        civil.source = crate::api::AlertSource::Nina;
        civil.event_de = Some("FROST".into());
        civil.expires = Some("2099-01-01T00:00:00+01:00".into());

        let mut cancel = alert(5, "extreme");
        cancel.event_en = Some("Heavy Rain".into());
        cancel.is_cancel = true;
        cancel.expires = Some("2099-01-01T00:00:00+01:00".into());

        assert_eq!(AlertCategory::classify(&frost), AlertCategory::Frost);
        assert_eq!(AlertCategory::classify(&wind), AlertCategory::Wind);
        assert_eq!(AlertCategory::classify(&rain), AlertCategory::Rain);
        assert_eq!(severity_rank(rain.severity.as_deref()), 2);

        let mut filter = BTreeMap::new();
        filter.insert("frost".into(), "off".into());
        filter.insert("wind".into(), "severe".into());

        assert!(!alert_matches_filter(&frost, "minor", Some(&filter)));
        assert!(!alert_matches_filter(&wind, "minor", Some(&filter)));
        assert!(alert_matches_filter(&rain, "minor", Some(&filter)));
        // Civil alerts bypass category overrides; cancellations stay suppressed.
        assert!(alert_matches_filter(&civil, "extreme", Some(&filter)));
        assert!(!alert_matches_filter(&cancel, "minor", Some(&filter)));
        // Unknown override strings fall back to the global minimum instead of widening.
        let mut unknown = BTreeMap::new();
        unknown.insert("wind".into(), "high".into());
        assert!(!alert_matches_filter(&wind, "severe", Some(&unknown)));

        let resp = AlertsResponse {
            alerts: vec![frost, wind, rain, civil, cancel],
            location: None,
            civil_failed: false,
            civil_fetched_at: None,
        };
        let now = Utc::now();
        let ids = active_alert_ids_filtered(
            &resp, &settings_with_saved(), Some(&filter), now, Some("52.52,13.41"),
        );
        assert_eq!(ids.len(), 2);
        assert!(ids.iter().any(|id| id.contains("3:Severe")));
        assert!(ids.iter().any(|id| id.contains("4:minor")));

        let (saved_events, _) = check_saved_place_alerts_filtered(
            &resp, &settings_with_saved(), Some(&filter), &units(), now,
            "52.52,13.41", "52.52,13.41", "Berlin", &[],
        );
        assert_eq!(saved_events.len(), 2);
        assert!(saved_events.iter().any(|e| e.id.contains("3:Severe") && e.high_priority));
        assert!(saved_events.iter().any(|e| e.channel == NotificationChannel::CivilAlerts));

        let active_res = check_notifications_filtered(
            Some(&resp), None, None, None, None, &settings_with_saved(), Some(&filter),
            &units(), now, "2026-12-01", 12, "52.52,13.41", "52.52,13.41",
        );
        assert_eq!(active_res.events.len(), 2);
        assert!(active_res.events.iter().any(|e| e.id.contains("3:Severe") && e.high_priority));
        assert!(active_res.events.iter().any(|e| e.channel == NotificationChannel::CivilAlerts));

        // A saved place ~1.45 km away (outside find_saved's ~1 km box, inside
        // SAVED_PLACE_MIN_DISTANCE_KM) still applies when covered by the active
        // check and saved-place notifications are on.
        let base = std::env::temp_dir().join(format!(
            "regenschirm-filter-near-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let emma_cache = crate::cache::Cache::new(base.clone());
        emma_cache.save_named(
            "meteoalarm_feed_IT",
            &include_str!("../../../tests/fixtures/meteoalarm_italy.xml").to_string(),
        );
        let nearby = vec![crate::location::SavedLocation {
            name: "Rome Home".into(),
            lat: 41.9158,
            lon: 12.4964,
            alert_filter: Some(filter.clone()),
        }];
        assert!(saved_places_to_watch(&nearby, 41.9028, 12.4964, Some(&emma_cache)).is_empty());
        assert_eq!(
            active_alert_filter(&nearby, 41.9028, 12.4964, true, Some(&emma_cache)),
            Some(&filter),
        );
        assert_eq!(
            active_alert_filter(&nearby, 41.9028, 12.4964, false, Some(&emma_cache)),
            None,
        );
        // A saved place across a warning-region border must not filter the active
        // location or shadow a same-region match even when inside the ~1 km box.
        let border = vec![crate::location::SavedLocation {
            name: "Across border".into(),
            lat: 42.87029,
            lon: 12.98042,
            alert_filter: Some(filter.clone()),
        }];
        assert_eq!(
            active_alert_filter(&border, 42.86909, 12.98042, true, Some(&emma_cache)),
            None,
        );
        assert_eq!(
            active_alert_filter(&border, 42.86909, 12.98042, false, Some(&emma_cache)),
            None,
        );
        let mut same_filter = BTreeMap::new();
        same_filter.insert("rain".into(), "extreme".into());
        let border_then_same = vec![
            border[0].clone(),
            crate::location::SavedLocation {
                name: "Same region".into(),
                lat: 42.86909,
                lon: 12.98042,
                alert_filter: Some(same_filter.clone()),
            },
        ];
        assert_eq!(
            active_alert_filter(&border_then_same, 42.86909, 12.98042, false, Some(&emma_cache)),
            Some(&same_filter),
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
