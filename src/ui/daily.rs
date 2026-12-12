//! "Next days" section (GTK rendering); aggregation lives in `regenschirm_core::daily`.

use super::section::Section;
use super::{PrecipKind, weekday_short};
use crate::api::WeatherRecord;
use crate::i18n::{tr, tr_fmt};
use crate::units::Units;
use chrono::{Datelike, Timelike};
use gtk::prelude::*;

pub use regenschirm_core::daily::{Day, DayPeriod, aggregate};

#[derive(Clone)]
pub struct DailySection {
    pub section: Section,
}

impl DailySection {
    pub fn new() -> Self {
        Self { section: Section::new(&tr("Next days")) }
    }

    pub fn update(&self, records: &[WeatherRecord], units: &Units) {
        let days = aggregate(records);
        let content = &self.section.content;
        while let Some(child) = content.first_child() { content.remove(&child); }

        let gmin = days.iter().filter_map(|d| d.tmin).fold(f64::MAX, f64::min);
        let gmax = days.iter().filter_map(|d| d.tmax).fold(f64::MIN, f64::max);
        let span = if gmax - gmin < 0.1 { 1.0 } else { gmax - gmin };
        let today = chrono::Local::now().date_naive();
        let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card.add_css_class("card");

        for (index, d) in days.iter().take(10).enumerate() {
            if index > 0 {
                card.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            }
            card.append(&row(d, units, gmin, span, today));
        }
        content.append(&card);
        self.section.show();
    }
}

fn row(d: &Day, units: &Units, gmin: f64, span: f64, today: chrono::NaiveDate) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    b.set_margin_top(6);
    b.set_margin_bottom(6);
    b.set_margin_start(12);
    b.set_margin_end(12);
    b.set_hexpand(true);

    let name = if d.date == today { tr("Today") } else { weekday_short(d.date.weekday()) };
    let day = gtk::Label::new(Some(&name));
    day.set_width_chars(6);
    day.set_xalign(0.0);
    if d.date == today {
        day.add_css_class("daily-today");
    }
    b.append(&day);

    let icon = gtk::Image::from_icon_name(super::weather_icon(d.icon.as_deref()));
    icon.set_pixel_size(22);
    b.append(&icon);

    let prob = gtk::Label::new(Some(&units.percent(d.prob_max)));
    prob.add_css_class("caption");
    prob.add_css_class("numeric");
    if d.prob_max <= 0.0 {
        prob.add_css_class("dim-label");
    }
    prob.set_width_chars(5);
    prob.set_xalign(1.0);
    b.append(&prob);

    let precip = gtk::Label::new(Some(&units.precip(d.precip_sum)));
    precip.add_css_class("caption");
    precip.add_css_class("dim-label");
    precip.add_css_class("numeric");
    precip.set_width_chars(7);
    precip.set_xalign(1.0);
    b.append(&precip);

    b.append(&temp_bar(d.tmin, d.tmax, gmin, span));

    let tmin = gtk::Label::new(Some(&d.tmin.map(|t| units.temperature_value(t)).unwrap_or_else(|| "–".into())));
    tmin.add_css_class("dim-label");
    tmin.add_css_class("numeric");
    tmin.set_width_chars(5);
    tmin.set_xalign(1.0);
    b.append(&tmin);

    let tmax = gtk::Label::new(Some(&d.tmax.map(|t| units.temperature_value(t)).unwrap_or_else(|| "–".into())));
    tmax.add_css_class("numeric");
    tmax.set_width_chars(5);
    tmax.set_xalign(1.0);
    b.append(&tmax);

    let Some(details) = day_details(d, units, false) else {
        return b.upcast();
    };
    let expander = gtk::Expander::new(None);
    expander.set_label_widget(Some(&b));
    expander.set_child(Some(&details));
    expander.upcast()
}

/// Month-style temperature range bar shared by the forecast and history rows.
pub(crate) fn temp_bar(
    tmin: Option<f64>,
    tmax: Option<f64>,
    gmin: f64,
    span: f64,
) -> gtk::DrawingArea {
    let bar = gtk::DrawingArea::new();
    bar.set_content_height(12);
    bar.set_hexpand(true);
    bar.set_valign(gtk::Align::Center);
    if let (Some(tmin), Some(tmax)) = (tmin, tmax) {
        bar.set_draw_func(move |area, cr, w, h| {
            let fg = area.color();
            let w = w as f64;
            let h = h as f64;
            let light_theme = (fg.red() as f64 + fg.green() as f64 + fg.blue() as f64) < 1.5;
            let (blue, orange) = if light_theme {
                ((0.13, 0.40, 0.75), (0.85, 0.33, 0.0))
            } else {
                ((0.208, 0.518, 0.894), (1.0, 0.47, 0.0))
            };
            cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.12);
            super::rounded_rect(cr, 0.0, 2.0, w, h - 4.0, (h - 4.0) / 2.0);
            cr.fill().ok();
            let x1 = ((tmin - gmin) / span) * w;
            let x2 = ((tmax - gmin) / span) * w;
            let grad = gtk::cairo::LinearGradient::new(x1, 0.0, x2.max(x1 + 1.0), 0.0);
            grad.add_color_stop_rgb(0.0, blue.0, blue.1, blue.2);
            grad.add_color_stop_rgb(1.0, orange.0, orange.1, orange.2);
            cr.set_source(&grad).ok();
            super::rounded_rect(cr, x1, 2.0, (x2 - x1).max(4.0), h - 4.0, (h - 4.0) / 2.0);
            cr.fill().ok();
        });
    }
    bar
}

/// Expanded day details; the sunshine line is added where the history asks for it.
pub(crate) fn day_details(d: &Day, units: &Units, show_sunshine: bool) -> Option<gtk::Box> {
    let details = gtk::Box::new(gtk::Orientation::Vertical, 4);
    details.set_margin_top(6);
    details.set_margin_start(12);
    details.set_margin_end(12);
    details.set_margin_bottom(10);
    let mut has_details = false;

    for (index, period) in d.periods.iter().enumerate() {
        let Some(period) = period else { continue };
        has_details = true;
        let period_names = ["Morning", "Afternoon", "Evening"];
        let period_name = tr(period_names[index]);
        let mut text = period_name.to_string();
        if let Some(temperature) = period.temp_max {
            text.push_str(&format!(" · {}", units.temperature(temperature)));
        }
        if period.precip_sum > 0.0 {
            match period.precip_kind.filter(|&k| k != PrecipKind::Rain) {
                Some(kind) => text.push_str(&format!(" · {} {}", units.precip(period.precip_sum), kind.label())),
                None => text.push_str(&format!(" · {}", units.precip(period.precip_sum))),
            }
        }
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let icon = gtk::Image::from_icon_name(super::weather_icon(period.icon.as_deref()));
        icon.set_pixel_size(16);
        let label = gtk::Label::new(Some(&text));
        label.set_xalign(0.0);
        label.add_css_class("caption");
        line.append(&icon);
        line.append(&label);
        details.append(&line);
    }

    if let Some(wind) = d.wind_max {
        has_details = true;
        let mut text = tr_fmt("Wind up to {wind}", &[("wind", &units.wind(wind))]);
        if let Some(gust) = d.gust_max {
            text.push_str(" · ");
            text.push_str(&tr_fmt("Gusts up to {gusts}", &[("gusts", &units.wind(gust))]));
        }
        let label = gtk::Label::new(Some(&text));
        label.set_xalign(0.0);
        label.add_css_class("caption");
        label.add_css_class("dim-label");
        details.append(&label);
    }

    if show_sunshine {
        if let Some(minutes) = d.sunshine_min {
            has_details = true;
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let icon = gtk::Image::from_icon_name("weather-clear-symbolic");
            icon.set_pixel_size(16);
            let label = gtk::Label::new(Some(&tr_fmt(
                "Sunshine · {hours} h",
                &[("hours", &units.number(minutes / 60.0, 1))],
            )));
            label.set_xalign(0.0);
            label.add_css_class("caption");
            line.append(&icon);
            line.append(&label);
            details.append(&line);
        }
    }

    has_details.then_some(details)
}
