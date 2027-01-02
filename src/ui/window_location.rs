//! Location resolution, the location popover and saved places for the main
//! window.
//!
//! `Ctx::set_location` is the commit point: it clears per-place state, applies
//! provider capabilities to section visibility, preloads cached responses and
//! starts the fetch round. User-triggered location changes go through
//! `schedule_resolve` (debounced) or `use_my_location`; automatic mode is
//! re-checked periodically from `check_ttl`. `loc_gen` guards async geolocation
//! and reverse-geocoding callbacks so only the newest lookup wins.

use super::window::{Ctx, State};
use super::window_render::set_weather_bg;
use crate::api;
use crate::i18n::tr;
use crate::location;
use crate::settings::Settings;
use crate::storms;
use crate::units::Units;
use crate::warning_map;
use adw::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::SystemTime;

/// Build the header location popover: city search, automatic-location toggle,
/// saved places and the compare action.
pub(super) fn location_popover(
    settings: &Settings,
    state: Rc<RefCell<State>>,
    on_auto: impl Fn() + 'static,
    on_city: impl Fn() + 'static,
    on_compare: impl Fn() + 'static,
) -> gtk::Popover {
    let on_auto = Rc::new(on_auto);
    let on_city: Rc<dyn Fn()> = Rc::new(on_city);
    let on_compare: Rc<dyn Fn()> = Rc::new(on_compare);
    let popover = gtk::Popover::new();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
    content.set_size_request(320, -1);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(12);
    content.set_margin_end(12);

    let entry = gtk::SearchEntry::new();
    entry.set_placeholder_text(Some(&tr("Search city")));
    content.append(&entry);

    let results = gtk::ListBox::new();
    results.set_selection_mode(gtk::SelectionMode::None);
    results.add_css_class("boxed-list");
    results.set_visible(false);
    content.append(&results);

    let auto = gtk::Button::new();
    auto.add_css_class("flat");
    auto.set_halign(gtk::Align::Start);
    let auto_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let auto_check = gtk::Image::from_icon_name("object-select-symbolic");
    auto_check.set_visible(settings.string("location-mode") == "auto");
    let auto_label = gtk::Label::new(Some(&tr("My location")));
    auto_box.append(&auto_check);
    auto_box.append(&auto_label);
    auto.set_child(Some(&auto_box));
    content.append(&auto);

    let saved_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let saved_title = gtk::Label::new(Some(&tr("Saved places")));
    saved_title.set_xalign(0.0);
    saved_title.add_css_class("caption");
    saved_title.add_css_class("dim-label");
    let saved_list = gtk::ListBox::new();
    saved_list.set_selection_mode(gtk::SelectionMode::None);
    saved_list.set_activate_on_single_click(true);
    saved_list.add_css_class("boxed-list");
    saved_box.append(&saved_title);
    saved_box.append(&saved_list);
    let compare_btn = gtk::Button::with_label(&tr("Compare places"));
    compare_btn.add_css_class("flat");
    compare_btn.set_halign(gtk::Align::Start);
    {
        let on_compare = on_compare.clone();
        let popover_for_compare = popover.downgrade();
        compare_btn.connect_clicked(move |_| {
            if let Some(pop) = popover_for_compare.upgrade() {
                pop.popdown();
            }
            on_compare();
        });
    }
    saved_box.append(&compare_btn);
    saved_box.set_visible(false);
    content.append(&saved_box);
    popover.set_child(Some(&content));

    {
        let s = settings.clone();
        let lang = crate::units::lang_code(settings);
        let results = results.clone();
        let popover = popover.downgrade();
        let on_city = Rc::clone(&on_city);
        let search_gen = Rc::new(Cell::new(0));
        entry.connect_activate(move |entry| {
            let query = entry.text().to_string();
            if query.trim().is_empty() { return; }
            let s = s.clone();
            let popover = popover.clone();
            let on_city = on_city.clone();
            super::location_picker::search_into(query, lang, &results, search_gen.clone(), move |p| {
                location::remember_saved(&s, location::SavedLocation {
                    name: p.name.clone(),
                    lat: p.lat,
                    lon: p.lon,
                    alert_filter: None,
                });
                s.set_string("city-name", &p.name);
                s.set_double("city-lat", p.lat);
                s.set_double("city-lon", p.lon);
                s.set_string("location-mode", "city");
                on_city();
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
            });
        });
    }
    {
        let settings = settings.clone();
        let on_city = on_city.clone();
        let popover_for_row = popover.downgrade();
        saved_list.connect_row_activated(move |_, row| {
            let saved = location::parse_saved(&settings.string("saved-locations"));
            if let Some(place) = saved.get(row.index() as usize) {
                settings.set_string("city-name", &place.name);
                settings.set_double("city-lat", place.lat);
                settings.set_double("city-lon", place.lon);
                settings.set_string("location-mode", "city");
                on_city();
                if let Some(popover) = popover_for_row.upgrade() {
                    popover.popdown();
                }
            }
        });
    }
    {
        let popover = popover.downgrade();
        auto.connect_clicked(move |_| {
            on_auto();
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
        });
    }

    let saved_gen = Rc::new(Cell::new(0u64));
    let saved_busy = Rc::new(Cell::new(false));
    let saved_cooldown: Rc<RefCell<HashMap<(i32, i32), SystemTime>>> = Rc::new(RefCell::new(HashMap::new()));
    let refresh_saved: Rc<dyn Fn()> = Rc::new({
        let list = saved_list.clone();
        let container = saved_box.clone();
        let settings = settings.clone();
        let state = state.clone();
        move || {
            let units = state.borrow().units;
            fill_saved(&list, &container, &settings, &units);
        }
    });
    refresh_saved();
    popover.connect_show({
        let refresh_saved = refresh_saved.clone();
        let settings = settings.clone();
        let saved_gen = saved_gen.clone();
        let saved_busy = saved_busy.clone();
        let saved_cooldown = saved_cooldown.clone();
        let state = state.clone();
        let auto_check = auto_check.clone();
        move |pop| {
            auto_check.set_visible(settings.string("location-mode") == "auto");
            refresh_saved();
            if saved_busy.get() {
                return;
            }
            // Fetch stale saved-place weather and alerts on open, sequentially
            // so one keep-alive connection is reused. The cooldown avoids
            // retrying the same place on every popover open; the generation and
            // visibility checks below drop late refreshes.
            let now = SystemTime::now();
            let key_of = |lat: f64, lon: f64| ((lat * 100.0).round() as i32, (lon * 100.0).round() as i32);
            let saved = location::parse_saved(&settings.string("saved-locations"));
            let stale: Vec<(f64, f64)> = {
                let cd = saved_cooldown.borrow();
                saved
                    .into_iter()
                    .filter(|p| {
                        let recently_tried = cd
                            .get(&key_of(p.lat, p.lon))
                            .and_then(|t| now.duration_since(*t).ok())
                            .is_some_and(|age| age.as_secs() < 120);
                        !recently_tried
                            && crate::cache::load::<api::CurrentResponse>("current", p.lat, p.lon, 600).is_none()
                    })
                    .map(|p| (p.lat, p.lon))
                    .collect()
            };
            if stale.is_empty() {
                return;
            }
            {
                let mut cd = saved_cooldown.borrow_mut();
                for &(lat, lon) in &stale {
                    cd.insert(key_of(lat, lon), now);
                }
            }
            saved_busy.set(true);
            let generation = saved_gen.get() + 1;
            saved_gen.set(generation);
            let tz = state.borrow().tz.clone();
            let pop = pop.downgrade();
            let saved_gen = saved_gen.clone();
            let saved_busy = saved_busy.clone();
            let refresh_saved = refresh_saved.clone();
            glib::MainContext::default().spawn_local(async move {
                let updated = gio::spawn_blocking(move || {
                    let mut any = false;
                    // Reuse one keep-alive TLS session sequentially instead of opening 20 sockets at once.
                    for (lat, lon) in stale {
                        if let Ok(cur) = api::current_weather(lat, lon, &tz) {
                            crate::cache::save("current", lat, lon, &cur);
                            any = true;
                        }
                        if regenschirm_core::provider::alerts_cached(
                            crate::cache::instance(), lat, lon, &tz,
                        ).is_ok() {
                            any = true;
                        }
                    }
                    any
                })
                .await
                .unwrap_or(false);
                saved_busy.set(false);
                if updated
                    && saved_gen.get() == generation
                    && pop.upgrade().is_some_and(|pop| pop.is_visible())
                {
                    refresh_saved();
                }
            });
        }
    });
    popover
}

/// Raw stored place for the GNOME Shell widget config so it applies the
/// show-state/show-country preference itself. Empty while an automatic place
/// is still unresolved, so the widget keeps its placeholder instead of
/// freezing a "My location" label.
pub(super) fn widget_place(s: &State) -> String {
    if s.automatic && (!s.place_resolved || s.place.is_empty() || s.place == tr("My location")) {
        return String::new();
    }
    let hint = s.place_state.as_deref().or(s.report_state.as_deref());
    let parts: Vec<&str> = [Some(s.place.as_str()), hint, s.place_country.as_deref()]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    parts.join(", ")
}

/// Rebuilds the saved-place rows from GSettings + cached mini-weather. Remove
/// buttons re-enter this helper so the list always matches storage.
fn fill_saved(list: &gtk::ListBox, container: &gtk::Box, settings: &Settings, units: &Units) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    let saved = location::parse_saved(&settings.string("saved-locations"));
    container.set_visible(!saved.is_empty());

    let mut warning_icons: Vec<(f64, f64, gtk::Image)> = Vec::new();
    for place in saved {
        let row = gtk::ListBoxRow::new();
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        content.set_margin_top(6);
        content.set_margin_bottom(6);
        content.set_margin_start(10);
        content.set_margin_end(6);

        let cached_cur = crate::cache::load::<api::CurrentResponse>("current", place.lat, place.lon, 30 * 60);

        let icon = if let Some((ref cur, _)) = cached_cur {
            gtk::Image::from_icon_name(super::weather_icon(cur.weather.icon.as_deref()))
        } else {
            let img = gtk::Image::from_icon_name("mark-location-symbolic");
            img.add_css_class("dim-label");
            img
        };
        icon.set_pixel_size(18);
        icon.set_valign(gtk::Align::Center);
        content.append(&icon);

        let label = gtk::Label::new(Some(&crate::location::format_place(
            &place.name,
            None,
            None,
            settings.boolean("show-state"),
            settings.boolean("show-country"),
        )));
        label.set_xalign(0.0);
        label.set_hexpand(true);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        content.append(&label);

        let warn_icon = gtk::Image::from_icon_name("warning-symbolic");
        warn_icon.set_pixel_size(14);
        warn_icon.add_css_class("warning");
        warn_icon.set_valign(gtk::Align::Center);
        warn_icon.set_visible(false);
        content.append(&warn_icon);
        warning_icons.push((place.lat, place.lon, warn_icon));

        let selected = settings.string("location-mode") == "city"
            && (settings.double("city-lat") - place.lat).abs() < 0.01
            && (settings.double("city-lon") - place.lon).abs() < 0.01;
        if selected {
            let check = gtk::Image::from_icon_name("object-select-symbolic");
            check.set_pixel_size(14);
            check.set_valign(gtk::Align::Center);
            content.append(&check);
        }

        if let Some(temp) = cached_cur.as_ref().and_then(|(c, _)| c.weather.temperature) {
            let t = gtk::Label::new(Some(&units.temperature(temp)));
            t.add_css_class("caption");
            t.add_css_class("dim-label");
            t.set_valign(gtk::Align::Center);
            content.append(&t);
        }

        let remove = gtk::Button::from_icon_name("window-close-symbolic");
        remove.add_css_class("flat");
        remove.add_css_class("circular");
        remove.set_tooltip_text(Some(&tr("Remove")));
        remove.set_valign(gtk::Align::Center);
        content.append(&remove);
        row.set_child(Some(&content));
        list.append(&row);

        let settings = settings.clone();
        // Weak parents: a strong list/container capture would keep every old
        // row and the whole popover subtree alive via this button.
        let list = list.downgrade();
        let container = container.downgrade();
        let units = *units;
        remove.connect_clicked(move |_| {
            let (Some(list), Some(container)) = (list.upgrade(), container.upgrade()) else {
                return;
            };
            let mut saved = location::parse_saved(&settings.string("saved-locations"));
            location::remove_saved(&mut saved, &place);
            settings.set_string("saved-locations", &location::serialize_saved(&saved));
            fill_saved(&list, &container, &settings, &units);
        });
    }
    if !warning_icons.is_empty() {
        // Warning badges are derived from the alert cache only; the background
        // refresh above is what fills that cache.
        let lookups: Vec<(f64, f64)> = warning_icons.iter().map(|(lat, lon, _)| (*lat, *lon)).collect();
        glib::MainContext::default().spawn_local(async move {
            let statuses = gio::spawn_blocking(move || {
                let now = chrono::Utc::now();
                lookups
                    .into_iter()
                    .map(|(lat, lon)| {
                        regenschirm_core::provider::cached_alerts(
                            crate::cache::instance(), lat, lon, crate::cache::MAX_AGE_SECS,
                        )
                        .is_some_and(|(alerts, _)| {
                            super::alerts::visible_alerts(&alerts, now)
                                .iter()
                                .any(|a| !a.is_cancel)
                        })
                    })
                    .collect::<Vec<bool>>()
            })
            .await
            .unwrap_or_default();
            for ((_, _, icon), warning) in warning_icons.into_iter().zip(statuses) {
                icon.set_visible(warning);
            }
        });
    }
}

impl Ctx {
    /// Debounce location resolves triggered by rapid settings changes (for
    /// example city selection); only the last scheduled resolve wins.
    pub(super) fn schedule_resolve(&self) {
        let generation = self.debounce.get() + 1;
        self.debounce.set(generation);
        let c = self.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(300), move || {
            if c.debounce.get() == generation { c.resolve_location(); }
        });
    }

    pub(super) fn resolve_location(&self) {
        self.locate(false);
    }

    /// Switch to automatic location mode and resolve explicitly so an IP-based
    /// fallback can tell the user how the location was estimated.
    pub(super) fn use_my_location(&self) {
        self.settings.set_string("location-mode", "auto");
        self.city_label.set_text(&tr("Locating…"));
        self.locate(true);
    }

    fn locate(&self, explicit: bool) {
        // Every resolution invalidates older lookups still in flight.
        let generation = self.loc_gen.get() + 1;
        self.loc_gen.set(generation);
        let mode = self.settings.string("location-mode");
        let name = self.settings.string("city-name");
        let lat = self.settings.double("city-lat");
        let lon = self.settings.double("city-lon");
        if mode == "city" {
            if !name.is_empty() || lat != 0.0 || lon != 0.0 {
                let place = if name.is_empty() { tr("My location") } else { name };
                self.set_location(lat, lon, place, false, false);
            } else {
                // Automatic is off but no city was chosen: never fall back to
                // the device location behind the user's back.
                self.clear_location();
                let msg = tr("Location unavailable. Choose a city in the settings.");
                self.toast(&msg);
                self.location_failed(&msg);
                self.open_settings(false);
            }
            return;
        }
        let c = self.clone();
        location::locate_async(move |res| {
            // A newer lookup or a manual city choice has superseded this one.
            if c.loc_gen.get() != generation { return; }
            match res {
                Ok(loc) => {
                    let place = loc.city.unwrap_or_else(|| tr("My location"));
                    c.set_location(loc.lat, loc.lon, place, true, loc.ip);
                    if loc.ip && explicit {
                        c.toast(&tr("Location estimated from your IP address"));
                    }
                }
                Err(e) => {
                    let name = c.settings.string("city-name");
                    let msg = if e.to_lowercase().contains("disabled") {
                        tr("Location services are disabled. Enable them in the system settings or choose a city.")
                    } else {
                        tr("Location unavailable. Choose a city in the settings.")
                    };
                    if !explicit && !name.is_empty() {
                        c.set_location(c.settings.double("city-lat"), c.settings.double("city-lon"), name, false, false);
                        c.toast(&msg);
                    } else {
                        // Keep the place that matches the data still on screen.
                        let (have_location, place, hint, country) = {
                            let s = c.state.borrow();
                            (
                                s.have_location,
                                s.place.clone(),
                                s.place_state.clone().or_else(|| s.report_state.clone()),
                                s.place_country.clone(),
                            )
                        };
                        if have_location {
                            c.set_place(&place, hint.as_deref(), country.as_deref());
                        }
                        c.toast(&msg);
                        if !have_location {
                            c.location_failed(&msg);
                            c.open_settings(false);
                        }
                    }
                }
            }
        });
    }

    pub(super) fn set_place(&self, place: &str, state_hint: Option<&str>, country_hint: Option<&str>) {
        self.city_label
            .set_text(&self.display_place(place, state_hint, country_hint));
    }

    /// Stored place name with the user's state/region/country preference applied.
    pub(super) fn display_place(&self, place: &str, state_hint: Option<&str>, country_hint: Option<&str>) -> String {
        // The automatic placeholder is not a city; appending a state would read
        // "My location, North Rhine-Westphalia".
        let hint = if place == tr("My location") { None } else { state_hint };
        let country = if place == tr("My location") { None } else { country_hint };
        location::format_place(
            place,
            hint,
            country,
            self.settings.boolean("show-state"),
            self.settings.boolean("show-country"),
        )
    }

    /// Provider features for the current place. Before a location is known,
    /// assume the DWD baseline so the initial layout stays stable; afterwards
    /// this gates fetches and map/history visibility.
    pub(super) fn capabilities(&self) -> regenschirm_core::provider::Capabilities {
        let s = self.state.borrow();
        if s.have_location {
            regenschirm_core::provider::capabilities_for(s.lat, s.lon)
        } else {
            regenschirm_core::provider::capabilities(regenschirm_core::provider::ProviderId::Dwd)
        }
    }

    /// Show the location error in every section instead of leaving spinners
    /// running forever; each retry re-resolves the location.
    fn location_failed(&self, msg: &str) {
        let retry = |c: Ctx| move || c.resolve_location();
        for section in [
            &self.current.section, &self.hourly.section, &self.daily.section,
            &self.alerts.section, &self.map.section,
        ] {
            section.error(msg, retry(self.clone()));
        }
    }

    /// Drop everything that belongs to the current location. Bumping all fetch
    /// generations ensures late responses for the old place cannot refill state.
    fn clear_location(&self) {
        self.fetch_gen.invalidate();
        {
            let mut s = self.state.borrow_mut();
            s.have_location = false;
            s.automatic = false;
            s.ip_location = false;
            s.t_location = None;
            s.place = tr("My location");
            s.place_state = None; s.place_country = None;
            s.place_resolved = false; s.used_nominatim = false;
            s.current = None; s.weather = None; s.alerts = None;
            s.air = None; s.uv = None; s.sun = None; s.pressure = None;
            s.pollen = None; s.biowetter = None; s.fire_danger = None; s.flood = None;
            s.avalanche = None; s.aurora = None; s.climate = None;
            s.report = None; s.report_state = None;
            s.rain_nowcast = None; s.rain_samples = None; s.storm_nowcast = None;
            s.t_current = None; s.t_weather = None; s.t_alerts = None; s.t_radar = None;
            s.t_alerts_ok = None; s.alerts_failed = false;
            s.t_radar_ok = None; s.t_storms = None; s.t_storms_ok = None;
            s.t_warning_map = None; s.t_warning_map_ok = None;
            s.t_air = None; s.t_uv = None; s.t_sun = None; s.t_pressure = None;
            s.t_pollen = None; s.t_biowetter = None; s.t_fire_danger = None;
            s.t_flood = None; s.t_avalanche = None; s.t_aurora = None; s.t_climate = None; s.t_report = None;
            s.t_aurora_ok = None; s.t_report_ok = None;
            s.air_error_shown = false; s.sun_error_shown = false;
            s.offline_toast_shown = false;
        }
        self.set_place(&tr("My location"), None, None);
        self.history_btn.set_sensitive(false);
        self.current.set_provider(None);
        self.map.section.root.set_visible(true);
        let units = self.state.borrow().units;
        self.set_rain(None, &units);
        self.current.clear_briefing();
        self.current.clear_tiles();
        if let Some(win) = self.win.upgrade() {
            set_weather_bg(&win, false, None, false);
        }
        self.map.update(Vec::new());
        self.map.update_storms(storms::StormData::default());
        self.map.update_warnings(warning_map::WarningMap::default());
        self.alerts.section.root.set_visible(false);
        self.update_footer();
    }

    /// Commit a resolved location: reset per-place state and widgets, apply
    /// capability-gated visibility, show cached data immediately and start the
    /// fetch round. `automatic` marks a device/IP fix whose place name still
    /// needs reverse geocoding.
    fn set_location(&self, lat: f64, lon: f64, place: String, automatic: bool, ip_location: bool) {
        // Invalidate any location lookup still in flight.
        self.loc_gen.set(self.loc_gen.get() + 1);
        self.clear_location();
        {
            let mut s = self.state.borrow_mut();
            s.lat = lat; s.lon = lon; s.place = place; s.have_location = true;
            s.automatic = automatic;
            s.ip_location = ip_location;
            s.t_location = Some(SystemTime::now());
            s.place_resolved = !automatic;
            s.used_nominatim = !automatic;
            // A long-running app follows a changed system time zone.
            let tz = glib::TimeZone::local().identifier().to_string();
            s.tz = if tz.is_empty() { "Etc/UTC".to_string() } else { tz };
        }
        let caps = regenschirm_core::provider::capabilities_for(lat, lon);
        self.current.set_provider(Some(regenschirm_core::provider::resolve(lat, lon)));
        // Warning-polygons-only places (MeteoAlarm) get their map once the
        // feed delivered polygons; an empty basemap would not be honest.
        let warn_only = caps.warning_map && !caps.radar && !caps.lightning_map && !caps.station;
        self.map.section.root.set_visible(caps.has_map() && !warn_only);
        self.map.set_layers_available(caps.radar, caps.warning_map, caps.storms, caps.map_layers, caps.road_weather, caps.precip_type_radar, caps.wind_particles);
        self.map.set_quota_note(None);
        self.history_btn.set_sensitive(caps.history);
        self.map.set_location(lat, lon);
        self.load_cached(lat, lon);
        // Automatic locations resolve their main place name independently of
        // the weather providers (and Bright Sky alerts).
        self.resolve_place();
        let (raw_place, state_hint, country_hint) = {
            let s = self.state.borrow();
            (
                s.place.clone(),
                s.place_state.clone().or_else(|| s.report_state.clone()),
                s.place_country.clone(),
            )
        };
        self.set_place(&raw_place, state_hint.as_deref(), country_hint.as_deref());
        let widget_raw = { widget_place(&self.state.borrow()) };
        self.sync_widget_config(automatic.then_some((lat, lon, widget_raw.as_str())));
        self.refresh_all_sources();
    }

    /// Resolve the main place name, region and country via Nominatim when the
    /// automatic location has no resolved place yet.
    pub(super) fn resolve_place(&self) {
        let (lat, lon, automatic, have_location, resolved) = {
            let s = self.state.borrow();
            (s.lat, s.lon, s.automatic, s.have_location, s.place_resolved)
        };
        if !have_location || !automatic || resolved {
            return;
        }
        let lang = crate::units::lang_code(&self.settings);
        // Share the current location generation: a new location invalidates the
        // callback, and coordinates are rechecked after the await.
        let generation = self.loc_gen.get();
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || {
                location::reverse_geocode_cached(crate::cache::instance(), lat, lon, lang)
            }).await;
            if c.loc_gen.get() != generation { return; }
            let Ok(Ok(place)) = res else { return; };
            {
                let mut s = c.state.borrow_mut();
                if !s.have_location || !s.automatic || s.lat != lat || s.lon != lon { return; }
                s.place = place.city;
                s.place_state = place.state;
                s.place_country = place.country;
                s.place_resolved = true;
                s.used_nominatim = true;
            }
            let (raw_place, state_hint, country_hint, widget_raw, visible, automatic, lat2, lon2) = {
                let s = c.state.borrow();
                (
                    s.place.clone(),
                    s.place_state.clone().or_else(|| s.report_state.clone()),
                    s.place_country.clone(),
                    widget_place(&s),
                    s.have_location,
                    s.automatic,
                    s.lat,
                    s.lon,
                )
            };
            c.set_place(&raw_place, state_hint.as_deref(), country_hint.as_deref());
            c.update_footer();
            if visible && automatic {
                c.sync_widget_config(Some((lat2, lon2, widget_raw.as_str())));
            }
        });
    }

    pub(super) fn sync_widget_config(&self, last_auto: Option<(f64, f64, &str)>) {
        crate::widget::write_config(&self.settings, last_auto);
    }

    /// Re-resolve the automatic location. With `refresh_if_same`, unchanged
    /// coordinates still refresh all sources (manual refresh); the periodic
    /// check only reloads when the fix moved.
    pub(super) fn recheck_location(&self, refresh_if_same: bool) {
        self.state.borrow_mut().t_location = Some(SystemTime::now());
        let generation = self.loc_gen.get() + 1;
        self.loc_gen.set(generation);
        let c = self.clone();
        location::locate_async(move |res| {
            if c.loc_gen.get() != generation { return; }
            let Ok(loc) = res else {
                if refresh_if_same { c.refresh_all_sources(); }
                return;
            };
            let (have_location, lat, lon) = {
                let s = c.state.borrow();
                (s.have_location, s.lat, s.lon)
            };
            let moved = (loc.lat - lat).abs() > 0.01 || (loc.lon - lon).abs() > 0.01;
            // A tiny move can cross a warning district boundary (for example
            // EMMA regions), which requires reloading warnings and the report.
            let warning_moved = have_location
                && !moved
                && regenschirm_core::provider::warning_region_changed(lat, lon, loc.lat, loc.lon);
            if !have_location || moved || warning_moved {
                let place = loc.city.unwrap_or_else(|| tr("My location"));
                c.set_location(loc.lat, loc.lon, place, true, loc.ip);
            } else if refresh_if_same {
                c.refresh_all_sources();
                c.resolve_place();
            } else {
                c.resolve_place();
            }
        });
    }
}
