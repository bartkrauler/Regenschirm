//! Settings window: location, language, units, appearance, tiles and
//! notifications. Widgets write GSettings directly; the main window listens to
//! `Settings::raw().connect_changed` and reacts to changed keys, so this module
//! never touches the dashboard state.
//!
//! A few settings affect fetching (location, short outlook) and therefore call
//! the callbacks passed into `build`; the dialog itself stays UI-only.

use crate::i18n::tr;
use crate::settings::Settings;
use crate::widget::{self, ExtensionStatus};
use adw::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use super::details::MetricKind;

type TileControls = Rc<RefCell<Vec<(MetricKind, gtk::Switch, gtk::ToggleButton)>>>;

/// Build the settings dialog. `tiles_first` opens the Tiles page (Customize
/// button), `horizon_short` shows the outlook-extension switch, and
/// `on_location` / `on_horizon` trigger reloads in the main window.
pub fn build(
    settings: &Settings,
    parent: &adw::ApplicationWindow,
    tiles_first: bool,
    horizon_short: bool,
    on_location: impl Fn() + 'static,
    on_horizon: impl Fn() + 'static,
) -> adw::PreferencesDialog {
    let on_location = Rc::new(on_location);
    let on_horizon = Rc::new(on_horizon);
    let win = adw::PreferencesDialog::builder().title(tr("Settings")).build();
    win.set_search_enabled(false);

    let general = adw::PreferencesPage::new();
    general.set_title(&tr("General"));
    general.set_icon_name(Some("preferences-system-symbolic"));

    let tiles = tiles_page(settings);

    let notify_page = adw::PreferencesPage::new();
    notify_page.set_title(&tr("Notifications"));
    notify_page.set_icon_name(Some("preferences-system-notifications-symbolic"));

    // ---- Location ----
    let loc = adw::PreferencesGroup::new();
    loc.set_title(&tr("Location"));

    let auto = adw::SwitchRow::new();
    auto.set_title(&tr("Automatic"));
    auto.set_subtitle(&tr("Use the device location"));
    auto.set_active(settings.string("location-mode") == "auto");
    {
        let s = settings.clone();
        let on_location = on_location.clone();
        auto.connect_active_notify(move |r| {
            s.set_string("location-mode", if r.is_active() { "auto" } else { "city" });
            on_location();
        });
    }
    loc.add(&auto);

    let city = adw::EntryRow::new();
    city.set_title(&tr("City"));
    city.set_text(&crate::location::format_place(
        &settings.string("city-name"),
        None,
        None,
        settings.boolean("show-state"),
        settings.boolean("show-country"),
    ));
    city.set_show_apply_button(true);
    loc.add(&city);

    let refresh_city_entry: Rc<dyn Fn(&str)> = Rc::new({
        let s = settings.clone();
        let city_row = city.clone();
        move |raw: &str| {
            // Only rewrite the entry when it still shows the stored city, so a
            // half-typed search is never replaced.
            let shown = city_row.text().to_string();
            let shown_same = |state: bool, country: bool| {
                shown == crate::location::format_place(raw, None, None, state, country)
            };
            let matches = !raw.is_empty()
                && (shown == raw
                    || shown_same(true, true)
                    || shown_same(true, false)
                    || shown_same(false, true)
                    || shown_same(false, false));
            if matches {
                city_row.set_text(&crate::location::format_place(
                    raw,
                    None,
                    None,
                    s.boolean("show-state"),
                    s.boolean("show-country"),
                ));
            }
        }
    });

    let show_state = adw::SwitchRow::new();
    show_state.set_title(&tr("Show state or region"));
    show_state.set_subtitle(&tr("Append the state, province or region to the city name"));
    show_state.set_active(settings.boolean("show-state"));
    {
        let s = settings.clone();
        let refresh_city_entry = refresh_city_entry.clone();
        show_state.connect_active_notify(move |r| {
            s.set_boolean("show-state", r.is_active());
            refresh_city_entry(&s.string("city-name"));
        });
    }
    let show_country = adw::SwitchRow::new();
    show_country.set_title(&tr("Show country"));
    show_country.set_subtitle(&tr("Append the country to the city name"));
    show_country.set_active(settings.boolean("show-country"));
    {
        let s = settings.clone();
        let refresh_city_entry = refresh_city_entry.clone();
        show_country.connect_active_notify(move |r| {
            s.set_boolean("show-country", r.is_active());
            refresh_city_entry(&s.string("city-name"));
        });
    }
    let results = gtk::ListBox::new();
    results.set_selection_mode(gtk::SelectionMode::None);
    results.add_css_class("boxed-list");
    results.set_visible(false);
    loc.add(&results);

    loc.add(&show_state);
    loc.add(&show_country);

    {
        let s = settings.clone();
        let lang = crate::units::lang_code(settings);
        let city_row = city.clone();
        let on_location = on_location.clone();
        let search_gen = Rc::new(Cell::new(0));
        city.connect_apply(move |entry| {
            let query = entry.text().to_string();
            if query.trim().is_empty() { return; }
            let s = s.clone();
            let auto = auto.clone();
            let city = city_row.clone();
            let on_location = on_location.clone();
            crate::ui::location_picker::search_into(query, lang, &results, search_gen.clone(), move |p| {
                crate::location::remember_saved(&s, crate::location::SavedLocation {
                    name: p.name.clone(),
                    lat: p.lat,
                    lon: p.lon,
                    alert_filter: None,
                });
                s.set_string("city-name", &p.name);
                s.set_double("city-lat", p.lat);
                s.set_double("city-lon", p.lon);
                s.set_string("location-mode", "city");
                auto.set_active(false);
                city.set_text(&crate::location::format_place(
                    &p.name,
                    None,
                    None,
                    s.boolean("show-state"),
                    s.boolean("show-country"),
                ));
                on_location();
            });
        });
    }
    general.add(&loc);

    // ---- Language ----
    let lang_group = adw::PreferencesGroup::new();
    lang_group.set_title(&tr("Language"));
    lang_group.set_description(Some(tr("Applies after restart").as_str()));
    lang_group.add(&combo(settings, "language", &tr("Language"),
        &[("System", "system"), ("Deutsch", "de"), ("English", "en"), ("Español", "es"), ("Français", "fr"), ("Svenska", "sv"), ("Norsk", "nb"), ("Dansk", "da"), ("Suomi", "fi"), ("Polski", "pl")]));
    general.add(&lang_group);

    // ---- Units ----
    let units = adw::PreferencesGroup::new();
    units.set_title(&tr("Units"));
    units.add(&combo(settings, "unit-temperature", &tr("Temperature"), &[("°C", "c"), ("°F", "f"), ("K", "k")]));
    units.add(&combo(settings, "unit-wind", &tr("Wind"),
        &[("km/h", "kmh"), ("m/s", "ms"), ("mph", "mph"), ("kn", "kn"), ("Bft", "bft")]));
    units.add(&combo(settings, "unit-pressure", &tr("Pressure"), &[("hPa", "hpa"), ("mmHg", "mmhg"), ("inHg", "inhg")]));
    units.add(&combo(settings, "unit-precipitation", &tr("Precipitation"), &[("mm", "mm"), ("in", "in")]));
    units.add(&combo(settings, "unit-visibility", &tr("Visibility"), &[("m", "m"), ("km", "km")]));
    general.add(&units);

    // ---- Appearance ----
    let appearance = adw::PreferencesGroup::new();
    appearance.set_title(&tr("Appearance"));
    appearance.add(&combo(settings, "color-scheme", &tr("Color scheme"),
        &[("System", "system"), ("Light", "light"), ("Dark", "dark")]));
    let weather_bg = adw::SwitchRow::new();
    weather_bg.set_title(&tr("Weather background"));
    weather_bg.set_subtitle(&tr("Tint the window to match the current weather"));
    weather_bg.set_active(settings.boolean("weather-background"));
    {
        let s = settings.clone();
        weather_bg.connect_active_notify(move |r| s.set_boolean("weather-background", r.is_active()));
    }
    appearance.add(&weather_bg);
    general.add(&appearance);

    // ---- Outlook (only for short national horizons: Austria, Denmark, Greenland) ----
    if horizon_short {
        let outlook = adw::PreferencesGroup::new();
        outlook.set_title(&tr("Outlook"));
        let extend = adw::SwitchRow::new();
        extend.set_title(&tr("Extend short outlooks"));
        extend.set_subtitle(&tr("Fill days 4–10 from Open-Meteo where the national horizon is short"));
        extend.set_active(settings.boolean("horizon-extend"));
        {
            let s = settings.clone();
            let on_horizon = on_horizon.clone();
            extend.connect_active_notify(move |r| {
                s.set_boolean("horizon-extend", r.is_active());
                on_horizon();
            });
        }
        outlook.add(&extend);
        general.add(&outlook);
    }

    // ---- Forecast display (opt-in ensemble band) ----
    {
        let forecast = adw::PreferencesGroup::new();
        forecast.set_title(&tr("Forecast"));
        let confidence = adw::SwitchRow::new();
        confidence.set_title(&tr("Confidence band"));
        confidence.set_subtitle(&tr(
            "Show the 10–90 % ensemble temperature range in the 48-hour chart",
        ));
        confidence.set_active(settings.boolean("confidence-band"));
        {
            let s = settings.clone();
            confidence.connect_active_notify(move |r| {
                s.set_boolean("confidence-band", r.is_active());
            });
        }
        forecast.add(&confidence);
        general.add(&forecast);
    }

    // ---- Radar ----
    let radar = adw::PreferencesGroup::new();
    radar.set_title(&tr("Radar"));
    radar.set_description(Some(
        &tr("Larger area = slower download. Small is fastest and kindest to the providers."),
    ));
    let coverage = combo(settings, "radar-coverage", &tr("Radar coverage"), &[
        ("Small (100 km)", "100km"),
        ("Medium (150 km)", "150km"),
        ("Large (200 km)", "200km"),
        ("Maximum (500 km)", "500km"),
    ]);
    // Releases before 1.4.2 stored "germany"; show it as the 500 km tier.
    if settings.string("radar-coverage") == "germany" {
        coverage.set_selected(3);
    }
    radar.add(&coverage);
    let autoplay = adw::SwitchRow::new();
    autoplay.set_title(&tr("Autoplay"));
    autoplay.set_subtitle(&tr("Start the radar loop automatically"));
    autoplay.set_active(settings.boolean("autoplay"));
    {
        let s = settings.clone();
        autoplay.connect_active_notify(move |r| s.set_boolean("autoplay", r.is_active()));
    }
    radar.add(&autoplay);
    general.add(&radar);

    // ---- Notifications ----
    let notifications = adw::PreferencesGroup::new();
    notifications.set_title(&tr("Notifications"));
    notifications.set_description(Some(
        &tr("Regenschirm checks every 15 minutes while it runs in the background. Warnings, radar, thunderstorms, aurora and pollen depend on the national service covering your location."),
    ));

    let status_row = adw::ActionRow::new();
    status_row.set_title(&tr("Background checks"));
    status_row.set_activatable(false);
    let update_status: Rc<dyn Fn()> = Rc::new({
        let settings = settings.clone();
        let row = status_row.clone();
        move || {
            row.set_subtitle(&tr(if !settings.notifications_enabled() {
                "Off"
            } else if settings.boolean("background-granted") {
                "Active"
            } else {
                "Only while the app is open"
            }));
        }
    });
    update_status();
    // Coalesce overlapping background-permission requests across switches.
    let requesting = Rc::new(Cell::new(false));

    let warnings = notify_switch(
        settings, "notify-warnings",
        &tr("Weather warnings"),
        &tr("Notify me about new weather warnings"),
        &status_row, &update_status, &requesting,
    );
    let min_severity = combo(
        settings,
        "notify-warning-min-severity",
        &tr("Minimum warning level"),
        &[
            ("All (Minor and above)", "minor"),
            ("Moderate and above", "moderate"),
            ("Severe and above", "severe"),
            ("Extreme only", "extreme"),
        ],
    );
    min_severity.set_sensitive(warnings.is_active());
    {
        let min_row = min_severity.clone();
        warnings.connect_active_notify(move |r| min_row.set_sensitive(r.is_active()));
    }
    let saved_places = notify_switch(
        settings, "notify-saved-places",
        &tr("Saved places"),
        &tr("Also notify me about warnings at saved places"),
        &status_row, &update_status, &requesting,
    );
    saved_places.set_sensitive(warnings.is_active());
    {
        let saved_row = saved_places.clone();
        warnings.connect_active_notify(move |r| saved_row.set_sensitive(r.is_active()));
    }
    let rain = notify_switch(
        settings, "notify-rain",
        &tr("Rain in the next hour"),
        &tr("Notify me when rain is expected within the next hour"),
        &status_row, &update_status, &requesting,
    );
    let storms = notify_switch(
        settings, "notify-storms",
        &tr("Thunderstorm nearby"),
        &tr("Notify me when a thunderstorm is active or approaching within an hour"),
        &status_row, &update_status, &requesting,
    );
    let pollen = notify_switch(
        settings, "notify-pollen",
        &tr("High pollen load"),
        &tr("Notify me in the morning when pollen load is high"),
        &status_row, &update_status, &requesting,
    );
    let aurora = notify_switch(
        settings, "notify-aurora",
        &tr("Aurora"),
        &tr("Notify me when aurora may be visible"),
        &status_row, &update_status, &requesting,
    );
    notifications.add(&warnings);
    notifications.add(&min_severity);
    notifications.add(&saved_places);
    notifications.add(&rain);
    notifications.add(&storms);
    notifications.add(&pollen);
    notifications.add(&aurora);
    notifications.add(&status_row);
    notify_page.add(&notifications);

    notify_page.add(&saved_place_filters_group(settings, &win, &warnings));

    // ---- GNOME Notification Center ----
    notify_page.add(&shell_widget_group(settings));

    // ---- About ----
    let about_group = adw::PreferencesGroup::new();
    let about_row = adw::ActionRow::new();
    about_row.set_title(&tr("About Regenschirm"));
    about_row.set_subtitle(&format!("Version {}", env!("CARGO_PKG_VERSION")));
    about_row.set_activatable(true);
    let app_icon = gtk::Image::from_icon_name(crate::settings::APP_ID);
    app_icon.set_pixel_size(32);
    about_row.add_prefix(&app_icon);
    about_row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    {
        let parent = win.clone();
        about_row.connect_activated(move |_| {
            crate::ui::about::build().present(Some(&parent));
        });
    }
    about_group.add(&about_row);
    general.add(&about_group);

    // ---- Quit ----
    let app_group = adw::PreferencesGroup::new();
    let quit_row = adw::ActionRow::new();
    quit_row.set_title(&tr("Quit Regenschirm"));
    quit_row.set_activatable(true);
    quit_row.add_prefix(&gtk::Image::from_icon_name("application-exit-symbolic"));
    {
        let app = parent.application();
        quit_row.connect_activated(move |_| {
            if let Some(app) = app.clone() { app.quit(); }
        });
    }
    app_group.add(&quit_row);
    general.add(&app_group);

    win.add(&general);
    win.add(&tiles);
    win.add(&notify_page);
    if tiles_first {
        win.set_visible_page(&tiles);
    }
    win
}

fn tiles_page(settings: &Settings) -> adw::PreferencesPage {
    const GROUPS: [(&str, &[MetricKind]); 4] = [
        ("Weather", &[
            MetricKind::Wind,
            MetricKind::Humidity,
            MetricKind::Pressure,
            MetricKind::Visibility,
            MetricKind::CloudCover,
            MetricKind::Precipitation,
            MetricKind::Sunshine,
        ]),
        ("Sun and moon", &[
            MetricKind::Sun,
            MetricKind::Moon,
        ]),
        ("Air quality", &[
            MetricKind::AirQuality,
            MetricKind::UvIndex,
        ]),
        ("Health and hazards", &[
            MetricKind::Pollen,
            MetricKind::Biowetter,
            MetricKind::FireDanger,
            MetricKind::Flood,
            MetricKind::Aurora,
            MetricKind::Avalanche,
        ]),
    ];

    let page = adw::PreferencesPage::new();
    page.set_title(&tr("Tiles"));
    page.set_icon_name(Some("view-grid-symbolic"));

    let controls: TileControls = Rc::new(RefCell::new(Vec::new()));
    // Programmatic writes (Reset) must not re-enter the handlers below.
    let syncing = Rc::new(Cell::new(false));
    let hidden = settings.strv("hidden-tiles");
    let pinned = settings.strv("pinned-tiles");

    for (title, kinds) in GROUPS {
        let group = adw::PreferencesGroup::new();
        group.set_title(&tr(title));
        for kind in kinds {
            let key = kind.as_key().to_string();

            let row = adw::ActionRow::builder().use_markup(false).build();
            row.set_title(&kind.title());
            if let Some(note) = kind.note() {
                row.set_subtitle(&note);
            }
            row.add_prefix(&gtk::Image::from_icon_name(kind.icon()));

            let pin = gtk::ToggleButton::new();
            pin.set_icon_name("view-pin-symbolic");
            pin.add_css_class("flat");
            pin.set_valign(gtk::Align::Center);
            pin.set_tooltip_text(Some(&tr("Pin to the top")));
            pin.update_property(&[gtk::accessible::Property::Label(&tr("Pin to the top"))]);

            let show = gtk::Switch::new();
            show.set_valign(gtk::Align::Center);
            show.set_tooltip_text(Some(&tr("Show on the dashboard")));
            show.update_property(&[gtk::accessible::Property::Label(&tr("Show on the dashboard"))]);

            let suffix = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            suffix.append(&pin);
            suffix.append(&show);
            row.add_suffix(&suffix);
            group.add(&row);

            let visible = !hidden.iter().any(|k| k == &key);
            let is_pinned = pinned.iter().any(|k| k == &key);
            show.set_active(visible);
            pin.set_active(is_pinned);
            pin.set_sensitive(visible);
            if is_pinned {
                pin.add_css_class("suggested-action");
            }

            show.connect_active_notify({
                let s = settings.clone();
                let key = key.clone();
                let pin = pin.clone();
                // Weak: the switch belongs to the row and the controls hold the
                // switch, so a strong capture would leak the whole dialog page.
                let controls = Rc::downgrade(&controls);
                let syncing = syncing.clone();
                move |sw| {
                    if syncing.get() {
                        return;
                    }
                    let on = sw.is_active();
                    pin.set_sensitive(on);
                    let mut app = s.app_settings();
                    let hidden_now = app.hidden_tiles.iter().any(|k| k == key.as_str());
                    // Absolute from the switch, so a dialog left stale by an
                    // import applies what the user sees instead of inverting it.
                    if on == hidden_now {
                        app.toggle_tile_visibility(&key);
                        s.set_strv("hidden-tiles", &app.hidden_tiles);
                        // Hiding also unpins; persist that and reflect it without
                        // re-entering the pin handler (which would pin it back).
                        s.set_strv("pinned-tiles", &app.pinned_tiles);
                    }
                    if let Some(controls) = controls.upgrade() {
                        syncing.set(true);
                        sync_pins(&controls, &app.pinned_tiles);
                        syncing.set(false);
                    }
                }
            });
            pin.connect_toggled({
                let s = settings.clone();
                let key = key.clone();
                let controls = Rc::downgrade(&controls);
                let syncing = syncing.clone();
                move |p| {
                    if syncing.get() {
                        return;
                    }
                    if p.is_active() {
                        p.add_css_class("suggested-action");
                    } else {
                        p.remove_css_class("suggested-action");
                    }
                    let mut app = s.app_settings();
                    let pinned_now = app.pinned_tiles.iter().any(|k| k == key.as_str());
                    if p.is_active() != pinned_now {
                        app.toggle_tile_pin(&key);
                        s.set_strv("pinned-tiles", &app.pinned_tiles);
                    }
                    // A fifth pin evicts the oldest; syncing those buttons must
                    // not trigger their handlers again (endless recursion).
                    if let Some(controls) = controls.upgrade() {
                        syncing.set(true);
                        sync_pins(&controls, &app.pinned_tiles);
                        syncing.set(false);
                    }
                }
            });

            controls.borrow_mut().push((*kind, show, pin));
        }
        page.add(&group);
    }

    let intro = adw::PreferencesGroup::new();
    intro.set_description(Some(&tr(
        "Pinned favourites appear at the top of the current weather card. Up to four fit; a fifth replaces the oldest.",
    )));
    let reset = adw::ActionRow::new();
    reset.set_title(&tr("Reset to defaults"));
    reset.set_activatable(true);
    reset.add_prefix(&gtk::Image::from_icon_name("edit-undo-symbolic"));
    reset.connect_activated({
        let s = settings.clone();
        let controls = controls.clone();
        let syncing = syncing.clone();
        move |_| {
            syncing.set(true);
            let mut app = s.app_settings();
            app.reset_tiles();
            s.set_strv("hidden-tiles", &app.hidden_tiles);
            s.set_strv("pinned-tiles", &app.pinned_tiles);
            let pinned = s.strv("pinned-tiles");
            for (kind, show, pin) in controls.borrow().iter() {
                show.set_active(true);
                let on = pinned.iter().any(|k| k == kind.as_key());
                pin.set_active(on);
                pin.set_sensitive(true);
                if on {
                    pin.add_css_class("suggested-action");
                } else {
                    pin.remove_css_class("suggested-action");
                }
            }
            syncing.set(false);
        }
    });
    intro.add(&reset);
    page.add(&intro);

    page
}

fn sync_pins(controls: &TileControls, pinned: &[String]) {
    for (kind, _, pin) in controls.borrow().iter() {
        let on = pinned.iter().any(|key| key == kind.as_key());
        if pin.is_active() != on {
            pin.set_active(on);
        }
        if on {
            pin.add_css_class("suggested-action");
        } else {
            pin.remove_css_class("suggested-action");
        }
    }
}

/// Build a notification switch row; enabling it writes GSettings and lazily
/// asks for background permission through `ensure_background`.
fn notify_switch(
    settings: &Settings,
    key: &str,
    title: &str,
    subtitle: &str,
    status_row: &adw::ActionRow,
    update_status: &Rc<dyn Fn()>,
    requesting: &Rc<Cell<bool>>,
) -> adw::SwitchRow {
    let row = adw::SwitchRow::new();
    row.set_title(title);
    row.set_subtitle(subtitle);
    row.set_active(settings.boolean(key));
    let s = settings.clone();
    let key = key.to_string();
    let status_row = status_row.clone();
    let update = update_status.clone();
    let requesting = requesting.clone();
    row.connect_active_notify(move |r| {
        s.set_boolean(&key, r.is_active());
        update();
        if r.is_active() {
            ensure_background(&s, &status_row, &update, &requesting);
        }
    });
    row
}

/// Optional per-saved-place warning filters (category × minimum severity).
/// Absent overrides inherit the global `notify-warning-min-severity` setting.
fn saved_place_filters_group(
    settings: &Settings,
    win: &adw::PreferencesDialog,
    warnings: &adw::SwitchRow,
) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title(&tr("Saved place warning filters"));
    group.set_description(Some(&tr(
        "Override the minimum warning level or mute individual categories per saved place.",
    )));

    const CHOICES: [(&str, Option<&str>); 6] = [
        ("Default", None),
        ("Off", Some("off")),
        ("All (Minor and above)", Some("minor")),
        ("Moderate and above", Some("moderate")),
        ("Severe and above", Some("severe")),
        ("Extreme only", Some("extreme")),
    ];

    let rows: Rc<RefCell<Vec<adw::ExpanderRow>>> = Rc::new(RefCell::new(Vec::new()));
    let updating = Rc::new(Cell::new(false));
    let choice_labels: Rc<Vec<String>> = Rc::new(CHOICES.iter().map(|(l, _)| tr(l)).collect());

    let rebuild = {
        let group = group.clone();
        let settings = settings.clone();
        let rows = rows.clone();
        let updating = updating.clone();
        let choice_labels = choice_labels.clone();
        move || {
            for row in rows.borrow_mut().drain(..) {
                group.remove(&row);
            }
            let places = crate::location::parse_saved(&settings.string("saved-locations"));
            group.set_visible(!places.is_empty());
            if places.is_empty() {
                return;
            }
            let show_state = settings.boolean("show-state");
            let show_country = settings.boolean("show-country");
            let refs: Vec<&str> = choice_labels.iter().map(String::as_str).collect();
            for place in places {
                let expander = adw::ExpanderRow::builder().use_markup(false).build();
                let label = crate::location::format_place(&place.name, None, None, show_state, show_country);
                expander.set_title(&label);
                for cat in regenschirm_core::alerts::AlertCategory::ALL {
                    let model = gtk::StringList::new(&refs);
                    let row = adw::ComboRow::new();
                    row.set_title(&cat.label());
                    row.set_model(Some(&model));

                    let current = place
                        .alert_filter
                        .as_ref()
                        .and_then(|m| m.get(cat.as_key()))
                        .map(String::as_str);
                    let idx = CHOICES
                        .iter()
                        .position(|(_, v)| *v == current)
                        .unwrap_or(0);
                    row.set_selected(idx as u32);

                    let s = settings.clone();
                    let updating = updating.clone();
                    let lat = place.lat;
                    let lon = place.lon;
                    let key = cat.as_key();
                    row.connect_selected_notify(move |r| {
                        let selected = CHOICES.get(r.selected() as usize).and_then(|(_, v)| *v);
                        let mut list = crate::location::parse_saved(&s.string("saved-locations"));
                        if regenschirm_core::location::set_saved_alert_filter(&mut list, lat, lon, key, selected) {
                            updating.set(true);
                            s.set_string(
                                "saved-locations",
                                &regenschirm_core::location::serialize_saved(&list),
                            );
                            updating.set(false);
                        }
                    });
                    expander.add_row(&row);
                }
                group.add(&expander);
                rows.borrow_mut().push(expander);
            }
        }
    };
    rebuild();
    let changed_id = RefCell::new(Some(settings.raw().connect_changed(
        Some("saved-locations"),
        {
            let updating = updating.clone();
            move |_, _| {
                if !updating.get() {
                    rebuild();
                }
            }
        },
    )));
    {
        let settings = settings.clone();
        win.connect_closed(move |_| {
            if let Some(id) = changed_id.borrow_mut().take() {
                settings.raw().disconnect(id);
            }
        });
    }

    group.set_sensitive(warnings.is_active());
    let g = group.clone();
    warnings.connect_active_notify(move |r| g.set_sensitive(r.is_active()));
    group
}

/// Request background-run permission once when a notification switch turns on;
/// the result is stored in `background-granted` for the status row and
/// hide-on-close behaviour.
fn ensure_background(
    settings: &Settings,
    status_row: &adw::ActionRow,
    update_status: &Rc<dyn Fn()>,
    requesting: &Rc<Cell<bool>>,
) {
    if settings.boolean("background-granted") || requesting.get() { return; }
    requesting.set(true);
    status_row.set_subtitle(&tr("Enabling…"));
    let reason = tr("Check for weather warnings and rain in the background");

    let settings = settings.clone();
    let update = update_status.clone();
    let requesting = requesting.clone();
    glib::MainContext::default().spawn_local(async move {
        let granted = gio::spawn_blocking(move || crate::background::request_permission(reason))
            .await
            .ok()
            .flatten()
            .unwrap_or(false);
        settings.set_boolean("background-granted", granted);
        requesting.set(false);
        update();
    });
}

/// Bind a ComboRow to a GSettings string key, showing translated labels and
/// storing the stable option keys.
fn combo(settings: &Settings, key: &str, title: &str, opts: &[(&str, &str)]) -> adw::ComboRow {
    let row = adw::ComboRow::new();
    row.set_title(title);
    let labels: Vec<String> = opts.iter().map(|(l, _)| tr(l)).collect();
    let refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
    row.set_model(Some(&gtk::StringList::new(&refs)));
    let cur = settings.string(key);
    if let Some(pos) = opts.iter().position(|(_, k)| *k == cur) {
        row.set_selected(pos as u32);
    }
    let s = settings.clone();
    let key = key.to_string();
    let keys: Vec<String> = opts.iter().map(|(_, k)| k.to_string()).collect();
    row.connect_selected_notify(move |r| {
        if let Some(k) = keys.get(r.selected() as usize) { s.set_string(&key, k); }
    });
    row
}

/// GNOME Shell notification-center integration: installs or removes the
/// extension via blocking helpers on worker threads. `op_gen` drops results
/// from superseded toggle operations.
fn shell_widget_group(settings: &Settings) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title(&tr("GNOME Notification Center"));
    group.set_description(Some(&tr(
        "Replaces the built-in GNOME Weather widget with weather forecasts, rain radar nowcast and warnings. Works even when Regenschirm is closed.",
    )));

    let toggle = adw::SwitchRow::new();
    toggle.set_title(&tr("Replace GNOME Weather widget"));
    toggle.set_subtitle(&tr("Show Regenschirm in the GNOME notification center"));
    toggle.set_active(settings.boolean("shell-widget"));

    let status_row = adw::ActionRow::new();
    status_row.set_title(&tr("Status"));
    status_row.set_activatable(false);
    let enabled = settings.boolean("shell-widget");
    let pending = settings.boolean("shell-widget-pending-enable");
    status_row.set_subtitle(&tr(if !enabled {
        "Off"
    } else if pending {
        "Log out and back in to activate"
    } else {
        "Active"
    }));

    let op_gen = Rc::new(Cell::new(0u64));
    // Guards the failed-install revert so it does not re-enter the handler and clobber the error.
    let reverting = Rc::new(Cell::new(false));

    // Initial live check against GNOME Shell.
    {
        let toggle = toggle.clone();
        let status_row = status_row.clone();
        let settings = settings.clone();
        let op_gen = op_gen.clone();
        let generation = op_gen.get();
        glib::MainContext::default().spawn_local(async move {
            let status = gio::spawn_blocking(widget::query_status)
                .await
                .unwrap_or(ExtensionStatus::Unavailable);
            if op_gen.get() != generation { return; }
            let enabled = settings.boolean("shell-widget");
            let pending = settings.boolean("shell-widget-pending-enable");
            if status == ExtensionStatus::Unavailable && !enabled {
                toggle.set_sensitive(false);
            }
            let status = if enabled && pending && status == ExtensionStatus::Inactive {
                ExtensionStatus::NeedsRelogin
            } else {
                status
            };
            status_row.set_subtitle(&widget_status_text(enabled, &status));
        });
    }

    {
        let settings = settings.clone();
        let status_row = status_row.clone();
        let op_gen = op_gen.clone();
        let reverting = reverting.clone();
        toggle.connect_active_notify(move |r| {
            if reverting.get() { return; }
            let active = r.is_active();
            let generation = op_gen.get() + 1;
            op_gen.set(generation);
            settings.set_boolean("shell-widget", active);
            r.set_sensitive(false);

            if active {
                widget::write_config(&settings, None);
                status_row.set_subtitle(&tr("Enabling…"));
                let toggle = r.clone();
                let settings = settings.clone();
                let status_row = status_row.clone();
                let op_gen = op_gen.clone();
                let reverting = reverting.clone();
                glib::MainContext::default().spawn_local(async move {
                    let res = gio::spawn_blocking(widget::enable_extension_blocking)
                        .await
                        .unwrap_or_else(|_| Err("worker failed".into()));
                    if op_gen.get() != generation { return; }
                    toggle.set_sensitive(true);
                    match res {
                        Ok(status) => {
                            settings.set_boolean(
                                "shell-widget-pending-enable",
                                status == ExtensionStatus::NeedsRelogin,
                            );
                            status_row.set_subtitle(&widget_status_text(true, &status));
                        }
                        Err(_) => {
                            reverting.set(true);
                            toggle.set_active(false);
                            reverting.set(false);
                            settings.set_boolean("shell-widget", false);
                            status_row.set_subtitle(&tr("Could not install extension"));
                        }
                    }
                });
            } else {
                settings.set_boolean("shell-widget-pending-enable", false);
                status_row.set_subtitle(&tr("Off"));
                let toggle = r.clone();
                let status_row = status_row.clone();
                let op_gen = op_gen.clone();
                glib::MainContext::default().spawn_local(async move {
                    let status = gio::spawn_blocking(widget::disable_extension_blocking)
                        .await
                        .unwrap_or(ExtensionStatus::Unavailable);
                    if op_gen.get() != generation { return; }
                    toggle.set_sensitive(true);
                    status_row.set_subtitle(&widget_status_text(false, &status));
                });
            }
        });
    }

    group.add(&toggle);
    group.add(&status_row);
    group
}

fn widget_status_text(enabled: bool, status: &ExtensionStatus) -> String {
    if !enabled {
        return match status {
            ExtensionStatus::Unavailable => tr("Only available on GNOME Shell"),
            _ => tr("Off"),
        };
    }
    match status {
        ExtensionStatus::Active => tr("Active"),
        ExtensionStatus::NeedsRelogin => tr("Log out and back in to activate"),
        ExtensionStatus::UserExtensionsDisabled => tr("GNOME extensions are disabled"),
        ExtensionStatus::Inactive => tr("Disabled in GNOME Extensions"),
        ExtensionStatus::Unavailable => tr("Only available on GNOME Shell"),
        ExtensionStatus::Error(_) => tr("Extension error"),
    }
}
