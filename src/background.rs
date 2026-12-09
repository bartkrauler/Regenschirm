//! Background checks for new DWD warnings and rain nowcasts. Runs while the
//! app is open and, after the background portal granted autostart, after login.

use crate::api::{self, Alert, AlertsResponse};
use crate::i18n::{tr, tr_fmt};
use crate::location;
use crate::pollen::{self, PollenKind, PollenLevel, PollenReport};
use crate::radar::{self, Nowcast};
use crate::settings::Settings;
use crate::storms::{self, StormNowcast};
use crate::ui::alerts::severity_rank;
use crate::units::Units;
use chrono::{Datelike, Timelike};
use gio::prelude::*;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Ask the background portal for permission to run in the background and
/// autostart at login. Only works inside the Flatpak sandbox.
pub fn request_permission(reason: String) -> Option<bool> {
    location::run_portal(async move {
        use ashpd::desktop::background::Background;
        let response = Background::request()
            .reason(reason.as_str())
            .auto_start(true)
            .command(["regenschirm", "--background"])
            .send().await.ok()?
            .response().ok()?;
        Some(response.run_in_background() && response.auto_start())
    })
    .flatten()
}

pub fn start(app: &adw::Application, settings: Settings, background_mode: bool) {
    let busy = Rc::new(Cell::new(false));
    // Keep the process alive for background checks, but only while they are on.
    let hold: Rc<RefCell<Option<gio::ApplicationHoldGuard>>> = Rc::new(RefCell::new(None));
    if background_mode {
        *hold.borrow_mut() = Some(app.hold());
    }

    // Re-sync background permission at startup if notifications are already on
    // (e.g. after an earlier failed portal call).
    if settings.notifications_enabled() && !settings.boolean("background-granted") {
        let settings = settings.clone();
        let reason = tr("Check for weather warnings and rain in the background");
        glib::MainContext::default().spawn_local(async move {
            let granted = gio::spawn_blocking(move || request_permission(reason))
                .await
                .ok()
                .flatten()
                .unwrap_or(false);
            if granted {
                settings.set_boolean("background-granted", true);
            }
        });
    }

    // React immediately when a notification switch is turned on. In background
    // mode the last switch off also ends the process.
    settings.raw().connect_changed(None, {
        let app = app.clone();
        let settings = settings.clone();
        let busy = busy.clone();
        let hold = hold.clone();
        move |_, key| {
            if !matches!(
                key,
                "notify-warnings"
                    | "notify-warning-min-severity"
                    | "notify-rain"
                    | "notify-storms"
                    | "notify-pollen"
                    | "pollen-filter"
            ) {
                return;
            }
            if settings.notifications_enabled() {
                if background_mode && hold.borrow().is_none() {
                    *hold.borrow_mut() = Some(app.hold());
                }
                check(&app, &settings, &busy);
            } else if background_mode {
                // Release the hold so closing the window quits later; if no
                // window is open right now, the background process ends here.
                *hold.borrow_mut() = None;
                if !app.windows().iter().any(|w| w.is_visible()) {
                    app.quit();
                }
            }
        }
    });

    // Give the session network a moment after login, then check every 15 min.
    {
        let app = app.clone();
        let settings = settings.clone();
        let busy = busy.clone();
        glib::timeout_add_seconds_local_once(30, move || check(&app, &settings, &busy));
    }
    let app = app.clone();
    let settings = settings.clone();
    let busy = busy.clone();
    glib::timeout_add_seconds_local(15 * 60, move || {
        check(&app, &settings, &busy);
        glib::ControlFlow::Continue
    });
}

/// Snapshot of the location settings, to drop results that belong to an
/// earlier location after the user has changed it.
#[derive(Clone, PartialEq)]
struct LocKey {
    mode: String,
    lat: f64,
    lon: f64,
}

fn loc_key(settings: &Settings) -> LocKey {
    LocKey {
        mode: settings.string("location-mode"),
        lat: settings.double("city-lat"),
        lon: settings.double("city-lon"),
    }
}

fn check(app: &adw::Application, settings: &Settings, busy: &Rc<Cell<bool>>) {
    if busy.get() || !settings.notifications_enabled() { return; }
    // The dashboard and background checks would fetch the same data; every
    // notification path already stays quiet while the window is active.
    if window_active(app) { return; }
    busy.set(true);

    let name = settings.string("city-name");
    let lat = settings.double("city-lat");
    let lon = settings.double("city-lon");
    let key = loc_key(settings);
    if settings.string("location-mode") == "city" {
        if !name.is_empty() || lat != 0.0 || lon != 0.0 {
            fetch(app.clone(), settings.clone(), busy.clone(), lat, lon, key);
        } else {
            // Automatic is off and no city is chosen: do not locate behind
            // the user's back.
            busy.set(false);
        }
        return;
    }

    let app = app.clone();
    let settings = settings.clone();
    let busy = busy.clone();
    location::locate_async(move |res| match res {
        Ok(loc) => fetch(app, settings, busy, loc.lat, loc.lon, key),
        Err(_) => busy.set(false),
    });
}

fn fetch(app: adw::Application, settings: Settings, busy: Rc<Cell<bool>>, lat: f64, lon: f64, key: LocKey) {
    let want_alerts = settings.boolean("notify-warnings");
    let want_rain = settings.boolean("notify-rain");
    let want_storms = settings.boolean("notify-storms");
    let want_pollen_switch = settings.boolean("notify-pollen");
    let now = chrono::Local::now();
    let today_str = now.date_naive().to_string();
    let want_pollen = want_pollen_switch
        && pollen_notify_allowed(
            &today_str,
            now.hour(),
            &settings.string("last-pollen-notify-date"),
        );
    let tz = {
        let id = glib::TimeZone::local().identifier().to_string();
        if id.is_empty() { "Etc/UTC".to_string() } else { id }
    };
    let date = (now - chrono::Duration::minutes(15)).to_rfc3339();
    let last = (now + chrono::Duration::hours(2)).to_rfc3339();
    let tz_offset = *now.offset();

    glib::MainContext::default().spawn_local(async move {
        let (alerts, nowcast, storm_nc, pollen_rep) = gio::spawn_blocking(move || {
            let utc_now = chrono::Utc::now();
            let alerts = if want_alerts { api::alerts(lat, lon, &tz).ok() } else { None };
            // A small 20 km radar crop is enough for a point nowcast and keeps
            // the background request tiny.
            let nowcast = if want_rain {
                api::radar(lat, lon, 20_000, &date, &last, &tz).ok()
                    .and_then(|resp| radar::decode_all(&resp).ok())
                    .and_then(|frames| radar::nowcast(&frames, lat, lon, utc_now))
            } else { None };
            let storm_nc = if want_storms {
                storms::fetch_local(lat, lon, utc_now).ok()
                    .and_then(|data| data.nowcast(lat, lon, utc_now, tz_offset))
            } else { None };
            let pollen_rep = if want_pollen { pollen::fetch(lat, lon).ok().flatten() } else { None };
            (alerts, nowcast, storm_nc, pollen_rep)
        }).await.unwrap_or((None, None, None, None));
        busy.set(false);

        // The user may have changed the location while the request ran; the
        // results (and notifications) would belong to the old place.
        if loc_key(&settings) != key { return; }

        // A switch changed while this check was running. Its immediate check
        // was dropped, so run one more check with the new notification set.
        let switches_changed = want_alerts != settings.boolean("notify-warnings")
            || want_rain != settings.boolean("notify-rain")
            || want_storms != settings.boolean("notify-storms")
            || want_pollen_switch != settings.boolean("notify-pollen");
        if switches_changed {
            check(&app, &settings, &busy);
            return;
        }

        if let Some(resp) = alerts {
            if settings.boolean("notify-warnings") {
                notify_alerts(&app, &settings, &resp);
            }
        }
        if let Some(nc) = nowcast {
            if settings.boolean("notify-rain") {
                notify_rain(&app, &settings, &nc);
            }
        }
        if let Some(nc) = storm_nc {
            if settings.boolean("notify-storms") {
                notify_storm(&app, &settings, &nc);
            }
        }
        if let Some(report) = pollen_rep {
            if settings.boolean("notify-pollen") {
                notify_pollen(&app, &settings, &report, &today_str);
            }
        }
    });
}

fn alert_key(a: &Alert) -> String {
    // A severity upgrade is worth a second notification for the same alert.
    format!("{}:{}", a.id, a.severity.as_deref().unwrap_or(""))
}

fn filter_alerts<'a>(resp: &'a AlertsResponse, min_severity: &str) -> Vec<&'a Alert> {
    let min_rank = severity_rank(Some(min_severity));
    let visible = crate::ui::alerts::visible_alerts(resp, chrono::Utc::now());
    if min_rank <= 0 {
        return visible;
    }
    visible
        .into_iter()
        .filter(|a| severity_rank(a.severity.as_deref()) >= min_rank)
        .collect()
}

fn alert_diff<'a>(active: Vec<&'a Alert>, seen: &[String]) -> (Vec<String>, Vec<&'a Alert>) {
    let current: Vec<String> = active.iter().map(|a| alert_key(a)).collect();
    let new = active
        .into_iter()
        .filter(|a| !seen.contains(&alert_key(a)))
        .collect();
    (current, new)
}

/// Keys of every visible alert, before the severity filter. Stored as "seen" so
/// an alert filtered out by the minimum level (or downgraded below it) is not
/// forgotten and re-notified when it qualifies again.
fn all_alert_keys(resp: &AlertsResponse) -> Vec<String> {
    crate::ui::alerts::visible_alerts(resp, chrono::Utc::now())
        .iter()
        .map(|a| alert_key(a))
        .collect()
}

fn notify_alerts(app: &adw::Application, settings: &Settings, resp: &AlertsResponse) {
    let seen = settings.strv("notified-alerts");
    let active = filter_alerts(resp, &settings.string("notify-warning-min-severity"));
    let (_, new) = alert_diff(active, &seen);
    let current = all_alert_keys(resp);
    if new.is_empty() {
        // Keep only active alerts so the list cannot grow forever.
        settings.set_strv("notified-alerts", &current);
        return;
    }
    // The dashboard already shows these warnings. Do not mark them as
    // notified until a system notification is actually sent.
    if window_active(app) { return; }

    settings.set_strv("notified-alerts", &current);
    let units = Units::from_settings(settings);
    let de = units.comma;
    for a in new {
        let mut title = a.event(de);
        if title.is_empty() { title = a.headline(de); }
        if title.is_empty() { title = tr("Weather warning"); }

        let n = gio::Notification::new(&title);
        let mut body = a.headline(de);
        if body.is_empty() { body = a.description(de); }
        if let Some(ts) = a.expires.as_deref().and_then(api::parse_ts) {
            let time = format!("{} {}", crate::ui::weekday_short(ts.weekday()), units.clock(&ts));
            let until = tr_fmt("until {time}", &[("time", &time)]);
            body = if body.is_empty() { until } else { format!("{}\n{}", body, until) };
        }
        if !body.is_empty() { n.set_body(Some(&body)); }
        n.set_default_action("app.show");
        if matches!(a.severity.as_deref(), Some("severe") | Some("extreme")) {
            n.set_priority(gio::NotificationPriority::High);
        }
        app.send_notification(Some(&format!("alert-{}", a.id)), &n);
    }
}

fn notify_rain(app: &adw::Application, settings: &Settings, nc: &Nowcast) {
    let Nowcast::Starting { starts_in_min, ends_at } = *nc else { return; };
    if starts_in_min > 60 { return; }

    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    if !rain_notify_allowed(chrono::Local::now().hour(), settings.int64("last-rain-notify"), now) {
        return;
    }
    if window_active(app) { return; }

    let title = if starts_in_min <= 5 {
        tr("Rain in the next few minutes")
    } else {
        tr_fmt("Rain in about {minutes} minutes", &[("minutes", &starts_in_min.to_string())])
    };
    let units = Units::from_settings(settings);
    let n = gio::Notification::new(&title);
    if let Some(end) = ends_at {
        let time = units.clock(&end);
        n.set_body(Some(&tr_fmt("Rain until about {time}", &[("time", &time)])));
    }
    n.set_default_action("app.show");
    app.send_notification(Some("rain"), &n);
    settings.set_int64("last-rain-notify", now);
}

fn notify_storm(app: &adw::Application, settings: &Settings, nc: &StormNowcast) {
    let (starts_in_min, ends_at) = match *nc {
        StormNowcast::Active { ends_at } => (0, ends_at),
        StormNowcast::Approaching { starts_in_min, ends_at } => {
            if starts_in_min > 60 { return; }
            (starts_in_min, ends_at)
        }
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    if !storm_notify_allowed(settings.int64("last-storm-notify"), now) {
        return;
    }
    if window_active(app) { return; }

    let title = if starts_in_min == 0 {
        tr("Thunderstorm in your area")
    } else if starts_in_min <= 5 {
        tr("Thunderstorm in the next few minutes")
    } else {
        tr_fmt(
            "Thunderstorm in about {minutes} minutes",
            &[("minutes", &starts_in_min.to_string())],
        )
    };
    let units = Units::from_settings(settings);
    let n = gio::Notification::new(&title);
    if let Some(end) = ends_at {
        let time = units.clock(&end);
        n.set_body(Some(&tr_fmt("Until about {time}", &[("time", &time)])));
    }
    n.set_priority(gio::NotificationPriority::High);
    n.set_default_action("app.show");
    app.send_notification(Some("storm"), &n);
    settings.set_int64("last-storm-notify", now);
}

fn notify_pollen(app: &adw::Application, settings: &Settings, report: &PollenReport, today: &str) {
    if !pollen_notify_allowed(
        today,
        chrono::Local::now().hour(),
        &settings.string("last-pollen-notify-date"),
    ) {
        return;
    }
    let selected = PollenKind::from_keys(&settings.strv("pollen-filter"));
    let Some((kind, level)) = pollen_notify_match(report, &selected) else { return; };
    if window_active(app) { return; }

    let title = tr_fmt(
        "Pollen alert: {kind}",
        &[("kind", &kind.label())],
    );
    let n = gio::Notification::new(&title);
    n.set_body(Some(&tr_fmt(
        "Expected load today: {level}",
        &[("level", &level.label())],
    )));
    n.set_default_action("app.show");
    app.send_notification(Some("pollen"), &n);
    settings.set_string("last-pollen-notify-date", today);
}

fn window_active(app: &adw::Application) -> bool {
    app.active_window().map(|w| w.is_active()).unwrap_or(false)
}

/// Rain at 3 a.m. helps nobody (warnings still go out at night), and an event
/// should not re-notify on every 15-minute check.
fn rain_notify_allowed(hour: u32, last_notify: i64, now: i64) -> bool {
    (7..22).contains(&hour)
        && (now < last_notify || now - last_notify >= 2 * 60 * 60)
}

/// Thunderstorms are safety-relevant at night too, with a 2-hour cooldown.
fn storm_notify_allowed(last_notify: i64, now: i64) -> bool {
    now < last_notify || now - last_notify >= 2 * 60 * 60
}

fn pollen_notify_allowed(today: &str, hour: u32, last_date: &str) -> bool {
    hour >= 8 && last_date != today
}

fn pollen_notify_match(report: &PollenReport, selected: &[PollenKind]) -> Option<(PollenKind, PollenLevel)> {
    let min_level = if selected.is_empty() {
        PollenLevel::ModerateToHigh
    } else {
        PollenLevel::Moderate
    };
    report
        .highest_today_filtered(selected)
        .filter(|(_, level)| *level >= min_level)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alert_key_changes_with_severity() {
        let mut resp: AlertsResponse =
            serde_json::from_str(include_str!("../tests/fixtures/alerts.json")).unwrap();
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
            serde_json::from_str(include_str!("../tests/fixtures/alerts.json")).unwrap();
        resp.alerts[0].expires = Some("2099-01-01T00:00:00+01:00".into());
        resp.alerts[0].severity = Some("minor".into());
        assert_eq!(filter_alerts(&resp, "minor").len(), 1);
        assert!(filter_alerts(&resp, "moderate").is_empty());
        assert!(filter_alerts(&resp, "severe").is_empty());

        // Missing severity must still notify when "All (minor)" is selected.
        resp.alerts[0].severity = None;
        assert_eq!(filter_alerts(&resp, "minor").len(), 1);
        assert!(filter_alerts(&resp, "moderate").is_empty());
    }

    #[test]
    fn seen_keys_cover_alerts_below_the_minimum_level() {
        // The stored "seen" list must keep a filtered-out alert, so a later
        // downgrade/upgrade cycle does not notify it a second time.
        let mut resp: AlertsResponse =
            serde_json::from_str(include_str!("../tests/fixtures/alerts.json")).unwrap();
        resp.alerts[0].expires = Some("2099-01-01T00:00:00+01:00".into());
        resp.alerts[0].severity = Some("minor".into());
        assert!(filter_alerts(&resp, "severe").is_empty());
        assert_eq!(all_alert_keys(&resp), vec![alert_key(&resp.alerts[0])]);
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

        // Every active key is already known: nothing new, but the list is pruned.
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
                pollen::PollenSeries {
                    today: Some(today),
                    tomorrow: None,
                    dayafter: None,
                },
            )],
        }
    }

    #[test]
    fn pollen_threshold_depends_on_the_personal_filter() {
        let high = pollen_report(PollenLevel::ModerateToHigh);
        assert_eq!(
            pollen_notify_match(&high, &[]),
            Some((PollenKind::Birke, PollenLevel::ModerateToHigh))
        );
        assert_eq!(
            pollen_notify_match(&high, &[PollenKind::Birke]),
            Some((PollenKind::Birke, PollenLevel::ModerateToHigh))
        );

        // A selected type alerts from Moderate, the all-types default from
        // ModerateToHigh.
        let moderate = pollen_report(PollenLevel::Moderate);
        assert_eq!(pollen_notify_match(&moderate, &[]), None);
        assert_eq!(
            pollen_notify_match(&moderate, &[PollenKind::Birke]),
            Some((PollenKind::Birke, PollenLevel::Moderate))
        );
    }
}
