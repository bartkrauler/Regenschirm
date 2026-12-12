//! Small Cairo visualisations for the Bento metric cards and the 48-hour wind strip.

use crate::api;
use crate::ui::tint;
use chrono::{DateTime, FixedOffset, Timelike};
use gtk::prelude::*;
use std::f64::consts::TAU;

/// Meteorological wind direction is where wind comes from (0° = north);
/// arrows show where the air moves to, clockwise from 12 o'clock.
pub fn wind_flow_radians(from_deg: f64) -> f64 {
    ((from_deg + 180.0).rem_euclid(360.0)).to_radians()
}

/// Colour for wind intensity, matching `tint::WIND_LIMITS`.
pub fn wind_color(speed_kmh: Option<f64>) -> (f64, f64, f64) {
    match speed_kmh {
        Some(v) if v >= tint::WIND_LIMITS[2] => (0.88, 0.24, 0.24),
        Some(v) if v >= tint::WIND_LIMITS[1] => (0.95, 0.48, 0.12),
        Some(v) if v >= tint::WIND_LIMITS[0] => (0.90, 0.68, 0.10),
        _ => (0.24, 0.62, 0.90),
    }
}

/// Compact compass dial with `N` mark and directional wind arrow.
pub fn wind_compass(direction_deg: Option<f64>, speed_kmh: Option<f64>) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(42);
    area.set_content_height(44);
    area.set_valign(gtk::Align::Center);
    area.set_draw_func(move |area, cr, w, h| {
        let fg = area.color();
        let (fr, fg_g, fb) = (fg.red() as f64, fg.green() as f64, fg.blue() as f64);
        let cx = w as f64 / 2.0;
        let cy = h as f64 / 2.0 + 4.0;
        let r = (w.min(h) as f64 / 2.0) - 7.5;

        cr.set_source_rgba(fr, fg_g, fb, 0.16);
        cr.set_line_width(1.2);
        cr.arc(cx, cy, r, 0.0, TAU);
        cr.stroke().ok();

        cr.select_font_face("Sans", gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Bold);
        cr.set_font_size(8.0);
        cr.set_source_rgba(fr, fg_g, fb, 0.65);
        if let Ok(ext) = cr.text_extents("N") {
            cr.move_to(cx - ext.x_advance() / 2.0, 8.0);
            let _ = cr.show_text("N");
        }

        if let Some(deg) = direction_deg {
            let (ar, ag, ab) = wind_color(speed_kmh);
            draw_arrow(cr, cx, cy, 8.0, wind_flow_radians(deg), (ar, ag, ab));
        } else {
            cr.set_source_rgba(fr, fg_g, fb, 0.35);
            cr.arc(cx, cy, 2.5, 0.0, TAU);
            cr.fill().ok();
        }
    });
    area
}

/// Single rotated wind arrow for a column in the 48-hour Wind strip.
pub fn wind_arrow_cell(direction_deg: Option<f64>, speed_kmh: Option<f64>, width: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(width);
    area.set_content_height(30);
    area.set_draw_func(move |area, cr, w, h| {
        let cx = w as f64 / 2.0;
        let cy = h as f64 / 2.0;
        if let Some(deg) = direction_deg {
            draw_arrow(cr, cx, cy, 7.5, wind_flow_radians(deg), wind_color(speed_kmh));
        } else {
            let fg = area.color();
            cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.35);
            cr.arc(cx, cy, 2.5, 0.0, TAU);
            cr.fill().ok();
        }
    });
    area
}

fn draw_arrow(
    cr: &gtk::cairo::Context,
    cx: f64,
    cy: f64,
    size: f64,
    angle: f64,
    color: (f64, f64, f64),
) {
    cr.save().ok();
    cr.translate(cx, cy);
    cr.rotate(angle);
    cr.move_to(0.0, -size);
    cr.line_to(size * 0.68, size * 0.72);
    cr.line_to(0.0, size * 0.28);
    cr.line_to(-size * 0.68, size * 0.72);
    cr.close_path();
    cr.set_source_rgb(color.0, color.1, color.2);
    cr.fill().ok();
    cr.restore().ok();
}

/// Position along a full-day cosine curve (`0.25` = sunrise, `0.5` = noon, `0.75` = sunset).
pub fn sun_progress(
    now: DateTime<FixedOffset>,
    sunrise: DateTime<FixedOffset>,
    sunset: DateTime<FixedOffset>,
) -> Option<(f64, bool)> {
    let day_secs = (sunset - sunrise).num_seconds() as f64;
    if day_secs <= 0.0 {
        return None;
    }
    let now_s = now.num_seconds_from_midnight() as f64;
    let sr_s = sunrise.num_seconds_from_midnight() as f64;
    let ss_s = sunset.num_seconds_from_midnight() as f64;
    if sr_s <= 0.0 || ss_s <= sr_s || ss_s >= 86_400.0 {
        return None;
    }
    if now_s < sr_s {
        Some((0.25 * (now_s / sr_s).clamp(0.0, 1.0), false))
    } else if now_s <= ss_s {
        Some((0.25 + 0.50 * ((now_s - sr_s) / (ss_s - sr_s)), true))
    } else {
        Some((0.75 + 0.25 * ((now_s - ss_s) / (86_400.0 - ss_s)).clamp(0.0, 1.0), false))
    }
}

/// Horizon curve showing today's daylight arc and current sun position.
pub fn sun_arc(sunrise: Option<&str>, sunset: Option<&str>) -> gtk::DrawingArea {
    let pos = sunrise
        .and_then(api::parse_ts)
        .zip(sunset.and_then(api::parse_ts))
        .and_then(|(sr, ss)| {
            let now = chrono::Local::now().with_timezone(&sr.timezone());
            sun_progress(now, sr, ss)
        });
    let area = gtk::DrawingArea::new();
    area.set_content_width(72);
    area.set_content_height(38);
    area.set_valign(gtk::Align::Center);
    area.set_draw_func(move |area, cr, w, h| {
        let fg = area.color();
        let (fr, fg_g, fb) = (fg.red() as f64, fg.green() as f64, fg.blue() as f64);
        let wf = w as f64;
        let hf = h as f64;
        let pad = 6.0;
        let usable = (wf - 2.0 * pad).max(1.0);
        let horizon = hf * 0.58;
        let amp = hf * 0.36;
        let point = |u: f64| {
            (
                pad + u * usable,
                horizon - amp * ((u - 0.5) * TAU).cos(),
            )
        };

        // Horizon hairline.
        cr.set_source_rgba(fr, fg_g, fb, 0.20);
        cr.set_line_width(1.0);
        cr.move_to(pad - 2.0, horizon);
        cr.line_to(wf - pad + 2.0, horizon);
        cr.stroke().ok();

        // Full base cosine path.
        cr.set_source_rgba(fr, fg_g, fb, 0.22);
        cr.set_line_width(1.8);
        for step in 0..=48 {
            let (x, y) = point(step as f64 / 48.0);
            if step == 0 { cr.move_to(x, y); } else { cr.line_to(x, y); }
        }
        cr.stroke().ok();

        if let Some((u, is_day)) = pos {
            if is_day {
                cr.set_source_rgb(0.96, 0.65, 0.10);
                cr.set_line_width(2.4);
                let steps = 24;
                for step in 0..=steps {
                    let t = 0.25 + (u - 0.25) * (step as f64 / steps as f64);
                    let (x, y) = point(t);
                    if step == 0 { cr.move_to(x, y); } else { cr.line_to(x, y); }
                }
                cr.stroke().ok();
            }
            let (sx, sy) = point(u);
            if is_day {
                cr.set_source_rgb(0.96, 0.65, 0.10);
                cr.arc(sx, sy, 4.5, 0.0, TAU);
                cr.fill().ok();
            } else {
                cr.set_source_rgb(0.45, 0.62, 0.90);
                cr.arc(sx, sy, 4.0, 0.0, TAU);
                cr.fill().ok();
            }
        }
    });
    area
}

/// Horizontal EU-AQI segmented bar with current value marker.
pub fn aqi_bar(aqi: f64) -> gtk::DrawingArea {
    const SEGMENTS: [(f64, f64, f64); 5] = [
        (0.20, 0.78, 0.45),
        (0.95, 0.78, 0.15),
        (0.98, 0.52, 0.12),
        (0.90, 0.22, 0.24),
        (0.64, 0.28, 0.78),
    ];
    let frac = (aqi / 100.0).clamp(0.0, 1.0);
    let area = gtk::DrawingArea::new();
    area.set_content_height(12);
    area.set_hexpand(true);
    area.set_draw_func(move |area, cr, w, h| {
        let wf = w as f64;
        let hf = h as f64;
        let bar_h = 5.0;
        let y = (hf - bar_h) / 2.0;
        let pad = 5.0;
        let usable = (wf - 2.0 * pad).max(5.0);
        let seg = usable / SEGMENTS.len() as f64;

        cr.save().ok();
        super::rounded_rect(cr, pad, y, usable, bar_h, bar_h / 2.0);
        cr.clip();
        for (i, (r, g, b)) in SEGMENTS.iter().enumerate() {
            cr.set_source_rgb(*r, *g, *b);
            cr.rectangle(pad + i as f64 * seg, y, seg + 0.5, bar_h);
            cr.fill().ok();
        }
        cr.restore().ok();

        let mx = pad + frac * usable;
        let my = hf / 2.0;
        let fg = area.color();
        cr.set_source_rgb(fg.red() as f64, fg.green() as f64, fg.blue() as f64);
        cr.arc(mx, my, 4.5, 0.0, TAU);
        cr.fill().ok();
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.arc(mx, my, 2.5, 0.0, TAU);
        cr.fill().ok();
    });
    area
}

/// Compact flat horizontal fill bar with optional reference-zone ticks.
pub fn horizontal_meter(
    fraction: f64,
    accent: (f64, f64, f64),
    zone: Option<(f64, f64)>,
) -> gtk::DrawingArea {
    let frac = fraction.clamp(0.0, 1.0);
    let area = gtk::DrawingArea::new();
    area.set_content_height(12);
    area.set_hexpand(true);
    area.set_draw_func(move |area, cr, w, h| {
        let fg = area.color();
        let (fr, fg_g, fb) = (fg.red() as f64, fg.green() as f64, fg.blue() as f64);
        let wf = w as f64;
        let hf = h as f64;
        let bar_h = 5.0;
        let y = (hf - bar_h) / 2.0;

        cr.set_source_rgba(fr, fg_g, fb, 0.14);
        super::rounded_rect(cr, 0.0, y, wf.max(4.0), bar_h, bar_h / 2.0);
        cr.fill().ok();

        let fill_w = (frac * wf).max(if frac > 0.0 { bar_h } else { 0.0 });
        if fill_w > 0.0 {
            cr.set_source_rgb(accent.0, accent.1, accent.2);
            super::rounded_rect(cr, 0.0, y, fill_w.min(wf), bar_h, bar_h / 2.0);
            cr.fill().ok();
        }

        if let Some((z1, z2)) = zone {
            cr.set_source_rgba(fr, fg_g, fb, 0.35);
            cr.set_line_width(1.2);
            for z in [z1, z2] {
                let x = z.clamp(0.0, 1.0) * wf;
                cr.move_to(x, y - 1.5);
                cr.line_to(x, y + bar_h + 1.5);
                cr.stroke().ok();
            }
        }
    });
    area
}

/// Four receding horizon layers that fade into haze with falling visibility.
pub fn visibility_horizon(meters: f64, accent: (f64, f64, f64)) -> gtk::DrawingArea {
    let clarity = regenschirm_core::viewmodel::visibility_clarity(meters);
    let area = gtk::DrawingArea::new();
    area.set_content_height(20);
    area.set_hexpand(true);
    area.set_draw_func(move |area, cr, w, h| {
        let fg = area.color();
        let (fr, fg_g, fb) = (fg.red() as f64, fg.green() as f64, fg.blue() as f64);
        let wf = w as f64;
        let hf = h as f64;

        cr.save().ok();
        super::rounded_rect(cr, 0.0, 0.0, wf.max(4.0), hf, 6.0);
        cr.clip();

        cr.set_source_rgba(fr, fg_g, fb, 0.08);
        cr.paint().ok();

        // (peak x, hill height, base alpha) from the far ridge to the near one.
        let layers: [(f64, f64, f64); 4] = [
            (0.28, 0.18, 0.20),
            (0.68, 0.34, 0.32),
            (0.42, 0.52, 0.44),
            (0.78, 0.70, 0.58),
        ];
        for (idx, (peak, amp, base)) in layers.iter().enumerate() {
            let vis = ((clarity - idx as f64 * 0.25) / 0.25).clamp(0.0, 1.0);
            let alpha = if idx == 0 {
                0.38 + 0.50 * vis
            } else {
                0.06 + (base + (3 - idx) as f64 * 0.12) * vis
            };
            cr.set_source_rgba(accent.0, accent.1, accent.2, alpha);
            cr.move_to(0.0, hf);
            let steps = 24;
            for step in 0..=steps {
                let x = wf * step as f64 / steps as f64;
                let dx = (x - peak * wf) / (wf * 0.24);
                let y = hf - hf * amp * (-dx * dx).exp();
                cr.line_to(x, y);
            }
            cr.line_to(wf, hf);
            cr.close_path();
            cr.fill().ok();
        }

        if clarity < 0.75 {
            cr.set_source_rgba(fr, fg_g, fb, (1.0 - clarity) * 0.20);
            cr.rectangle(0.0, 0.0, wf, hf * 0.55);
            cr.fill().ok();
        }
        cr.restore().ok();
    });
    area
}

/// Day/night sky pill with the cloud deck sliding in from the right.
pub fn cloud_sky_bar(percent: f64, is_day: bool) -> gtk::DrawingArea {
    let frac = (percent / 100.0).clamp(0.0, 1.0);
    let area = gtk::DrawingArea::new();
    area.set_content_height(20);
    area.set_hexpand(true);
    area.set_draw_func(move |area, cr, w, h| {
        let fg = area.color();
        let (fr, fg_g, fb) = (fg.red() as f64, fg.green() as f64, fg.blue() as f64);
        let wf = w as f64;
        let hf = h as f64;
        let radius = hf / 2.0;

        cr.save().ok();
        super::rounded_rect(cr, 0.0, 0.0, wf.max(4.0), hf, radius);
        cr.clip();

        if is_day {
            cr.set_source_rgba(0.22, 0.74, 0.97, 0.78);
        } else {
            cr.set_source_rgba(0.12, 0.23, 0.54, 0.88);
        }
        cr.paint().ok();

        if is_day {
            cr.set_source_rgba(0.98, 0.75, 0.14, 0.30);
            cr.arc(hf * 0.65, hf * 0.48, hf * 0.42, 0.0, TAU);
            cr.fill().ok();
            cr.set_source_rgba(0.98, 0.75, 0.14, 0.95);
            cr.arc(hf * 0.65, hf * 0.48, hf * 0.26, 0.0, TAU);
            cr.fill().ok();
        } else {
            cr.set_source_rgba(0.89, 0.91, 0.94, 0.90);
            cr.arc(hf * 0.60, hf * 0.48, hf * 0.20, 0.0, TAU);
            cr.fill().ok();
            cr.set_source_rgba(0.89, 0.91, 0.94, 0.75);
            cr.arc(hf * 1.18, hf * 0.34, 1.2, 0.0, TAU);
            cr.fill().ok();
        }

        if frac > 0.02 {
            let edge = wf * (1.0 - frac);
            let mix = |a: f64, b: f64| a + (b - a) * frac;
            cr.set_source_rgb(mix(0.80, 0.48), mix(0.84, 0.55), mix(0.89, 0.65));
            // Rounded bumps soften the leading edge into a cloud outline.
            for (y, bump_radius) in [(0.34, 0.36), (0.68, 0.46), (0.98, 0.32)] {
                cr.arc(edge + hf * 0.05, hf * y, hf * bump_radius, 0.0, TAU);
                cr.fill().ok();
            }
            cr.rectangle(edge, 0.0, wf - edge, hf);
            cr.fill().ok();
        }
        cr.restore().ok();

        cr.set_source_rgba(fr, fg_g, fb, 0.16);
        cr.set_line_width(1.0);
        super::rounded_rect(cr, 0.5, 0.5, (wf - 1.0).max(2.0), (hf - 1.0).max(2.0), radius);
        cr.stroke().ok();
    });
    area
}

/// Logarithmic rain meter with the light/moderate threshold ticks.
pub fn precipitation_meter(mm: f64) -> gtk::DrawingArea {
    let frac = ((1.0 + mm.max(0.0)).ln() / 6.0_f64.ln()).clamp(0.0, 1.0);
    let accent = if mm < 0.5 {
        (0.55, 0.83, 0.97)
    } else if mm < 2.0 {
        (0.22, 0.74, 0.97)
    } else {
        (0.01, 0.51, 0.78)
    };
    let area = gtk::DrawingArea::new();
    area.set_content_height(20);
    area.set_hexpand(true);
    area.set_draw_func(move |area, cr, w, h| {
        let fg = area.color();
        let (fr, fg_g, fb) = (fg.red() as f64, fg.green() as f64, fg.blue() as f64);
        let wf = w as f64;
        let hf = h as f64;
        let bar_h = 8.0;
        let y = (hf - bar_h) / 2.0;

        cr.set_source_rgba(fr, fg_g, fb, 0.12);
        super::rounded_rect(cr, 0.0, y, wf.max(4.0), bar_h, bar_h / 2.0);
        cr.fill().ok();

        let fill_w = (frac * wf).max(if frac > 0.0 { bar_h } else { 0.0 });
        if fill_w > 0.0 {
            cr.set_source_rgb(accent.0, accent.1, accent.2);
            super::rounded_rect(cr, 0.0, y, fill_w.min(wf), bar_h, bar_h / 2.0);
            cr.fill().ok();
        }

        cr.set_source_rgba(fr, fg_g, fb, 0.35);
        cr.set_line_width(1.2);
        for limit in [0.5_f64, 2.0] {
            let x = ((1.0 + limit).ln() / 6.0_f64.ln()).clamp(0.0, 1.0) * wf;
            cr.move_to(x, y - 1.5);
            cr.line_to(x, y + bar_h + 1.5);
            cr.stroke().ok();
        }
    });
    area
}

/// Gold fill bar for sunshine minutes per hour with quarter-hour ticks.
pub fn sunshine_bar(minutes: f64) -> gtk::DrawingArea {
    let frac = (minutes / 60.0).clamp(0.0, 1.0);
    let area = gtk::DrawingArea::new();
    area.set_content_height(20);
    area.set_hexpand(true);
    area.set_draw_func(move |area, cr, w, h| {
        let fg = area.color();
        let (fr, fg_g, fb) = (fg.red() as f64, fg.green() as f64, fg.blue() as f64);
        let wf = w as f64;
        let hf = h as f64;
        let bar_h = 8.0;
        let y = (hf - bar_h) / 2.0;

        cr.set_source_rgba(fr, fg_g, fb, 0.12);
        super::rounded_rect(cr, 0.0, y, wf.max(4.0), bar_h, bar_h / 2.0);
        cr.fill().ok();

        let fill_w = (frac * wf).max(if frac > 0.0 { bar_h } else { 0.0 });
        if fill_w > 0.0 {
            cr.set_source_rgb(0.98, 0.75, 0.14);
            super::rounded_rect(cr, 0.0, y, fill_w.min(wf), bar_h, bar_h / 2.0);
            cr.fill().ok();
            cr.set_source_rgba(1.0, 0.97, 0.85, 0.95);
            cr.arc(fill_w.min(wf) - bar_h / 2.0, hf / 2.0, bar_h * 0.30, 0.0, TAU);
            cr.fill().ok();
        }

        cr.set_source_rgba(fr, fg_g, fb, 0.35);
        cr.set_line_width(1.2);
        for q in [0.25_f64, 0.5, 0.75] {
            let x = q * wf;
            cr.move_to(x, y - 1.5);
            cr.line_to(x, y + bar_h + 1.5);
            cr.stroke().ok();
        }
    });
    area
}

/// Segmented step scale for hazard levels (pollen, bioweather, forest fire).
pub fn step_scale(active: usize, colors: &[(f64, f64, f64)]) -> gtk::DrawingArea {
    let active = active.min(colors.len());
    let colors: Vec<(f64, f64, f64)> = colors.to_vec();
    let area = gtk::DrawingArea::new();
    area.set_content_height(14);
    area.set_hexpand(true);
    area.set_draw_func(move |area, cr, w, h| {
        let fg = area.color();
        let (fr, fg_g, fb) = (fg.red() as f64, fg.green() as f64, fg.blue() as f64);
        let wf = w as f64;
        let hf = h as f64;
        let count = colors.len().max(1);
        let gap = 3.0;
        let seg = ((wf - gap * (count - 1) as f64) / count as f64).max(2.0);
        for (idx, (r, g, b)) in colors.iter().enumerate() {
            let x = idx as f64 * (seg + gap);
            if idx < active {
                cr.set_source_rgb(*r, *g, *b);
            } else {
                cr.set_source_rgba(fr, fg_g, fb, 0.16);
            }
            super::rounded_rect(cr, x, 0.0, seg, hf, hf / 2.0);
            cr.fill().ok();
        }
    });
    area
}

/// Horizontal barometer tick scale (970–1045 hPa) with current reading marker.
pub fn pressure_scale(hpa: f64) -> gtk::DrawingArea {
    let frac = ((hpa - 970.0) / 75.0).clamp(0.0, 1.0);
    let area = gtk::DrawingArea::new();
    area.set_content_height(15);
    area.set_hexpand(true);
    area.set_draw_func(move |area, cr, w, h| {
        let fg = area.color();
        let (fr, fg_g, fb) = (fg.red() as f64, fg.green() as f64, fg.blue() as f64);
        let pad = 3.0;
        let usable = (w as f64 - 2.0 * pad).max(1.0);
        let ticks = 20usize;
        let top = 6.0;
        let tick_h = (h as f64 - top - 1.0).max(5.0);

        for i in 0..=ticks {
            let x = pad + (i as f64 / ticks as f64) * usable;
            let mid = i == ticks / 2;
            cr.set_source_rgba(fr, fg_g, fb, if mid { 0.50 } else { 0.22 });
            cr.set_line_width(if mid { 1.6 } else { 1.1 });
            cr.move_to(x, top);
            cr.line_to(x, top + tick_h);
            cr.stroke().ok();
        }

        let mx = pad + frac * usable;
        cr.set_source_rgba(fr, fg_g, fb, 0.90);
        cr.move_to(mx, top - 1.0);
        cr.line_to(mx - 3.0, 1.0);
        cr.line_to(mx + 3.0, 1.0);
        cr.close_path();
        cr.fill().ok();
    });
    area
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(hhmm: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(&format!("2026-06-15T{hhmm}:00+02:00")).unwrap()
    }

    #[test]
    fn sun_progress_tracks_day_and_night() {
        let sr = ts("06:00");
        let ss = ts("18:00");

        let (p, day) = sun_progress(ts("12:00"), sr, ss).unwrap();
        assert!(day);
        assert!((p - 0.5).abs() < 1e-6, "{p}");

        let (p, day) = sun_progress(ts("06:00"), sr, ss).unwrap();
        assert!(day);
        assert!((p - 0.25).abs() < 1e-6, "{p}");

        let (p, day) = sun_progress(ts("18:00"), sr, ss).unwrap();
        assert!(day);
        assert!((p - 0.75).abs() < 1e-6, "{p}");

        let (p, day) = sun_progress(ts("03:00"), sr, ss).unwrap();
        assert!(!day);
        assert!((p - 0.125).abs() < 1e-6, "{p}");

        let (p, day) = sun_progress(ts("21:00"), sr, ss).unwrap();
        assert!(!day);
        assert!((p - 0.875).abs() < 1e-6, "{p}");
    }

    #[test]
    fn wind_flow_points_downwind() {
        // South wind (180°) blows toward North (0 rad).
        assert!(wind_flow_radians(180.0).abs() < 1e-9);
        // North wind (0°) blows toward South (π rad).
        assert!((wind_flow_radians(0.0) - std::f64::consts::PI).abs() < 1e-9);
    }
}
