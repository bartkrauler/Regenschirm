//! "Warnings" section: DWD alerts from /alerts, most severe first.

use super::section::Section;
use super::weekday_short;
use crate::api::{self, Alert, AlertsResponse};
use crate::i18n::{tr, tr_fmt};
use crate::units::Units;
use chrono::{Datelike, Utc};
use gtk::prelude::*;

#[derive(Clone)]
pub struct AlertsSection {
    pub section: Section,
}

impl AlertsSection {
    pub fn new() -> Self {
        Self { section: Section::new(&tr("Warnings")) }
    }

    pub fn update(&self, resp: &AlertsResponse, units: &Units) {
        let content = &self.section.content;
        while let Some(child) = content.first_child() { content.remove(&child); }

        let mut alerts = visible_alerts(resp, Utc::now());
        if alerts.is_empty() {
            let card = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            card.add_css_class("card");
            card.set_margin_top(2);
            card.set_margin_bottom(2);
            let icon = gtk::Image::from_icon_name("object-select-symbolic");
            icon.add_css_class("dim-label");
            icon.set_valign(gtk::Align::Center);
            icon.set_margin_start(12);
            icon.set_margin_top(10);
            icon.set_margin_bottom(10);
            let empty = gtk::Label::new(Some(&tr("No warnings in your region")));
            empty.add_css_class("dim-label");
            empty.set_halign(gtk::Align::Start);
            empty.set_margin_end(12);
            empty.set_margin_top(10);
            empty.set_margin_bottom(10);
            card.append(&icon);
            card.append(&empty);
            content.append(&card);
            self.section.show();
            return;
        }

        alerts.sort_by_key(|a| std::cmp::Reverse(severity_rank(a.severity.as_deref())));

        for a in alerts {
            content.append(&card(a, units));
        }
        self.section.show();
    }
}

/// Alerts whose expiry is still in the future. Missing or malformed expiry
/// timestamps stay visible, matching the shell widget's behaviour.
pub(crate) fn visible_alerts(resp: &AlertsResponse, now: chrono::DateTime<Utc>) -> Vec<&Alert> {
    resp.alerts.iter()
        .filter(|alert| alert.expires.as_deref()
            .and_then(api::parse_ts)
            .map(|expires| expires.with_timezone(&Utc) > now)
            .unwrap_or(true))
        .collect()
}

pub(crate) fn severity_rank(s: Option<&str>) -> i32 {
    match s.unwrap_or("") {
        "extreme" => 3,
        "severe" => 2,
        "moderate" => 1,
        "minor" => 0,
        _ => -1,
    }
}

fn severity_color(s: Option<&str>) -> (f64, f64, f64) {
    match s.unwrap_or("") {
        "extreme" => (0.878, 0.106, 0.141),   // #e01b24
        "severe" => (1.0, 0.47, 0.0),         // #ff7800
        "moderate" => (0.965, 0.827, 0.176),  // #f6d32d
        "minor" => (0.208, 0.518, 0.894),     // #3584e4
        _ => (0.5, 0.5, 0.5),
    }
}

fn validity(a: &Alert, units: &Units) -> String {
    let fmt = |s: &str| -> Option<String> {
        api::parse_ts(s).map(|ts| format!("{} {}", weekday_short(ts.weekday()), units.clock(&ts)))
    };
    if let Some(exp) = a.expires.as_deref().and_then(fmt) {
        tr_fmt("until {time}", &[("time", &exp)])
    } else if let Some(on) = fmt(&a.onset) {
        tr_fmt("from {time}", &[("time", &on)])
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_alerts_are_hidden() {
        let mut resp: AlertsResponse =
            serde_json::from_str(include_str!("../../tests/fixtures/alerts.json")).unwrap();
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-23T12:00:00+01:00")
            .unwrap()
            .with_timezone(&Utc);

        assert!(visible_alerts(&resp, now).is_empty());

        let mut active = resp.alerts[0].clone();
        active.id = 2;
        active.expires = Some("2026-11-23T18:00:00+01:00".into());
        let expired = resp.alerts.remove(0);
        resp.alerts = vec![active, expired];

        let visible = visible_alerts(&resp, now);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, 2);
    }
}

fn card(a: &Alert, units: &Units) -> gtk::Box {
    let wrapper = gtk::Box::new(gtk::Orientation::Vertical, 0);
    wrapper.add_css_class("card");
    wrapper.set_margin_top(2);
    wrapper.set_margin_bottom(2);

    let expander = gtk::Expander::new(None);
    expander.set_expanded(false);

    let header = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    // Breathing room inside the card; the stripe stays flush on the left.
    header.set_margin_top(10);
    header.set_margin_bottom(10);
    header.set_margin_end(12);
    let (r, g, b) = severity_color(a.severity.as_deref());
    let stripe = gtk::DrawingArea::new();
    stripe.set_content_width(4);
    stripe.set_vexpand(true);
    stripe.set_draw_func(move |_a, cr, w, h| {
        cr.set_source_rgb(r, g, b);
        super::rounded_rect(cr, 0.0, 0.0, w as f64, h as f64, 2.0);
        cr.fill().ok();
    });
    let textcol = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let headline = gtk::Label::new(Some(&a.headline(units.comma)));
    headline.set_xalign(0.0);
    headline.set_wrap(true);
    headline.add_css_class("heading");
    let valid = gtk::Label::new(Some(&validity(a, units)));
    valid.set_xalign(0.0);
    valid.add_css_class("caption");
    valid.add_css_class("dim-label");
    textcol.append(&headline);
    textcol.append(&valid);
    header.append(&stripe);
    header.append(&textcol);
    expander.set_label_widget(Some(&header));

    let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
    body.set_margin_top(8);
    body.set_margin_start(14);
    body.set_margin_end(12);
    body.set_margin_bottom(12);
    let desc = gtk::Label::new(Some(&a.description(units.comma)));
    desc.set_xalign(0.0);
    desc.set_wrap(true);
    body.append(&desc);
    if let Some(instr) = a.instruction(units.comma) {
        let il = gtk::Label::new(Some(&instr));
        il.set_xalign(0.0);
        il.set_wrap(true);
        il.add_css_class("dim-label");
        body.append(&il);
    }
    expander.set_child(Some(&body));

    wrapper.append(&expander);
    wrapper
}
