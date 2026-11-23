//! "Next 48 hours" section: temperature line + precipitation bars (Cairo).

use super::section::Section;
use super::weekday_short;
use crate::api::{self, WeatherRecord};
use crate::i18n::{tr, tr_fmt};
use crate::units::Units;
use gtk::prelude::*;
use chrono::{Datelike, Timelike};
use std::cell::RefCell;
use std::rc::Rc;

const COL_W: f64 = 56.0;
const H: f64 = 232.0;
const TEMP_TOP: f64 = 20.0;
const TEMP_BOT: f64 = 104.0;
const PRECIP_TOP: f64 = 118.0;
const PRECIP_BOT: f64 = 178.0;
const PROB_Y: f64 = 194.0;
const TIME_Y: f64 = 214.0;

#[derive(Clone)]
pub struct HourlySection {
    pub section: Section,
    area: gtk::DrawingArea,
    icons: gtk::Box,
    summary: gtk::Label,
    data: Rc<RefCell<Vec<WeatherRecord>>>,
    units: Rc<RefCell<Units>>,
    now_x: Rc<RefCell<f64>>,
}

impl HourlySection {
    pub fn new(units: Units) -> Self {
        let section = Section::new(&tr("Next 48 hours"));
        let data: Rc<RefCell<Vec<WeatherRecord>>> = Rc::new(RefCell::new(Vec::new()));
        let units = Rc::new(RefCell::new(units));
        let now_x = Rc::new(RefCell::new(COL_W / 2.0));

        let area = gtk::DrawingArea::new();
        area.set_content_height(H as i32);
        area.set_content_width((48.0 * COL_W) as i32);

        // Icon strip above the chart, one cell per hour, same 56 px pitch as
        // the columns in the Cairo chart.
        let icons = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        icons.set_halign(gtk::Align::Start);
        let canvas = gtk::Box::new(gtk::Orientation::Vertical, 0);
        canvas.append(&icons);
        canvas.append(&area);

        let scrolled = gtk::ScrolledWindow::new();
        scrolled.set_hscrollbar_policy(gtk::PolicyType::Automatic);
        scrolled.set_vscrollbar_policy(gtk::PolicyType::Never);
        scrolled.set_propagate_natural_height(true);
        scrolled.set_child(Some(&canvas));
        section.content.append(&scrolled);

        let summary = gtk::Label::new(None);
        summary.add_css_class("caption");
        summary.add_css_class("dim-label");
        summary.set_halign(gtk::Align::Start);
        summary.set_wrap(true);
        section.content.append(&summary);

        {
            let data = data.clone();
            let units = units.clone();
            let now_x = now_x.clone();
            area.set_draw_func(move |area, cr, _w, _h| {
                draw(area, cr, &data.borrow(), &units.borrow(), *now_x.borrow());
            });
        }

        Self { section, area, icons, summary, data, units, now_x }
    }

    pub fn update(&self, records: &[WeatherRecord], units: &Units) {
        let records: Vec<WeatherRecord> = records.iter().take(48).cloned().collect();
        *self.units.borrow_mut() = *units;

        // "now" marker position from the first timestamp.
        let nx = records.first()
            .and_then(|r| api::parse_ts(&r.timestamp))
            .map(|first| {
                let now = chrono::Local::now().with_timezone(&first.timezone());
                let frac = (now - first).num_minutes() as f64 / 60.0;
                (frac.clamp(0.0, 1.0)) * COL_W + COL_W / 2.0
            })
            .unwrap_or(COL_W / 2.0);
        *self.now_x.borrow_mut() = nx;

        self.area.set_content_width((records.len() as f64 * COL_W).max(COL_W) as i32);

        while let Some(c) = self.icons.first_child() { self.icons.remove(&c); }
        for r in &records {
            let cell = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            cell.set_size_request(COL_W as i32, 30);
            let icon = gtk::Image::from_icon_name(super::weather_icon(r.icon.as_deref()));
            icon.set_pixel_size(20);
            icon.set_halign(gtk::Align::Center);
            icon.set_valign(gtk::Align::Center);
            cell.append(&icon);
            self.icons.append(&cell);
        }

        let max_p = records.iter().filter_map(|r| r.precipitation).fold(0.0_f64, f64::max);
        let temps: Vec<f64> = records.iter().filter_map(|r| r.temperature).collect();
        let (tmin, tmax) = extremes(&temps);
        let summary_text = tr_fmt(
            "Peak precipitation {peak} · temperature {min} to {max}",
            &[
                ("peak", &units.precip(max_p)),
                ("min", &units.temperature(tmin)),
                ("max", &units.temperature(tmax)),
            ],
        );
        self.summary.set_text(&summary_text);
        self.area.update_property(&[gtk::accessible::Property::Label(&summary_text)]);

        *self.data.borrow_mut() = records;
        self.area.queue_draw();
        self.section.show();
    }
}

fn extremes(vals: &[f64]) -> (f64, f64) {
    if vals.is_empty() { return (0.0, 0.0); }
    let mut mn = f64::MAX;
    let mut mx = f64::MIN;
    for &v in vals { mn = mn.min(v); mx = mx.max(v); }
    if (mx - mn).abs() < 0.1 { mn -= 1.0; mx += 1.0; }
    (mn, mx)
}

fn text_center(cr: &gtk::cairo::Context, s: &str, x: f64, y: f64) {
    let ext = cr.text_extents(s).unwrap();
    cr.move_to(x - ext.x_advance() / 2.0, y);
    let _ = cr.show_text(s);
}

fn draw(area: &gtk::DrawingArea, cr: &gtk::cairo::Context, data: &[WeatherRecord], units: &Units, now_x: f64) {
    if data.is_empty() { return; }
    let fg = area.color();
    let (fr, fg_g, fb) = (fg.red() as f64, fg.green() as f64, fg.blue() as f64);
    cr.select_font_face("Sans", gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Normal);
    cr.set_font_size(11.0);
    cr.set_line_width(2.0);

    let temps: Vec<f64> = data.iter().filter_map(|r| r.temperature).collect();
    let (tmin, tmax) = extremes(&temps);
    let max_p = data.iter().filter_map(|r| r.precipitation).fold(1.0_f64, f64::max);
    let cx = |i: usize| i as f64 * COL_W + COL_W / 2.0;

    // precipitation bars
    cr.set_source_rgba(0.208, 0.518, 0.894, 0.9);
    for (i, r) in data.iter().enumerate() {
        if let Some(p) = r.precipitation {
            if p > 0.0 {
                let h = (p / max_p) * (PRECIP_BOT - PRECIP_TOP);
                cr.rectangle(cx(i) - 9.0, PRECIP_BOT - h, 18.0, h);
                cr.fill().ok();
            }
        }
    }
    // precipitation amount labels
    cr.set_source_rgba(fr, fg_g, fb, 0.9);
    for (i, r) in data.iter().enumerate() {
        if let Some(p) = r.precipitation {
            if p > 0.0 && i % 3 == 0 {
                let h = (p / max_p) * (PRECIP_BOT - PRECIP_TOP);
                text_center(cr, &units.precip(p), cx(i), PRECIP_BOT - h - 4.0);
            }
        }
    }

    // temperature line
    cr.set_source_rgb(1.0, 0.47, 0.0);
    cr.set_line_width(2.5);
    let mut started = false;
    for (i, r) in data.iter().enumerate() {
        if let Some(t) = r.temperature {
            let y = TEMP_BOT - (t - tmin) / (tmax - tmin) * (TEMP_BOT - TEMP_TOP);
            if !started { cr.move_to(cx(i), y); started = true; } else { cr.line_to(cx(i), y); }
        }
    }
    cr.stroke().ok();
    // temperature labels
    cr.set_source_rgba(fr, fg_g, fb, 0.9);
    for (i, r) in data.iter().enumerate() {
        if let Some(t) = r.temperature {
            if i % 3 == 0 {
                let y = TEMP_BOT - (t - tmin) / (tmax - tmin) * (TEMP_BOT - TEMP_TOP);
                text_center(cr, &units.temperature_value(t), cx(i), y - 8.0);
            }
        }
    }

    // probability + time axis
    for (i, r) in data.iter().enumerate() {
        if let Some(p) = r.precipitation_probability {
            cr.set_source_rgba(0.208, 0.518, 0.894, 0.9);
            text_center(cr, &units.percent(p), cx(i), PROB_Y);
        }
        if let Some(ts) = api::parse_ts(&r.timestamp) {
            cr.set_source_rgba(fr, fg_g, fb, 0.7);
            if ts.hour() == 0 && i > 0 {
                cr.set_source_rgba(fr, fg_g, fb, 0.9);
                text_center(cr, &weekday_short(ts.weekday()), cx(i), TIME_Y);
                cr.set_source_rgba(fr, fg_g, fb, 0.15);
                cr.move_to(cx(i) - COL_W / 2.0, TEMP_TOP);
                cr.line_to(cx(i) - COL_W / 2.0, PRECIP_BOT);
                cr.stroke().ok();
            } else if i % 3 == 0 {
                text_center(cr, &ts.format("%H:%M").to_string(), cx(i), TIME_Y);
            }
        }
    }

    // "now" marker
    cr.set_source_rgba(fr, fg_g, fb, 0.5);
    cr.set_dash(&[4.0, 4.0], 0.0);
    cr.move_to(now_x, TEMP_TOP - 6.0);
    cr.line_to(now_x, PRECIP_BOT);
    cr.stroke().ok();
    cr.set_dash(&[], 0.0);
    cr.set_source_rgba(fr, fg_g, fb, 0.9);
    text_center(cr, &tr("Now"), now_x, TEMP_TOP - 10.0);
}
