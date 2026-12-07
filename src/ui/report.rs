//! Full DWD weather situation dialog, opened from the "Now" card.

use super::details::text_label;
use crate::api;
use crate::i18n::{tr, tr_fmt};
use crate::report::DwdReport;
use crate::units::Units;
use adw::prelude::*;

pub fn show_dialog(parent: &adw::ApplicationWindow, report: &DwdReport, units: Units) {
    let title = if report.area_name.is_empty() {
        tr("Weather report")
    } else {
        tr_fmt("Weather report · {area}", &[("area", &report.area_name)])
    };
    let win = adw::PreferencesDialog::builder().title(&title).build();
    win.set_search_enabled(false);
    win.set_content_width(500);
    win.set_content_height(600);
    win.set_size_request(320, 280);

    let page = adw::PreferencesPage::new();

    let mut meta = Vec::new();
    if !report.headline.is_empty() {
        meta.push(report.headline.clone());
    }
    if !report.area_name.is_empty() {
        meta.push(report.area_name.clone());
    }
    if !report.office.is_empty() {
        let issued = api::parse_ts(&report.issued)
            .map(|ts| units.clock(&ts))
            .unwrap_or_default();
        meta.push(if issued.is_empty() {
            report.office.clone()
        } else {
            format!("{} · {}", report.office, issued)
        });
    }

    if !report.synoptic.is_empty() {
        let g = adw::PreferencesGroup::new();
        g.set_title(&tr("Synoptic situation"));
        if !meta.is_empty() {
            g.set_description(Some(&glib::markup_escape_text(&meta.join(" · "))));
        }
        g.add(&text_label(&report.synoptic));
        page.add(&g);
    }

    for f in &report.forecasts {
        let g = adw::PreferencesGroup::new();
        g.set_title(&glib::markup_escape_text(&f.title));
        g.add(&text_label(&f.text));
        page.add(&g);
    }

    if !report.warn_short.is_empty() || !report.warn_medium.is_empty() {
        let g = adw::PreferencesGroup::new();
        g.set_title(&tr("Warning outlook"));
        if !report.warn_short.is_empty() {
            g.add(&text_label(&report.warn_short));
        }
        if !report.warn_medium.is_empty() {
            g.add(&text_label(&report.warn_medium));
        }
        page.add(&g);
    }

    win.add(&page);
    win.present(Some(parent));
}
