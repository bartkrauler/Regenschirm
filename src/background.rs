//! Background notification checks for warnings, saved places, rain/storm
//! nowcasts, pollen and aurora.
//!
//! Two entry modes share `start`: the regular GUI process runs the same
//! 15-minute check timer while open, and the autostart `regenschirm --background`
//! process stays alive without a window via a `gio::ApplicationHoldGuard` until
//! all notification switches are turned off. Flatpak requests background
//! permission through the XDG background portal (`regenschirm --background`).
//!
//! Invariants: no network on the GTK main loop (fetches run in
//! `gio::spawn_blocking`), `busy` prevents overlapping checks, checks are skipped
//! while the app window is active, and results are discarded if the location or
//! a notification switch changed while a check was in flight.

use crate::i18n::tr;
use crate::location;
use crate::settings::Settings;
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

/// Register the notification preference listener and check timers. Also
/// re-requests the background portal permission on startup if notifications are
/// enabled but the earlier grant was not recorded.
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
                    | "notify-saved-places"
                    | "notify-rain"
                    | "notify-storms"
                    | "notify-pollen"
                    | "notify-aurora"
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
    // Tiles and cached responses that go stale while the app runs for days
    // are removed once a day (startup prunes once; see main.rs).
    glib::timeout_add_seconds_local(24 * 60 * 60, move || {
        std::thread::spawn(crate::cache::prune);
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

/// Run one check for the configured location (manual city or portal fix). The
/// `busy` flag is always cleared on failure so the next timer tick can retry.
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
        Err(e) => {
            eprintln!("regenschirm: background locate failed: {e}");
            busy.set(false);
        }
    });
}

/// Fetch enabled feeds for one location off the main loop, then hand the results
/// to the core notification checker and post new events. Results are dropped if
/// the location or a notification switch changed mid-flight.
fn fetch(app: adw::Application, settings: Settings, busy: Rc<Cell<bool>>, lat: f64, lon: f64, key: LocKey) {
    let want_alerts = settings.boolean("notify-warnings");
    let want_saved = want_alerts && settings.boolean("notify-saved-places");
    let want_rain = settings.boolean("notify-rain");
    let want_storms = settings.boolean("notify-storms");
    let want_pollen_switch = settings.boolean("notify-pollen");
    let want_aurora = settings.boolean("notify-aurora");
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
    let tz_offset = *now.offset();
    let radar_coverage = settings.string("radar-coverage");
    let saved = if want_alerts {
        location::parse_saved(&settings.string("saved-locations"))
    } else {
        Vec::new()
    };

    glib::MainContext::default().spawn_local(async move {
        let (alerts, active_filter, saved_alerts, nowcast, storm_nc, pollen_rep, aurora_rep) = gio::spawn_blocking(move || {
            let utc_now = chrono::Utc::now();
            let alerts = if want_alerts {
                match regenschirm_core::provider::alerts_cached(
                    crate::cache::instance(), lat, lon, &tz,
                ) {
                    Ok(v) => Some(v),
                    Err(e) => {
                        eprintln!("regenschirm: background alerts failed: {e}");
                        None
                    }
                }
            } else { None };
            // Decide after the active fetch so a freshly cached country feed
            // is available for the nearby-place comparison. A failed active
            // check cannot cover nearby saved places.
            let active_complete = alerts.as_ref().is_some_and(|a| !a.civil_failed);
            let filter_cache = if active_complete { Some(crate::cache::instance()) } else { None };
            let active_filter = regenschirm_core::notifications::active_alert_filter(
                &saved, lat, lon, want_saved, filter_cache,
            )
            .cloned();
            let saved_places = if want_saved {
                regenschirm_core::notifications::saved_places_to_watch(
                    &saved, lat, lon, filter_cache,
                )
            } else {
                Vec::new()
            };
            let saved_alerts: Vec<(regenschirm_core::location::SavedLocation, Option<regenschirm_core::api::AlertsResponse>)> =
                if want_saved {
                    regenschirm_core::provider::map_ordered(&saved_places, 4, |place| {
                        let capped = regenschirm_core::provider::capabilities_for(place.lat, place.lon);
                        let resp = if capped.warnings {
                            match regenschirm_core::provider::alerts_cached(
                                crate::cache::instance(), place.lat, place.lon, &tz,
                            ) {
                                Ok(v) => Some(v),
                                Err(e) => {
                                    eprintln!("regenschirm: background alerts for {} failed: {e}", place.name);
                                    None
                                }
                            }
                        } else { None };
                        (place.clone(), resp)
                    })
                } else { Vec::new() };
            // Point nowcast via the provider facade (DWD radar crop,
            // GeoSphere INCA, MET Norway Nowcast).
            let nowcast = if want_rain {
                match regenschirm_core::provider::rain_nowcast(
                    lat, lon, &tz, utc_now, &radar_coverage,
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("regenschirm: background rain nowcast failed: {e}");
                        None
                    }
                }
            } else { None };
            let storm_nc = if want_storms && regenschirm_core::provider::capabilities_for(lat, lon).storms {
                match regenschirm_core::provider::storms_local(lat, lon, utc_now) {
                    Ok(data) => data.nowcast(lat, lon, utc_now, tz_offset),
                    Err(e) => {
                        eprintln!("regenschirm: background storms failed: {e}");
                        None
                    }
                }
            } else { None };
            let pollen_rep = if want_pollen {
                match regenschirm_core::provider::pollen(lat, lon) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("regenschirm: background pollen failed: {e}");
                        None
                    }
                }
            } else { None };
            let aurora_rep = if want_aurora && lat.abs() >= regenschirm_core::aurora::MIN_LAT {
                let cloud = regenschirm_core::provider::current_weather(lat, lon, &tz)
                    .map_err(|e| eprintln!("regenschirm: background aurora cloud cover failed: {e}"))
                    .ok()
                    .and_then(|c| c.weather.cloud_cover);
                match regenschirm_core::aurora::fetch(lat, lon, cloud, utc_now) {
                    Ok(v) => Some(v),
                    Err(e) => {
                        eprintln!("regenschirm: background aurora failed: {e}");
                        None
                    }
                }
            } else { None };
            (alerts, active_filter, saved_alerts, nowcast, storm_nc, pollen_rep, aurora_rep)
        }).await.unwrap_or((None, None, Vec::new(), None, None, None, None));
        busy.set(false);

        // The user may have changed the location while the request ran; the
        // results (and notifications) would belong to the old place.
        if loc_key(&settings) != key { return; }

        // A switch changed while this check was running. Its immediate check
        // was dropped, so run one more check with the new notification set.
        let switches_changed = want_alerts != settings.boolean("notify-warnings")
            || want_saved != (want_alerts && settings.boolean("notify-saved-places"))
            || want_rain != settings.boolean("notify-rain")
            || want_storms != settings.boolean("notify-storms")
            || want_pollen_switch != settings.boolean("notify-pollen")
            || want_aurora != settings.boolean("notify-aurora");
        if switches_changed {
            check(&app, &settings, &busy);
            return;
        }

        let app_settings = settings.app_settings();
        let units = crate::units::from_settings(&settings);
        // Scope the seen keys to the coordinates actually fetched (auto mode:
        // the portal fix, not the stored city setting).
        let place = regenschirm_core::notifications::place_id(lat, lon);
        let scope = regenschirm_core::notifications::seen_scope(lat, lon);
        let result = regenschirm_core::notifications::check_notifications_filtered(
            alerts.as_ref(), nowcast, storm_nc, pollen_rep.as_ref(), aurora_rep.as_ref(),
            &app_settings, active_filter.as_ref(), &units, chrono::Utc::now(), &today_str,
            chrono::Local::now().hour(), &place, &scope,
        );
        let mut result = result;
        for (saved_place, saved_resp) in saved_alerts {
            let Some(response) = saved_resp else { continue; };
            let saved_key = regenschirm_core::notifications::place_id(saved_place.lat, saved_place.lon);
            let saved_scope = regenschirm_core::notifications::seen_scope(saved_place.lat, saved_place.lon);
            let (events, seen) = regenschirm_core::notifications::check_saved_place_alerts_filtered(
                &response, &app_settings, saved_place.alert_filter.as_ref(), &units, chrono::Utc::now(),
                &saved_key, &saved_scope, &saved_place.name, &result.notified_alerts,
            );
            result.events.extend(events);
            result.notified_alerts = seen;
        }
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
        settings.set_int64("last-aurora-notify", result.last_aurora_notify);
        for event in &result.events {
            post_event(&app, &place, event);
        }
    });
}


/// Post via `GApplication`, using `app.show` as the click action (registered in
/// `main.rs`) and a priority based on the notification channel.
fn post_event(
    app: &adw::Application,
    active_place: &str,
    event: &regenschirm_core::notifications::NotificationEvent,
) {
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
    // Active-place alert tags are place-scoped; on Linux an unscoped id lets
    // the same warning replace the old notification after the active place moves.
    let active_prefix = format!("alert-{active_place}-");
    let id = event.id.strip_prefix(&active_prefix)
        .map(|key| format!("alert-{key}"))
        .unwrap_or_else(|| event.id.clone());
    app.send_notification(Some(&id), &n);
}

fn window_active(app: &adw::Application) -> bool {
    app.active_window().map(|w| w.is_active()).unwrap_or(false)
}
