//! "Next days" section: daily aggregates computed from the hourly records.

use super::section::Section;
use super::{weekday_short, PrecipKind};
use crate::api::{self, WeatherRecord};
use crate::i18n::{tr, tr_fmt};
use crate::units::Units;
use chrono::{Datelike, Timelike};
use gtk::prelude::*;
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct DayPeriod {
    pub temp_max: Option<f64>,
    pub precip_sum: f64,
    pub precip_kind: Option<PrecipKind>,
    pub icon: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Day {
    pub date: chrono::NaiveDate,
    pub tmin: Option<f64>,
    pub tmax: Option<f64>,
    pub precip_sum: f64,
    pub prob_max: f64,
    pub icon: Option<String>,
    pub wind_max: Option<f64>,
    pub gust_max: Option<f64>,
    /// Sum of the hourly sunshine minutes; `None` when the station has no sensor.
    pub sunshine_min: Option<f64>,
    /// morning (6-11), afternoon (12-17), evening (18-23)
    pub periods: [Option<DayPeriod>; 3],
}

struct Accum {
    tmin: Option<f64>,
    tmax: Option<f64>,
    precip_sum: f64,
    prob_max: f64,
    icon: Option<String>,
    icon_dist: i32,
    wind_max: Option<f64>,
    gust_max: Option<f64>,
    sunshine_min: Option<f64>,
    period_tmax: [Option<f64>; 3],
    period_precip: [f64; 3],
    period_precip_kind: [Option<PrecipKind>; 3],
    period_icon: [Option<String>; 3],
    period_icon_dist: [i32; 3],
}

impl Default for Accum {
    fn default() -> Self {
        Self {
            tmin: None,
            tmax: None,
            precip_sum: 0.0,
            prob_max: 0.0,
            icon: None,
            icon_dist: i32::MAX,
            wind_max: None,
            gust_max: None,
            sunshine_min: None,
            period_tmax: [None; 3],
            period_precip: [0.0; 3],
            period_precip_kind: [None; 3],
            period_icon: [None, None, None],
            period_icon_dist: [i32::MAX; 3],
        }
    }
}

fn merge_precip_kind(cur: Option<PrecipKind>, r: &WeatherRecord) -> Option<PrecipKind> {
    if r.precipitation.unwrap_or(0.0) <= 0.0 {
        return cur;
    }
    let next = PrecipKind::from_record(r.condition.as_deref(), r.icon.as_deref());
    Some(cur.map_or(next, |prev| prev.max(next)))
}

/// Group hourly records by local date and summarise each day.
pub fn aggregate(records: &[WeatherRecord]) -> Vec<Day> {
    let mut map: BTreeMap<chrono::NaiveDate, Accum> = BTreeMap::new();
    for r in records {
        let Some(ts) = api::parse_ts(&r.timestamp) else { continue };
        let e = map.entry(ts.date_naive()).or_default();
        if let Some(t) = r.temperature {
            e.tmin = Some(e.tmin.map_or(t, |v: f64| v.min(t)));
            e.tmax = Some(e.tmax.map_or(t, |v: f64| v.max(t)));
        }
        if let Some(p) = r.precipitation { e.precip_sum += p; }
        if let Some(p) = r.precipitation_probability { e.prob_max = e.prob_max.max(p); }
        if let Some(w) = r.wind_speed { e.wind_max = Some(e.wind_max.map_or(w, |v| v.max(w))); }
        if let Some(g) = r.wind_gust_speed { e.gust_max = Some(e.gust_max.map_or(g, |v| v.max(g))); }
        if let Some(s) = r.sunshine.filter(|v| v.is_finite() && *v >= 0.0) {
            e.sunshine_min = Some(e.sunshine_min.unwrap_or(0.0) + s);
        }
        let dist = (ts.hour() as i32 - 12).abs();
        if dist < e.icon_dist { e.icon_dist = dist; e.icon = r.icon.clone(); }

        let period = match ts.hour() {
            6..=11 => Some(0),
            12..=17 => Some(1),
            18..=23 => Some(2),
            _ => None,
        };
        if let Some(pi) = period {
            if let Some(t) = r.temperature {
                e.period_tmax[pi] = Some(e.period_tmax[pi].map_or(t, |v: f64| v.max(t)));
            }
            if let Some(p) = r.precipitation { e.period_precip[pi] += p; }
            e.period_precip_kind[pi] = merge_precip_kind(e.period_precip_kind[pi], r);
            let dist = (ts.hour() as i32 - [9, 15, 21][pi]).abs();
            if dist < e.period_icon_dist[pi] {
                e.period_icon_dist[pi] = dist;
                e.period_icon[pi] = r.icon.clone();
            }
        }
    }
    map.into_iter().map(|(date, e)| {
        let periods = std::array::from_fn(|index| {
            if e.period_tmax[index].is_none()
                && e.period_precip[index] == 0.0
                && e.period_icon[index].is_none()
            {
                None
            } else {
                Some(DayPeriod {
                    temp_max: e.period_tmax[index],
                    precip_sum: e.period_precip[index],
                    precip_kind: e.period_precip_kind[index],
                    icon: e.period_icon[index].clone(),
                })
            }
        });
        Day {
            date,
            tmin: e.tmin,
            tmax: e.tmax,
            precip_sum: e.precip_sum,
            prob_max: e.prob_max,
            icon: e.icon,
            wind_max: e.wind_max,
            gust_max: e.gust_max,
            sunshine_min: e.sunshine_min,
            periods,
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(ts: &str, temp: Option<f64>, precip: Option<f64>, prob: Option<f64>) -> WeatherRecord {
        WeatherRecord {
            timestamp: ts.to_string(), temperature: temp, precipitation: precip,
            precipitation_probability: prob, relative_humidity: None, condition: None,
            icon: None, solar: None, sunshine: None, wind_speed: None, wind_direction: None,
            wind_gust_speed: None,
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

    #[test]
    fn splits_days_into_periods_and_tracks_wind() {
        let mut morning = rec("2026-11-23T08:00:00+01:00", Some(5.0), Some(0.2), None);
        morning.wind_speed = Some(10.0);
        morning.wind_gust_speed = Some(20.0);
        let mut afternoon = rec("2026-11-23T14:00:00+01:00", Some(12.0), None, None);
        afternoon.wind_speed = Some(6.0);
        let evening = rec("2026-11-23T20:00:00+01:00", Some(3.0), Some(0.5), None);

        let days = aggregate(&[morning, afternoon, evening]);
        let day = &days[0];
        assert_eq!(day.wind_max, Some(10.0));
        assert_eq!(day.gust_max, Some(20.0));
        assert_eq!(day.periods[0].as_ref().unwrap().temp_max, Some(5.0));
        assert_eq!(day.periods[1].as_ref().unwrap().temp_max, Some(12.0));
        assert_eq!(day.periods[2].as_ref().unwrap().temp_max, Some(3.0));
        assert!((day.periods[2].as_ref().unwrap().precip_sum - 0.5).abs() < 1e-9);
    }

    #[test]
    fn tracks_frozen_precipitation_kind() {
        let mut r1 = rec("2026-11-23T08:00:00+01:00", Some(0.0), Some(1.2), None);
        r1.condition = Some("snow".into());
        let mut r2 = rec("2026-11-23T14:00:00+01:00", Some(2.0), Some(0.4), None);
        r2.condition = Some("rain".into());
        let days = aggregate(&[r1, r2]);
        assert_eq!(days[0].periods[0].as_ref().unwrap().precip_kind, Some(PrecipKind::Snow));
        assert_eq!(days[0].periods[1].as_ref().unwrap().precip_kind, Some(PrecipKind::Rain));
    }

    #[test]
    fn sums_sunshine_minutes_but_keeps_missing_sensors_missing() {
        let mut first = rec("2026-11-23T08:00:00+01:00", Some(5.0), None, None);
        first.sunshine = Some(20.0);
        let mut second = rec("2026-11-23T14:00:00+01:00", Some(12.0), None, None);
        second.sunshine = Some(35.0);
        let days = aggregate(&[first, second]);
        assert_eq!(days[0].sunshine_min, Some(55.0));

        let zero = rec("2026-11-24T12:00:00+01:00", Some(3.0), None, None);
        assert_eq!(aggregate(&[zero])[0].sunshine_min, None);
        let mut dark = rec("2026-11-25T12:00:00+01:00", Some(3.0), None, None);
        dark.sunshine = Some(0.0);
        assert_eq!(aggregate(&[dark])[0].sunshine_min, Some(0.0));
    }
}
