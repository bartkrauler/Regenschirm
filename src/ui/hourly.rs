//! "Next 48 hours" section: temperature & precipitation, plus a Wind view (Cairo).

use super::gauges;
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum HourlyMode {
    Weather,
    Wind,
}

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
    mode: Rc<Cell<HourlyMode>>,
}

impl HourlySection {
    pub fn new(units: Units) -> Self {
        let section = Section::new(&tr("Next 48 hours"));
        let data: Rc<RefCell<Vec<WeatherRecord>>> = Rc::new(RefCell::new(Vec::new()));
        let units = Rc::new(RefCell::new(units));
        let now_x = Rc::new(RefCell::new(COL_W / 2.0));
        let selected: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
        let hover: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
        let mode: Rc<Cell<HourlyMode>> = Rc::new(Cell::new(HourlyMode::Weather));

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

        let summary = gtk::Label::new(None);
        summary.add_css_class("caption");
        summary.add_css_class("dim-label");
        summary.set_halign(gtk::Align::Start);
        summary.set_hexpand(true);
        summary.set_wrap(true);

        let tabs = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        tabs.add_css_class("hourly-tabs");
        tabs.set_valign(gtk::Align::Center);
        let weather_tab = gtk::ToggleButton::with_label(&tr("Weather"));
        weather_tab.add_css_class("flat");
        weather_tab.add_css_class("caption");
        weather_tab.set_active(true);
        let wind_tab = gtk::ToggleButton::with_label(&tr("Wind"));
        wind_tab.add_css_class("flat");
        wind_tab.add_css_class("caption");
        wind_tab.set_group(Some(&weather_tab));
        tabs.append(&weather_tab);
        tabs.append(&wind_tab);

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        header.set_margin_top(8);
        header.set_margin_bottom(2);
        header.set_margin_start(12);
        header.set_margin_end(12);
        header.append(&summary);
        header.append(&tabs);

        let weather_key = chart_key(HourlyMode::Weather);
        let wind_key = chart_key(HourlyMode::Wind);
        wind_key.set_visible(false);
        let key_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        key_row.set_margin_start(12);
        key_row.set_margin_end(12);
        key_row.set_margin_bottom(4);
        key_row.append(&weather_key);
        key_row.append(&wind_key);

        let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card.add_css_class("card");
        card.set_overflow(gtk::Overflow::Hidden);
        canvas.set_margin_top(2);
        canvas.set_margin_bottom(4);
        canvas.set_margin_start(10);
        canvas.set_margin_end(10);
        card.append(&header);
        card.append(&key_row);
        card.append(&scrolled);

        let kind_legend = build_kind_legend();
        kind_legend.set_visible(false);
        kind_legend.set_margin_top(2);
        kind_legend.set_margin_bottom(8);
        kind_legend.set_margin_start(12);
        kind_legend.set_margin_end(12);
        card.append(&kind_legend);
        section.content.append(&card);

        {
            let data = data.clone();
            let units = units.clone();
            let now_x = now_x.clone();
            let selected = selected.clone();
            let hover = hover.clone();
            let mode = mode.clone();
            area.set_draw_func(move |area, cr, _w, _h| {
                draw(
                    area,
                    cr,
                    &data.borrow(),
                    &units.borrow(),
                    *now_x.borrow(),
                    selected.get(),
                    hover.get(),
                    mode.get(),
                );
            });
        }

        {
            let data = data.clone();
            let units = units.clone();
            let selected = selected.clone();
            let mode = mode.clone();
            let icons = icons.clone();
            let summary = summary.clone();
            let area = area.clone();
            let weather_key = weather_key.clone();
            let wind_key = wind_key.clone();
            let kind_legend = kind_legend.clone();
            wind_tab.connect_toggled(move |btn| {
                let next = if btn.is_active() { HourlyMode::Wind } else { HourlyMode::Weather };
                if mode.replace(next) == next {
                    return;
                }
                let records = data.borrow();
                fill_icons(&icons, &records, next);
                weather_key.set_visible(next == HourlyMode::Weather);
                wind_key.set_visible(next == HourlyMode::Wind);
                kind_legend.set_visible(next == HourlyMode::Weather && has_frozen_precip(&records));
                summary.set_text(&summary_line(&records, selected.get(), next, &units.borrow()));
                area.queue_draw();
            });
        }

        {
            // Hovering a column highlights it, so the click target is discoverable.
            let data = data.clone();
            let hover = hover.clone();
            let hover_motion = hover.clone();
            let area_for_hover = area.downgrade();
            let motion = gtk::EventControllerMotion::new();
            motion.connect_motion(move |_, x, _| {
                let index = if data.borrow().is_empty() {
                    None
                } else {
                    Some(
                        ((x / COL_W).floor() as isize)
                            .clamp(0, data.borrow().len() as isize - 1) as usize,
                    )
                };
                if hover_motion.get() != index {
                    hover_motion.set(index);
                    if let Some(area) = area_for_hover.upgrade() {
                        area.set_cursor_from_name(index.map(|_| "pointer"));
                        area.queue_draw();
                    }
                }
            });
            let area_for_leave = area.downgrade();
            let hover_leave = hover.clone();
            motion.connect_leave(move |_| {
                if hover_leave.replace(None).is_some() {
                    if let Some(area) = area_for_leave.upgrade() {
                        area.set_cursor_from_name(None);
                        area.queue_draw();
                    }
                }
            });
            area.add_controller(motion);
        }

        {
            // Click a column to pin its hour details, click again to release.
            let data = data.clone();
            let units = units.clone();
            let selected = selected.clone();
            let mode = mode.clone();
            let summary = summary.clone();
            let area_for_click = area.downgrade();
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
                summary.set_text(&summary_line(&data, next, mode.get(), &units.borrow()));
                if let Some(area) = area_for_click.upgrade() {
                    area.queue_draw();
                }
            });
            area.add_controller(gesture);
        }

        Self { section, area, icons, summary, kind_legend, data, units, now_x, selected, mode }
    }

    pub fn update(&self, records: &[WeatherRecord], units: &Units) {
        let records = next_48(records, chrono::Local::now().fixed_offset());
        *self.units.borrow_mut() = *units;
        self.selected.set(None);
        let mode = self.mode.get();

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
        fill_icons(&self.icons, &records, mode);

        let summary_text = summary_line(&records, None, mode, units);
        self.summary.set_text(&summary_text);
        self.area.update_property(&[gtk::accessible::Property::Label(&summary_text)]);

        self.kind_legend.set_visible(mode == HourlyMode::Weather && has_frozen_precip(&records));

        *self.data.borrow_mut() = records;
        self.area.queue_draw();
        self.section.show();
    }
}

fn has_frozen_precip(records: &[WeatherRecord]) -> bool {
    records.iter().any(|r| {
        r.precipitation.unwrap_or(0.0) > 0.0
            && PrecipKind::from_record(r.condition.as_deref(), r.icon.as_deref()) != PrecipKind::Rain
    })
}

fn fill_icons(icons: &gtk::Box, records: &[WeatherRecord], mode: HourlyMode) {
    while let Some(c) = icons.first_child() {
        icons.remove(&c);
    }
    for r in records {
        match mode {
            HourlyMode::Weather => {
                let icon = gtk::Image::from_icon_name(super::weather_icon(r.icon.as_deref()));
                icon.set_pixel_size(22);
                icon.set_size_request(COL_W as i32, 30);
                icon.set_halign(gtk::Align::Center);
                icon.set_valign(gtk::Align::Center);
                icons.append(&icon);
            }
            HourlyMode::Wind => {
                icons.append(&gauges::wind_arrow_cell(r.wind_direction, r.wind_speed, COL_W as i32));
            }
        }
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
fn summary_line(
    records: &[WeatherRecord],
    selected: Option<usize>,
    mode: HourlyMode,
    units: &Units,
) -> String {
    if let Some(record) = selected.and_then(|index| records.get(index)) {
        return hour_summary(record, units);
    }
    if mode == HourlyMode::Wind {
        let max_w = records.iter().filter_map(|r| r.wind_speed).fold(0.0_f64, f64::max);
        let max_g = records.iter().filter_map(|r| r.wind_gust_speed).fold(0.0_f64, f64::max);
        let mut text = tr_fmt("Wind up to {wind}", &[("wind", &units.wind(max_w))]);
        if max_g > 0.0 {
            text.push_str(" · ");
            text.push_str(&tr_fmt("Gusts up to {gusts}", &[("gusts", &units.wind(max_g))]));
        }
        return text;
    }
    let max_p = records.iter().filter_map(|r| r.precipitation).fold(0.0_f64, f64::max);
    let temps: Vec<f64> = records.iter().filter_map(|r| r.temperature).collect();
    let mut text = tr_fmt(
        "Peak precipitation {peak}",
        &[("peak", &units.precip(max_p))],
    );
    // Use the real range here; `extremes` pads its result for the chart axis.
    if let (Some(tmin), Some(tmax)) = (
        temps.iter().copied().reduce(f64::min),
        temps.iter().copied().reduce(f64::max),
    ) {
        text.push_str(" · ");
        text.push_str(&tr_fmt(
            "temperature {min} to {max}",
            &[
                ("min", &units.temperature(tmin)),
                ("max", &units.temperature(tmax)),
            ],
        ));
    }
    text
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
    if let Ok(ext) = cr.text_extents(s) {
        cr.move_to(x - ext.x_advance() / 2.0, y);
        let _ = cr.show_text(s);
    }
}

/// Temperature and probability colours that stay legible on both themes.
fn series_colors(fg: &gtk::gdk::RGBA) -> ((f64, f64, f64), (f64, f64, f64)) {
    // Dark text means a light theme, where deeper tones keep >3:1 contrast.
    if (fg.red() as f64 + fg.green() as f64 + fg.blue() as f64) < 1.5 {
        ((0.85, 0.33, 0.0), (0.13, 0.40, 0.75))
    } else {
        ((1.0, 0.55, 0.1), (0.42, 0.66, 1.0))
    }
}

/// Compact key for the active chart series.
fn chart_key(mode: HourlyMode) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let item = |kind: u8, label: String| {
        let item = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        let swatch = gtk::DrawingArea::new();
        swatch.set_content_width(14);
        swatch.set_content_height(10);
        swatch.set_valign(gtk::Align::Center);
        swatch.set_draw_func(move |area, cr, w, h| {
            let fg = area.color();
            let (line_color, prob_color) = series_colors(&fg);
            let mid = h as f64 / 2.0;
            match kind {
                0 => {
                    cr.set_source_rgb(line_color.0, line_color.1, line_color.2);
                    cr.set_line_width(2.5);
                    cr.move_to(0.0, mid);
                    cr.line_to(w as f64, mid);
                    cr.stroke().ok();
                }
                1 => {
                    cr.set_source_rgb(prob_color.0, prob_color.1, prob_color.2);
                    super::rounded_rect(cr, 1.0, 1.0, w as f64 - 2.0, h as f64 - 2.0, 2.0);
                    cr.fill().ok();
                }
                2 => {
                    cr.set_source_rgb(prob_color.0, prob_color.1, prob_color.2);
                    cr.set_line_width(2.5);
                    cr.move_to(0.0, mid);
                    cr.line_to(w as f64, mid);
                    cr.stroke().ok();
                }
                _ => {
                    cr.set_source_rgb(line_color.0, line_color.1, line_color.2);
                    cr.set_line_width(2.0);
                    cr.set_dash(&[3.5, 2.5], 0.0);
                    cr.move_to(0.0, mid);
                    cr.line_to(w as f64, mid);
                    cr.stroke().ok();
                    cr.set_dash(&[], 0.0);
                }
            }
        });
        let text = gtk::Label::new(Some(&label));
        text.add_css_class("caption");
        text.add_css_class("dim-label");
        item.append(&swatch);
        item.append(&text);
        item
    };
    match mode {
        HourlyMode::Weather => {
            row.append(&item(0, tr("Temperature")));
            row.append(&item(1, tr("Rain")));
        }
        HourlyMode::Wind => {
            row.append(&item(2, tr("Wind")));
            row.append(&item(3, tr("Gusts")));
        }
    }
    row
}

fn trace_monotone(cr: &gtk::cairo::Context, points: &[(f64, f64)]) {
    if points.is_empty() {
        return;
    }
    let xs: Vec<f64> = points.iter().map(|(x, _)| *x).collect();
    let ys: Vec<f64> = points.iter().map(|(_, y)| *y).collect();
    let m = monotone_tangents(&xs, &ys);
    cr.move_to(xs[0], ys[0]);
    for i in 0..points.len() - 1 {
        let dx = (xs[i + 1] - xs[i]) / 3.0;
        cr.curve_to(
            xs[i] + dx,
            ys[i] + m[i] * dx,
            xs[i + 1] - dx,
            ys[i + 1] - m[i + 1] * dx,
            xs[i + 1],
            ys[i + 1],
        );
    }
}

/// Fritsch–Carlson tangents for a run of points, limited so the cubic never
/// overshoots the neighbouring values.
fn monotone_tangents(xs: &[f64], ys: &[f64]) -> Vec<f64> {
    let n = xs.len().min(ys.len());
    if n < 2 {
        return vec![0.0; n];
    }
    let mut slopes = Vec::with_capacity(n - 1);
    for i in 0..n - 1 {
        slopes.push((ys[i + 1] - ys[i]) / (xs[i + 1] - xs[i]));
    }
    let mut m = vec![0.0; n];
    m[0] = slopes[0];
    m[n - 1] = slopes[n - 2];
    for i in 1..n - 1 {
        m[i] = if slopes[i - 1] * slopes[i] <= 0.0 {
            0.0
        } else {
            (slopes[i - 1] + slopes[i]) / 2.0
        };
    }
    for i in 0..n - 1 {
        if slopes[i] == 0.0 {
            m[i] = 0.0;
            m[i + 1] = 0.0;
            continue;
        }
        let a = m[i] / slopes[i];
        let b = m[i + 1] / slopes[i];
        let s = a * a + b * b;
        if s > 9.0 {
            let t = 3.0 / s.sqrt();
            m[i] = t * a * slopes[i];
            m[i + 1] = t * b * slopes[i];
        }
    }
    m
}

fn draw(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    data: &[WeatherRecord],
    units: &Units,
    now_x: f64,
    selected: Option<usize>,
    hover: Option<usize>,
    mode: HourlyMode,
) {
    if data.is_empty() { return; }
    let fg = area.color();
    let (fr, fg_g, fb) = (fg.red() as f64, fg.green() as f64, fg.blue() as f64);
    let (line, prob) = series_colors(&fg);
    cr.select_font_face("Sans", gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Normal);
    cr.set_font_size(11.0);
    cr.set_line_width(2.0);

    let cx = |i: usize| i as f64 * COL_W + COL_W / 2.0;
    let width = data.len() as f64 * COL_W;

    // Alternating day blocks and a cool wash for hours without sun.
    let mut days: Vec<(usize, usize, chrono::NaiveDate)> = Vec::new();
    for (i, r) in data.iter().enumerate() {
        let Some(date) = api::parse_ts(&r.timestamp).map(|ts| ts.date_naive()) else {
            continue;
        };
        match days.last_mut() {
            Some((_, end, day)) if *day == date => *end = i + 1,
            _ => days.push((i, i + 1, date)),
        }
    }
    for (index, (start, end, _)) in days.iter().enumerate() {
        if index % 2 == 1 {
            cr.set_source_rgba(fr, fg_g, fb, 0.035);
            cr.rectangle(
                *start as f64 * COL_W,
                TEMP_TOP - 6.0,
                (*end - *start) as f64 * COL_W,
                PRECIP_BOT - (TEMP_TOP - 6.0),
            );
            cr.fill().ok();
        }
    }
    let mut night_start: Option<usize> = None;
    for i in 0..=data.len() {
        let night = data
            .get(i)
            .and_then(|r| r.solar)
            .is_some_and(|solar| solar <= 0.0);
        if night && night_start.is_none() {
            night_start = Some(i);
        } else if !night {
            if let Some(start) = night_start.take() {
                cr.set_source_rgba(0.32, 0.45, 0.65, 0.07);
                cr.rectangle(
                    start as f64 * COL_W,
                    TEMP_TOP - 6.0,
                    (i - start) as f64 * COL_W,
                    PRECIP_BOT - (TEMP_TOP - 6.0),
                );
                cr.fill().ok();
            }
        }
    }

    // Faint guides make the vertical scale readable without adding noise.
    let guide_bot = if mode == HourlyMode::Wind { PRECIP_BOT } else { TEMP_BOT };
    cr.set_source_rgba(fr, fg_g, fb, 0.08);
    cr.set_line_width(1.0);
    for step in 0..=2 {
        let y = TEMP_TOP + step as f64 / 2.0 * (guide_bot - TEMP_TOP);
        cr.move_to(0.0, y);
        cr.line_to(width, y);
        cr.stroke().ok();
    }

    // Baseline separates the plot from the secondary row.
    cr.set_source_rgba(fr, fg_g, fb, 0.12);
    cr.move_to(0.0, PRECIP_BOT + 0.5);
    cr.line_to(width, PRECIP_BOT + 0.5);
    cr.stroke().ok();

    if let Some(index) = hover.filter(|index| *index < data.len()) {
        cr.set_source_rgba(fr, fg_g, fb, 0.06);
        cr.rectangle(index as f64 * COL_W, TEMP_TOP - 6.0, COL_W, PRECIP_BOT - TEMP_TOP + 6.0);
        cr.fill().ok();
    }

    let selected_dot: Option<(f64, (f64, f64, f64))> = match mode {
        HourlyMode::Weather => {
            let temps: Vec<f64> = data.iter().filter_map(|r| r.temperature).collect();
            let (tmin, tmax) = extremes(&temps);
            let max_p = data.iter().filter_map(|r| r.precipitation).fold(1.0_f64, f64::max);
            let temp_y = |t: f64| TEMP_BOT - (t - tmin) / (tmax - tmin) * (TEMP_BOT - TEMP_TOP);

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
                        super::rounded_rect(cr, x, y, 18.0, h.max(1.0), 3.0);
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
            cr.set_source_rgba(fr, fg_g, fb, 0.9);
            for (i, r) in data.iter().enumerate() {
                if let Some(p) = r.precipitation {
                    if p > 0.0 && i % 3 == 0 {
                        let h = (p / max_p) * (PRECIP_BOT - PRECIP_TOP);
                        text_center(cr, &units.precip(p), cx(i), PRECIP_BOT - h - 4.0);
                    }
                }
            }

            // Temperature curve: flat subtle tint below + crisp line.
            let points: Vec<(f64, f64)> = data
                .iter()
                .enumerate()
                .filter_map(|(i, r)| r.temperature.map(|t| (cx(i), temp_y(t))))
                .collect();
            if let (Some(&(first_x, _)), Some(&(last_x, _))) = (points.first(), points.last()) {
                trace_monotone(cr, &points);
                cr.line_to(last_x, TEMP_BOT);
                cr.line_to(first_x, TEMP_BOT);
                cr.close_path();
                cr.set_source_rgba(line.0, line.1, line.2, 0.10);
                cr.fill().ok();

                trace_monotone(cr, &points);
                cr.set_source_rgb(line.0, line.1, line.2);
                cr.set_line_width(2.5);
                cr.stroke().ok();
            }
            cr.set_source_rgba(fr, fg_g, fb, 0.9);
            for (i, r) in data.iter().enumerate() {
                if let Some(t) = r.temperature {
                    if i % 3 == 0 {
                        text_center(cr, &units.temperature_value(t), cx(i), temp_y(t) - 8.0);
                    }
                }
            }

            // probability row
            for (i, r) in data.iter().enumerate() {
                if let Some(p) = r.precipitation_probability {
                    cr.set_source_rgb(prob.0, prob.1, prob.2);
                    text_center(cr, &units.percent(p), cx(i), PROB_Y);
                }
            }

            selected
                .and_then(|idx| data.get(idx))
                .and_then(|r| r.temperature)
                .map(|t| (temp_y(t), line))
        }
        HourlyMode::Wind => {
            let max_w = data
                .iter()
                .flat_map(|r| [r.wind_speed, r.wind_gust_speed])
                .flatten()
                .fold(10.0_f64, f64::max);
            let wind_top = TEMP_TOP + 12.0;
            let wind_bot = PRECIP_BOT - 6.0;
            let wind_y = |v: f64| wind_bot - (v / max_w).clamp(0.0, 1.0) * (wind_bot - wind_top);

            let gusts: Vec<(f64, f64)> = data
                .iter()
                .enumerate()
                .filter_map(|(i, r)| r.wind_gust_speed.map(|g| (cx(i), wind_y(g))))
                .collect();
            if gusts.len() >= 2 {
                trace_monotone(cr, &gusts);
                cr.set_source_rgba(line.0, line.1, line.2, 0.78);
                cr.set_line_width(1.8);
                cr.set_dash(&[4.0, 3.0], 0.0);
                cr.stroke().ok();
                cr.set_dash(&[], 0.0);
            }

            let winds: Vec<(f64, f64)> = data
                .iter()
                .enumerate()
                .filter_map(|(i, r)| r.wind_speed.map(|s| (cx(i), wind_y(s))))
                .collect();
            if let (Some(&(first_x, _)), Some(&(last_x, _))) = (winds.first(), winds.last()) {
                trace_monotone(cr, &winds);
                cr.line_to(last_x, PRECIP_BOT);
                cr.line_to(first_x, PRECIP_BOT);
                cr.close_path();
                cr.set_source_rgba(prob.0, prob.1, prob.2, 0.12);
                cr.fill().ok();

                trace_monotone(cr, &winds);
                cr.set_source_rgb(prob.0, prob.1, prob.2);
                cr.set_line_width(2.5);
                cr.stroke().ok();
            }

            cr.set_source_rgba(fr, fg_g, fb, 0.9);
            for (i, r) in data.iter().enumerate() {
                if let Some(s) = r.wind_speed {
                    if i % 3 == 0 {
                        text_center(cr, &units.wind(s), cx(i), wind_y(s) - 8.0);
                    }
                }
                if let Some(dir) = r.wind_direction {
                    cr.set_source_rgba(fr, fg_g, fb, 0.65);
                    text_center(cr, &crate::units::direction(dir), cx(i), PROB_Y);
                    cr.set_source_rgba(fr, fg_g, fb, 0.9);
                }
            }

            selected
                .and_then(|idx| data.get(idx))
                .and_then(|r| r.wind_speed)
                .map(|s| (wind_y(s), prob))
        }
    };

    // time axis
    for (i, r) in data.iter().enumerate() {
        if let Some(ts) = api::parse_ts(&r.timestamp) {
            cr.set_source_rgba(fr, fg_g, fb, 0.7);
            if ts.hour() == 0 && i > 0 {
                cr.set_source_rgba(fr, fg_g, fb, 0.9);
                text_center(cr, &weekday_short(ts.weekday()), cx(i), TIME_Y);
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
        if let Some((y, col)) = selected_dot {
            cr.set_source_rgb(col.0, col.1, col.2);
            cr.arc(x, y, 4.0, 0.0, std::f64::consts::TAU);
            cr.fill().ok();
        }
    }

    // "now" marker with a small pill so it reads like a live anchor.
    let accent = if mode == HourlyMode::Wind { prob } else { line };
    cr.set_source_rgba(fr, fg_g, fb, 0.35);
    cr.set_dash(&[4.0, 4.0], 0.0);
    cr.move_to(now_x, 16.0);
    cr.line_to(now_x, PRECIP_BOT);
    cr.stroke().ok();
    cr.set_dash(&[], 0.0);
    let now_label = tr("Now");
    let pill_w = cr.text_extents(&now_label).map(|e| e.x_advance()).unwrap_or(24.0) + 12.0;
    let pill_x = (now_x - pill_w / 2.0).clamp(1.0, (width - pill_w - 1.0).max(1.0));
    super::rounded_rect(cr, pill_x, 0.0, pill_w, 15.0, 7.5);
    cr.set_source_rgba(accent.0, accent.1, accent.2, 0.16);
    cr.fill().ok();
    cr.set_source_rgb(accent.0, accent.1, accent.2);
    text_center(cr, &now_label, now_x, 11.0);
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
            sunshine: None,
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

    #[test]
    fn monotone_tangents_do_not_overshoot() {
        let xs = [0.0, 1.0, 2.0];
        let rising = [0.0, 1.0, 2.0];
        assert_eq!(monotone_tangents(&xs, &rising), vec![1.0, 1.0, 1.0]);

        let peak = [0.0, 4.0, 0.0];
        let m = monotone_tangents(&xs, &peak);
        assert_eq!(m[1], 0.0, "a peak must stay flat, not swing past it");

        let plateau = [2.0, 2.0, 2.0];
        assert_eq!(monotone_tangents(&xs, &plateau), vec![0.0, 0.0, 0.0]);

        let curb = [0.0, 1.0, 1.0];
        let m = monotone_tangents(&xs, &curb);
        assert!(m.iter().all(|v| v.is_finite()));
        assert!(m.iter().all(|v| *v >= 0.0));
    }

    #[test]
    fn wind_summary_reports_peaks() {
        let records = vec![record()];
        let text = summary_line(&records, None, HourlyMode::Wind, &test_units());
        assert!(text.contains("18.0 km/h"), "{text}");
        assert!(text.contains("32.0 km/h"), "{text}");
    }

    #[test]
    fn weather_summary_uses_real_or_missing_temperatures() {
        let mut first = record();
        first.temperature = Some(3.0);
        let mut second = record();
        second.temperature = Some(3.0);
        let flat = summary_line(&[first, second], None, HourlyMode::Weather, &test_units());
        assert!(flat.contains("temperature 3.0 °C to 3.0 °C"), "{flat}");

        let mut first = record();
        first.temperature = None;
        let mut second = record();
        second.temperature = None;
        let missing = summary_line(&[first, second], None, HourlyMode::Weather, &test_units());
        assert!(!missing.contains("temperature"), "{missing}");
    }
}
