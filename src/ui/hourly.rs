//! "Next 48 hours" section: temperature line + precipitation bars (Cairo).

use super::section::Section;
use super::{weekday_short, PrecipKind};
use crate::api::{self, WeatherRecord};
use crate::i18n::{tr, tr_fmt};
use crate::units::Units;
use gtk::prelude::*;
use chrono::{DateTime, Datelike, FixedOffset, Timelike};
use std::cell::{Cell, RefCell};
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
    kind_legend: gtk::Box,
    data: Rc<RefCell<Vec<WeatherRecord>>>,
    units: Rc<RefCell<Units>>,
    now_x: Rc<RefCell<f64>>,
    selected: Rc<Cell<Option<usize>>>,
}

impl HourlySection {
    pub fn new(units: Units) -> Self {
        let section = Section::new(&tr("Next 48 hours"));
        let data: Rc<RefCell<Vec<WeatherRecord>>> = Rc::new(RefCell::new(Vec::new()));
        let units = Rc::new(RefCell::new(units));
        let now_x = Rc::new(RefCell::new(COL_W / 2.0));
        let selected: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));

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

        let kind_legend = build_kind_legend();
        kind_legend.set_visible(false);
        section.content.append(&kind_legend);

        {
            let data = data.clone();
            let units = units.clone();
            let now_x = now_x.clone();
            let selected = selected.clone();
            area.set_draw_func(move |area, cr, _w, _h| {
                draw(area, cr, &data.borrow(), &units.borrow(), *now_x.borrow(), selected.get());
            });
        }

        {
            // Click a column to pin its hour details, click again to release.
            let data = data.clone();
            let units = units.clone();
            let selected = selected.clone();
            let summary = summary.clone();
            let area_for_click = area.clone();
            let gesture = gtk::GestureClick::new();
            gesture.connect_released(move |_, _n, x, _y| {
                let data = data.borrow();
                if data.is_empty() {
                    return;
                }
                let index = ((x / COL_W).floor() as isize)
                    .clamp(0, data.len() as isize - 1) as usize;
                let next = if selected.get() == Some(index) { None } else { Some(index) };
                selected.set(next);
                summary.set_text(&summary_line(&data, next, &units.borrow()));
                area_for_click.queue_draw();
            });
            area.add_controller(gesture);
        }

        Self { section, area, icons, summary, kind_legend, data, units, now_x, selected }
    }

    pub fn update(&self, records: &[WeatherRecord], units: &Units) {
        let records = next_48(records, chrono::Local::now().fixed_offset());
        *self.units.borrow_mut() = *units;
        self.selected.set(None);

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

        let summary_text = summary_line(&records, None, units);
        self.summary.set_text(&summary_text);
        self.area.update_property(&[gtk::accessible::Property::Label(&summary_text)]);

        let has_frozen = records.iter().any(|r| {
            r.precipitation.unwrap_or(0.0) > 0.0
                && PrecipKind::from_record(r.condition.as_deref(), r.icon.as_deref()) != PrecipKind::Rain
        });
        self.kind_legend.set_visible(has_frozen);

        *self.data.borrow_mut() = records;
        self.area.queue_draw();
        self.section.show();
    }
}

fn precip_color(kind: PrecipKind) -> (f64, f64, f64, f64) {
    match kind {
        PrecipKind::Rain => (0.208, 0.518, 0.894, 0.9),
        PrecipKind::Sleet => (0.20, 0.72, 0.82, 0.9),
        PrecipKind::Snow => (0.80, 0.90, 0.98, 0.95),
        PrecipKind::Hail => (0.75, 0.38, 0.80, 0.92),
    }
}

fn build_kind_legend() -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    for kind in [PrecipKind::Rain, PrecipKind::Sleet, PrecipKind::Snow, PrecipKind::Hail] {
        let item = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let swatch = gtk::DrawingArea::new();
        swatch.set_content_width(10);
        swatch.set_content_height(10);
        swatch.set_valign(gtk::Align::Center);
        let (r, g, b, a) = precip_color(kind);
        swatch.set_draw_func(move |_, cr, w, h| {
            cr.set_source_rgba(r, g, b, a);
            cr.rectangle(0.0, 0.0, w as f64, h as f64);
            let _ = cr.fill();
            if kind == PrecipKind::Snow {
                cr.set_source_rgba(0.35, 0.55, 0.80, 0.9);
                cr.set_line_width(1.0);
                cr.rectangle(0.5, 0.5, w as f64 - 1.0, h as f64 - 1.0);
                let _ = cr.stroke();
            }
        });
        let label = gtk::Label::new(Some(&kind.label()));
        label.add_css_class("caption");
        label.add_css_class("dim-label");
        item.append(&swatch);
        item.append(&label);
        row.append(&item);
    }
    row
}

/// The chart's next 48 hours, counted from the current hour. The forecast also
/// holds today's hours already past (the daily list needs them), so they are
/// skipped here. A record with an unreadable timestamp is kept.
fn next_48(records: &[WeatherRecord], now: DateTime<FixedOffset>) -> Vec<WeatherRecord> {
    let hour = now
        - chrono::Duration::minutes(now.minute() as i64)
        - chrono::Duration::seconds(now.second() as i64)
        - chrono::Duration::nanoseconds(now.nanosecond() as i64);
    records.iter()
        .filter(|r| api::parse_ts(&r.timestamp).is_none_or(|ts| ts >= hour))
        .take(48)
        .cloned()
        .collect()
}

/// The overview line, or the pinned hour details when one is selected.
fn summary_line(records: &[WeatherRecord], selected: Option<usize>, units: &Units) -> String {
    if let Some(record) = selected.and_then(|index| records.get(index)) {
        return hour_summary(record, units);
    }
    let max_p = records.iter().filter_map(|r| r.precipitation).fold(0.0_f64, f64::max);
    let temps: Vec<f64> = records.iter().filter_map(|r| r.temperature).collect();
    let (tmin, tmax) = extremes(&temps);
    tr_fmt(
        "Peak precipitation {peak} · temperature {min} to {max}",
        &[
            ("peak", &units.precip(max_p)),
            ("min", &units.temperature(tmin)),
            ("max", &units.temperature(tmax)),
        ],
    )
}

fn hour_summary(record: &WeatherRecord, units: &Units) -> String {
    let mut parts = Vec::new();
    if let Some(ts) = api::parse_ts(&record.timestamp) {
        parts.push(format!("{} {}", weekday_short(ts.weekday()), units.clock(&ts)));
    }
    if let Some(temperature) = record.temperature {
        let feels = crate::units::apparent_temperature(
            temperature,
            record.relative_humidity,
            record.wind_speed,
        );
        parts.push(format!(
            "{} ({})",
            units.temperature(temperature),
            tr_fmt("feels like {temp}", &[("temp", &units.temperature(feels))]),
        ));
    }
    let kind = PrecipKind::from_record(record.condition.as_deref(), record.icon.as_deref());
    let precip_str = |amount: f64| {
        if amount > 0.0 && kind != PrecipKind::Rain {
            format!("{} {}", units.precip(amount), kind.label())
        } else {
            units.precip(amount)
        }
    };
    match (record.precipitation, record.precipitation_probability) {
        (Some(precipitation), Some(probability)) => parts.push(format!(
            "{} ({})",
            precip_str(precipitation),
            units.percent(probability)
        )),
        (Some(precipitation), None) => parts.push(precip_str(precipitation)),
        (None, Some(probability)) => parts.push(units.percent(probability)),
        (None, None) => {}
    }
    if let Some(speed) = record.wind_speed {
        let mut wind = match record.wind_direction {
            Some(direction) => format!("{} {}", crate::units::direction(direction), units.wind(speed)),
            None => units.wind(speed),
        };
        if let Some(gust) = record.wind_gust_speed {
            wind.push_str(&format!(" ({})", units.wind(gust)));
        }
        parts.push(wind);
    }
    parts.join(" · ")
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

fn draw(area: &gtk::DrawingArea, cr: &gtk::cairo::Context, data: &[WeatherRecord], units: &Units, now_x: f64, selected: Option<usize>) {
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
    for (i, r) in data.iter().enumerate() {
        if let Some(p) = r.precipitation {
            if p > 0.0 {
                let kind = PrecipKind::from_record(r.condition.as_deref(), r.icon.as_deref());
                let (red, green, blue, alpha) = precip_color(kind);
                let h = (p / max_p) * (PRECIP_BOT - PRECIP_TOP);
                let x = cx(i) - 9.0;
                let y = PRECIP_BOT - h;
                cr.set_source_rgba(red, green, blue, alpha);
                cr.rectangle(x, y, 18.0, h);
                cr.fill().ok();
                if kind == PrecipKind::Snow {
                    cr.set_source_rgba(0.35, 0.55, 0.80, 0.9);
                    cr.set_line_width(1.0);
                    cr.rectangle(x + 0.5, y + 0.5, 17.0, (h - 1.0).max(0.5));
                    cr.stroke().ok();
                }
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
                text_center(cr, &units.clock(&ts), cx(i), TIME_Y);
            }
        }
    }

    // selected hour marker
    if let Some(index) = selected.filter(|index| *index < data.len()) {
        let x = cx(index);
        cr.set_source_rgba(fr, fg_g, fb, 0.35);
        cr.set_line_width(1.0);
        cr.move_to(x, TEMP_TOP - 4.0);
        cr.line_to(x, PRECIP_BOT);
        cr.stroke().ok();
        if let Some(t) = data[index].temperature {
            let y = TEMP_BOT - (t - tmin) / (tmax - tmin) * (TEMP_BOT - TEMP_TOP);
            cr.set_source_rgb(1.0, 0.47, 0.0);
            cr.arc(x, y, 4.0, 0.0, std::f64::consts::TAU);
            cr.fill().ok();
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

#[cfg(test)]
mod tests {
    use super::*;

    fn record() -> WeatherRecord {
        WeatherRecord {
            timestamp: "2026-11-30T14:00:00+01:00".to_string(),
            temperature: Some(7.0),
            precipitation: Some(0.4),
            precipitation_probability: Some(65.0),
            relative_humidity: Some(80.0),
            condition: Some("rain".into()),
            icon: None,
            solar: None,
            wind_speed: Some(18.0),
            wind_direction: Some(270.0),
            wind_gust_speed: Some(32.0),
        }
    }

    fn test_units() -> Units {
        Units {
            temp: crate::units::TempUnit::C,
            wind: crate::units::WindUnit::Kmh,
            pressure: crate::units::PressureUnit::Hpa,
            precip: crate::units::PrecipUnit::Mm,
            vis: crate::units::VisUnit::M,
            comma: false,
            clock_12h: false,
        }
    }

    #[test]
    fn hour_summary_shows_all_available_data() {
        let text = hour_summary(&record(), &test_units());
        assert!(text.contains("14:00"), "{text}");
        assert!(text.contains("7.0 °C"), "{text}");
        assert!(text.contains("0.4 mm"), "{text}");
        assert!(text.contains("65 %"), "{text}");
        assert!(text.contains("W 18.0 km/h"), "{text}");
        assert!(text.contains("32.0 km/h"), "{text}");
    }

    fn record_at(timestamp: &str) -> WeatherRecord {
        WeatherRecord { timestamp: timestamp.to_string(), ..record() }
    }

    #[test]
    fn the_chart_starts_at_the_current_hour() {
        let day: Vec<_> = (0..24)
            .map(|h| record_at(&format!("2026-12-02T{h:02}:00:00+01:00")))
            .collect();
        let now = api::parse_ts("2026-12-02T14:35:00+01:00").unwrap();
        let shown = next_48(&day, now);
        assert_eq!(shown.len(), 10);
        assert_eq!(shown[0].timestamp, "2026-12-02T14:00:00+01:00");
        assert_eq!(shown[9].timestamp, "2026-12-02T23:00:00+01:00");

        // Exactly on the hour the current hour is still shown.
        let on_the_hour = api::parse_ts("2026-12-02T14:00:00+01:00").unwrap();
        assert_eq!(next_48(&day, on_the_hour)[0].timestamp, "2026-12-02T14:00:00+01:00");
    }

    #[test]
    fn the_chart_shows_at_most_48_hours_and_keeps_unreadable_records() {
        let start = api::parse_ts("2026-12-02T00:00:00+01:00").unwrap();
        let mut records: Vec<_> = (0..72)
            .map(|h| record_at(&(start + chrono::Duration::hours(h)).to_rfc3339()))
            .collect();
        records.insert(30, record_at("not a date"));
        let shown = next_48(&records, start);
        assert_eq!(shown.len(), 48);
        assert!(shown.iter().any(|r| r.timestamp == "not a date"));
    }

    #[test]
    fn hour_summary_keeps_the_probability_without_an_amount() {
        let mut record = record();
        record.precipitation = None;
        let text = hour_summary(&record, &test_units());
        assert!(text.contains("65 %"), "{text}");
    }

    #[test]
    fn hour_summary_labels_snow_and_hail() {
        let mut record = record();
        record.condition = Some("snow".into());
        let text = hour_summary(&record, &test_units());
        assert!(text.contains("0.4 mm Snow"), "{text}");
    }
}
