//! Settings window: location, language, units, appearance. Writes GSettings;
//! the main window reacts to the changed signals.

use crate::i18n::tr;
use crate::settings::Settings;
use crate::units::Units;
use crate::widget::{self, ExtensionStatus};
use adw::prelude::*;
use std::cell::Cell;
use std::rc::Rc;

pub fn build(
    settings: &Settings,
    parent: &adw::ApplicationWindow,
    on_location: impl Fn() + 'static,
) -> adw::PreferencesDialog {
    let on_location = Rc::new(on_location);
    let win = adw::PreferencesDialog::builder().title(tr("Settings")).build();
    win.set_search_enabled(false);

    let page = adw::PreferencesPage::new();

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
    city.set_text(&settings.string("city-name"));
    city.set_show_apply_button(true);
    loc.add(&city);

    let results = gtk::ListBox::new();
    results.set_selection_mode(gtk::SelectionMode::None);
    results.add_css_class("boxed-list");
    results.set_visible(false);
    loc.add(&results);

    {
        let s = settings.clone();
        // comma marks a German UI, including via the system language.
        let lang = if Units::from_settings(settings).comma { "de" } else { "en" };
        let city_row = city.clone();
        city.connect_apply(move |entry| {
            let query = entry.text().to_string();
            if query.trim().is_empty() { return; }
            let s = s.clone();
            let auto = auto.clone();
            let city = city_row.clone();
            let on_location = on_location.clone();
            crate::ui::location_picker::search_into(query, lang, &results, move |p| {
                crate::location::remember_saved(&s, crate::location::SavedLocation {
                    name: p.name.clone(),
                    lat: p.lat,
                    lon: p.lon,
                });
                s.set_string("city-name", &p.name);
                s.set_double("city-lat", p.lat);
                s.set_double("city-lon", p.lon);
                s.set_string("location-mode", "city");
                auto.set_active(false);
                city.set_text(&p.name);
                on_location();
            });
        });
    }
    page.add(&loc);

    // ---- Language ----
    let lang_group = adw::PreferencesGroup::new();
    lang_group.set_title(&tr("Language"));
    lang_group.set_description(Some(tr("Applies after restart").as_str()));
    lang_group.add(&combo(settings, "language", &tr("Language"),
        &[("System", "system"), ("Deutsch", "de"), ("English", "en")]));
    page.add(&lang_group);

    // ---- Units ----
    let units = adw::PreferencesGroup::new();
    units.set_title(&tr("Units"));
    units.add(&combo(settings, "unit-temperature", &tr("Temperature"), &[("°C", "c"), ("°F", "f"), ("K", "k")]));
    units.add(&combo(settings, "unit-wind", &tr("Wind"),
        &[("km/h", "kmh"), ("m/s", "ms"), ("mph", "mph"), ("kn", "kn"), ("Bft", "bft")]));
    units.add(&combo(settings, "unit-pressure", &tr("Pressure"), &[("hPa", "hpa"), ("mmHg", "mmhg"), ("inHg", "inhg")]));
    units.add(&combo(settings, "unit-precipitation", &tr("Precipitation"), &[("mm", "mm"), ("in", "in")]));
    units.add(&combo(settings, "unit-visibility", &tr("Visibility"), &[("m", "m"), ("km", "km")]));
    page.add(&units);

    // ---- Appearance ----
    let appearance = adw::PreferencesGroup::new();
    appearance.set_title(&tr("Appearance"));
    appearance.add(&combo(settings, "color-scheme", &tr("Color scheme"),
        &[("System", "system"), ("Light", "light"), ("Dark", "dark")]));
    page.add(&appearance);

    // ---- Radar ----
    let radar = adw::PreferencesGroup::new();
    radar.set_title(&tr("Radar"));
    let autoplay = adw::SwitchRow::new();
    autoplay.set_title(&tr("Autoplay"));
    autoplay.set_subtitle(&tr("Start the radar loop automatically"));
    autoplay.set_active(settings.boolean("autoplay"));
    {
        let s = settings.clone();
        autoplay.connect_active_notify(move |r| s.set_boolean("autoplay", r.is_active()));
    }
    radar.add(&autoplay);
    page.add(&radar);

    // ---- Notifications ----
    let notifications = adw::PreferencesGroup::new();
    notifications.set_title(&tr("Notifications"));
    notifications.set_description(Some(
        &tr("Regenschirm checks every 15 minutes while it runs in the background. DWD warnings, radar, thunderstorms and pollen cover Germany only."),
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
    let requesting = Rc::new(Cell::new(false));

    let warnings = notify_switch(
        settings, "notify-warnings",
        &tr("Weather warnings"),
        &tr("Notify me about new DWD warnings"),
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
    notifications.add(&warnings);
    notifications.add(&min_severity);
    notifications.add(&rain);
    notifications.add(&storms);
    notifications.add(&pollen);
    notifications.add(&status_row);
    page.add(&notifications);

    // ---- GNOME Notification Center ----
    page.add(&shell_widget_group(settings));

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
    page.add(&about_group);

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
    page.add(&app_group);

    win.add(&page);
    win
}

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

fn shell_widget_group(settings: &Settings) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title(&tr("GNOME Notification Center"));
    group.set_description(Some(&tr(
        "Replaces the built-in GNOME Weather widget with DWD forecasts, rain radar nowcast and warnings. Works even when Regenschirm is closed.",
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
