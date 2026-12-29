//! "Warnings" section: DWD + civil-protection alerts, most urgent first.
//!
//! The section starts hidden and only reveals itself when `update` finds
//! visible alerts or when `show_error` reports a failed fetch.

use super::section::Section;
use crate::api::{Alert, AlertsResponse};
use crate::i18n::tr;
use crate::units::Units;

pub use regenschirm_core::alerts::visible_alerts;
use regenschirm_core::external_advisories::ExternalAdvisory;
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

    /// Rebuild the warning cards and official advisory links from the latest
    /// response; hides the section when there is no alert, note or link.
    pub fn update(
        &self,
        resp: &AlertsResponse,
        note: Option<&str>,
        units: &Units,
        advisories: &[ExternalAdvisory],
        toast: &adw::ToastOverlay,
    ) {
        let content = &self.section.content;
        while let Some(child) = content.first_child() { content.remove(&child); }

        if let Some(note) = note {
            let label = gtk::Label::new(Some(note));
            label.set_xalign(0.0);
            label.set_wrap(true);
            label.add_css_class("caption");
            label.add_css_class("dim-label");
            content.append(&label);
        }
        let alerts = regenschirm_core::alerts::grouped_visible_alerts(resp, Utc::now(), units);
        if alerts.is_empty() && note.is_none() && advisories.is_empty() {
            self.section.root.set_visible(false);
            return;
        }
        for a in &alerts {
            content.append(&card(a, units, toast));
        }
        for advisory in advisories {
            let link = gtk::LinkButton::new(advisory.url);
            link.set_label(&format!("{} · {} ↗", advisory.title, advisory.provider));
            link.set_halign(gtk::Align::Start);
            link.add_css_class("caption");
            link.set_tooltip_text(Some(advisory.url));
            content.append(&link);
        }
        self.section.show();
        self.section.root.set_visible(true);
    }
}

fn validity(a: &Alert, units: &Units) -> String {
    regenschirm_core::alerts::alert_validity_text(a, units)
}

/// Map a warning to its card tint; cancellations stay neutral and civil
/// warnings always use the red outline regardless of severity.
fn card_class(is_cancel: bool, civil: bool, severity: Option<&str>) -> Option<&'static str> {
    if is_cancel {
        None
    } else if civil {
        Some("alert-card-civil")
    } else {
        match severity {
            Some("extreme") => Some("alert-card-extreme"),
            Some("severe") => Some("alert-card-severe"),
            Some("moderate") => Some("alert-card-moderate"),
            Some("minor") => Some("alert-card-minor"),
            _ => None,
        }
    }
}

/// One expandable warning card: a compact summary header above description,
/// instructions, links and a copy action.
fn card(a: &Alert, units: &Units, toast: &adw::ToastOverlay) -> gtk::Box {
    let wrapper = gtk::Box::new(gtk::Orientation::Vertical, 0);
    wrapper.add_css_class("card");
    wrapper.add_css_class("alert-card");
    wrapper.set_margin_top(2);
    wrapper.set_margin_bottom(2);
    let civil = regenschirm_core::alerts::is_civil(a);
    if let Some(cls) = card_class(a.is_cancel, civil, a.severity.as_deref()) {
        wrapper.add_css_class(cls);
    }

    let expander = gtk::Expander::new(None);
    expander.set_expanded(false);

    let textcol = gtk::Box::new(gtk::Orientation::Vertical, 3);
    textcol.set_margin_top(10);
    textcol.set_margin_bottom(10);
    textcol.set_margin_start(12);
    textcol.set_margin_end(12);

    let badge_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let badge_text = if a.is_cancel {
        tr("All-clear")
    } else {
        regenschirm_core::alerts::alert_source_label(a)
    };
    let badge = gtk::Label::new(Some(&badge_text));
    badge.add_css_class("alert-badge");
    if civil && !a.is_cancel {
        badge.add_css_class("alert-badge-civil");
    }
    badge.set_halign(gtk::Align::Start);
    badge_row.append(&badge);
    if let Some(scope_text) = regenschirm_core::alerts::scope_label(a.scope) {
        let scope = gtk::Label::new(Some(&scope_text));
        scope.add_css_class("alert-badge");
        scope.set_halign(gtk::Align::Start);
        badge_row.append(&scope);
    }
    textcol.append(&badge_row);

    let de = regenschirm_core::i18n::lang().is_german();
    let headline = gtk::Label::new(Some(&a.headline(de)));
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
    expander.set_label_widget(Some(&textcol));

    let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
    body.set_margin_top(8);
    body.set_margin_start(14);
    body.set_margin_end(12);
    body.set_margin_bottom(12);
    let desc = gtk::Label::new(Some(&a.description(de)));
    desc.set_xalign(0.0);
    desc.set_wrap(true);
    body.append(&desc);
    if let Some(instr) = a.instruction(de) {
        let il = gtk::Label::new(Some(&instr));
        il.set_xalign(0.0);
        il.set_wrap(true);
        il.add_css_class("dim-label");
        body.append(&il);
    }
    if let Some(url) = a.url.as_deref().filter(|s| !s.is_empty()) {
        let link = gtk::LinkButton::new(url);
        link.set_label(&tr("Original warning"));
        link.set_halign(gtk::Align::Start);
        link.add_css_class("caption");
        body.append(&link);
    }
    if let Some(sender) = a.sender_name.as_deref().filter(|s| !s.is_empty()) {
        let sl = gtk::Label::new(Some(sender));
        sl.set_xalign(0.0);
        sl.set_wrap(true);
        sl.add_css_class("caption");
        sl.add_css_class("dim-label");
        body.append(&sl);
    }
    let share_text = regenschirm_core::alerts::format_share_text(a, units, de);
    // Weak reference: a strong clone would make button -> closure -> toast ->
    // subtree -> button a reference cycle that never frees the window.
    let toast = toast.downgrade();
    let copy_btn = gtk::Button::new();
    copy_btn.set_icon_name("edit-copy-symbolic");
    let copy_label = tr("Copy");
    copy_btn.set_tooltip_text(Some(&copy_label));
    copy_btn.add_css_class("flat");
    copy_btn.set_halign(gtk::Align::Start);
    copy_btn.update_property(&[gtk::accessible::Property::Label(&copy_label)]);
    copy_btn.connect_clicked(move |_| {
        if let Some(display) = gtk::gdk::Display::default() {
            display.clipboard().set_text(&share_text);
            if let Some(toast) = toast.upgrade() {
                toast.add_toast(adw::Toast::new(&tr("Copied to clipboard")));
            }
        }
    });
    body.append(&copy_btn);
    expander.set_child(Some(&body));

    wrapper.append(&expander);
    wrapper
}

#[cfg(test)]
mod tests {
    use super::card_class;

    #[test]
    fn card_class_maps_cancel_civil_and_severity() {
        assert_eq!(card_class(true, true, Some("extreme")), None);
        assert_eq!(card_class(false, true, Some("minor")), Some("alert-card-civil"));
        assert_eq!(card_class(false, false, Some("extreme")), Some("alert-card-extreme"));
        assert_eq!(card_class(false, false, Some("severe")), Some("alert-card-severe"));
        assert_eq!(card_class(false, false, Some("moderate")), Some("alert-card-moderate"));
        assert_eq!(card_class(false, false, Some("minor")), Some("alert-card-minor"));
        assert_eq!(card_class(false, false, None), None);
    }
}
