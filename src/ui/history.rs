//! "Past weather" dialog: five years of one calendar day, or a single past
//! year, from the active provider's station observations or archive.
//!
//! Opened from the header button once the location has history capability.
//! Date controls debounce reloads and each load carries a generation id so late
//! worker results are dropped after the user changes date or closes the dialog.

use super::section::Section;
use crate::history::{self, HistoryEntry, Summary, YearChoice};
use crate::i18n::{tr, tr_fmt};
use crate::units::Units;
use adw::prelude::*;
use chrono::Datelike;
use std::cell::Cell;
use std::rc::Rc;

const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August",
    "September", "October", "November", "December",
];

#[derive(Clone)]
struct HistoryUi {
    month: adw::ComboRow,
    day: gtk::SpinButton,
    day_adjustment: gtk::Adjustment,
    period: adw::ComboRow,
    first_year: i32,
    section: Section,
    lat: f64,
    lon: f64,
    tz: String,
    units: Units,
    debounce: Rc<Cell<u64>>,
    generation: Rc<Cell<u64>>,
    updating: Rc<Cell<bool>>,
}

impl HistoryUi {
    fn choice(&self) -> YearChoice {
        // Combo index 0 is "Last 5 years"; 1 is the newest single year, counting down.
        match self.period.selected() {
            0 => YearChoice::LastFive,
            selected => YearChoice::Year(self.first_year - (selected as i32 - 1)),
        }
    }

    fn sync_day_range(&self) {
        let days = history::days_in_month(self.month.selected() + 1, self.choice());
        let upper = days as f64;
        if self.day_adjustment.upper() == upper {
            return;
        }
        // Clamp the day without letting programmatic changes trigger a reload.
        self.updating.set(true);
        self.day_adjustment.set_upper(upper);
        if self.day.value() > upper {
            self.day.set_value(upper);
        }
        self.updating.set(false);
    }

    /// Coalesce rapid spin/combo edits into one fetch after a short pause.
    fn schedule(&self) {
        let generation = self.debounce.get() + 1;
        self.debounce.set(generation);
        let c = self.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(350), move || {
            if c.debounce.get() == generation {
                c.load();
            }
        });
    }

    fn load(&self) {
        self.sync_day_range();
        let today = chrono::Local::now().date_naive();
        let dates = history::target_dates(
            self.month.selected() + 1,
            self.day.value() as u32,
            self.choice(),
            today,
        );
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        clear(&self.section.content);

        if dates.is_empty() {
            self.message(&tr("This date is not in the past yet"));
            return;
        }

        self.section.loading();
        let (lat, lon, tz) = (self.lat, self.lon, self.tz.clone());
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || history::fetch_dates(crate::cache::instance(), lat, lon, &tz, &dates)).await;
            if c.generation.get() != generation {
                return;
            }
            let entries = match res {
                Ok(Ok(entries)) => entries,
                Ok(Err(error)) => {
                    eprintln!("regenschirm: historical weather: {error}");
                    let retry = c.clone();
                    c.section.error(&tr("Could not load historical weather"), move || retry.load());
                    return;
                }
                Err(error) => {
                    eprintln!("regenschirm: historical weather task failed: {error:?}");
                    let retry = c.clone();
                    c.section.error(&tr("Could not load historical weather"), move || retry.load());
                    return;
                }
            };
            c.render(&entries);
        });
    }

    fn message(&self, text: &str) {
        let label = gtk::Label::new(Some(text));
        label.add_css_class("dim-label");
        label.set_halign(gtk::Align::Center);
        label.set_wrap(true);
        label.set_margin_top(24);
        label.set_margin_bottom(24);
        self.section.content.append(&label);
        self.section.show();
    }

    fn render(&self, entries: &[HistoryEntry]) {
        clear(&self.section.content);
        if entries.iter().all(|entry| entry.day.is_none()) {
            self.message(&tr("No historical data available for this location"));
            return;
        }
        if matches!(self.choice(), YearChoice::LastFive) {
            if let Some(summary) = Summary::from_entries(entries) {
                self.section.content.append(&summary_list(&summary, &self.units));
            }
        }
        let single_year = matches!(self.choice(), YearChoice::Year(_));
        self.section.content.append(&year_card(entries, &self.units, single_year));

        let source = gtk::Label::new(Some(&source_name(
            self.lat,
            self.lon,
            entries.iter().any(|entry| entry.fallback),
        )));
        source.add_css_class("caption");
        source.add_css_class("dim-label");
        source.set_xalign(0.0);
        self.section.content.append(&source);
        self.section.show();
    }
}

/// Data source of the history view; NWS history is served by the Open-Meteo
/// archive, SMHI and MET Norway do not expose history here.
fn source_name(lat: f64, lon: f64, fallback: bool) -> String {
    regenschirm_core::provider::history_source_label(lat, lon, fallback)
}

pub fn show_dialog(
    parent: &adw::ApplicationWindow,
    lat: f64,
    lon: f64,
    tz: String,
    place: String,
    units: Units,
) {
    let win = adw::PreferencesDialog::builder().title(tr("Past weather")).build();
    win.set_search_enabled(false);
    win.set_content_width(520);
    win.set_content_height(620);
    win.set_size_request(320, 300);

    let page = adw::PreferencesPage::new();
    let today = chrono::Local::now().date_naive();

    let date_group = adw::PreferencesGroup::new();
    date_group.set_title(&tr("Date"));
    date_group.set_description(Some(&glib::markup_escape_text(&place)));

    let month_labels: Vec<String> = MONTHS.iter().map(|month| tr(month)).collect();
    let month_refs: Vec<&str> = month_labels.iter().map(|s| s.as_str()).collect();
    let month = adw::ComboRow::new();
    month.set_title(&tr("Month"));
    month.set_model(Some(&gtk::StringList::new(&month_refs)));
    month.set_selected(today.month() - 1);
    date_group.add(&month);

    let day_adjustment = gtk::Adjustment::new(today.day() as f64, 1.0, 31.0, 1.0, 5.0, 0.0);
    let day = gtk::SpinButton::new(Some(&day_adjustment), 1.0, 0);
    day.set_numeric(true);
    day.set_valign(gtk::Align::Center);
    let day_row = adw::ActionRow::builder().title(tr("Day")).build();
    day_row.add_suffix(&day);
    date_group.add(&day_row);

    let first_year = today.year();
    let mut period_labels = vec![tr("Last 5 years")];
    for year in (history::MIN_YEAR..=first_year).rev() {
        period_labels.push(year.to_string());
    }
    let period_refs: Vec<&str> = period_labels.iter().map(|s| s.as_str()).collect();
    let period = adw::ComboRow::new();
    period.set_title(&tr("Period"));
    period.set_model(Some(&gtk::StringList::new(&period_refs)));
    period.set_selected(0);
    date_group.add(&period);

    let section = Section::new("");
    let results_group = adw::PreferencesGroup::new();
    results_group.add(&section.root);
    page.add(&date_group);
    page.add(&results_group);
    win.add(&page);

    let ui = HistoryUi {
        month,
        day,
        day_adjustment,
        period,
        first_year,
        section,
        lat,
        lon,
        tz,
        units,
        debounce: Rc::new(Cell::new(0)),
        generation: Rc::new(Cell::new(0)),
        updating: Rc::new(Cell::new(false)),
    };
    ui.sync_day_range();

    {
        let c = ui.clone();
        ui.day.connect_value_changed(move |_| {
            if !c.updating.get() {
                c.schedule();
            }
        });
    }
    for row in [&ui.month, &ui.period] {
        let c = ui.clone();
        row.connect_selected_notify(move |_| {
            if c.updating.get() {
                return;
            }
            c.sync_day_range();
            c.schedule();
        });
    }
    {
        // Late answers must not touch the widgets of a closed dialog, and the
        // retry closure would otherwise keep the dialog alive in an Rc cycle.
        let debounce = ui.debounce.clone();
        let generation = ui.generation.clone();
        let section = ui.section.clone();
        win.connect_closed(move |_| {
            debounce.set(debounce.get() + 1);
            generation.set(generation.get() + 1);
            section.clear_retry();
        });
    }

    ui.load();
    win.present(Some(parent));
}

fn clear(content: &gtk::Box) {
    while let Some(child) = content.first_child() {
        content.remove(&child);
    }
}

fn summary_list(summary: &Summary, units: &Units) -> gtk::ListBox {
    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    list.add_css_class("boxed-list");

    let temperature = adw::ActionRow::builder().use_markup(false).build();
    temperature.set_title(&match (summary.avg_tmin, summary.avg_tmax) {
        (Some(low), Some(high)) => {
            format!("Ø {} – {}", units.temperature(low), units.temperature(high))
        }
        _ => "–".to_string(),
    });
    temperature.set_subtitle(&match (summary.min_temp, summary.max_temp) {
        (Some(low), Some(high)) => tr_fmt(
            "Temperature · Range {min} – {max}",
            &[("min", &units.temperature(low)), ("max", &units.temperature(high))],
        ),
        _ => tr("Temperature"),
    });
    list.append(&temperature);

    let rain = adw::ActionRow::builder().use_markup(false).build();
    rain.set_title(&tr_fmt(
        "{rainy} of {total} years with rain",
        &[
            ("rainy", &summary.rainy_days.to_string()),
            ("total", &summary.days_with_data.to_string()),
        ],
    ));
    if let Some(avg) = summary.avg_precip {
        rain.set_subtitle(&tr_fmt(
            "Precipitation · Average {avg}",
            &[("avg", &units.precip(avg))],
        ));
    }
    let rain_icon = gtk::Image::from_icon_name("weather-showers-symbolic");
    rain_icon.add_css_class("dim-label");
    rain.add_prefix(&rain_icon);
    list.append(&rain);

    if let Some(average) = summary.avg_sunshine_h {
        let sunshine = adw::ActionRow::builder().use_markup(false).build();
        sunshine.set_title(&format!("Ø {} h", units.number(average, 1)));
        sunshine.set_subtitle(&match (summary.min_sunshine_h, summary.max_sunshine_h) {
            (Some(low), Some(high)) if summary.sunshine_days >= 2 => tr_fmt(
                "Sunshine · Range {min} h – {max} h",
                &[("min", &units.number(low, 1)), ("max", &units.number(high, 1))],
            ),
            _ => tr("Sunshine"),
        });
        let icon = gtk::Image::from_icon_name("weather-clear-symbolic");
        icon.add_css_class("dim-label");
        sunshine.add_prefix(&icon);
        list.append(&sunshine);
    }

    list
}

fn year_card(entries: &[HistoryEntry], units: &Units, single_year: bool) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("card");
    let gmin = entries
        .iter()
        .filter_map(|entry| entry.day.as_ref().and_then(|day| day.tmin))
        .fold(f64::MAX, f64::min);
    let gmax = entries
        .iter()
        .filter_map(|entry| entry.day.as_ref().and_then(|day| day.tmax))
        .fold(f64::MIN, f64::max);
    // Same normalization as the forecast list: bars share one min/max span.
    let span = if gmax - gmin < 0.1 { 1.0 } else { gmax - gmin };

    for (index, entry) in entries.iter().enumerate() {
        if index > 0 {
            card.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        }
        match &entry.day {
            Some(day) => card.append(&year_row(entry.date.year(), day, units, gmin, span, single_year)),
            None => {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                row.set_margin_top(10);
                row.set_margin_bottom(10);
                row.set_margin_start(12);
                row.set_margin_end(12);
                let year = gtk::Label::new(Some(&entry.date.year().to_string()));
                year.set_width_chars(4);
                year.set_xalign(0.0);
                year.add_css_class("numeric");
                let missing = gtk::Label::new(Some(&tr("No data")));
                missing.add_css_class("caption");
                missing.add_css_class("dim-label");
                missing.set_xalign(0.0);
                row.append(&year);
                row.append(&missing);
                card.append(&row);
            }
        }
    }
    card
}

fn year_row(
    year: i32,
    d: &super::daily::Day,
    units: &Units,
    gmin: f64,
    span: f64,
    expanded: bool,
) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    b.set_margin_top(6);
    b.set_margin_bottom(6);
    b.set_margin_start(12);
    b.set_margin_end(12);
    b.set_hexpand(true);

    let year = gtk::Label::new(Some(&year.to_string()));
    year.set_width_chars(4);
    year.set_xalign(0.0);
    year.add_css_class("numeric");
    b.append(&year);

    let icon = gtk::Image::from_icon_name(super::weather_icon(d.icon.as_deref()));
    icon.set_pixel_size(22);
    b.append(&icon);

    let sunshine = gtk::Box::new(gtk::Orientation::Horizontal, 3);
    sunshine.set_valign(gtk::Align::Center);
    sunshine.set_tooltip_text(Some(&tr("Sunshine")));
    let sun_icon = gtk::Image::from_icon_name("weather-clear-symbolic");
    sun_icon.set_pixel_size(12);
    sun_icon.add_css_class("dim-label");
    let sun_text = d
        .sunshine_min
        .map(|minutes| format!("{} h", units.number(minutes / 60.0, 1)))
        .unwrap_or_else(|| "–".into());
    let sun_label = gtk::Label::new(Some(&sun_text));
    sun_label.add_css_class("caption");
    sun_label.add_css_class("numeric");
    sun_label.set_width_chars(5);
    sun_label.set_xalign(1.0);
    if d.sunshine_min.unwrap_or(0.0) <= 0.0 {
        sun_label.add_css_class("dim-label");
    }
    sunshine.append(&sun_icon);
    sunshine.append(&sun_label);
    b.append(&sunshine);

    let precip_text = if d.precip_known {
        units.precip(d.precip_sum)
    } else {
        "–".to_string()
    };
    let precip = gtk::Label::new(Some(&precip_text));
    precip.add_css_class("caption");
    precip.add_css_class("numeric");
    if d.precip_sum < history::RAINY_DAY_MM {
        precip.add_css_class("dim-label");
    }
    precip.set_width_chars(7);
    precip.set_xalign(1.0);
    b.append(&precip);

    b.append(&super::daily::temp_bar(d.tmin, d.tmax, gmin, span));

    let tmin = gtk::Label::new(Some(
        &d.tmin.map(|t| units.temperature_value(t)).unwrap_or_else(|| "–".into()),
    ));
    tmin.add_css_class("dim-label");
    tmin.add_css_class("numeric");
    tmin.set_width_chars(5);
    tmin.set_xalign(1.0);
    b.append(&tmin);

    let tmax = gtk::Label::new(Some(
        &d.tmax.map(|t| units.temperature_value(t)).unwrap_or_else(|| "–".into()),
    ));
    tmax.add_css_class("numeric");
    tmax.set_width_chars(5);
    tmax.set_xalign(1.0);
    b.append(&tmax);

    let Some(details) = super::daily::day_details(d, units, true) else {
        return b.upcast();
    };
    let expander = gtk::Expander::new(None);
    expander.set_label_widget(Some(&b));
    expander.set_child(Some(&details));
    if expanded {
        expander.set_expanded(true);
    }
    expander.upcast()
}
