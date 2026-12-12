//! Background checks for new DWD warnings and rain nowcasts. Runs while the
//! app is open and, after the background portal granted autostart, after login.

use crate::api;
use crate::i18n::tr;
use crate::location;
use crate::pollen;
use crate::radar;
use crate::settings::Settings;
use crate::storms;
use chrono::Timelike;
use gio::prelude::*;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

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
        && regenschirm_core::notifications::pollen_notify_allowed(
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
            let alerts = if want_alerts {
                regenschirm_core::alerts::fetch_combined(lat, lon, &tz).ok()
            } else { None };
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

        let app_settings = settings.app_settings();
        let units = crate::units::from_settings(&settings);
        let result = regenschirm_core::notifications::check_notifications(
            alerts.as_ref(), nowcast, storm_nc, pollen_rep.as_ref(),
            &app_settings, &units, chrono::Utc::now(), &today_str, chrono::Local::now().hour(),
        );
        use regenschirm_core::notifications::NotificationChannel;
        let has_new_alerts = result.events.iter().any(|e| {
            matches!(
                e.channel,
                NotificationChannel::Warnings | NotificationChannel::CivilAlerts
            )
        });
        if window_active(&app) {
            // The dashboard already shows these warnings. Do not mark them as
            // notified until a system notification is actually sent; only prune
            // already-seen keys, matching the previous per-source behaviour.
            if !has_new_alerts {
                settings.set_strv("notified-alerts", &result.notified_alerts);
            }
            return;
        }
        settings.set_strv("notified-alerts", &result.notified_alerts);
        settings.set_int64("last-rain-notify", result.last_rain_notify);
        settings.set_int64("last-storm-notify", result.last_storm_notify);
        settings.set_string("last-pollen-notify-date", &result.last_pollen_notify_date);
        for event in &result.events {
            post_event(&app, event);
        }
    });
}


fn post_event(app: &adw::Application, event: &regenschirm_core::notifications::NotificationEvent) {
    use regenschirm_core::notifications::NotificationChannel;
    let n = gio::Notification::new(&event.title);
    if !event.body.is_empty() {
        n.set_body(Some(&event.body));
    }
    n.set_default_action("app.show");
    match event.channel {
        NotificationChannel::Pollen => n.set_priority(gio::NotificationPriority::Low),
        NotificationChannel::CivilAlerts => n.set_priority(gio::NotificationPriority::Urgent),
        _ if event.high_priority => n.set_priority(gio::NotificationPriority::High),
        _ => {}
    }
    app.send_notification(Some(&event.id), &n);
}

fn window_active(app: &adw::Application) -> bool {
    app.active_window().map(|w| w.is_active()).unwrap_or(false)
}
