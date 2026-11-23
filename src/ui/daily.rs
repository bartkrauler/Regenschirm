//! "Next days" section: daily aggregates computed from the hourly records.

use super::section::Section;
use super::weekday_short;
use crate::api::{self, WeatherRecord};
use crate::i18n::tr;
use crate::units::Units;
use chrono::{Datelike, Timelike};
use gtk::prelude::*;
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct Day {
    pub date: chrono::NaiveDate,
    pub tmin: Option<f64>,
    pub tmax: Option<f64>,
    pub precip_sum: f64,
    pub prob_max: f64,
    pub icon: Option<String>,
}

#[derive(Default)]
struct Accum {
    tmin: Option<f64>,
    tmax: Option<f64>,
    precip_sum: f64,
    prob_max: f64,
    icon: Option<String>,
    icon_dist: i32,
}

/// Group hourly records by local date and summarise each day.
pub fn aggregate(records: &[WeatherRecord]) -> Vec<Day> {
    let mut map: BTreeMap<chrono::NaiveDate, Accum> = BTreeMap::new();
    for r in records {
        let Some(ts) = api::parse_ts(&r.timestamp) else { continue };
        let e = map.entry(ts.date_naive()).or_insert_with(|| Accum { icon_dist: i32::MAX, ..Default::default() });
        if let Some(t) = r.temperature {
            e.tmin = Some(e.tmin.map_or(t, |v: f64| v.min(t)));
            e.tmax = Some(e.tmax.map_or(t, |v: f64| v.max(t)));
        }
        if let Some(p) = r.precipitation { e.precip_sum += p; }
        if let Some(p) = r.precipitation_probability { e.prob_max = e.prob_max.max(p); }
        let dist = (ts.hour() as i32 - 12).abs();
        if dist < e.icon_dist { e.icon_dist = dist; e.icon = r.icon.clone(); }
    }
    map.into_iter().map(|(date, e)| Day {
        date, tmin: e.tmin, tmax: e.tmax, precip_sum: e.precip_sum, prob_max: e.prob_max, icon: e.icon,
    }).collect()
}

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

        for d in days.iter().take(10) {
            content.append(&row(d, units, gmin, span, today));
        }
        self.section.show();
    }
}

fn row(d: &Day, units: &Units, gmin: f64, span: f64, today: chrono::NaiveDate) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    b.set_margin_top(4);
    b.set_margin_bottom(4);

    let name = if d.date == today { tr("Today") } else { weekday_short(d.date.weekday()) };
    let day = gtk::Label::new(Some(&name));
    day.set_width_chars(6);
    day.set_xalign(0.0);
    b.append(&day);

    let icon = gtk::Image::from_icon_name(super::weather_icon(d.icon.as_deref()));
    icon.set_pixel_size(22);
    b.append(&icon);

    let prob = gtk::Label::new(Some(&units.percent(d.prob_max)));
    prob.add_css_class("caption");
    prob.set_width_chars(5);
    prob.set_xalign(1.0);
    b.append(&prob);

    let precip = gtk::Label::new(Some(&units.precip(d.precip_sum)));
    precip.add_css_class("caption");
    precip.add_css_class("dim-label");
    precip.set_width_chars(7);
    precip.set_xalign(1.0);
    b.append(&precip);

    let bar = gtk::DrawingArea::new();
    bar.set_content_height(12);
    bar.set_hexpand(true);
    bar.set_valign(gtk::Align::Center);
    if let (Some(tmin), Some(tmax)) = (d.tmin, d.tmax) {
        bar.set_draw_func(move |area, cr, w, h| {
            let fg = area.color();
            let w = w as f64;
            let h = h as f64;
            cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.12);
            cr.rectangle(0.0, 2.0, w, h - 4.0);
            cr.fill().ok();
            let x1 = ((tmin - gmin) / span) * w;
            let x2 = ((tmax - gmin) / span) * w;
            let grad = gtk::cairo::LinearGradient::new(x1, 0.0, x2.max(x1 + 1.0), 0.0);
            grad.add_color_stop_rgb(0.0, 0.208, 0.518, 0.894);
            grad.add_color_stop_rgb(1.0, 1.0, 0.47, 0.0);
            cr.set_source(&grad).ok();
            cr.rectangle(x1, 2.0, (x2 - x1).max(4.0), h - 4.0);
            cr.fill().ok();
        });
    }
    b.append(&bar);

    let tmin = gtk::Label::new(Some(&d.tmin.map(|t| units.temperature_value(t)).unwrap_or_else(|| "–".into())));
    tmin.add_css_class("dim-label");
    tmin.set_width_chars(5);
    tmin.set_xalign(1.0);
    b.append(&tmin);

    let tmax = gtk::Label::new(Some(&d.tmax.map(|t| units.temperature_value(t)).unwrap_or_else(|| "–".into())));
    tmax.set_width_chars(5);
    tmax.set_xalign(1.0);
    b.append(&tmax);

    b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(ts: &str, temp: Option<f64>, precip: Option<f64>, prob: Option<f64>) -> WeatherRecord {
        WeatherRecord {
            timestamp: ts.to_string(), temperature: temp, precipitation: precip,
            precipitation_probability: prob, icon: None, wind_speed: None,
            wind_direction: None, wind_gust_speed: None,
        }
    }

    #[test]
    fn groups_by_local_date() {
        let records = vec![
            rec("2026-11-23T06:00:00+01:00", Some(1.0), Some(0.2), Some(10.0)),
            rec("2026-11-23T12:00:00+01:00", Some(5.0), Some(0.3), Some(40.0)),
            rec("2026-11-23T23:00:00+01:00", Some(2.0), Some(0.0), Some(20.0)),
            rec("2026-11-24T06:00:00+01:00", Some(-1.0), Some(1.0), Some(80.0)),
        ];
        let days = aggregate(&records);
        assert_eq!(days.len(), 2);
        assert_eq!(days[0].date.to_string(), "2026-11-23");
        assert_eq!(days[0].tmin, Some(1.0));
        assert_eq!(days[0].tmax, Some(5.0));
        assert!((days[0].precip_sum - 0.5).abs() < 1e-9);
        assert_eq!(days[0].prob_max, 40.0);
        assert_eq!(days[1].prob_max, 80.0);
    }

    #[test]
    fn empty_input() {
        assert!(aggregate(&[]).is_empty());
    }
}
