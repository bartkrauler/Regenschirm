//! Settings window: location, language, units, appearance. Writes GSettings;
//! the main window reacts to the changed signals.

use crate::i18n::tr;
use crate::location;
use crate::settings::Settings;
use adw::prelude::*;

pub fn build(settings: &Settings, parent: &adw::ApplicationWindow) -> adw::PreferencesWindow {
    let win = adw::PreferencesWindow::builder().title(tr("Settings")).build();
    win.set_transient_for(Some(parent));
    win.set_modal(true);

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
        auto.connect_active_notify(move |r| {
            s.set_string("location-mode", if r.is_active() { "auto" } else { "city" });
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
        let lang = settings.string("language");
        let city_row = city.clone();
        city.connect_apply(move |entry| {
            let query = entry.text().to_string();
            if query.trim().is_empty() { return; }
            let lang = if lang == "de" { "de" } else { "en" };
            let results = results.clone();
            let s = s.clone();
            let auto = auto.clone();
            let city = city_row.clone();
            glib::MainContext::default().spawn_local(async move {
                let res = gio::spawn_blocking(move || location::search_city(&query, lang)).await;
                let places = match res { Ok(Ok(p)) => p, _ => Vec::new() };
                while let Some(c) = results.first_child() { results.remove(&c); }
                if places.is_empty() {
                    let row = adw::ActionRow::new();
                    row.set_title(&tr("No results"));
                    results.append(&row);
                }
                for p in places {
                    let row = adw::ActionRow::new();
                    row.set_title(&p.name);
                    row.set_subtitle(&format!("{:.3}, {:.3}", p.lat, p.lon));
                    row.set_activatable(true);
                    let s = s.clone();
                    let auto = auto.clone();
                    let city = city.clone();
                    row.connect_activated(move |_| {
                        s.set_string("city-name", &p.name);
                        s.set_double("city-lat", p.lat);
                        s.set_double("city-lon", p.lon);
                        s.set_string("location-mode", "city");
                        auto.set_active(false);
                        city.set_text(&p.name);
                    });
                    results.append(&row);
                }
                results.set_visible(true);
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

    win.add(&page);
    win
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
