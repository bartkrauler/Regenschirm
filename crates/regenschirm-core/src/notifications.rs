//! Pure notification decisions: which events to post and which
//! "already notified" state to persist. Platform adapters (GIO on Linux,
//! Android notifications) only render the returned events.

use crate::alerts::{is_civil, severity_rank, visible_alerts};
use crate::api::{self, Alert, AlertsResponse};
use crate::i18n::{tr, tr_fmt};
use crate::pollen::{PollenKind, PollenLevel, PollenReport};
use crate::radar::Nowcast;
use crate::settings::AppSettings;
use crate::storms::StormNowcast;
use crate::units::Units;
use chrono::{DateTime, Datelike, Utc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationChannel {
    Warnings,
    CivilAlerts,
    Rain,
    Storms,
    Pollen,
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
}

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

fn filter_alerts<'a>(resp: &'a AlertsResponse, min_severity: &str, now: DateTime<Utc>) -> Vec<&'a Alert> {
    let min_rank = severity_rank(Some(min_severity));
    visible_alerts(resp, now)
        .into_iter()
        // Civil warnings always qualify; cancellations never notify.
        .filter(|a| {
            if is_civil(a) {
                !a.is_cancel
            } else {
                min_rank <= 0 || severity_rank(a.severity.as_deref()) >= min_rank
            }
        })
        .collect()
}

fn alert_diff<'a>(active: Vec<&'a Alert>, seen: &[String]) -> (Vec<String>, Vec<&'a Alert>) {
    let current: Vec<String> = active.iter().map(|a| alert_key(a)).collect();
    let new = active.into_iter().filter(|a| !seen.contains(&alert_key(a))).collect();
    (current, new)
}

/// Keys of every visible alert, before the severity filter. Stored as "seen" so
/// an alert filtered out by the minimum level (or downgraded below it) is not
/// forgotten and re-notified when it qualifies again.
fn all_alert_keys(resp: &AlertsResponse, now: DateTime<Utc>) -> Vec<String> {
    visible_alerts(resp, now).iter().map(|a| alert_key(a)).collect()
}

/// Rain at 3 a.m. helps nobody (warnings still go out at night), and an event
/// should not re-notify on every 15-minute check.
pub fn rain_notify_allowed(hour: u32, last_notify: i64, now: i64) -> bool {
    (7..22).contains(&hour) && (now < last_notify || now - last_notify >= 2 * 60 * 60)
}

/// Thunderstorms are safety-relevant at night too, with a 2-hour cooldown.
pub fn storm_notify_allowed(last_notify: i64, now: i64) -> bool {
    now < last_notify || now - last_notify >= 2 * 60 * 60
}

pub fn pollen_notify_allowed(today: &str, hour: u32, last_date: &str) -> bool {
    hour >= 8 && last_date != today
}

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
pub fn check_notifications(
    alerts: Option<&AlertsResponse>,
    rain: Option<Nowcast>,
    storm: Option<StormNowcast>,
    pollen: Option<&PollenReport>,
    settings: &AppSettings,
    units: &Units,
    now: DateTime<Utc>,
    today: &str,
    hour: u32,
) -> NotificationCheckResult {
    let now_ts = now.timestamp();
    let de = units.comma;
    let mut result = NotificationCheckResult {
        events: Vec::new(),
        notified_alerts: settings.notified_alerts.clone(),
        last_rain_notify: settings.last_rain_notify,
        last_storm_notify: settings.last_storm_notify,
        last_pollen_notify_date: settings.last_pollen_notify_date.clone(),
    };

    if settings.notify_warnings {
        if let Some(resp) = alerts {
            let active = filter_alerts(resp, &settings.notify_warning_min_severity, now);
            let (_, new) = alert_diff(active, &settings.notified_alerts);
            let mut seen = all_alert_keys(resp, now);
            if resp.civil_failed {
                // The civil endpoint failed for this check: keep the civil keys
                // we already saw, otherwise its recovery re-notifies them all.
                for key in &settings.notified_alerts {
                    if key.starts_with("nina:") && !seen.contains(key) {
                        seen.push(key.clone());
                    }
                }
            }
            result.notified_alerts = seen;
            for a in new {
                let civil = is_civil(a);
                let mut title = a.event(de);
                if title.is_empty() { title = a.headline(de); }
                if title.is_empty() { title = tr("Weather warning"); }
                let mut body = a.headline(de);
                if body.is_empty() { body = a.description(de); }
                if let Some(ts) = a.expires.as_deref().and_then(api::parse_ts) {
                    let time = format!("{} {}", crate::viewmodel::weekday_short(ts.weekday()), units.clock(&ts));
                    let until = tr_fmt("until {time}", &[("time", &time)]);
                    body = if body.is_empty() { until } else { format!("{}\n{}", body, until) };
                }
                result.events.push(NotificationEvent {
                    channel: if civil { NotificationChannel::CivilAlerts } else { NotificationChannel::Warnings },
                    id: format!("alert-{}", alert_key(a)),
                    title,
                    body,
                    high_priority: civil
                        || matches!(a.severity.as_deref(), Some("severe") | Some("extreme")),
                });
            }
        }
    }

    if settings.notify_rain {
        if let Some(Nowcast::Starting { starts_in_min, ends_at }) = rain {
            if starts_in_min <= 60 && rain_notify_allowed(hour, settings.last_rain_notify, now_ts) {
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
        }
    }

    if settings.notify_storms {
        if let Some(nc) = storm {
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
    }

    if settings.notify_pollen {
        if let Some(report) = pollen {
            if pollen_notify_allowed(today, hour, &settings.last_pollen_notify_date) {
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
        let mut settings = AppSettings::default();
        settings.notify_warnings = true;
        settings.notify_warning_min_severity = "severe".into();
        let now = Utc::now();
        let r = check_notifications(Some(&resp), None, None, None, &settings, &units(), now, "2026-12-01", 12);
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
        let mut settings = AppSettings::default();
        settings.notify_warnings = true;
        settings.notify_warning_min_severity = "minor".into();
        let now = Utc::now();
        let r = check_notifications(Some(&resp), None, None, None, &settings, &units(), now, "2026-12-01", 12);
        assert!(r.events.is_empty(), "{:?}", r.events);
        assert!(r.notified_alerts.iter().any(|k| k.starts_with("nina:mow.test-1:")));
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
        assert_eq!(filter_alerts(&resp, "minor", now).len(), 1);
        assert!(filter_alerts(&resp, "moderate", now).is_empty());
        assert!(filter_alerts(&resp, "severe", now).is_empty());

        // Missing severity must still notify when "All (minor)" is selected.
        resp.alerts[0].severity = None;
        assert_eq!(filter_alerts(&resp, "minor", now).len(), 1);
        assert!(filter_alerts(&resp, "moderate", now).is_empty());
    }

    #[test]
    fn seen_keys_cover_alerts_below_the_minimum_level() {
        let mut resp: AlertsResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/alerts.json")).unwrap();
        resp.alerts[0].expires = Some("2099-01-01T00:00:00+01:00".into());
        resp.alerts[0].severity = Some("minor".into());
        let now = Utc::now();
        assert!(filter_alerts(&resp, "severe", now).is_empty());
        assert_eq!(all_alert_keys(&resp, now), vec![alert_key(&resp.alerts[0])]);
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
            external_id: None,
            area_desc: None,
            sender_name: None,
            is_cancel: false,
        }
    }

    #[test]
    fn alert_diff_keeps_upgrades_and_prunes_old_keys() {
        let minor = alert(1, "minor");
        let severe = alert(1, "severe");
        let (current, new) = alert_diff(vec![&minor, &severe], &[alert_key(&minor)]);
        assert_eq!(current.len(), 2);
        assert_eq!(new.len(), 1);
        assert_eq!(new[0].severity.as_deref(), Some("severe"));

        let seen = vec![alert_key(&minor), alert_key(&severe)];
        let (current, new) = alert_diff(vec![&minor, &severe], &seen);
        assert_eq!(current.len(), 2);
        assert!(new.is_empty());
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
        let mut settings = AppSettings::default();
        settings.notify_warnings = true;
        settings.notify_rain = true;
        let now = Utc::now();
        let rain = Nowcast::Starting { starts_in_min: 20, ends_at: None };
        let r = check_notifications(Some(&resp), Some(rain), None, None, &settings, &units(), now, "2026-12-01", 12);
        assert_eq!(r.events.len(), 2);
        assert_eq!(r.events[0].channel, NotificationChannel::Warnings);
        assert!(r.events[0].high_priority);
        assert_eq!(r.last_rain_notify, now.timestamp());
        // Second check with persisted state fires nothing.
        settings.notified_alerts = r.notified_alerts.clone();
        settings.last_rain_notify = r.last_rain_notify;
        let r2 = check_notifications(Some(&resp), Some(rain), None, None, &settings, &units(), now, "2026-12-01", 12);
        assert!(r2.events.is_empty(), "{:?}", r2.events);
    }

    #[test]
    fn civil_endpoint_failure_keeps_seen_civil_keys() {
        let mut resp: AlertsResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/alerts.json")).unwrap();
        resp.alerts.clear();
        resp.civil_failed = true;
        let mut settings = AppSettings::default();
        settings.notify_warnings = true;
        settings.notified_alerts = vec!["nina:mow.test-1:severe:false".into()];
        let r = check_notifications(Some(&resp), None, None, None, &settings, &units(), Utc::now(), "2026-12-01", 12);
        assert!(
            r.notified_alerts.contains(&"nina:mow.test-1:severe:false".to_string()),
            "{:?}",
            r.notified_alerts
        );
    }
}
