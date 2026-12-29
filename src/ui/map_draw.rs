//! Drawing and overlay helpers for the weather map.
//!
//! All overlays draw in GTK widget coordinates after projecting WGS84 points
//! through the live shumate `Viewport`, so they stay aligned while panning,
//! zooming or rotating. Pure helpers (frame lookup, expiry selection, drawing)
//! are kept separate from the widget wiring in map.rs.

use crate::i18n::tr;
use regenschirm_core::map_layers::{legend_label, MapLayer, MapLayerLegend, MapLayerLegendStyle};
use regenschirm_core::road_weather::{IceRisk, RoadCluster};
use regenschirm_core::wind_field::{self, WindGrid};
use regenschirm_core::stations::StationCluster;
use crate::storms::StormData;
use crate::units::Units;
use crate::warning_map::{WarningArea, WarningMap};
use glib::prelude::*;
use shumate::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

/// Index of the radar frame closest to `now`, falling back to frame 0 when no
/// timestamp parses; returns `None` for an empty frame list.
pub(super) fn now_frame_index(timestamps: &[String], now: chrono::DateTime<chrono::Utc>) -> Option<usize> {
    if timestamps.is_empty() {
        return None;
    }
    timestamps
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            crate::api::parse_ts(t).map(|ts| (i, (ts.timestamp() - now.timestamp()).abs()))
        })
        .min_by_key(|(_, distance)| *distance)
        .map(|(i, _)| i)
        .or(Some(0))
}
/// Project and fill all rings of a polygon in one Cairo path; holes rely on the
/// caller having set the EvenOdd fill rule. Skips painting when offscreen.
fn draw_rings(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    wf: f64,
    hf: f64,
    viewport: &shumate::Viewport,
    rings: &[Vec<(f64, f64)>],
    fill: (f64, f64, f64, f64),
    stroke: (f64, f64, f64, f64),
    dashed: bool,
) {
    let mut any = false;
    let (mut min_x, mut max_x) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut min_y, mut max_y) = (f64::INFINITY, f64::NEG_INFINITY);
    cr.new_path();
    for ring in rings {
        let mut first = true;
        for &(lat, lon) in ring {
            let (x, y) = viewport.location_to_widget_coords(area, lat, lon);
            if !x.is_finite() || !y.is_finite() { continue; }
            min_x = min_x.min(x); max_x = max_x.max(x);
            min_y = min_y.min(y); max_y = max_y.max(y);
            if first {
                cr.move_to(x, y);
                first = false;
                any = true;
            } else {
                cr.line_to(x, y);
            }
        }
        if !first { cr.close_path(); }
    }
    if !any || max_x < -16.0 || min_x > wf + 16.0 || max_y < -16.0 || min_y > hf + 16.0 {
        cr.new_path();
        return;
    }
    cr.set_source_rgba(fill.0, fill.1, fill.2, fill.3);
    let _ = cr.fill_preserve();
    if dashed {
        cr.set_dash(&[6.0, 4.0], 0.0);
    }
    cr.set_source_rgba(stroke.0, stroke.1, stroke.2, stroke.3);
    let _ = cr.stroke();
    if dashed {
        cr.set_dash(&[], 0.0);
    }
}
fn next_warning_expiry(
    warnings: &WarningMap,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<chrono::DateTime<chrono::Utc>> {
    warnings.areas.iter()
        .filter_map(|warning| warning.expires.as_deref().and_then(crate::api::parse_ts))
        .map(|ts| ts.with_timezone(&chrono::Utc))
        .filter(|ts| *ts > now)
        .min()
}
/// Arm a one-shot timer for the next warning expiry so expired polygons leave
/// the map without waiting for new data; replaces any previous timer.
pub(super) fn schedule_warning_expiry(
    warnings: &Rc<RefCell<WarningMap>>,
    area: &gtk::DrawingArea,
    slot: &Rc<RefCell<Option<glib::SourceId>>>,
) {
    if let Some(id) = slot.borrow_mut().take() {
        id.remove();
    }
    let now = chrono::Utc::now();
    let Some(next) = next_warning_expiry(&warnings.borrow(), now) else { return; };
    let delay = ((next - now).num_milliseconds().max(0) as u64 + 250)
        .min(24u64 * 3600 * 1000);
    let area = area.clone();
    let slot_for_callback = slot.clone();
    let warnings = warnings.clone();
    let id = glib::timeout_add_local_once(
        std::time::Duration::from_millis(delay),
        move || {
            area.queue_draw();
            *slot_for_callback.borrow_mut() = None;
            schedule_warning_expiry(&warnings, &area, &slot_for_callback);
        },
    );
    *slot.borrow_mut() = Some(id);
}
/// Draw active warning polygons tinted by severity; expired warnings are
/// skipped and offscreen bounding boxes are culled on unrotated maps.
pub(super) fn draw_warnings(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    w: i32,
    h: i32,
    viewport: &shumate::Viewport,
    warnings: &WarningMap,
) {
    if warnings.is_empty() || w <= 0 || h <= 0 {
        return;
    }
    let (wf, hf) = (w as f64, h as f64);
    cr.set_fill_rule(gtk::cairo::FillRule::EvenOdd);
    cr.set_line_join(gtk::cairo::LineJoin::Round);
    cr.set_line_width(1.5);

    let now = chrono::Utc::now();
    for warn in &warnings.areas {
        if warn.is_expired(now) {
            continue;
        }
        let (r, g, b) = warn.color;
        for poly in &warn.polygons {
            let (min_lat, max_lat, min_lon, max_lon) = poly.bbox;
            let (x1, y1) = viewport.location_to_widget_coords(area, max_lat, min_lon);
            let (x2, y2) = viewport.location_to_widget_coords(area, min_lat, max_lon);
            // The two-corner cull assumes an unrotated map; rotated corners
            // swap places and would hide visible polygons.
            if viewport.rotation().abs() < 1e-6
                && x1.is_finite() && x2.is_finite() && y1.is_finite() && y2.is_finite()
                && (x2 < -16.0 || x1 > wf + 16.0 || y2 < -16.0 || y1 > hf + 16.0)
            {
                continue;
            }
            draw_rings(
                area,
                cr,
                wf,
                hf,
                viewport,
                &poly.rings,
                (r, g, b, 0.20),
                (r, g, b, 0.85),
                warn.scope != regenschirm_core::api::WarningScope::Commune,
            );
        }
    }
}
pub(super) fn warning_popover(area: &WarningArea, units: Units) -> gtk::Popover {
    let pop = gtk::Popover::new();
    let box_ = gtk::Box::new(gtk::Orientation::Vertical, 6);
    box_.set_size_request(260, -1);
    box_.set_margin_top(10);
    box_.set_margin_bottom(10);
    box_.set_margin_start(12);
    box_.set_margin_end(12);

    if let Some(scope_text) = regenschirm_core::alerts::scope_label(area.scope) {
        let scope = gtk::Label::new(Some(&scope_text));
        scope.add_css_class("alert-badge");
        scope.set_halign(gtk::Align::Start);
        box_.append(&scope);
    }

    let title = gtk::Label::new(Some(if area.headline.is_empty() {
        &area.event
    } else {
        &area.headline
    }));
    title.add_css_class("heading");
    title.set_xalign(0.0);
    title.set_wrap(true);
    title.set_max_width_chars(38);
    box_.append(&title);

    if let Some(area_desc) = area.area_desc.as_deref().filter(|s| !s.trim().is_empty()) {
        let area_label = gtk::Label::new(Some(area_desc));
        area_label.add_css_class("caption");
        area_label.add_css_class("dim-label");
        area_label.set_xalign(0.0);
        area_label.set_wrap(true);
        area_label.set_max_width_chars(40);
        box_.append(&area_label);
    }

    let validity = regenschirm_core::alerts::validity_text_at(
        area.onset.as_deref(),
        area.expires.as_deref(),
        &units,
        chrono::Utc::now(),
    );
    if !validity.is_empty() {
        let valid = gtk::Label::new(Some(&validity));
        valid.add_css_class("caption");
        valid.add_css_class("dim-label");
        valid.set_xalign(0.0);
        box_.append(&valid);
    }

    if !area.description.is_empty() {
        let desc = gtk::Label::new(Some(&area.description));
        desc.set_xalign(0.0);
        desc.set_wrap(true);
        desc.set_max_width_chars(40);
        box_.append(&desc);
    }

    if let Some(instr) = &area.instruction {
        let il = gtk::Label::new(Some(instr));
        il.add_css_class("caption");
        il.add_css_class("dim-label");
        il.set_xalign(0.0);
        il.set_wrap(true);
        il.set_max_width_chars(40);
        box_.append(&il);
    }

    pop.set_child(Some(&box_));
    pop
}
/// Draw lightning forecast areas and storm-cell bolts for the active radar time
/// bucket (or the whole recent window when no radar timeline exists).
/// Draw clustered station markers and record their widget-space hit targets.
pub(super) fn draw_stations(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    w: i32,
    h: i32,
    viewport: &shumate::Viewport,
    clusters: &[StationCluster],
    hits: &mut Vec<(f64, f64, usize)>,
) {
    hits.clear();
    if w <= 0 || h <= 0 || clusters.is_empty() {
        return;
    }
    for (idx, cluster) in clusters.iter().enumerate() {
        let (x, y) = viewport.location_to_widget_coords(area, cluster.lat, cluster.lon);
        if !marker_in_bounds(x, y, w, h) {
            continue;
        }
        draw_cluster_marker(
            cr,
            x,
            y,
            idx,
            cluster.count,
            cluster_radius(cluster.count, 5.5),
            (0.11, 0.45, 0.86),
            hits,
        );
    }
}

pub(super) fn road_risk_color(risk: IceRisk) -> (f64, f64, f64) {
    match risk {
        IceRisk::None => (0x2e as f64 / 255.0, 0x7d as f64 / 255.0, 0x32 as f64 / 255.0),
        IceRisk::Caution => (0xf5 as f64 / 255.0, 0x9e as f64 / 255.0, 0x0b as f64 / 255.0),
        IceRisk::High => (0xe0 as f64 / 255.0, 0x1b as f64 / 255.0, 0x24 as f64 / 255.0),
    }
}

/// Draw clustered road-weather markers tinted by ice risk and record hit targets.
pub(super) fn draw_road_weather(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    w: i32,
    h: i32,
    viewport: &shumate::Viewport,
    clusters: &[RoadCluster],
    hits: &mut Vec<(f64, f64, usize)>,
) {
    hits.clear();
    if w <= 0 || h <= 0 || clusters.is_empty() {
        return;
    }
    for (idx, cluster) in clusters.iter().enumerate() {
        let (x, y) = viewport.location_to_widget_coords(area, cluster.lat, cluster.lon);
        if !marker_in_bounds(x, y, w, h) {
            continue;
        }
        draw_cluster_marker(
            cr,
            x,
            y,
            idx,
            cluster.count,
            cluster_radius(cluster.count, 6.0),
            road_risk_color(cluster.risk),
            hits,
        );
    }
}

fn marker_in_bounds(x: f64, y: f64, w: i32, h: i32) -> bool {
    x.is_finite()
        && y.is_finite()
        && x >= -24.0
        && x <= w as f64 + 24.0
        && y >= -24.0
        && y <= h as f64 + 24.0
}

fn cluster_radius(count: usize, single: f64) -> f64 {
    if count > 1 {
        (7.0_f64 + (count as f64).sqrt() * 2.0).min(18.0_f64)
    } else {
        single
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_cluster_marker(
    cr: &gtk::cairo::Context,
    x: f64,
    y: f64,
    idx: usize,
    count: usize,
    radius: f64,
    color: (f64, f64, f64),
    hits: &mut Vec<(f64, f64, usize)>,
) {
    cr.new_path();
    cr.arc(x, y, radius + 1.5, 0.0, std::f64::consts::TAU);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.92);
    let _ = cr.fill();
    cr.new_path();
    cr.arc(x, y, radius, 0.0, std::f64::consts::TAU);
    let (r, g, b) = color;
    cr.set_source_rgba(r, g, b, 0.95);
    let _ = cr.fill();
    if count > 1 {
        let text = count.to_string();
        cr.select_font_face("Sans", gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Bold);
        cr.set_font_size(11.0);
        if let Ok(ext) = cr.text_extents(&text) {
            cr.move_to(
                x - ext.width() / 2.0 - ext.x_bearing(),
                y - ext.height() / 2.0 - ext.y_bearing(),
            );
            cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
            let _ = cr.show_text(&text);
        }
        cr.new_path();
    }
    hits.push((x, y, idx));
}

pub(super) fn draw_storms(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    w: i32,
    h: i32,
    viewport: &shumate::Viewport,
    storms: &StormData,
    bucket: Option<i64>,
    radar_available: bool,
) {
    if storms.is_empty() || w <= 0 || h <= 0 {
        return;
    }
    // First radar frames still downloading keeps the old current-bucket
    // fallback; only maps without any radar timeline (DMI/FMI lightning)
    // aggregate the whole recent window.
    let bucket = crate::storms::display_bucket(
        radar_available,
        bucket,
        crate::storms::bucket_epoch(chrono::Utc::now().timestamp()),
    );
    let all_cells;
    let (cells, areas): (&[crate::storms::StormCell], &[crate::storms::LightningArea]) =
        match bucket {
            Some(b) => storms.at_bucket(b),
            None => {
                all_cells = storms.all_cells();
                (&all_cells, &[])
            }
        };
    if cells.is_empty() && areas.is_empty() && storms.clusters().is_empty() {
        return;
    }
    let (wf, hf) = (w as f64, h as f64);

    // Violet lightning forecast polygons underneath storm-cell bolts.
    cr.set_fill_rule(gtk::cairo::FillRule::EvenOdd);
    cr.set_line_join(gtk::cairo::LineJoin::Round);
    cr.set_line_width(1.8);
    for poly in areas {
        draw_rings(
            area,
            cr,
            wf,
            hf,
            viewport,
            &poly.rings,
            (0.753, 0.380, 0.796, 0.24),
            (0.753, 0.380, 0.796, 0.92),
            false,
        );
    }

    // Dashed historical cluster tracks, coloured by severity.
    for cluster in storms.clusters() {
        let (r, g, b) = hex_rgb(cluster.severity.color_hex());
        cr.save().ok();
        cr.set_dash(&[5.0, 4.0], 0.0);
        cr.set_line_width(2.0);
        cr.set_source_rgba(r, g, b, 0.9);
        for part in &cluster.track {
            if part.len() < 2 {
                continue;
            }
            cr.new_path();
            let mut started = false;
            for &(lat, lon) in part {
                let (x, y) = viewport.location_to_widget_coords(area, lat, lon);
                if !x.is_finite() || !y.is_finite() {
                    continue;
                }
                if started {
                    cr.line_to(x, y);
                } else {
                    cr.move_to(x, y);
                    started = true;
                }
            }
            if started {
                let _ = cr.stroke();
            }
        }
        cr.restore().ok();
    }

    for cell in cells {
        let (x, y) = viewport.location_to_widget_coords(area, cell.lat, cell.lon);
        if !x.is_finite()
            || !y.is_finite()
            || x < -MAX_ARROW_LEN
            || x > wf + MAX_ARROW_LEN
            || y < -MAX_ARROW_LEN
            || y > hf + MAX_ARROW_LEN
        {
            continue;
        }
        if let Some((elat, elon)) = cell.motion_endpoint(30.0) {
            let (ex, ey) = viewport.location_to_widget_coords(area, elat, elon);
            if ex.is_finite() && ey.is_finite() {
                draw_motion_arrow(cr, x, y, ex, ey);
            }
        }
        draw_bolt(cr, x, y, 1.0);
    }
}

const MAX_ARROW_LEN: f64 = 64.0;

/// Draw a motion vector arrow representing the 30-minute cell displacement,
/// clamped to readable screen lengths.
fn draw_motion_arrow(cr: &gtk::cairo::Context, x1: f64, y1: f64, x2: f64, y2: f64) {
    let (dx, dy) = (x2 - x1, y2 - y1);
    let len = dx.hypot(dy);
    if len < 2.0 {
        return;
    }
    let scale = len.clamp(22.0, MAX_ARROW_LEN) / len;
    let (ux, uy) = (dx / len, dy / len);
    let (tx, ty) = (x1 + dx * scale, y1 + dy * scale);
    let head = 6.0;
    let wing = 3.5;
    let (bx, by) = (tx - ux * head, ty - uy * head);
    let tri = || {
        cr.move_to(tx, ty);
        cr.line_to(bx + uy * wing, by - ux * wing);
        cr.line_to(bx - uy * wing, by + ux * wing);
        cr.close_path();
    };

    cr.set_line_cap(gtk::cairo::LineCap::Round);
    cr.set_line_join(gtk::cairo::LineJoin::Round);
    // Dark outline for legibility over radar/map tiles.
    cr.set_source_rgba(0.10, 0.08, 0.14, 0.72);
    cr.set_line_width(3.6);
    cr.move_to(x1, y1);
    cr.line_to(bx, by);
    let _ = cr.stroke();
    cr.set_line_width(1.8);
    tri();
    let _ = cr.stroke();

    cr.set_source_rgba(1.0, 0.85, 0.25, 0.95);
    cr.set_line_width(1.8);
    cr.move_to(x1, y1);
    cr.line_to(bx, by);
    let _ = cr.stroke();
    tri();
    let _ = cr.fill();
}
fn draw_bolt(cr: &gtk::cairo::Context, cx: f64, cy: f64, scale: f64) {
    const PTS: [(f64, f64); 6] = [
        (1.5, -8.0),
        (-5.0, 1.0),
        (-0.5, 1.0),
        (-2.0, 8.0),
        (5.0, -1.0),
        (0.5, -1.0),
    ];
    cr.new_path();
    for (i, &(dx, dy)) in PTS.iter().enumerate() {
        let (x, y) = (cx + dx * scale, cy + dy * scale);
        if i == 0 { cr.move_to(x, y); } else { cr.line_to(x, y); }
    }
    cr.close_path();
    cr.set_line_join(gtk::cairo::LineJoin::Round);
    cr.set_line_width(2.4 * scale);
    cr.set_source_rgba(0.08, 0.08, 0.10, 0.9);
    let _ = cr.stroke_preserve();
    cr.set_source_rgb(0.98, 0.84, 0.18);
    let _ = cr.fill();
}
/// Compass needle that follows the viewport rotation and stays visible at north.
pub(super) fn draw_compass(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    w: i32,
    h: i32,
    rotation: f64,
) {
    let (wf, hf) = (w as f64, h as f64);
    if wf <= 0.0 || hf <= 0.0 {
        return;
    }
    let radius = wf.min(hf) * 0.5;
    cr.translate(wf / 2.0, hf / 2.0);
    cr.rotate(rotation);

    let fg = area.color();
    cr.new_path();
    cr.move_to(0.0, radius);
    cr.line_to(radius * 0.38, 0.0);
    cr.line_to(-radius * 0.38, 0.0);
    cr.close_path();
    cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.45);
    let _ = cr.fill();

    cr.new_path();
    cr.move_to(0.0, -radius);
    cr.line_to(radius * 0.38, 0.0);
    cr.line_to(-radius * 0.38, 0.0);
    cr.close_path();
    cr.set_source_rgb(0xe0 as f64 / 255.0, 0x1b as f64 / 255.0, 0x24 as f64 / 255.0);
    let _ = cr.fill();

    cr.arc(0.0, 0.0, radius * 0.12, 0.0, std::f64::consts::TAU);
    cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.8);
    let _ = cr.fill();
}
pub(super) fn layer_toggle_with_label(
    icon: &str,
    label: &str,
    active: bool,
) -> (gtk::ToggleButton, gtk::Label) {
    let toggle = gtk::ToggleButton::new();
    toggle.set_active(active);
    toggle.add_css_class("flat");
    toggle.add_css_class("map-layer-row");
    toggle.set_hexpand(true);
    toggle.set_tooltip_text(Some(label));
    toggle.update_property(&[gtk::accessible::Property::Label(label)]);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let img = gtk::Image::from_icon_name(icon);
    img.set_pixel_size(16);
    img.set_valign(gtk::Align::Center);
    let text = gtk::Label::new(Some(label));
    text.set_xalign(0.0);
    text.set_hexpand(true);
    let check = gtk::Image::from_icon_name("object-select-symbolic");
    check.set_pixel_size(16);
    check.set_valign(gtk::Align::Center);
    check.set_visible(active);
    row.append(&img);
    row.append(&text);
    row.append(&check);
    toggle.set_child(Some(&row));
    toggle.connect_toggled(move |b| check.set_visible(b.is_active()));
    (toggle, text)
}
pub(super) fn layer_toggle(icon: &str, label: &str, active: bool) -> gtk::ToggleButton {
    layer_toggle_with_label(icon, label, active).0
}
/// Build the model-layer legend from the same verified metadata the Android
/// app uses (units, color stops, wind-barb/arrow explanation).
pub(super) fn model_legend(layer: &MapLayer, comma: bool) -> gtk::Box {
    model_legend_for(&layer.legend, comma)
}

/// Build a legend box from shared legend metadata (also used by HymecNG and
/// the animated wind-flow layer).
pub(super) fn model_legend_for(legend: &MapLayerLegend, comma: bool) -> gtk::Box {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let title = gtk::Label::new(Some(&tr(legend.period_key)));
    title.add_css_class("caption");
    title.add_css_class("dim-label");
    title.set_xalign(0.0);
    title.set_hexpand(true);
    head.append(&title);
    if !legend.unit.is_empty() {
        let unit = gtk::Label::new(Some(legend.unit));
        unit.add_css_class("caption");
        unit.add_css_class("dim-label");
        head.append(&unit);
    }
    root.append(&head);
    match legend.style {
        MapLayerLegendStyle::ColorScale | MapLayerLegendStyle::WindArrows => {
            if !legend.stops.is_empty() {
                let legend = *legend;
                let long_labels = legend
                    .stops
                    .iter()
                    .any(|stop| tr(stop.label).chars().count() > 6);
                let bar = gtk::DrawingArea::new();
                bar.set_content_height(if long_labels { 12 } else { 38 });
                bar.set_hexpand(true);
                bar.set_draw_func(move |area, cr, w, _h| {
                    draw_model_bar(area, cr, w, &legend, comma, !long_labels);
                });
                root.append(&bar);
                if long_labels {
                    let flow = gtk::FlowBox::new();
                    flow.set_selection_mode(gtk::SelectionMode::None);
                    flow.set_column_spacing(12);
                    flow.set_row_spacing(4);
                    for stop in legend.stops {
                        let item = gtk::Box::new(gtk::Orientation::Horizontal, 4);
                        let swatch = gtk::DrawingArea::new();
                        swatch.set_content_width(10);
                        swatch.set_content_height(10);
                        swatch.set_valign(gtk::Align::Center);
                        let color = stop.color_hex;
                        swatch.set_draw_func(move |_a, cr, w, h| {
                            let (r, g, b) = hex_rgb(color);
                            cr.set_source_rgb(r, g, b);
                            cr.rectangle(0.0, 0.0, w as f64, h as f64);
                            let _ = cr.fill();
                        });
                        let label = gtk::Label::new(Some(&tr(stop.label)));
                        label.add_css_class("caption");
                        label.add_css_class("dim-label");
                        item.append(&swatch);
                        item.append(&label);
                        flow.insert(&item, -1);
                    }
                    root.append(&flow);
                }
            }
        }
        MapLayerLegendStyle::WindBarbs => {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            for (kind, key) in [
                (0, "Calm"),
                (1, "Half barb"),
                (2, "Full barb"),
                (3, "Pennant"),
            ] {
                let item = gtk::Box::new(gtk::Orientation::Vertical, 2);
                item.set_halign(gtk::Align::Start);
                let swatch = gtk::DrawingArea::new();
                swatch.set_content_width(28);
                swatch.set_content_height(28);
                swatch.set_draw_func(move |area, cr, w, h| {
                    draw_wind_barb_legend(area, cr, w, h, kind);
                });
                let label = gtk::Label::new(Some(&tr(key)));
                label.add_css_class("caption");
                label.add_css_class("dim-label");
                item.append(&swatch);
                item.append(&label);
                row.append(&item);
            }
            root.append(&row);
        }
        MapLayerLegendStyle::Qualitative => {}
    }
    let description = gtk::Label::new(Some(&tr(legend.description_key)));
    description.add_css_class("caption");
    description.add_css_class("dim-label");
    description.set_xalign(0.0);
    description.set_wrap(true);
    description.set_max_width_chars(64);
    root.append(&description);
    root
}

fn hex_rgb(hex: &str) -> (f64, f64, f64) {
    let raw = hex.trim_start_matches('#');
    if raw.len() != 6 {
        return (0.5, 0.5, 0.5);
    }
    let parse = |start: usize| u8::from_str_radix(&raw[start..start + 2], 16).unwrap_or(128) as f64 / 255.0;
    (parse(0), parse(2), parse(4))
}

fn draw_model_bar(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    w: i32,
    legend: &regenschirm_core::map_layers::MapLayerLegend,
    comma: bool,
    show_labels: bool,
) {
    let stops = legend.stops;
    if stops.is_empty() || w <= 0 {
        return;
    }
    let wf = w as f64;
    let seg = wf / stops.len() as f64;
    let bar_h = 10.0;
    for (i, stop) in stops.iter().enumerate() {
        let (r, g, b) = hex_rgb(stop.color_hex);
        cr.set_source_rgb(r, g, b);
        cr.rectangle(i as f64 * seg, 0.0, seg + 0.5, bar_h);
        let _ = cr.fill();
    }
    let fg = area.color();
    cr.select_font_face("Sans", gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Normal);
    cr.set_font_size(10.0);
    cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.7);
    if !show_labels {
        return;
    }
    for (i, stop) in stops.iter().enumerate() {
        if stop.label.is_empty() {
            continue;
        }
        let label = tr(&legend_label(stop.label, comma));
        if let Ok(ext) = cr.text_extents(&label) {
            let x = seg * (i as f64 + 0.5) - ext.x_advance() / 2.0;
            let x = x.clamp(0.0, (wf - ext.x_advance()).max(0.0));
            cr.move_to(x, 28.0);
            let _ = cr.show_text(&label);
        }
    }
}

fn draw_wind_barb_legend(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    w: i32,
    h: i32,
    kind: u8,
) {
    let (wf, hf) = (w as f64, h as f64);
    let fg = area.color();
    cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.9);
    cr.set_line_width(1.6);
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    let cx = wf / 2.0;
    if kind == 0 {
        cr.arc(cx, hf / 2.0, wf.min(hf) * 0.2, 0.0, std::f64::consts::TAU);
        let _ = cr.stroke();
        return;
    }
    let top = 3.0;
    let bottom = hf - 3.0;
    cr.move_to(cx, bottom);
    cr.line_to(cx, top);
    let _ = cr.stroke();
    match kind {
        1 => {
            cr.move_to(cx, top);
            cr.line_to(cx + wf * 0.18, top + hf * 0.10);
            let _ = cr.stroke();
        }
        2 => {
            cr.move_to(cx, top);
            cr.line_to(cx + wf * 0.40, top + hf * 0.24);
            let _ = cr.stroke();
        }
        _ => {
            cr.move_to(cx, top);
            cr.line_to(cx + wf * 0.36, top + hf * 0.20);
            cr.line_to(cx, top + hf * 0.20);
            cr.close_path();
            let _ = cr.fill();
        }
    }
}

pub(super) const WIND_PARTICLE_COUNT: usize = 350;
const WIND_TRAIL_LEN: usize = 6;
/// Visual advection speed in screen pixels per second per m/s of wind.
const WIND_VISUAL_SPEED: f64 = 4.0;

#[derive(Clone)]
pub(super) struct WindParticle {
    pub lat: f64,
    pub lon: f64,
    age: f32,
    max_age: f32,
    trail: [(f64, f64); WIND_TRAIL_LEN],
    trail_len: usize,
}

pub(super) struct WindRng(u64);

impl WindRng {
    pub(super) fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn spawn_wind_particle(rng: &mut WindRng, bounds: (f64, f64, f64, f64)) -> WindParticle {
    let (north, south, west, east) = bounds;
    let lat = south + rng.next_f64() * (north - south);
    let lon = west + rng.next_f64() * (east - west);
    WindParticle {
        lat,
        lon,
        age: 0.0,
        max_age: 1.2 + rng.next_f64() as f32 * 1.8,
        trail: [(lat, lon); WIND_TRAIL_LEN],
        trail_len: 1,
    }
}

fn push_wind_trail(particle: &mut WindParticle) {
    let point = (particle.lat, particle.lon);
    if particle.trail_len < WIND_TRAIL_LEN {
        particle.trail[particle.trail_len] = point;
        particle.trail_len += 1;
    } else {
        particle.trail.copy_within(1..WIND_TRAIL_LEN, 0);
        particle.trail[WIND_TRAIL_LEN - 1] = point;
    }
}

fn wind_bounds(grid: &WindGrid, view: (f64, f64, f64, f64)) -> Option<(f64, f64, f64, f64)> {
    let north = view.0.min(grid.north);
    let south = view.1.max(grid.south);
    let west = view.2.max(grid.west);
    let east = view.3.min(grid.east);
    (north > south && east > west).then_some((north, south, west, east))
}

/// Advance the particle set by one frame; respawn expired or out-of-view
/// particles so density stays even across pans and zooms.
pub(super) fn step_wind_particles(
    particles: &mut Vec<WindParticle>,
    grid: &WindGrid,
    view: (f64, f64, f64, f64),
    zoom: f64,
    dt: f32,
    rng: &mut WindRng,
) {
    let Some(bounds) = wind_bounds(grid, view) else {
        particles.clear();
        return;
    };
    if particles.is_empty() {
        for _ in 0..WIND_PARTICLE_COUNT {
            particles.push(spawn_wind_particle(rng, bounds));
        }
        return;
    }
    let zoom = zoom.clamp(0.0, 22.0);
    let lat_rad = ((bounds.0 + bounds.1) * 0.5).to_radians();
    let meters_per_px = (40_075_016.686 * lat_rad.cos() / (512.0 * 2f64.powf(zoom))).max(1.0);
    for particle in particles.iter_mut() {
        particle.age += dt;
        let in_bounds = particle.lat >= bounds.1
            && particle.lat <= bounds.0
            && particle.lon >= bounds.2
            && particle.lon <= bounds.3;
        let Some((u, v)) = grid.sample(particle.lat, particle.lon) else {
            *particle = spawn_wind_particle(rng, bounds);
            continue;
        };
        if !in_bounds || particle.age >= particle.max_age {
            *particle = spawn_wind_particle(rng, bounds);
            continue;
        }
        let metres = WIND_VISUAL_SPEED * dt as f64 * meters_per_px;
        let dlat = v as f64 * metres / 111_320.0;
        let dlon = u as f64 * metres
            / (111_320.0 * particle.lat.to_radians().cos().max(0.15));
        particle.lat = (particle.lat + dlat).clamp(-85.0, 85.0);
        particle.lon += dlon;
        if grid.sample(particle.lat, particle.lon).is_none() {
            *particle = spawn_wind_particle(rng, bounds);
        } else {
            push_wind_trail(particle);
        }
    }
}

/// Draw the animated wind-flow particles as short, speed-coloured streaks.
pub(super) fn draw_wind_particles(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    w: i32,
    h: i32,
    viewport: &shumate::Viewport,
    grid: &WindGrid,
    particles: &[WindParticle],
) {
    if w <= 0 || h <= 0 || particles.is_empty() {
        return;
    }
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    cr.set_line_join(gtk::cairo::LineJoin::Round);
    for particle in particles {
        let (u, v) = grid.sample(particle.lat, particle.lon).unwrap_or((0.0, 0.0));
        let [r, g, b, a] = wind_field::speed_color_rgba(u.hypot(v));
        let mut previous: Option<(f64, f64)> = None;
        cr.new_path();
        for &(lat, lon) in particle.trail.iter().take(particle.trail_len) {
            let (x, y) = viewport.location_to_widget_coords(area, lat, lon);
            if !x.is_finite() || !y.is_finite() {
                previous = None;
                continue;
            }
            if let Some((px, py)) = previous {
                cr.move_to(px, py);
                cr.line_to(x, y);
            }
            previous = Some((x, y));
        }
        cr.set_source_rgba(
            r as f64 / 255.0,
            g as f64 / 255.0,
            b as f64 / 255.0,
            (a as f64 / 255.0) * 0.85,
        );
        cr.set_line_width(1.6);
        let _ = cr.stroke();
        if let Some((x, y)) = previous {
            cr.new_path();
            cr.arc(x, y, 1.25, 0.0, std::f64::consts::TAU);
            cr.set_source_rgba(
                r as f64 / 255.0,
                g as f64 / 255.0,
                b as f64 / 255.0,
                (a as f64 / 255.0).min(0.95),
            );
            let _ = cr.fill();
        }
    }
}

pub(super) struct Legend {
    pub(super) root: gtk::Widget,
    pub(super) intensity: gtk::Widget,
    pub(super) storm: gtk::Widget,
    pub(super) area: gtk::Widget,
    pub(super) warn: gtk::Widget,
}
/// Build the radar/storm/warning legend; returns its sub-widgets so map.rs can
/// show and hide individual entries with the layer toggles.
pub(super) fn legend(comma: bool) -> Legend {
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let title = gtk::Label::new(Some(&tr("Radar intensity")));
    title.add_css_class("caption");
    title.add_css_class("dim-label");
    title.set_xalign(0.0);
    title.set_hexpand(true);
    let unit = gtk::Label::new(Some("mm/h"));
    unit.add_css_class("caption");
    unit.add_css_class("dim-label");
    head.append(&title);
    head.append(&unit);

    let bar = gtk::DrawingArea::new();
    bar.set_content_height(32);
    bar.set_hexpand(true);
    bar.set_draw_func(move |area, cr, w, h| draw_intensity(area, cr, w, h, comma));

    let bolt_swatch = gtk::DrawingArea::new();
    bolt_swatch.set_content_width(16);
    bolt_swatch.set_content_height(16);
    bolt_swatch.set_valign(gtk::Align::Center);
    bolt_swatch.set_draw_func(|_a, cr, w, h| {
        draw_bolt(cr, w as f64 / 2.0, h as f64 / 2.0, 0.8);
    });
    let bolt_label = gtk::Label::new(Some(&tr("Lightning")));
    bolt_label.add_css_class("caption");
    let bolt_item = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    bolt_item.append(&bolt_swatch);
    bolt_item.append(&bolt_label);

    let area_swatch = gtk::DrawingArea::new();
    area_swatch.set_content_width(14);
    area_swatch.set_content_height(14);
    area_swatch.set_valign(gtk::Align::Center);
    area_swatch.set_draw_func(|_a, cr, w, h| {
        super::rounded_rect(cr, 1.0, 1.0, w as f64 - 2.0, h as f64 - 2.0, 3.0);
        cr.set_source_rgba(0.753, 0.380, 0.796, 0.28);
        let _ = cr.fill_preserve();
        cr.set_line_width(1.6);
        cr.set_source_rgba(0.753, 0.380, 0.796, 0.95);
        let _ = cr.stroke();
    });
    let area_label = gtk::Label::new(Some(&tr("Lightning area")));
    area_label.add_css_class("caption");
    let area_item = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    area_item.append(&area_swatch);
    area_item.append(&area_label);

    let warn_swatch = gtk::DrawingArea::new();
    warn_swatch.set_content_width(14);
    warn_swatch.set_content_height(14);
    warn_swatch.set_valign(gtk::Align::Center);
    warn_swatch.set_draw_func(|_a, cr, w, h| {
        super::rounded_rect(cr, 1.0, 1.0, w as f64 - 2.0, h as f64 - 2.0, 3.0);
        cr.set_source_rgba(1.0, 0.47, 0.0, 0.25);
        let _ = cr.fill_preserve();
        cr.set_line_width(1.6);
        cr.set_source_rgba(1.0, 0.47, 0.0, 0.9);
        let _ = cr.stroke();
    });
    let warn_label = gtk::Label::new(Some(&tr("Warning area (tap for details)")));
    warn_label.add_css_class("caption");
    let warn_item = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    warn_item.append(&warn_swatch);
    warn_item.append(&warn_label);

    let storm_row = gtk::FlowBox::new();
    storm_row.set_selection_mode(gtk::SelectionMode::None);
    storm_row.set_max_children_per_line(3);
    storm_row.set_min_children_per_line(1);
    storm_row.set_column_spacing(14);
    storm_row.set_row_spacing(4);
    storm_row.insert(&bolt_item, -1);
    storm_row.insert(&area_item, -1);
    storm_row.insert(&warn_item, -1);

    let intensity = gtk::Box::new(gtk::Orientation::Vertical, 6);
    intensity.append(&head);
    intensity.append(&bar);
    let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
    root.append(&intensity);
    root.append(&storm_row);

    Legend {
        root: root.upcast(),
        intensity: intensity.upcast(),
        // Hide the FlowBoxChild wrapper; hiding the inner box leaves an empty slot.
        storm: bolt_item.parent().expect("flow child"),
        area: area_item.parent().expect("flow child"),
        warn: warn_item.parent().expect("flow child"),
    }
}
fn draw_intensity(area: &gtk::DrawingArea, cr: &gtk::cairo::Context, w: i32, h: i32, comma: bool) {
    const COLORS: [[u8; 3]; 6] = [
        [0x99, 0xc1, 0xf1],
        [0x35, 0x84, 0xe4],
        [0x33, 0xd1, 0x7a],
        [0xf6, 0xd3, 0x2d],
        [0xff, 0x78, 0x00],
        [0xe0, 0x1b, 0x24],
    ];
    let labels: [&str; 6] = if comma {
        ["<0,5", "0,5–2", "2–5", "5–10", "10–20", ">20"]
    } else {
        ["<0.5", "0.5–2", "2–5", "5–10", "10–20", ">20"]
    };
    let (wf, _hf) = (w as f64, h as f64);
    let seg = wf / 6.0;
    let bar_h = 10.0;
    cr.save().ok();
    super::rounded_rect(cr, 0.0, 0.0, wf, bar_h, 5.0);
    cr.clip();
    for (i, c) in COLORS.iter().enumerate() {
        cr.set_source_rgb(c[0] as f64 / 255.0, c[1] as f64 / 255.0, c[2] as f64 / 255.0);
        cr.rectangle(i as f64 * seg, 0.0, seg + 0.5, bar_h);
        cr.fill().ok();
    }
    cr.restore().ok();

    let fg = area.color();
    cr.select_font_face("Sans", gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Normal);
    cr.set_font_size(10.0);
    cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.7);
    for (i, label) in labels.iter().enumerate() {
        if let Ok(ext) = cr.text_extents(label) {
            cr.move_to(seg * (i as f64 + 0.5) - ext.x_advance() / 2.0, 27.0);
            let _ = cr.show_text(label);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warning_expiry_moves_to_the_next_warning() {
        let area = |expires: &str| WarningArea {
            event: "Wind".into(),
            severity: "moderate".into(),
            color: (1.0, 0.8, 0.0),
            headline: "Wind".into(),
            description: String::new(),
            instruction: None,
            onset: None,
            expires: Some(expires.into()),
            polygons: Vec::new(),
            hit_iso: None,
            hit_emma_ids: Vec::new(),
            scope: regenschirm_core::api::WarningScope::Commune,
            identifier: None,
            area_desc: None,
            sender_name: None,
        };
        let warnings = WarningMap { areas: vec![
            area("2026-12-17T10:02:00+00:00"),
            area("2026-12-17T10:01:00+00:00"),
            area("2026-12-17T09:59:00+00:00"),
        ]};
        let at = |value: &str| {
            chrono::DateTime::parse_from_rfc3339(value).unwrap().with_timezone(&chrono::Utc)
        };
        assert_eq!(
            next_warning_expiry(&warnings, at("2026-12-17T10:00:00+00:00")),
            Some(at("2026-12-17T10:01:00+00:00")),
        );
        assert_eq!(
            next_warning_expiry(&warnings, at("2026-12-17T10:01:30+00:00")),
            Some(at("2026-12-17T10:02:00+00:00")),
        );
        assert_eq!(next_warning_expiry(&warnings, at("2026-12-17T10:02:00+00:00")), None);
    }

    #[test]
    fn wind_particles_advect_and_respawn() {
        let grid = WindGrid {
            width: 3,
            height: 2,
            north: 50.0,
            south: 49.5,
            west: 10.0,
            east: 10.75,
            u: vec![10.0; 6],
            v: vec![5.0; 6],
        };
        let view = (49.9, 49.6, 10.1, 10.6);
        let particle = WindParticle {
            lat: 49.75,
            lon: 10.375,
            age: 0.0,
            max_age: 10.0,
            trail: [(49.75, 10.375); WIND_TRAIL_LEN],
            trail_len: 1,
        };
        let mut particles = vec![particle];
        let mut rng = WindRng::new(7);
        step_wind_particles(&mut particles, &grid, view, 7.0, 0.033, &mut rng);
        let moved = &particles[0];
        assert!(moved.lon > 10.375);
        assert!(moved.lat > 49.75);
        assert_eq!(moved.trail_len, 2);
        assert_eq!(moved.trail[0], (49.75, 10.375));
        // An expired particle is respawned inside the grid/view overlap.
        particles[0].age = 11.0;
        step_wind_particles(&mut particles, &grid, view, 7.0, 0.033, &mut rng);
        let respawned = &particles[0];
        assert!((49.6..=49.9).contains(&respawned.lat));
        assert!((10.1..=10.6).contains(&respawned.lon));
        assert_eq!(respawned.age, 0.0);
        assert_eq!(respawned.trail_len, 1);
    }

    #[test]
    fn now_frame_index_picks_closest_frame() {
        assert_eq!(now_frame_index(&[], chrono::Utc::now()), None);
        let frames = vec![
            "2026-01-01T14:00:00+00:00".to_string(),
            "2026-01-01T14:05:00+00:00".to_string(),
        ];
        let at = |value: &str| {
            chrono::DateTime::parse_from_rfc3339(value).unwrap().with_timezone(&chrono::Utc)
        };
        assert_eq!(now_frame_index(&frames, at("2026-01-01T14:04:00+00:00")), Some(1));
        // A tie keeps the earlier frame.
        assert_eq!(now_frame_index(&frames, at("2026-01-01T14:02:30+00:00")), Some(0));
        let garbage = vec!["not a timestamp".to_string()];
        assert_eq!(now_frame_index(&garbage, chrono::Utc::now()), Some(0));
    }
}
