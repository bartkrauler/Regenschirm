//! Background fetches and TTL handling for the main window.
//!
//! Every fetch follows the same handoff: capture inputs on the GTK main thread,
//! bump a generation in `FetchGen`, run the blocking core/api call inside
//! `gio::spawn_blocking`, then return to the main thread via `spawn_local`,
//! check that the generation is still current, write into `State`, and call a
//! render helper. Coalescing (`begin_fetch`) avoids duplicate downloads;
//! superseding (`begin_fetch_supersede`) is used when a setting or location
//! changed and the old in-flight answer must be discarded.
//!
//! Provider capabilities gate which feeds are started; optional national feeds
//! share `fetch_simple` (cache, TTL, retry backoff).

use super::window::{Ctx, FetchGen, State};
use super::window_location::widget_place;
use super::window_render::log_fetch;
use crate::air;
use crate::api;
use crate::avalanche;
use crate::biowetter;
use crate::fire_danger;
use crate::flood;
use crate::i18n::tr;
use crate::location;
use crate::pollen;
use crate::pressure;
use crate::radar;
use crate::report;
use crate::storms;
use crate::sun;
use crate::uv;
use crate::warning_map;
use adw::prelude::*;
use chrono::Timelike;
use regenschirm_core::settings::radar_request_for;
use regenschirm_core::ttl::*;
use serde::Serialize;
use std::cell::Cell;
use std::time::SystemTime;

const RADAR_CACHE_TTL_SECS: i64 = 30 * 60;

impl Ctx {
    /// Shared guard and generation bump for every background fetch. Returns
    /// `None` while the current generation is still in flight (coalescing pure
    /// repeats such as refresh-button spam).
    fn begin_fetch(
        &self,
        generation: &Cell<u64>,
        flying: &Cell<Option<u64>>,
    ) -> Option<u64> {
        if !self.state.borrow().have_location {
            return None;
        }
        self.fetch_gen.begin(generation, flying)
    }

    fn begin_fetch_supersede(
        &self,
        generation: &Cell<u64>,
        flying: &Cell<Option<u64>>,
    ) -> Option<u64> {
        if !self.state.borrow().have_location {
            return None;
        }
        self.fetch_gen.begin_supersede(generation, flying)
    }

    /// Shows the last good responses immediately, so a start in a tunnel or a
    /// failed refresh never replaces the dashboard with empty sections.
    /// For most cached feeds the timestamp is the cache time, so TTL checks
    /// still refresh entries that are older than the feed's TTL.
    pub(super) fn load_cached(&self, lat: f64, lon: f64) {
        // Cached reverse-geocoded place (automatic mode) takes precedence over
        // the DWD warning-cell fallback below.
        let is_automatic = { self.state.borrow().automatic };
        if is_automatic {
            let lang = crate::units::lang_code(&self.settings);
            if let Some(cached) = location::load_cached_place(crate::cache::instance(), lat, lon, lang) {
                let mut s = self.state.borrow_mut();
                s.place = cached.city;
                s.place_state = cached.state;
                s.place_country = cached.country;
                s.place_resolved = true;
                s.used_nominatim = true;
            }
        }
        let ttl = crate::cache::MAX_AGE_SECS;
        macro_rules! cached {
            ($name:literal, $ty:ty, $apply:expr) => {
                let apply: fn(&mut State, $ty, SystemTime) = $apply;
                if let Some((value, saved)) = crate::cache::load::<$ty>($name, lat, lon, ttl) {
                    apply(&mut self.state.borrow_mut(), value, saved);
                }
            };
        }
        cached!("current", api::CurrentResponse, |s, v, t| {
            s.current = Some(v);
            s.t_current = Some(t);
        });
        let weather_key = crate::cache::weather_key(
            self.settings.boolean("horizon-extend"),
            self.settings.boolean("confidence-band"),
        );
        if let Some((value, saved)) = crate::cache::load::<api::WeatherResponse>(&weather_key, lat, lon, ttl) {
            let mut s = self.state.borrow_mut();
            s.weather = Some(value);
            s.t_weather = Some(saved);
        }
        if let Some((value, saved)) = regenschirm_core::provider::cached_alerts(
            crate::cache::instance(), lat, lon, ttl,
        ) {
            // Offline fallback only: the cached DWD area name can stand in until
            // reverse geocoding resolves the main place name.
            let mut s = self.state.borrow_mut();
            if s.automatic && !s.place_resolved && (s.place.is_empty() || s.place == tr("My location")) {
                if let Some(place) = place_from_alerts(true, &value) {
                    s.place = location::clean_area_name(&place);
                }
            }
            s.report_state = value.location.as_ref().and_then(|l| l.state.clone());
            s.alerts = Some(value);
            s.t_alerts = Some(saved);
            s.t_alerts_ok = Some(saved);
            s.alerts_failed = false;
        }
        cached!("air", air::AirResponse, |s, v, t| {
            s.air = Some(v);
            s.t_air = Some(t);
        });
        cached!("sun", sun::SunResponse, |s, v, t| {
            s.sun = Some(v);
            s.t_sun = Some(t);
        });
        cached!("pressure", pressure::Analysis, |s, v, t| {
            s.pressure = Some(v);
            s.t_pressure = Some(t);
        });
        cached!("pollen", pollen::PollenReport, |s, v, t| {
            s.pollen = Some(v);
            s.t_pollen = Some(t);
        });
        cached!("uv", uv::DwdUvReport, |s, v, t| {
            s.uv = Some(v);
            s.t_uv = Some(t);
        });
        cached!("biowetter", biowetter::BiowetterReport, |s, v, t| {
            s.biowetter = Some(v);
            s.t_biowetter = Some(t);
        });
        cached!("fire_danger", fire_danger::FireDangerReport, |s, v, t| {
            s.fire_danger = Some(v);
            s.t_fire_danger = Some(t);
        });
        cached!("flood", flood::FloodReport, |s, v, t| {
            s.flood = Some(v);
            s.t_flood = Some(t);
        });
        cached!("avalanche", avalanche::AvalancheReport, |s, v, t| {
            s.avalanche = Some(v);
            s.t_avalanche = Some(t);
        });
        // Offline Alpine fallback: link-only advisory never needs the network.
        if self.state.borrow().avalanche.is_none()
            && let Some(link) = avalanche::alpine_link(lat, lon, chrono::Utc::now()) {
                self.state.borrow_mut().avalanche = Some(link);
            }
        cached!("aurora", regenschirm_core::aurora::AuroraReport, |s, v, t| {
            s.aurora = Some(v);
            s.t_aurora = Some(t);
            // A cached value is only "ok" until it ages; a failed refresh must
            // be able to drop old cached text instead of keeping it forever.
            s.t_aurora_ok = Some(t);
        });
        if let Some(normals) = regenschirm_core::climate::load_cached(crate::cache::instance(), lat, lon) {
            let mut s = self.state.borrow_mut();
            s.climate = Some(normals);
            s.t_climate = Some(SystemTime::now());
        }
        cached!("report", report::DwdReport, |s, v, t| {
            s.report = Some(v);
            s.t_report = Some(t);
            s.t_report_ok = Some(t);
        });
        self.render_all();
    }

    /// Refresh button / F5: in automatic mode follow the user before loading.
    pub(super) fn refresh_all(&self) {
        // A manual refresh also re-tries providers that were backed off.
        regenschirm_core::provider::reset_brightsky_backoff();
        regenschirm_core::wind_field::reset_backoff();
        self.map.refresh_wind();
        if self.settings.string("location-mode") == "auto" {
            self.recheck_location(true);
        } else {
            self.refresh_all_sources();
        }
    }

    /// Start every feed the active provider supports; called after a location
    /// change and by the refresh action.
    pub(super) fn refresh_all_sources(&self) {
        // Retry loading the vector basemap if startup happened offline
        // (`set_dark` is a no-op once a style has succeeded).
        self.map.set_dark(adw::StyleManager::default().is_dark());
        // Only request feeds the active national provider can supply.
        let caps = self.capabilities();
        self.fetch_current();
        self.fetch_weather();
        if caps.warnings { self.fetch_alerts(); }
        if caps.radar || caps.rain_nowcast { self.fetch_radar(false); }
        if caps.storms { self.fetch_storms(); }
        if caps.warning_map { self.fetch_warning_map(); }
        self.fetch_air();
        self.fetch_uv(true);
        self.fetch_sun();
        self.fetch_pressure(true);
        if caps.pollen { self.fetch_pollen(true); }
        if caps.biowetter { self.fetch_biowetter(true); }
        if caps.fire_danger { self.fetch_fire_danger(true); }
        if caps.flood { self.fetch_flood(true); }
        if caps.avalanche { self.fetch_avalanche(true); }
        self.fetch_climate(false);
        if caps.report { self.fetch_report(false); }
    }

    pub(super) fn check_ttl(&self) {
        // While the window is hidden, background.rs handles warnings and rain;
        // don't pull the full dashboard (and 300 km radar) every few minutes.
        let Some(win) = self.win.upgrade() else { return; };
        if !win.is_visible() || !self.state.borrow().have_location { return; }
        // SystemTime counts suspend time; Instant (CLOCK_MONOTONIC) does not,
        // so a laptop waking from sleep would keep stale data.
        let stale = is_stale;
        let s = self.state.borrow();
        let current_ttl = if s.current.as_ref().is_some_and(|c| c.fallback) {
            FALLBACK_TTL_SECS
        } else {
            CURRENT_TTL_SECS
        };
        let weather_ttl = if s.weather.as_ref().is_some_and(|w| w.fallback) {
            FALLBACK_TTL_SECS
        } else {
            WEATHER_TTL_SECS
        };
        let (c, w, a, r, st, wm) = (
            stale(s.t_current, current_ttl),
            stale(s.t_weather, weather_ttl),
            stale(s.t_alerts, ALERTS_TTL_SECS),
            stale(s.t_radar, RADAR_TTL_SECS),
            stale(s.t_storms, STORMS_TTL_SECS),
            stale(s.t_warning_map, WARNING_MAP_TTL_SECS),
        );
        // Sun times go stale at local midnight, not after a fixed interval.
        // Compare the fetch time, not the API date: that date is in the
        // selected city's time zone and would flip-flop for distant cities.
        let sun_old = sun_stale(s.t_sun, chrono::Local::now());
        let (aurora_stale, climate_stale) = (
            stale(s.t_aurora, AURORA_TTL_SECS),
            stale(s.t_climate, CLIMATE_TTL_SECS),
        );
        let (air, uv_stale, sun, pressure, pollen_stale, bio_stale, fire_stale, flood_stale, avalanche_stale, rep_stale) = (
            stale(s.t_air, AIR_TTL_SECS),
            stale(s.t_uv, UV_TTL_SECS),
            stale(s.t_sun, SUN_TTL_SECS) || sun_old,
            stale(s.t_pressure, PRESSURE_TTL_SECS),
            stale(s.t_pollen, POLLEN_TTL_SECS),
            stale(s.t_biowetter, BIOWETTER_TTL_SECS),
            stale(s.t_fire_danger, FIRE_DANGER_TTL_SECS),
            stale(s.t_flood, FLOOD_TTL_SECS),
            stale(s.t_avalanche, AVALANCHE_TTL_SECS),
            stale(s.t_report, REPORT_TTL_SECS),
        );
        drop(s);
        // While under way, the portal fix from startup goes stale; re-resolve
        // quietly and only reload when the user actually moved.
        if self.settings.string("location-mode") == "auto"
            && stale(self.state.borrow().t_location, LOCATION_TTL_SECS)
        {
            self.recheck_location(false);
        }
        if c { self.fetch_current(); }
        if w { self.fetch_weather(); }
        if a { self.fetch_alerts(); }
        if r { self.fetch_radar(false); }
        if st { self.fetch_storms(); }
        if wm { self.fetch_warning_map(); }
        if air { self.fetch_air(); }
        if uv_stale { self.fetch_uv(false); }
        if sun { self.fetch_sun(); }
        if pressure { self.fetch_pressure(false); }
        if pollen_stale { self.fetch_pollen(false); }
        if bio_stale { self.fetch_biowetter(false); }
        if fire_stale { self.fetch_fire_danger(false); }
        if flood_stale { self.fetch_flood(false); }
        if avalanche_stale && self.capabilities().avalanche { self.fetch_avalanche(false); }
        if aurora_stale { self.fetch_aurora(false); }
        if climate_stale { self.fetch_climate(false); }
        if rep_stale { self.fetch_report(false); }
    }

    fn fetch_current(&self) {
        let (lat, lon, tz) = { let s = self.state.borrow(); (s.lat, s.lon, s.tz.clone()) };
        let Some(generation) = self.begin_fetch(&self.fetch_gen.current, &self.fetch_gen.current_flying) else { return; };
        // Mark the attempt now so a focus change cannot start a second request.
        self.state.borrow_mut().t_current = Some(SystemTime::now());
        // Cached data stays on screen while the refresh runs.
        if self.state.borrow().current.is_none() {
            self.current.section.loading();
        }
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || {
                let resp = api::current_weather(lat, lon, &tz)?;
                Ok::<_, String>(resp)
            }).await;
            c.fetch_gen.finish(&c.fetch_gen.current_flying, generation);
            if c.fetch_gen.current.get() != generation { return; }
            match res {
                Ok(Ok(resp)) => {
                    crate::cache::save("current", lat, lon, &resp);
                    let recovered = {
                        let mut s = c.state.borrow_mut();
                        let prev_fallback = s.current.as_ref().is_some_and(|prev| prev.fallback);
                        let recovered = prev_fallback && !resp.fallback;
                        s.current = Some(resp);
                        s.t_current = Some(SystemTime::now());
                        s.offline_toast_shown = false;
                        recovered
                    };
                    c.render_current();
                    // The aurora score depends on the current cloud cover, so
                    // fetch it once the Now-card values are available.
                    c.fetch_aurora(false);
                    if recovered {
                        // The national provider is back: refetch feeds that failed
                        // or stayed on the fallback during the outage.
                        c.fetch_weather();
                        if c.capabilities().warnings { c.fetch_alerts(); }
                        if c.capabilities().radar || c.capabilities().rain_nowcast {
                            c.fetch_radar(false);
                        }
                        c.resolve_place();
                    }
                }
                other => {
                    log_fetch("current weather", &other);
                    let (had, notify) = {
                        let mut s = c.state.borrow_mut();
                        s.t_current = retry_after(CURRENT_TTL_SECS);
                        let had = s.current.is_some();
                        let notify = had && !s.offline_toast_shown;
                        if notify { s.offline_toast_shown = true; }
                        (had, notify)
                    };
                    if had {
                        c.render_current();
                        if notify { c.toast(&tr("Offline — showing the last data")); }
                    } else {
                        // The tiles sit outside the section, so their old values
                        // would survive the error state.
                        c.current.clear_tiles();
                        let cc = c.clone();
                        c.current.section.error(&tr("Could not load current weather"), move || cc.fetch_current());
                    }
                }
            }
        });
    }

    fn fetch_weather(&self) {
        self.fetch_weather_inner(false);
    }

    /// Refetch after a setting that changes the forecast (horizon, confidence).
    pub(super) fn fetch_weather_supersede(&self) {
        self.fetch_weather_inner(true);
    }

    fn fetch_weather_inner(&self, supersede: bool) {
        let (lat, lon, tz) = { let s = self.state.borrow(); (s.lat, s.lon, s.tz.clone()) };
        let generation = if supersede {
            self.begin_fetch_supersede(&self.fetch_gen.weather, &self.fetch_gen.weather_flying)
        } else {
            self.begin_fetch(&self.fetch_gen.weather, &self.fetch_gen.weather_flying)
        };
        let Some(generation) = generation else { return; };
        self.state.borrow_mut().t_weather = Some(SystemTime::now());
        if self.state.borrow().weather.is_none() {
            self.hourly.section.loading();
            self.daily.section.loading();
        }
        let start = day_start(chrono::Local::now());
        let date = start.to_rfc3339();
        let last = (start + chrono::Duration::days(10)).to_rfc3339();
        let extend = self.settings.boolean("horizon-extend");
        let confidence_enabled = self.settings.boolean("confidence-band");
        let weather_key = crate::cache::weather_key(extend, confidence_enabled);
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || {
                let resp = api::weather(
                    crate::cache::instance(), lat, lon, &date, &last, &tz, extend, confidence_enabled,
                )?;
                Ok::<_, String>(resp)
            }).await;
            c.fetch_gen.finish(&c.fetch_gen.weather_flying, generation);
            if c.fetch_gen.weather.get() != generation { return; }
            match res {
                Ok(Ok(resp)) => {
                    crate::cache::save(&weather_key, lat, lon, &resp);
                    let (units, samples) = {
                        let mut s = c.state.borrow_mut();
                        s.weather = Some(resp.clone());
                        s.t_weather = Some(SystemTime::now());
                        s.offline_toast_shown = false;
                        (s.units, s.rain_samples.clone())
                    };
                    c.hourly.update(
                        &resp.weather,
                        if confidence_enabled { resp.confidence.as_slice() } else { &[] },
                        &units,
                        samples.as_deref(),
                    );
                    c.daily.update(&resp, resp.days4_10_open_meteo, &units);
                    // The hero card takes today's high/low from the forecast.
                    c.render_current();
                }
                other => {
                    log_fetch("forecast", &other);
                    let (had, notify) = {
                        let mut s = c.state.borrow_mut();
                        s.t_weather = retry_after(WEATHER_TTL_SECS);
                        let had = s.weather.is_some();
                        let notify = had && !s.offline_toast_shown;
                        if notify { s.offline_toast_shown = true; }
                        (had, notify)
                    };
                    if had {
                        let (units, weather, samples) = {
                            let s = c.state.borrow();
                            (s.units, s.weather.clone(), s.rain_samples.clone())
                        };
                        if let Some(weather) = weather {
                            c.hourly.update(
                                &weather.weather,
                                if confidence_enabled { weather.confidence.as_slice() } else { &[] },
                                &units,
                                samples.as_deref(),
                            );
                            c.daily.update(&weather, weather.days4_10_open_meteo, &units);
                        }
                        if notify { c.toast(&tr("Offline — showing the last data")); }
                    } else {
                        let cc1 = c.clone();
                        let cc2 = c.clone();
                        c.hourly.section.error(&tr("Could not load the forecast"), move || cc1.fetch_weather());
                        c.daily.section.error(&tr("Could not load the forecast"), move || cc2.fetch_weather());
                    }
                }
            }
        });
    }

    fn fetch_alerts(&self) {
        if !self.capabilities().warnings {
            self.alerts.section.root.set_visible(false);
            return;
        }
        let (lat, lon, tz) = { let s = self.state.borrow(); (s.lat, s.lon, s.tz.clone()) };
        let Some(generation) = self.begin_fetch(&self.fetch_gen.alerts, &self.fetch_gen.alerts_flying) else { return; };
        self.state.borrow_mut().t_alerts = Some(SystemTime::now());
        if self.state.borrow().alerts.is_none() {
            self.alerts.section.root.set_visible(true);
            self.alerts.section.loading();
        }
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || {
                let resp = regenschirm_core::provider::alerts_cached(
                    crate::cache::instance(), lat, lon, &tz,
                )?;
                Ok::<_, String>(resp)
            }).await;
            c.fetch_gen.finish(&c.fetch_gen.alerts_flying, generation);
            if c.fetch_gen.alerts.get() != generation { return; }
            match res {
                Ok(Ok(resp)) => {
                    let new_state = resp.location.as_ref().and_then(|l| l.state.clone());
                    let (units, place, hint, country, refetch_report) = {
                        let mut s = c.state.borrow_mut();
                        // Only an offline last resort; never overwrite the
                        // resolved main place name with a DWD warning cell.
                        if s.automatic && !s.place_resolved
                            && (s.place.is_empty() || s.place == tr("My location"))
                        {
                            if let Some(p) = place_from_alerts(true, &resp) {
                                s.place = location::clean_area_name(&p);
                            }
                        }
                        // The DWD weather report is tied to the warning state or
                        // district; if the resolved region changed, discard the
                        // report for the old region and refetch it below.
                        let prev_region = report::region_for(s.report_state.as_deref(), lat, lon);
                        let next_region = report::region_for(new_state.as_deref(), lat, lon);
                        let loaded_region = s.report.as_ref().map(|r| r.region.as_str());
                        let state_changed = next_region.is_some()
                            && (next_region != prev_region
                                || loaded_region.is_some_and(|r| Some(r) != next_region));
                        if new_state.is_some() { s.report_state = new_state; }
                        s.alerts = Some(resp.clone());
                        s.t_alerts = Some(SystemTime::now());
                        s.t_alerts_ok = s.t_alerts;
                        s.alerts_failed = false;
                        s.offline_toast_shown = false;
                        (
                            s.units,
                            s.place.clone(),
                            s.place_state.clone().or_else(|| s.report_state.clone()),
                            s.place_country.clone(),
                            state_changed,
                        )
                    };
                    c.set_place(&place, hint.as_deref(), country.as_deref());
                    if c.state.borrow().automatic {
                        let widget_raw = { widget_place(&c.state.borrow()) };
                        c.sync_widget_config(Some((lat, lon, widget_raw.as_str())));
                    }
                    let note = regenschirm_core::alerts::status_note(
                        Some(&resp), Some(SystemTime::now()), false, &units,
                    );
                    let advisories = regenschirm_core::external_advisories::advisories_for(
                        lat, lon, chrono::Utc::now(),
                    );
                    c.alerts.update(
                        &resp, note.as_deref(), &units, &advisories, &c.toast,
                    );
                    c.apply_weather_bg();
                    c.render_current();
                    if refetch_report {
                        // The in-flight report (if any) is for the old region.
                        c.fetch_report(true);
                    }
                }
                other => {
                    log_fetch("warnings", &other);
                    let (had, notify, units, note) = {
                        let mut s = c.state.borrow_mut();
                        s.t_alerts = retry_after(CURRENT_TTL_SECS);
                        s.alerts_failed = true;
                        if let Some(alerts) = s.alerts.as_mut() {
                            regenschirm_core::alerts::expire_carried_civil(
                                alerts,
                                chrono::Utc::now().timestamp(),
                            );
                        }
                        let had = s.alerts.is_some();
                        let notify = had && !s.offline_toast_shown;
                        if notify { s.offline_toast_shown = true; }
                        let units = s.units;
                        let note = regenschirm_core::alerts::status_note(
                            s.alerts.as_ref(), s.t_alerts_ok, true, &units,
                        );
                        (had, notify, units, note)
                    };
                    if had {
                        let alerts = c.state.borrow().alerts.clone();
                        if let Some(alerts) = alerts {
                            let advisories = regenschirm_core::external_advisories::advisories_for(
                                lat, lon, chrono::Utc::now(),
                            );
                            c.alerts.update(
                                &alerts, note.as_deref(), &units, &advisories, &c.toast,
                            );
                        }
                        c.apply_weather_bg();
                        c.render_current();
                        if notify { c.toast(&tr("Offline — showing the last data")); }
                    } else {
                        let cc = c.clone();
                        c.alerts.show_error(&tr("Could not load warnings"), move || cc.fetch_alerts());
                    }
                }
            }
        });
    }

    fn fetch_air(&self) {
        let (lat, lon) = { let s = self.state.borrow(); (s.lat, s.lon) };
        let Some(generation) = self.begin_fetch(&self.fetch_gen.air, &self.fetch_gen.air_flying) else { return; };
        self.state.borrow_mut().t_air = Some(SystemTime::now());
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || {
                let resp = regenschirm_core::provider::air_quality(lat, lon)?;
                Ok::<_, String>(resp)
            }).await;
            c.fetch_gen.finish(&c.fetch_gen.air_flying, generation);
            if c.fetch_gen.air.get() != generation { return; }
            match res {
                Ok(Ok(resp)) => {
                    crate::cache::save("air", lat, lon, &resp);
                    {
                        let mut s = c.state.borrow_mut();
                        s.air = Some(resp);
                        s.t_air = Some(SystemTime::now());
                        s.air_error_shown = false;
                        s.offline_toast_shown = false;
                    }
                    c.render_current();
                }
                other => {
                    log_fetch("air quality", &other);
                    let (had, notify) = {
                        let mut s = c.state.borrow_mut();
                        s.t_air = retry_after(AIR_TTL_SECS);
                        let had = s.air.is_some();
                        let notify = if had { !s.offline_toast_shown } else { !s.air_error_shown };
                        if had && notify { s.offline_toast_shown = true; }
                        if !had { s.air_error_shown = true; }
                        (had, notify)
                    };
                    if notify {
                        c.toast(&tr(if had {
                            "Offline — showing the last data"
                        } else {
                            "Could not load air quality"
                        }));
                    }
                    c.render_current();
                }
            }
        });
    }

    fn fetch_sun(&self) {
        let (lat, lon) = { let s = self.state.borrow(); (s.lat, s.lon) };
        let Some(generation) = self.begin_fetch(&self.fetch_gen.sun, &self.fetch_gen.sun_flying) else { return; };
        self.state.borrow_mut().t_sun = Some(SystemTime::now());
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || {
                let resp = sun::fetch(lat, lon)?;
                Ok::<_, String>(resp)
            }).await;
            c.fetch_gen.finish(&c.fetch_gen.sun_flying, generation);
            if c.fetch_gen.sun.get() != generation { return; }
            match res {
                Ok(Ok(resp)) => {
                    crate::cache::save("sun", lat, lon, &resp);
                    {
                        let mut s = c.state.borrow_mut();
                        s.sun = Some(resp);
                        s.t_sun = Some(SystemTime::now());
                        s.sun_error_shown = false;
                        s.offline_toast_shown = false;
                    }
                    c.render_current();
                }
                other => {
                    log_fetch("sun and moon", &other);
                    let (had, notify) = {
                        let mut s = c.state.borrow_mut();
                        s.t_sun = retry_after(SUN_TTL_SECS);
                        let had = s.sun.is_some();
                        let notify = if had { !s.offline_toast_shown } else { !s.sun_error_shown };
                        if had && notify { s.offline_toast_shown = true; }
                        if !had { s.sun_error_shown = true; }
                        (had, notify)
                    };
                    if notify {
                        c.toast(&tr(if had {
                            "Offline — showing the last data"
                        } else {
                            "Could not load the sun and moon data"
                        }));
                    }
                    c.render_current();
                }
            }
        });
    }

    /// Shared fetch path for slow optional tiles (pressure, UV, bio, fire,
    /// flood, ...): cache, TTL, generation guard, retry backoff, and clearing
    /// the tile when the feed has no data here.
    /// `force` (manual refresh) bypasses the fresh check, but not the
    /// in-flight guard. Errors keep the previous value and only schedule a retry.
    fn fetch_simple<T, F, S>(
        &self,
        pick_gen: fn(&FetchGen) -> &Cell<u64>,
        pick_flying: fn(&FetchGen) -> &Cell<Option<u64>>,
        force: bool,
        cache_name: &'static str,
        ttl_secs: u64,
        fresh: impl Fn(&State) -> bool,
        fetch: F,
        store: S,
        mark: fn(&mut State, Option<SystemTime>),
    ) where
        T: Serialize + Send + 'static,
        F: FnOnce(f64, f64) -> api::ApiResult<Option<T>> + Send + 'static,
        S: FnOnce(&mut State, Option<T>) + 'static,
    {
        if !force && fresh(&self.state.borrow()) { return; }
        let Some(next) = self.begin_fetch(pick_gen(&self.fetch_gen), pick_flying(&self.fetch_gen)) else { return; };
        let (lat, lon) = { let s = self.state.borrow(); (s.lat, s.lon) };
        mark(&mut self.state.borrow_mut(), Some(SystemTime::now()));
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || fetch(lat, lon)).await;
            c.fetch_gen.finish(pick_flying(&c.fetch_gen), next);
            if pick_gen(&c.fetch_gen).get() != next { return; }
            match res {
                Ok(Ok(Some(value))) => {
                    crate::cache::save(cache_name, lat, lon, &value);
                    store(&mut c.state.borrow_mut(), Some(value));
                    mark(&mut c.state.borrow_mut(), Some(SystemTime::now()));
                    c.render_current();
                }
                Ok(Ok(None)) => {
                    // Outside DWD coverage or out of season: clear the tile and
                    // wait a full TTL instead of retrying every two minutes.
                    store(&mut c.state.borrow_mut(), None);
                    mark(&mut c.state.borrow_mut(), Some(SystemTime::now()));
                    c.render_current();
                }
                other => {
                    log_fetch(cache_name, &other);
                    mark(&mut c.state.borrow_mut(), retry_after(ttl_secs));
                }
            }
        });
    }

    fn fetch_pressure(&self, force: bool) {
        self.fetch_simple(
            |g| &g.pressure,
            |g| &g.pressure_flying,
            force,
            "pressure",
            PRESSURE_TTL_SECS,
            |s| s.pressure.is_some() && is_fresh(s.t_pressure, PRESSURE_TTL_SECS),
            |lat, lon| pressure::fetch(lat, lon).map(Some),
            |s, value| s.pressure = value,
            |s, time| s.t_pressure = time,
        );
    }

    fn fetch_pollen(&self, force: bool) {
        self.fetch_simple(
            |g| &g.pollen,
            |g| &g.pollen_flying,
            force,
            "pollen",
            POLLEN_TTL_SECS,
            |s| s.pollen.is_some() && is_fresh(s.t_pollen, POLLEN_TTL_SECS),
            |lat, lon| regenschirm_core::provider::pollen(lat, lon),
            |s, value| s.pollen = value,
            |s, time| s.t_pollen = time,
        );
    }

    /// Fetch radar frames and, when supported, the rain nowcast. Non-DWD
    /// providers return their own frames/overlays; DWD uses cached radar grids.
    pub(super) fn fetch_radar(&self, supersede: bool) {
        let caps = self.capabilities();
        if !caps.radar && !caps.rain_nowcast { return; }
        let (lat, lon, tz) = { let s = self.state.borrow(); (s.lat, s.lon, s.tz.clone()) };
        let coverage = self.settings.string("radar-coverage");
        let generation = if supersede {
            self.begin_fetch_supersede(&self.fetch_gen.radar, &self.fetch_gen.radar_flying)
        } else {
            self.begin_fetch(&self.fetch_gen.radar, &self.fetch_gen.radar_flying)
        };
        let Some(generation) = generation else { return; };
        if regenschirm_core::provider::resolve(lat, lon) != regenschirm_core::provider::ProviderId::Dwd {
            let first = {
                let mut s = self.state.borrow_mut();
                let first = s.t_radar_ok.is_none();
                s.t_radar = Some(SystemTime::now());
                first
            };
            if first && caps.radar { self.map.section.loading(); }
            let c = self.clone();
            glib::MainContext::default().spawn_local(async move {
                let res = gio::spawn_blocking(move || {
                    let frames = if caps.radar {
                        let frames = regenschirm_core::provider::radar_frames(lat, lon, &coverage)?;
                        // Decode overlay PNGs once on this worker thread instead of
                        // on every playback frame in the draw function.
                        radar::RadarFrames {
                            frames: frames.frames.into_iter().map(|(ts, data)| {
                                let data = match data {
                                    radar::RadarFrameData::Png { bytes, north, south, west, east, dim } => {
                                        match radar::overlay_from_png(&bytes, north, south, west, east, dim) {
                                            Some(img) => radar::RadarFrameData::Overlay(img),
                                            None => radar::RadarFrameData::Png { bytes, north, south, west, east, dim },
                                        }
                                    }
                                    other => other,
                                };
                                (ts, data)
                            }).collect(),
                            has_forecast: frames.has_forecast,
                            quota: frames.quota,
                        }
                    } else {
                        regenschirm_core::radar::RadarFrames::default()
                    };
                    let nc = if caps.rain_nowcast {
                        regenschirm_core::provider::rain_nowcast(
                            lat, lon, &tz, chrono::Utc::now(), &coverage,
                        )?
                    } else {
                        None
                    };
                    Ok::<_, String>((frames, nc))
                }).await;
                c.fetch_gen.finish(&c.fetch_gen.radar_flying, generation);
                if c.fetch_gen.radar.get() != generation { return; }
                match res {
                    Ok(Ok((frames, nc))) => {
                        let units = {
                            let mut s = c.state.borrow_mut();
                            s.t_radar = Some(SystemTime::now());
                            s.t_radar_ok = s.t_radar;
                            s.rain_nowcast = nc;
                            s.rain_samples = None;
                            s.units
                        };
                        c.set_rain(nc.as_ref(), &units);
                        c.refresh_hourly();
                        if caps.radar {
                            let quota_note = frames.quota.map(radar::format_quota_note);
                            c.map.update(frames.frames);
                            c.map.set_quota_note(quota_note);
                        }
                        c.render_current();
                    }
                    other => {
                        log_fetch("radar", &other);
                        let (stale, first_now) = {
                            let mut s = c.state.borrow_mut();
                            let stale = s.t_radar_ok.and_then(|t| SystemTime::now().duration_since(t).ok())
                                .map(|age| age.as_secs() > 20 * 60)
                                .unwrap_or(true);
                            let first_now = s.t_radar_ok.is_none();
                            s.t_radar = Some(SystemTime::now());
                            (stale, first_now)
                        };
                        // A nowcast hours old is worse than none.
                        if stale {
                            let units = {
                                let mut s = c.state.borrow_mut();
                                s.rain_nowcast = None;
                                s.rain_samples = None;
                                s.units
                            };
                            c.set_rain(None, &units);
                            c.refresh_hourly();
                            c.render_current();
                        }
                        if (first || first_now) && caps.radar {
                            let cc = c.clone();
                            c.map.section.error(&tr("Could not load the radar"), move || cc.fetch_radar(false));
                        }
                    }
                }
            });
            return;
        }
        // DWD path: Bright Sky radar grids are cached per request bucket and
        // decoded into per-frame grids; non-DWD providers returned above.
        let (bucket, req_lat, req_lon, distance) = radar_request_for(&coverage, lat, lon);
        let cache_name = format!("radar_{bucket}");
        // Show the spinner until a first set of frames has ever loaded, and
        // mark the attempt so a focus change cannot start a second request.
        let first = {
            let mut s = self.state.borrow_mut();
            let first = s.t_radar_ok.is_none();
            s.t_radar = Some(SystemTime::now());
            first
        };
        if first { self.map.section.loading(); }
        if first || supersede {
            let c = self.clone();
            let cache_name = cache_name.clone();
            glib::MainContext::default().spawn_local(async move {
                let cached = gio::spawn_blocking(move || {
                    let (resp, saved) = crate::cache::load::<api::RadarResponse>(
                        &cache_name,
                        req_lat,
                        req_lon,
                        RADAR_CACHE_TTL_SECS,
                    )?;
                    if resp.radar.is_empty() { return None; }
                    let frames = radar::decode_all(&resp).ok()?;
                    Some((frames, saved))
                })
                .await
                .ok()
                .flatten();
                // Only apply while this generation's live request is still in flight.
                if c.fetch_gen.radar.get() != generation
                    || c.fetch_gen.radar_flying.get() != Some(generation)
                {
                    return;
                }
                if let Some((frames, saved)) = cached {
                    let samples = radar::samples_from_frames(&frames, lat, lon);
                    let nc = samples.clone()
                        .and_then(|s| radar::nowcast_from_samples(s, chrono::Utc::now()));
                    let units = {
                        let mut s = c.state.borrow_mut();
                        s.t_radar_ok = Some(saved);
                        s.rain_nowcast = nc;
                        s.rain_samples = samples;
                        s.units
                    };
                    c.set_rain(nc.as_ref(), &units);
                    c.refresh_hourly();
                    c.map.update(frames.into_iter().map(|(t, g)| (t, radar::RadarFrameData::Grid(g))).collect());
                    c.map.set_quota_note(None);
                    c.render_current();
                }
            });
        }
        let now = chrono::Local::now();
        // Align the window to 5-minute frame boundaries: identical parameters
        // within a bucket let Bright Sky serve its cached answer instead of
        // rebuilding the grid for every refresh.
        let floor5 = |t: chrono::DateTime<chrono::Local>| {
            t - chrono::Duration::minutes((t.minute() % 5) as i64)
                - chrono::Duration::seconds(t.second() as i64)
                - chrono::Duration::nanoseconds(t.nanosecond() as i64)
        };
        let date = floor5(now - chrono::Duration::hours(2)).to_rfc3339();
        let last = floor5(now + chrono::Duration::hours(2)).to_rfc3339();
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || {
                let resp = api::radar(req_lat, req_lon, distance, &date, &last)?;
                if !resp.radar.is_empty() {
                    crate::cache::save(&cache_name, req_lat, req_lon, &resp);
                }
                radar::decode_all(&resp)
            }).await;
            c.fetch_gen.finish(&c.fetch_gen.radar_flying, generation);
            if c.fetch_gen.radar.get() != generation { return; }
            match res {
                Ok(Ok(frames)) => {
                    {
                        let mut s = c.state.borrow_mut();
                        s.t_radar = Some(SystemTime::now());
                        s.t_radar_ok = s.t_radar;
                    }
                    let samples = radar::samples_from_frames(&frames, lat, lon);
                    let nc = samples.clone()
                        .and_then(|s| radar::nowcast_from_samples(s, chrono::Utc::now()));
                    let units = {
                        let mut s = c.state.borrow_mut();
                        s.rain_nowcast = nc;
                        s.rain_samples = samples;
                        s.units
                    };
                    c.set_rain(nc.as_ref(), &units);
                    c.refresh_hourly();
                    c.map.update(frames.into_iter().map(|(t, g)| (t, radar::RadarFrameData::Grid(g))).collect());
                    c.map.set_quota_note(None);
                    c.render_current();
                }
                // Keep the last good frames and retry on the normal TTL instead
                // of re-requesting the big radar grid every minute.
                other => {
                    log_fetch("radar", &other);
                    let (stale, first) = {
                        let mut s = c.state.borrow_mut();
                        let stale = s.t_radar_ok.and_then(|t| SystemTime::now().duration_since(t).ok())
                            .map(|age| age.as_secs() > 20 * 60)
                            .unwrap_or(true);
                        let first = s.t_radar_ok.is_none();
                        s.t_radar = Some(SystemTime::now());
                        (stale, first)
                    };
                    // A nowcast hours old is worse than none.
                    if stale {
                        let units = {
                            let mut s = c.state.borrow_mut();
                            s.rain_nowcast = None;
                            s.rain_samples = None;
                            s.units
                        };
                        c.set_rain(None, &units);
                        c.refresh_hourly();
                        c.render_current();
                    }
                    if first {
                        let cc = c.clone();
                        c.map.section.error(&tr("Could not load the radar"), move || cc.fetch_radar(false));
                    }
                }
            }
        });
    }

    fn fetch_storms(&self) {
        if !self.capabilities().storms { return; }
        let (lat, lon) = { let s = self.state.borrow(); (s.lat, s.lon) };
        let Some(generation) = self.begin_fetch(&self.fetch_gen.storms, &self.fetch_gen.storms_flying) else { return; };
        self.state.borrow_mut().t_storms = Some(SystemTime::now());
        let now = chrono::Utc::now();
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || regenschirm_core::provider::storms(lat, lon, now)).await;
            c.fetch_gen.finish(&c.fetch_gen.storms_flying, generation);
            if c.fetch_gen.storms.get() != generation { return; }
            match res {
                Ok(Ok(data)) => {
                    let storm_nc = data.nowcast(
                        lat,
                        lon,
                        chrono::Utc::now(),
                        *chrono::Local::now().offset(),
                    );
                    {
                        let mut s = c.state.borrow_mut();
                        s.storm_nowcast = storm_nc;
                        s.t_storms = Some(SystemTime::now());
                        s.t_storms_ok = s.t_storms;
                    }
                    c.render_current();
                    c.map.update_storms(data);
                }
                other => {
                    log_fetch("storms", &other);
                    let stale = {
                        let mut s = c.state.borrow_mut();
                        let stale = s.t_storms_ok
                            .and_then(|t| SystemTime::now().duration_since(t).ok())
                            .map(|age| age.as_secs() > 20 * 60)
                            .unwrap_or(true);
                        s.t_storms = Some(SystemTime::now());
                        if stale {
                            s.storm_nowcast = None;
                        }
                        stale
                    };
                    if stale {
                        c.render_current();
                        c.map.update_storms(storms::StormData::default());
                    }
                }
            }
        });
    }

    fn fetch_warning_map(&self) {
        let caps = self.capabilities();
        if !caps.warning_map { return; }
        let warn_only = caps.warning_map && !caps.radar && !caps.lightning_map && !caps.station;
        let (lat, lon) = { let s = self.state.borrow(); (s.lat, s.lon) };
        let Some(generation) = self.begin_fetch(&self.fetch_gen.warning_map, &self.fetch_gen.warning_map_flying) else { return; };
        self.state.borrow_mut().t_warning_map = Some(SystemTime::now());
        let now = chrono::Utc::now();
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || {
                regenschirm_core::provider::warning_map_cached(
                    crate::cache::instance(),
                    lat,
                    lon,
                    now,
                )
            }).await;
            c.fetch_gen.finish(&c.fetch_gen.warning_map_flying, generation);
            if c.fetch_gen.warning_map.get() != generation { return; }
            match res {
                Ok(Ok(data)) => {
                    {
                        let mut s = c.state.borrow_mut();
                        s.t_warning_map = Some(SystemTime::now());
                        s.t_warning_map_ok = s.t_warning_map;
                    }
                    let has_areas = !data.is_empty();
                    c.map.update_warnings(data);
                    if warn_only { c.map.section.root.set_visible(has_areas); }
                    c.update_footer();
                }
                other => {
                    log_fetch("warning map", &other);
                    let stale = {
                        let mut s = c.state.borrow_mut();
                        let stale = s.t_warning_map_ok
                            .and_then(|t| SystemTime::now().duration_since(t).ok())
                            .map(|age| age.as_secs() > 30 * 60)
                            .unwrap_or(true);
                        s.t_warning_map = Some(SystemTime::now());
                        stale
                    };
                    if stale {
                        c.map.update_warnings(warning_map::WarningMap::default());
                        if warn_only {
                            c.map.section.root.set_visible(false);
                            c.update_footer();
                        }
                    }
                }
            }
        });
    }

    fn fetch_uv(&self, force: bool) {
        self.fetch_simple(
            |g| &g.uv,
            |g| &g.uv_flying,
            force,
            "uv",
            UV_TTL_SECS,
            |s| s.uv.is_some() && is_fresh(s.t_uv, UV_TTL_SECS),
            |lat, lon| regenschirm_core::provider::official_uv(lat, lon),
            |s, value| s.uv = value,
            |s, time| s.t_uv = time,
        );
    }

    fn fetch_biowetter(&self, force: bool) {
        self.fetch_simple(
            |g| &g.biowetter,
            |g| &g.biowetter_flying,
            force,
            "biowetter",
            BIOWETTER_TTL_SECS,
            |s| s.biowetter.is_some() && is_fresh(s.t_biowetter, BIOWETTER_TTL_SECS),
            |lat, lon| regenschirm_core::provider::biowetter(lat, lon),
            |s, value| s.biowetter = value,
            |s, time| s.t_biowetter = time,
        );
    }

    fn fetch_fire_danger(&self, force: bool) {
        self.fetch_simple(
            |g| &g.fire_danger,
            |g| &g.fire_danger_flying,
            force,
            "fire_danger",
            FIRE_DANGER_TTL_SECS,
            |s| s.fire_danger.is_some() && is_fresh(s.t_fire_danger, FIRE_DANGER_TTL_SECS),
            |lat, lon| regenschirm_core::provider::fire_danger(crate::cache::instance(), lat, lon),
            |s, value| s.fire_danger = value,
            |s, time| s.t_fire_danger = time,
        );
    }

    fn fetch_flood(&self, force: bool) {
        self.fetch_simple(
            |g| &g.flood,
            |g| &g.flood_flying,
            force,
            "flood",
            FLOOD_TTL_SECS,
            |s| s.flood.is_some() && is_fresh(s.t_flood, FLOOD_TTL_SECS),
            |lat, lon| regenschirm_core::provider::flood(lat, lon),
            |s, value| s.flood = value,
            |s, time| s.t_flood = time,
        );
    }

    fn fetch_avalanche(&self, force: bool) {
        self.fetch_simple(
            |g| &g.avalanche,
            |g| &g.avalanche_flying,
            force,
            "avalanche",
            AVALANCHE_TTL_SECS,
            |s| s.avalanche.is_some() && is_fresh(s.t_avalanche, AVALANCHE_TTL_SECS),
            |lat, lon| regenschirm_core::provider::avalanche(crate::cache::instance(), lat, lon),
            |s, value| s.avalanche = value,
            |s, time| s.t_avalanche = time,
        );
    }

    fn fetch_aurora(&self, force: bool) {
        if !force {
            let s = self.state.borrow();
            if s.aurora.is_some() && is_fresh(s.t_aurora, AURORA_TTL_SECS) {
                return;
            }
        }
        let (lat, lon) = { let s = self.state.borrow(); (s.lat, s.lon) };
        let cloud_cover = self
            .state
            .borrow()
            .current
            .as_ref()
            .and_then(|c| c.weather.cloud_cover);
        let Some(generation) = self.begin_fetch(&self.fetch_gen.aurora, &self.fetch_gen.aurora_flying) else { return; };
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || {
                regenschirm_core::aurora::fetch(lat, lon, cloud_cover, chrono::Utc::now())
            })
            .await;
            c.fetch_gen.finish(&c.fetch_gen.aurora_flying, generation);
            if c.fetch_gen.aurora.get() != generation { return; }
            match res {
                Ok(Ok(report)) => {
                    crate::cache::save("aurora", lat, lon, &report);
                    {
                        let mut s = c.state.borrow_mut();
                        s.aurora = Some(report);
                        s.t_aurora = Some(SystemTime::now());
                        s.t_aurora_ok = s.t_aurora;
                    }
                    c.render_current();
                }
                other => {
                    log_fetch("aurora", &other);
                    let mut s = c.state.borrow_mut();
                    let stale = s.t_aurora_ok.and_then(|t| SystemTime::now().duration_since(t).ok())
                        .map(|age| age.as_secs() > 20 * 60)
                        .unwrap_or(false);
                    s.t_aurora = retry_after(AURORA_TTL_SECS);
                    if stale {
                        s.aurora = None;
                        drop(s);
                        c.render_current();
                    }
                }
            }
        });
    }

    fn fetch_climate(&self, force: bool) {
        if !force {
            let s = self.state.borrow();
            if s.climate.is_some() && is_fresh(s.t_climate, CLIMATE_TTL_SECS) {
                return;
            }
        }
        let (lat, lon) = { let s = self.state.borrow(); (s.lat, s.lon) };
        let Some(generation) = self.begin_fetch(&self.fetch_gen.climate, &self.fetch_gen.climate_flying) else { return; };
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || {
                regenschirm_core::climate::load_or_fetch(crate::cache::instance(), lat, lon)
            })
            .await;
            c.fetch_gen.finish(&c.fetch_gen.climate_flying, generation);
            if c.fetch_gen.climate.get() != generation { return; }
            match res {
                Ok(Ok(normals)) => {
                    {
                        let mut s = c.state.borrow_mut();
                        s.climate = Some(normals);
                        s.t_climate = Some(SystemTime::now());
                    }
                    c.render_current();
                }
                other => {
                    log_fetch("climate normals", &other);
                    c.state.borrow_mut().t_climate = retry_after(CLIMATE_TTL_SECS);
                }
            }
        });
    }

    /// Fetch the active provider's text weather report; superseded when the
    /// warning region changes.
    fn fetch_report(&self, supersede: bool) {
        let (lat, lon, state_name) = {
            let s = self.state.borrow();
            (s.lat, s.lon, s.report_state.clone())
        };
        let generation = if supersede {
            self.begin_fetch_supersede(&self.fetch_gen.report, &self.fetch_gen.report_flying)
        } else {
            self.begin_fetch(&self.fetch_gen.report, &self.fetch_gen.report_flying)
        };
        let Some(generation) = generation else { return; };
        self.state.borrow_mut().t_report = Some(SystemTime::now());
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || regenschirm_core::provider::report(lat, lon, state_name.as_deref())).await;
            c.fetch_gen.finish(&c.fetch_gen.report_flying, generation);
            if c.fetch_gen.report.get() != generation { return; }
            match res {
                Ok(Ok(Some(rep))) => {
                    crate::cache::save("report", lat, lon, &rep);
                    {
                        let mut s = c.state.borrow_mut();
                        s.report = Some(rep.clone());
                        s.t_report = Some(SystemTime::now());
                        s.t_report_ok = s.t_report;
                    }
                    c.render_current();
                }
                Ok(Ok(None)) => {
                    {
                        let mut s = c.state.borrow_mut();
                        s.report = None;
                        s.t_report = Some(SystemTime::now());
                        s.t_report_ok = s.t_report;
                    }
                    c.render_current();
                }
                other => {
                    log_fetch("weather report", &other);
                    let mut s = c.state.borrow_mut();
                    let stale = s.t_report_ok.and_then(|t| SystemTime::now().duration_since(t).ok())
                        .map(|age| age.as_secs() > 20 * 60)
                        .unwrap_or(false);
                    s.t_report = retry_after(REPORT_TTL_SECS);
                    if stale && s.report.is_some() {
                        s.report = None;
                        drop(s);
                        c.render_current();
                    }
                }
            }
        });
    }
}
