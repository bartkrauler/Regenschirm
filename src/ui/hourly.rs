//! "Next 48 hours" section: temperature & precipitation, plus a Wind view
//! (Cairo).
//!
//! The chart is a horizontally scrolled canvas of fixed-width columns; the icon
//! strip above it uses the same COL_W pitch so icons line up with the Cairo
//! columns. `update` takes 48 hours from local "now", resets selection and
//! redraws on the GTK main thread.

use super::gauges;
use super::section::Section;
use super::{weekday_short, PrecipKind};
use crate::api::{self, WeatherRecord};
use crate::i18n::tr;
use crate::units::Units;
use gtk::prelude::*;
use regenschirm_core::confidence::ConfidencePoint;
use regenschirm_core::viewmodel::{
    hour_summary, monotone_tangents, next_48, precip_chart, PrecipChart, PrecipPoint,
};
use chrono::{Datelike, Timelike};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const COL_W: f64 = 56.0;
const H: f64 = 232.0;
const TEMP_TOP: f64 = 20.0;
const PRECIP_BOT: f64 = 178.0;
const PROB_Y: f64 = 194.0;
const TIME_Y: f64 = 214.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum HourlyMode {
    Temperature,
    Precipitation,
    Wind,
}

#[derive(Clone)]
pub struct HourlySection {
    pub section: Section,
    area: gtk::DrawingArea,
    icons: gtk::Box,
    summary: gtk::Label,
    kind_legend: gtk::Box,
    range_key: gtk::Label,
    precip_tab: gtk::ToggleButton,
    precip_key: gtk::Box,
    data: Rc<RefCell<Vec<WeatherRecord>>>,
    confidence: Rc<RefCell<Vec<ConfidencePoint>>>,
    precip: Rc<RefCell<PrecipChart>>,
    units: Rc<RefCell<Units>>,
    now_x: Rc<RefCell<f64>>,
    selected: Rc<Cell<Option<usize>>>,
    mode: Rc<Cell<HourlyMode>>,
}

impl HourlySection {
    pub fn new(units: Units) -> Self {
        let section = Section::new(&tr("Next 48 hours"));
        let data: Rc<RefCell<Vec<WeatherRecord>>> = Rc::new(RefCell::new(Vec::new()));
        let confidence: Rc<RefCell<Vec<ConfidencePoint>>> = Rc::new(RefCell::new(Vec::new()));
        let units = Rc::new(RefCell::new(units));
        let precip = Rc::new(RefCell::new(precip_chart(
            &[],
            None,
            chrono::Local::now().fixed_offset(),
            &units.borrow(),
        )));
        let now_x = Rc::new(RefCell::new(COL_W / 2.0));
        let selected: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
        let hover: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
        let mode: Rc<Cell<HourlyMode>> = Rc::new(Cell::new(HourlyMode::Temperature));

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
        let temp_tab = gtk::ToggleButton::with_label(&tr("Temperature"));
        temp_tab.add_css_class("flat");
        temp_tab.add_css_class("caption");
        temp_tab.set_active(true);
        let precip_tab = gtk::ToggleButton::with_label(&tr("Precipitation"));
        precip_tab.add_css_class("flat");
        precip_tab.add_css_class("caption");
        precip_tab.set_group(Some(&temp_tab));
        let wind_tab = gtk::ToggleButton::with_label(&tr("Wind"));
        wind_tab.add_css_class("flat");
        wind_tab.add_css_class("caption");
        wind_tab.set_group(Some(&temp_tab));
        tabs.append(&temp_tab);
        tabs.append(&precip_tab);
        tabs.append(&wind_tab);

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        header.set_margin_top(8);
        header.set_margin_bottom(2);
        header.set_margin_start(12);
        header.set_margin_end(12);
        header.append(&summary);
        header.append(&tabs);

        let temp_key = chart_key(HourlyMode::Temperature);
        let precip_key = chart_key(HourlyMode::Precipitation);
        precip_key.set_visible(false);
        let wind_key = chart_key(HourlyMode::Wind);
        wind_key.set_visible(false);
        let range_key = gtk::Label::new(Some(&tr("Shaded band: 10–90 % ensemble range")));
        range_key.add_css_class("caption");
        range_key.add_css_class("dim-label");
        range_key.set_margin_start(12);
        range_key.set_visible(false);
        let key_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        key_row.set_margin_start(12);
        key_row.set_margin_end(12);
        key_row.set_margin_bottom(4);
        key_row.append(&temp_key);
        key_row.append(&precip_key);
        key_row.append(&wind_key);
        key_row.append(&range_key);
        let key_scroll = gtk::ScrolledWindow::new();
        key_scroll.set_hscrollbar_policy(gtk::PolicyType::Automatic);
        key_scroll.set_vscrollbar_policy(gtk::PolicyType::Never);
        key_scroll.set_propagate_natural_height(true);
        key_scroll.set_child(Some(&key_row));

        let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card.add_css_class("card");
        card.set_overflow(gtk::Overflow::Hidden);
        canvas.set_margin_top(2);
        canvas.set_margin_bottom(4);
        canvas.set_margin_start(10);
        canvas.set_margin_end(10);
        card.append(&header);
        card.append(&key_scroll);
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
            let confidence = confidence.clone();
            let precip = precip.clone();
            let units = units.clone();
            let now_x = now_x.clone();
            let selected = selected.clone();
            let hover = hover.clone();
            let mode = mode.clone();
            let hadj = scrolled.hadjustment();
            area.set_draw_func(move |area, cr, _w, _h| {
                draw(
                    area,
                    cr,
                    &data.borrow(),
                    &confidence.borrow(),
                    &precip.borrow(),
                    &units.borrow(),
                    *now_x.borrow(),
                    selected.get(),
                    hover.get(),
                    mode.get(),
                    hadj.value(),
                );
            });
        }

        {
            let data = data.clone();
            let confidence = confidence.clone();
            let precip = precip.clone();
            let units = units.clone();
            let selected = selected.clone();
            let mode = mode.clone();
            let icons = icons.clone();
            let summary = summary.clone();
            let area = area.clone();
            let temp_key = temp_key.clone();
            let precip_key = precip_key.clone();
            let wind_key = wind_key.clone();
            let kind_legend = kind_legend.clone();
            let range_key = range_key.clone();
            let apply_mode: Rc<dyn Fn(HourlyMode)> = Rc::new(move |next| {
                if mode.replace(next) == next {
                    return;
                }
                selected.set(None);
                let records = data.borrow();
                let chart = precip.borrow();
                let columns = if next == HourlyMode::Precipitation {
                    chart.columns
                } else {
                    records.len() as f64
                };
                area.set_content_width((columns * COL_W).max(COL_W) as i32);
                fill_icons(&icons, &records, next);
                icons.set_visible(next != HourlyMode::Precipitation);
                temp_key.set_visible(next == HourlyMode::Temperature);
                precip_key
                    .set_visible(next == HourlyMode::Precipitation && !chart.points.is_empty());
                wind_key.set_visible(next == HourlyMode::Wind);
                kind_legend.set_visible(
                    next == HourlyMode::Precipitation
                        && chart.points.iter().any(|p| p.mm_per_hour > 0.0 && p.kind != PrecipKind::Rain),
                );
                range_key.set_visible(
                    next == HourlyMode::Temperature && !confidence.borrow().is_empty(),
                );
                summary.set_text(&summary_line(&records, None, next, &units.borrow(), &chart));
                area.queue_draw();
            });
            let temp_apply = apply_mode.clone();
            temp_tab.connect_toggled(move |btn| {
                if btn.is_active() {
                    temp_apply(HourlyMode::Temperature);
                }
            });
            let precip_apply = apply_mode.clone();
            precip_tab.connect_toggled(move |btn| {
                if btn.is_active() {
                    precip_apply(HourlyMode::Precipitation);
                }
            });
            let wind_apply = apply_mode;
            wind_tab.connect_toggled(move |btn| {
                if btn.is_active() {
                    wind_apply(HourlyMode::Wind);
                }
            });
        }

        {
            // Hovering a column highlights it, so the click target is discoverable.
            let data = data.clone();
            let precip = precip.clone();
            let mode = mode.clone();
            let hover = hover.clone();
            let hover_motion = hover.clone();
            let area_for_hover = area.downgrade();
            let motion = gtk::EventControllerMotion::new();
            motion.connect_motion(move |_, x, _| {
                let index = if mode.get() == HourlyMode::Precipitation {
                    precip_index_at(x, &precip.borrow())
                } else {
                    let records = data.borrow();
                    if records.is_empty() {
                        None
                    } else {
                        Some(
                            ((x / COL_W).floor() as isize)
                                .clamp(0, records.len() as isize - 1) as usize,
                        )
                    }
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
            let precip = precip.clone();
            let units = units.clone();
            let selected = selected.clone();
            let mode = mode.clone();
            let summary = summary.clone();
            let area_for_click = area.downgrade();
            let gesture = gtk::GestureClick::new();
            gesture.connect_released(move |_, _n, x, _y| {
                let mode_now = mode.get();
                let index = if mode_now == HourlyMode::Precipitation {
                    precip_index_at(x, &precip.borrow())
                } else {
                    let records = data.borrow();
                    if records.is_empty() {
                        return;
                    }
                    Some(
                        ((x / COL_W).floor() as isize)
                            .clamp(0, records.len() as isize - 1) as usize,
                    )
                };
                let Some(index) = index else { return; };
                let next = if selected.get() == Some(index) { None } else { Some(index) };
                selected.set(next);
                summary.set_text(&summary_line(
                    &data.borrow(),
                    next,
                    mode_now,
                    &units.borrow(),
                    &precip.borrow(),
                ));
                if let Some(area) = area_for_click.upgrade() {
                    area.queue_draw();
                }
            });
            area.add_controller(gesture);
        }

        Self {
            section, area, icons, summary, kind_legend, range_key, precip_tab, precip_key,
            data, confidence, precip, units, now_x, selected, mode,
        }
    }

    pub fn update(
        &self,
        records: &[WeatherRecord],
        confidence: &[ConfidencePoint],
        units: &Units,
        rain_samples: Option<&[(chrono::DateTime<chrono::FixedOffset>, i16)]>,
    ) {
        let now = chrono::Local::now().fixed_offset();
        let chart = precip_chart(records, rain_samples, now, units);
        let records = next_48(records, now);
        *self.confidence.borrow_mut() = confidence.to_vec();
        *self.units.borrow_mut() = *units;
        let mode = self.mode.get();
        // A weather refresh changes the pinned columns; a radar-only refresh
        // slides the lead-in but keeps the pinned hour, so re-resolve the pin
        // by its scrub text in the replacement chart.
        let records_unchanged = same_hours(&self.data.borrow(), &records);
        let old_selected = self.selected.get();
        let kept = if !records_unchanged {
            None
        } else if mode == HourlyMode::Precipitation {
            old_selected.and_then(|index| {
                let old = self.precip.borrow();
                let scrub = old.selections.get(index)?.scrub_text.clone();
                chart.selections.iter().position(|s| s.scrub_text == scrub)
            })
        } else {
            old_selected
        };
        *self.precip.borrow_mut() = chart;
        self.selected.set(kept);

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

        let chart = self.precip.borrow();
        let columns = if mode == HourlyMode::Precipitation {
            chart.columns
        } else {
            records.len() as f64
        };
        self.area.set_content_width((columns * COL_W).max(COL_W) as i32);
        fill_icons(&self.icons, &records, mode);
        self.icons.set_visible(mode != HourlyMode::Precipitation);

        let summary_text = summary_line(&records, self.selected.get(), mode, units, &chart);
        self.summary.set_text(&summary_text);
        self.area.update_property(&[gtk::accessible::Property::Label(&summary_text)]);

        self.kind_legend.set_visible(
            mode == HourlyMode::Precipitation
                && chart.points.iter().any(|p| p.mm_per_hour > 0.0 && p.kind != PrecipKind::Rain),
        );
        self.precip_key
            .set_visible(mode == HourlyMode::Precipitation && !chart.points.is_empty());
        self.range_key
            .set_visible(mode == HourlyMode::Temperature && !confidence.is_empty());

        *self.data.borrow_mut() = records;
        self.area.queue_draw();
        self.section.show();
    }

    pub fn show_precipitation(&self) {
        self.precip_tab.set_active(true);
    }

    /// Subtle blue cue on the Precipitation tab when rain is active or imminent.
    pub fn set_rain_active(&self, active: bool) {
        if active {
            self.precip_tab.add_css_class("rain-cue");
        } else {
            self.precip_tab.remove_css_class("rain-cue");
        }
    }
}

fn same_hours(a: &[WeatherRecord], b: &[WeatherRecord]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.timestamp == y.timestamp)
}

fn precip_index_at(x: f64, chart: &PrecipChart) -> Option<usize> {
    chart.selections.iter().enumerate()
        .min_by(|(_, a), (_, b)| {
            (x - a.x * COL_W).abs().total_cmp(&(x - b.x * COL_W).abs())
        })
        .map(|(index, _)| index)
}

fn fill_icons(icons: &gtk::Box, records: &[WeatherRecord], mode: HourlyMode) {
    while let Some(c) = icons.first_child() {
        icons.remove(&c);
    }
    for r in records {
        match mode {
            HourlyMode::Temperature => {
                let icon = gtk::Image::from_icon_name(super::weather_icon(r.icon.as_deref()));
                icon.set_pixel_size(22);
                icon.set_size_request(COL_W as i32, 30);
                icon.set_halign(gtk::Align::Center);
                icon.set_valign(gtk::Align::Center);
                icons.append(&icon);
            }
            HourlyMode::Precipitation => {}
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
        swatch.set_draw_func(move |area, cr, w, h| {
            let (r, g, b, a) = if kind == PrecipKind::Rain {
                let (_, blue) = series_colors(&area.color());
                (blue.0, blue.1, blue.2, 0.9)
            } else {
                precip_color(kind)
            };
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

/// The overview line, or the pinned hour details when one is selected.
fn summary_line(
    records: &[WeatherRecord],
    selected: Option<usize>,
    mode: HourlyMode,
    units: &Units,
    chart: &PrecipChart,
) -> String {
    if mode == HourlyMode::Precipitation {
        return selected
            .and_then(|index| chart.selections.get(index))
            .map(|selection| selection.scrub_text.clone())
            .unwrap_or_else(|| chart.summary.clone());
    }
    if let Some(record) = selected.and_then(|index| records.get(index)) {
        return hour_summary(record, units);
    }
    regenschirm_core::viewmodel::hourly_overview(records, mode == HourlyMode::Wind, units)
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

/// Theme-aware series colours: `line` for the primary temperature/gust curve
/// and `prob` for precipitation probability and wind accents.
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
    let item = |kind: u8, alpha: f64, label: String| {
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
                    cr.set_source_rgba(prob_color.0, prob_color.1, prob_color.2, alpha);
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
        HourlyMode::Temperature => {
            row.append(&item(0, 1.0, tr("Temperature")));
        }
        HourlyMode::Precipitation => {
            let limits = regenschirm_core::tone::PRECIPITATION_LIMITS;
            let mids = [limits[0] / 2.0, (limits[0] + limits[1]) / 2.0, limits[1]];
            for (index, mm_per_hour) in mids.into_iter().enumerate() {
                row.append(&item(
                    1,
                    0.30 + 0.25 * index as f64,
                    regenschirm_core::viewmodel::precipitation_label(mm_per_hour),
                ));
            }
        }
        HourlyMode::Wind => {
            row.append(&item(2, 1.0, tr("Wind")));
            row.append(&item(3, 1.0, tr("Gusts")));
        }
    }
    row
}

/// Stroke a smooth cubic curve through points using monotone tangents so it
/// never overshoots between temperature or wind samples.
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


fn draw(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    data: &[WeatherRecord],
    confidence: &[ConfidencePoint],
    precip: &PrecipChart,
    units: &Units,
    now_x: f64,
    selected: Option<usize>,
    hover: Option<usize>,
    mode: HourlyMode,
    scroll_x: f64,
) {
    if mode == HourlyMode::Precipitation {
        if !precip.points.is_empty() || !precip.probabilities.is_empty() {
            draw_precipitation(cr, area, precip, selected, hover, scroll_x);
        }
        return;
    }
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
    let guide_bot = PRECIP_BOT;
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
        HourlyMode::Temperature => {
            let conf_map: std::collections::HashMap<i64, (f64, f64)> = confidence
                .iter()
                .filter_map(|p| api::parse_ts(&p.timestamp).map(|ts| (ts.timestamp(), (p.p10, p.p90))))
                .collect();
            let band_at = |i: usize| -> Option<(f64, f64)> {
                let ts = api::parse_ts(&data.get(i)?.timestamp)?;
                conf_map.get(&ts.timestamp()).copied()
            };
            let mut temps: Vec<f64> = data.iter().filter_map(|r| r.temperature).collect();
            for i in 0..data.len() {
                if let Some((lo, hi)) = band_at(i) {
                    temps.extend([lo, hi]);
                }
            }
            let (tmin, tmax) = extremes(&temps);
            let temp_top = TEMP_TOP + 6.0;
            let temp_bot = PRECIP_BOT - 6.0;
            let temp_y = |t: f64| temp_bot - (t - tmin) / (tmax - tmin) * (temp_bot - temp_top);

            // Opt-in 10–90 % ensemble band behind the temperature curve.
            let band: Vec<(f64, f64, f64)> = (0..data.len())
                .filter_map(|i| {
                    let (lo, hi) = band_at(i)?;
                    Some((cx(i), temp_y(lo), temp_y(hi)))
                })
                .collect();
            if band.len() >= 2 {
                cr.new_path();
                cr.move_to(band[0].0, band[0].2);
                for (x, _, hi) in &band[1..] {
                    cr.line_to(*x, *hi);
                }
                for (x, lo, _) in band.iter().rev() {
                    cr.line_to(*x, *lo);
                }
                cr.close_path();
                // Blue keeps the band distinct from the orange data line and its fill.
                cr.set_source_rgba(prob.0, prob.1, prob.2, 0.22);
                cr.fill().ok();

                cr.set_source_rgba(prob.0, prob.1, prob.2, 0.55);
                cr.set_line_width(1.0);
                cr.set_dash(&[4.0, 3.0], 0.0);
                cr.new_path();
                for (index, (x, _, hi)) in band.iter().enumerate() {
                    if index == 0 {
                        cr.move_to(*x, *hi);
                    } else {
                        cr.line_to(*x, *hi);
                    }
                }
                cr.stroke().ok();
                cr.new_path();
                for (index, (x, lo, _)) in band.iter().enumerate() {
                    if index == 0 {
                        cr.move_to(*x, *lo);
                    } else {
                        cr.line_to(*x, *lo);
                    }
                }
                cr.stroke().ok();
                cr.set_dash(&[], 0.0);
            }

            // Temperature curve: flat subtle tint below + crisp line.
            let points: Vec<(f64, f64)> = data
                .iter()
                .enumerate()
                .filter_map(|(i, r)| r.temperature.map(|t| (cx(i), temp_y(t))))
                .collect();
            if let (Some(&(first_x, _)), Some(&(last_x, _))) = (points.first(), points.last()) {
                trace_monotone(cr, &points);
                cr.line_to(last_x, temp_bot);
                cr.line_to(first_x, temp_bot);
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
                        text_center(cr, &units.temperature(t), cx(i), PROB_Y);
                    }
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
        HourlyMode::Precipitation => unreachable!(),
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

fn precip_point_color(point: &PrecipPoint, blue: (f64, f64, f64)) -> (f64, f64, f64, f64) {
    if point.high_res || point.kind == PrecipKind::Rain {
        (blue.0, blue.1, blue.2, 0.9)
    } else {
        precip_color(point.kind)
    }
}

fn draw_precipitation(
    cr: &gtk::cairo::Context,
    area: &gtk::DrawingArea,
    chart: &PrecipChart,
    selected: Option<usize>,
    hover: Option<usize>,
    scroll_x: f64,
) {
    let fg = area.color();
    let (fr, fg_g, fb) = (fg.red() as f64, fg.green() as f64, fg.blue() as f64);
    let (_, blue) = series_colors(&fg);
    let top = TEMP_TOP + 6.0;
    let bottom = PRECIP_BOT;
    let width = chart.columns * COL_W;
    let x_for = |point: &PrecipPoint| point.x * COL_W;
    let y_for = |point: &PrecipPoint| bottom - point.y.clamp(0.0, 1.0) * (bottom - top);

    cr.select_font_face("Sans", gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Normal);
    cr.set_line_width(2.0);

    let points = &chart.points;
    let probability_only = points.is_empty();
    let pct_y = |p: f64| bottom - (p / 100.0).clamp(0.0, 1.0) * (bottom - top);

    if probability_only {
        // Probability-only forecasts (e.g. ECCC) get a 0–100 % curve.
        cr.set_source_rgba(fr, fg_g, fb, 0.16);
        cr.set_line_width(1.0);
        cr.move_to(0.0, bottom + 0.5);
        cr.line_to(width, bottom + 0.5);
        cr.stroke().ok();

        let mid_y = pct_y(50.0);
        cr.set_source_rgba(fr, fg_g, fb, 0.25);
        cr.set_dash(&[4.0, 4.0], 0.0);
        cr.move_to(0.0, mid_y);
        cr.line_to(width, mid_y);
        cr.stroke().ok();
        cr.set_dash(&[], 0.0);
        cr.set_font_size(10.0);
        cr.set_source_rgba(fr, fg_g, fb, 0.55);
        cr.move_to(scroll_x + 6.0, mid_y - 2.0);
        let _ = cr.show_text("50 %");

        let probabilities = &chart.probabilities;
        if probabilities.len() >= 2 {
            cr.move_to(probabilities[0].x * COL_W, pct_y(probabilities[0].probability));
            for probability in &probabilities[1..] {
                cr.line_to(probability.x * COL_W, pct_y(probability.probability));
            }
            cr.line_to(probabilities.last().unwrap().x * COL_W, bottom);
            cr.line_to(probabilities[0].x * COL_W, bottom);
            cr.close_path();
            cr.set_source_rgba(blue.0, blue.1, blue.2, 0.12);
            cr.fill().ok();

            for pair in probabilities.windows(2) {
                cr.set_source_rgb(blue.0, blue.1, blue.2);
                cr.set_line_width(2.5);
                cr.move_to(pair[0].x * COL_W, pct_y(pair[0].probability));
                cr.line_to(pair[1].x * COL_W, pct_y(pair[1].probability));
                cr.stroke().ok();
            }
        }
    } else {
        // Intensity bands from PRECIPITATION_LIMITS, already y-scaled by the core.
        for (index, band) in chart.bands.iter().enumerate() {
            let y_top = bottom - band.upper_y.clamp(0.0, 1.0) * (bottom - top);
            let y_bottom = bottom - band.lower_y.clamp(0.0, 1.0) * (bottom - top);
            cr.set_source_rgba(blue.0, blue.1, blue.2, 0.05 + 0.035 * index as f64);
            cr.rectangle(0.0, y_top, width, (y_bottom - y_top).max(1.0));
            cr.fill().ok();
        }
        cr.set_source_rgba(fr, fg_g, fb, 0.08);
        cr.set_line_width(1.0);
        for band in &chart.bands[..chart.bands.len().saturating_sub(1)] {
            let y = bottom - band.upper_y.clamp(0.0, 1.0) * (bottom - top);
            cr.move_to(0.0, y);
            cr.line_to(width, y);
            cr.stroke().ok();
        }
        cr.set_source_rgba(fr, fg_g, fb, 0.16);
        cr.move_to(0.0, bottom + 0.5);
        cr.line_to(width, bottom + 0.5);
        cr.stroke().ok();

        if points.len() >= 2 {
            cr.move_to(x_for(&points[0]), y_for(&points[0]));
            for point in &points[1..] {
                cr.line_to(x_for(point), y_for(point));
            }
            cr.line_to(x_for(points.last().unwrap()), bottom);
            cr.line_to(x_for(&points[0]), bottom);
            cr.close_path();
            cr.set_source_rgba(blue.0, blue.1, blue.2, 0.10);
            cr.fill().ok();
        }
        for pair in points.windows(2) {
            let (r, g, b, a) = precip_point_color(&pair[1], blue);
            cr.set_source_rgba(r, g, b, a);
            cr.set_line_width(if pair[1].high_res { 2.0 } else { 2.5 });
            cr.move_to(x_for(&pair[0]), y_for(&pair[0]));
            cr.line_to(x_for(&pair[1]), y_for(&pair[1]));
            cr.stroke().ok();
        }
        for point in points.iter().filter(|p| !p.high_res && p.mm_per_hour > 0.0) {
            let (r, g, b, a) = precip_point_color(point, blue);
            cr.set_source_rgba(r, g, b, a);
            cr.arc(x_for(point), y_for(point), 2.5, 0.0, std::f64::consts::TAU);
            cr.fill().ok();
        }
    }

    if let Some(selection) = hover.and_then(|index| chart.selections.get(index)) {
        let x = selection.x * COL_W;
        cr.set_source_rgba(fr, fg_g, fb, 0.06);
        cr.rectangle(x - COL_W / 2.0, top - 4.0, COL_W, bottom - top + 4.0);
        cr.fill().ok();
    }
    if let Some(selection) = selected.and_then(|index| chart.selections.get(index)) {
        let x = selection.x * COL_W;
        cr.set_source_rgba(fr, fg_g, fb, 0.35);
        cr.set_line_width(1.0);
        cr.move_to(x, top - 4.0);
        cr.line_to(x, bottom);
        cr.stroke().ok();
        if probability_only {
            if let Some(probability) = chart
                .probabilities
                .iter()
                .find(|p| (p.x - selection.x).abs() < 1e-6)
            {
                cr.set_source_rgb(blue.0, blue.1, blue.2);
                cr.arc(x, pct_y(probability.probability), 4.0, 0.0, std::f64::consts::TAU);
                cr.fill().ok();
            }
        } else if let Some(point) = selection.point_index.and_then(|index| points.get(index)) {
            let (r, g, b, a) = precip_point_color(point, blue);
            cr.set_source_rgba(r, g, b, a);
            cr.arc(x, y_for(point), 4.0, 0.0, std::f64::consts::TAU);
            cr.fill().ok();
        }
    }

    cr.set_font_size(10.0);
    if !probability_only {
        for tick in &chart.ticks {
            let y = bottom - tick.y.clamp(0.0, 1.0) * (bottom - top);
            cr.set_source_rgba(fr, fg_g, fb, 0.55);
            // Pinned to the viewport edge: the chart scrolls, the scale must not.
            cr.move_to(scroll_x + 6.0, y - 2.0);
            let _ = cr.show_text(&tick.label);
        }
    }

    cr.set_font_size(11.0);
    cr.set_source_rgb(blue.0, blue.1, blue.2);
    for probability in &chart.probabilities {
        text_center(cr, &probability.text, probability.x * COL_W, PROB_Y);
    }

    // Time labels: every 30 minutes in the radar lead-in, every third hour later.
    let mut last_label_x = f64::NEG_INFINITY;
    if points.is_empty() {
        for (hourly_index, probability) in chart.probabilities.iter().enumerate() {
            let ts = api::parse_ts(&probability.timestamp);
            let midnight = ts.is_some_and(|t| t.hour() == 0 && t.minute() == 0);
            if hourly_index % 3 == 0 || midnight {
                let x = probability.x * COL_W;
                if x - last_label_x >= 32.0 {
                    cr.set_source_rgba(fr, fg_g, fb, if midnight { 0.9 } else { 0.7 });
                    text_center(cr, &probability.axis_text, x, TIME_Y);
                    last_label_x = x;
                }
            }
        }
    } else {
        // Union of intensity points and probability-only hours: every hour
        // with data gets exactly one time-axis column, so sparse providers
        // keep the every-third-hour cadence and their midnight weekday mark.
        let mut axis: Vec<(f64, &str, &str, bool)> = points.iter()
            .map(|p| (p.x, p.timestamp.as_str(), p.axis_text.as_str(), p.high_res))
            .collect();
        axis.extend(
            chart.probabilities.iter()
                .filter(|p| !points.iter().any(|q| (q.x - p.x).abs() < 1e-6))
                .map(|p| (p.x, p.timestamp.as_str(), p.axis_text.as_str(), false)),
        );
        axis.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut hourly_index = 0usize;
        for (x, timestamp, axis_text, high_res) in axis {
            let ts = api::parse_ts(timestamp);
            let show = if high_res {
                ts.is_some_and(|t| t.minute() % 30 == 0)
            } else {
                let show = hourly_index % 3 == 0 || ts.is_some_and(|t| t.hour() == 0 && t.minute() == 0);
                hourly_index += 1;
                show
            };
            let x = x * COL_W;
            if show && x - last_label_x >= 32.0 {
                let strong = !high_res && ts.is_some_and(|t| t.hour() == 0);
                cr.set_source_rgba(fr, fg_g, fb, if strong { 0.9 } else { 0.7 });
                text_center(cr, axis_text, x, TIME_Y);
                last_label_x = x;
            }
        }
    }

    let now_x = chart.now_x * COL_W;
    cr.set_source_rgba(fr, fg_g, fb, 0.35);
    cr.set_line_width(1.0);
    cr.set_dash(&[4.0, 4.0], 0.0);
    cr.move_to(now_x, 16.0);
    cr.line_to(now_x, bottom);
    cr.stroke().ok();
    cr.set_dash(&[], 0.0);
    let now_label = tr("Now");
    let pill_w = cr.text_extents(&now_label).map(|e| e.x_advance()).unwrap_or(24.0) + 12.0;
    let pill_x = (now_x - pill_w / 2.0).clamp(1.0, (width - pill_w - 1.0).max(1.0));
    super::rounded_rect(cr, pill_x, 0.0, pill_w, 15.0, 7.5);
    cr.set_source_rgba(blue.0, blue.1, blue.2, 0.16);
    cr.fill().ok();
    cr.set_source_rgb(blue.0, blue.1, blue.2);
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
    fn wind_summary_reports_peaks() {
        let records = vec![record()];
        let units = test_units();
        let chart = precip_chart(&[], None, chrono::Local::now().fixed_offset(), &units);
        let text = summary_line(&records, None, HourlyMode::Wind, &units, &chart);
        assert!(text.contains("18.0 km/h"), "{text}");
        assert!(text.contains("32.0 km/h"), "{text}");
    }

    #[test]
    fn temperature_summary_uses_real_or_missing_temperatures() {
        let units = test_units();
        let chart = precip_chart(&[], None, chrono::Local::now().fixed_offset(), &units);
        let mut first = record();
        first.temperature = Some(3.0);
        let mut second = record();
        second.temperature = Some(3.0);
        let flat = summary_line(&[first, second], None, HourlyMode::Temperature, &units, &chart);
        assert!(flat.contains("temperature 3.0 °C to 3.0 °C"), "{flat}");

        let mut first = record();
        first.temperature = None;
        let mut second = record();
        second.temperature = None;
        let missing = summary_line(&[first, second], None, HourlyMode::Temperature, &units, &chart);
        assert!(!missing.contains("temperature"), "{missing}");
    }

    #[test]
    fn precipitation_summary_uses_core_chart_text_and_scrubbing() {
        let records = vec![record()];
        let units = test_units();
        let now = api::parse_ts("2026-11-30T14:00:00+01:00").unwrap();
        let chart = precip_chart(&records, None, now, &units);
        let overview = summary_line(&records, None, HourlyMode::Precipitation, &units, &chart);
        assert!(overview.contains("0.4 mm/h"), "{overview}");
        let pinned = summary_line(&records, Some(0), HourlyMode::Precipitation, &units, &chart);
        assert!(pinned.contains("0.4 mm/h"), "{pinned}");
        assert!(pinned.contains("Rain"), "{pinned}");
        let index = precip_index_at(chart.points[0].x * COL_W + 2.0, &chart);
        assert_eq!(index, Some(0));
        assert_eq!(precip_index_at(0.0, &precip_chart(&[], None, now, &units)), None);

        let mut probability_only = record();
        probability_only.precipitation = None;
        let probability_chart = precip_chart(&[probability_only.clone()], None, now, &units);
        assert!(probability_chart.points.is_empty());
        let probability_index = precip_index_at(
            probability_chart.probabilities[0].x * COL_W + 2.0,
            &probability_chart,
        );
        assert_eq!(probability_index, Some(0));
        let probability_summary = summary_line(
            &[probability_only],
            probability_index,
            HourlyMode::Precipitation,
            &units,
            &probability_chart,
        );
        assert!(probability_summary.contains("65 %"), "{probability_summary}");

        let mut first = record();
        first.precipitation = None;
        first.precipitation_probability = Some(80.0);
        let mut second = record();
        second.timestamp = "2026-11-30T15:00:00+01:00".to_string();
        second.precipitation_probability = Some(10.0);
        let mixed_records = vec![first, second];
        let mixed_chart = precip_chart(&mixed_records, None, now, &units);
        let mixed_index = precip_index_at(
            mixed_chart.probabilities[0].x * COL_W + 2.0,
            &mixed_chart,
        );
        let mixed_summary = summary_line(
            &mixed_records,
            mixed_index,
            HourlyMode::Precipitation,
            &units,
            &mixed_chart,
        );
        assert!(mixed_summary.contains("80 %"), "{mixed_summary}");
        assert!(!mixed_summary.contains("0.4 mm/h"), "{mixed_summary}");
    }
}
