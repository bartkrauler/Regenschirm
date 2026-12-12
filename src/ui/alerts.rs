//! "Warnings" section: DWD + civil-protection alerts, most urgent first.

use super::section::Section;
use crate::api::{Alert, AlertsResponse};
use crate::i18n::tr;
use crate::units::Units;

pub use regenschirm_core::alerts::{severity_color, visible_alerts};
use chrono::Utc;
use gtk::prelude::*;

#[derive(Clone)]
pub struct AlertsSection {
    pub section: Section,
}

impl AlertsSection {
    pub fn new() -> Self {
        let section = Section::new(&tr("Warnings"));
        section.root.set_visible(false);
        Self { section }
    }

    /// Error state that also makes the (otherwise hidden) section visible.
    pub fn show_error(&self, msg: &str, retry: impl Fn() + 'static) {
        self.section.root.set_visible(true);
        self.section.error(msg, retry);
    }

    pub fn update(&self, resp: &AlertsResponse, units: &Units) {
        let content = &self.section.content;
        while let Some(child) = content.first_child() { content.remove(&child); }

        let mut alerts = visible_alerts(resp, Utc::now());
        if alerts.is_empty() {
            self.section.root.set_visible(false);
            return;
        }
        regenschirm_core::alerts::sort_alerts(&mut alerts);

        for a in alerts {
            content.append(&card(a, units));
        }
        self.section.show();
        self.section.root.set_visible(true);
    }
}

fn validity(a: &Alert, units: &Units) -> String {
    regenschirm_core::alerts::alert_validity_text(a, units)
}

fn card(a: &Alert, units: &Units) -> gtk::Box {
    let wrapper = gtk::Box::new(gtk::Orientation::Vertical, 0);
    wrapper.add_css_class("card");
    wrapper.set_margin_top(2);
    wrapper.set_margin_bottom(2);
    let civil = regenschirm_core::alerts::is_civil(a);
    if civil && !a.is_cancel {
        wrapper.add_css_class("alert-card-civil");
    }

    let expander = gtk::Expander::new(None);
    expander.set_expanded(false);

    let header = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    // Breathing room inside the card; the stripe stays flush on the left.
    header.set_margin_top(10);
    header.set_margin_bottom(10);
    header.set_margin_end(12);
    let (r, g, b) = if a.is_cancel {
        (0.48, 0.48, 0.48)
    } else if civil {
        (0.878, 0.106, 0.141)
    } else {
        severity_color(a.severity.as_deref())
    };
    let stripe = gtk::DrawingArea::new();
    stripe.set_content_width(4);
    stripe.set_vexpand(true);
    stripe.set_draw_func(move |_a, cr, w, h| {
        cr.set_source_rgb(r, g, b);
        super::rounded_rect(cr, 0.0, 0.0, w as f64, h as f64, 2.0);
        cr.fill().ok();
    });
    let textcol = gtk::Box::new(gtk::Orientation::Vertical, 3);

    let badge_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let badge_text = if a.is_cancel {
        tr("All-clear")
    } else {
        regenschirm_core::alerts::source_label(a.source)
    };
    let badge = gtk::Label::new(Some(&badge_text));
    badge.add_css_class("alert-badge");
    if civil && !a.is_cancel {
        badge.add_css_class("alert-badge-civil");
    }
    badge.set_halign(gtk::Align::Start);
    badge_row.append(&badge);
    textcol.append(&badge_row);

    let headline = gtk::Label::new(Some(&a.headline(units.comma)));
    headline.set_xalign(0.0);
    headline.set_wrap(true);
    headline.add_css_class("heading");
    textcol.append(&headline);
    if let Some(area) = a.area_desc.as_deref().filter(|s| !s.is_empty()) {
        let area_label = gtk::Label::new(Some(area));
        area_label.set_xalign(0.0);
        area_label.set_wrap(true);
        area_label.add_css_class("caption");
        area_label.add_css_class("dim-label");
        textcol.append(&area_label);
    }
    let valid = gtk::Label::new(Some(&validity(a, units)));
    valid.set_xalign(0.0);
    valid.add_css_class("caption");
    valid.add_css_class("dim-label");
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
    if let Some(sender) = a.sender_name.as_deref().filter(|s| !s.is_empty()) {
        let sl = gtk::Label::new(Some(sender));
        sl.set_xalign(0.0);
        sl.set_wrap(true);
        sl.add_css_class("caption");
        sl.add_css_class("dim-label");
        body.append(&sl);
    }
    expander.set_child(Some(&body));

    wrapper.append(&expander);
    wrapper
}
