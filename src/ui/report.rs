//! DWD regional weather report & warning situation ("Wetterlage", VHDL01).
//! Shown in a collapsible card below warnings; hidden outside Germany.

use crate::api;
use crate::i18n::{tr, tr_fmt};
use crate::report::DwdReport;
use crate::units::Units;
use adw::prelude::*;

#[derive(Clone)]
pub struct ReportSection {
    pub root: gtk::Box,
    parent: adw::ApplicationWindow,
}

impl ReportSection {
    pub fn new(parent: &adw::ApplicationWindow) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.set_visible(false);
        Self {
            root,
            parent: parent.clone(),
        }
    }

    pub fn clear(&self) {
        while let Some(c) = self.root.first_child() {
            self.root.remove(&c);
        }
        self.root.set_visible(false);
    }

    pub fn update(&self, report: Option<&DwdReport>, units: &Units) {
        while let Some(c) = self.root.first_child() {
            self.root.remove(&c);
        }
        let Some(report) = report else {
            self.root.set_visible(false);
            return;
        };

        let title = gtk::Label::new(Some(&tr("Weather situation (DWD)")));
        title.add_css_class("title-3");
        title.set_halign(gtk::Align::Start);
        title.set_margin_bottom(8);
        self.root.append(&title);

        let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card.add_css_class("card");

        let expander = gtk::Expander::new(None);
        expander.set_expanded(false);

        let header = gtk::Box::new(gtk::Orientation::Vertical, 3);
        header.set_margin_top(10);
        header.set_margin_bottom(10);
        header.set_margin_start(4);
        header.set_margin_end(12);

        let headline_text = if report.headline.is_empty() {
            report.area_name.clone()
        } else {
            report.headline.clone()
        };
        let headline = gtk::Label::new(Some(&headline_text));
        headline.add_css_class("heading");
        headline.set_xalign(0.0);
        headline.set_wrap(true);
        header.append(&headline);

        let mut meta_parts = Vec::new();
        if !report.area_name.is_empty() {
            meta_parts.push(report.area_name.clone());
        }
        if !report.office.is_empty() {
            meta_parts.push(report.office.clone());
        }
        if let Some(ts) = api::parse_ts(&report.issued) {
            meta_parts.push(units.clock(&ts));
        }
        if !units.comma {
            meta_parts.push(tr("German only"));
        }
        if !meta_parts.is_empty() {
            let meta = gtk::Label::new(Some(&meta_parts.join(" · ")));
            meta.add_css_class("caption");
            meta.add_css_class("dim-label");
            meta.set_xalign(0.0);
            meta.set_wrap(true);
            header.append(&meta);
        }
        expander.set_label_widget(Some(&header));

        let body = gtk::Box::new(gtk::Orientation::Vertical, 10);
        body.set_margin_top(6);
        body.set_margin_start(14);
        body.set_margin_end(14);
        body.set_margin_bottom(12);

        if !report.synoptic.is_empty() {
            add_block(&body, &tr("Synoptic situation"), &report.synoptic);
        }
        if !report.warn_short.is_empty() {
            add_block(&body, &tr("Warning outlook (48 h)"), &report.warn_short);
        }

        if !report.forecasts.is_empty() || !report.warn_medium.is_empty() {
            let btn = gtk::Button::with_label(&tr("4-day text forecast"));
            btn.add_css_class("pill");
            btn.set_halign(gtk::Align::Start);
            let parent = self.parent.clone();
            let rep = report.clone();
            let units = *units;
            btn.connect_clicked(move |_| show_dialog(&parent, &rep, units));
            body.append(&btn);
        }

        expander.set_child(Some(&body));
        card.append(&expander);
        self.root.append(&card);
        self.root.set_visible(true);
    }
}

fn add_block(container: &gtk::Box, heading: &str, text: &str) {
    let title = gtk::Label::new(Some(heading));
    title.add_css_class("caption");
    title.add_css_class("dim-label");
    title.set_xalign(0.0);
    let body = gtk::Label::new(Some(text));
    body.set_xalign(0.0);
    body.set_wrap(true);
    container.append(&title);
    container.append(&body);
}

fn show_dialog(parent: &adw::ApplicationWindow, report: &DwdReport, units: Units) {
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

    if !report.synoptic.is_empty() {
        let g = adw::PreferencesGroup::new();
        g.set_title(&tr("Synoptic situation"));
        if !report.office.is_empty() {
            let issued = api::parse_ts(&report.issued)
                .map(|ts| units.clock(&ts))
                .unwrap_or_default();
            let desc = if issued.is_empty() {
                report.office.clone()
            } else {
                format!("{} · {}", report.office, issued)
            };
            g.set_description(Some(&desc));
        }
        g.add(&para(&report.synoptic));
        page.add(&g);
    }

    for f in &report.forecasts {
        let g = adw::PreferencesGroup::new();
        g.set_title(&f.title);
        g.add(&para(&f.text));
        page.add(&g);
    }

    if !report.warn_short.is_empty() || !report.warn_medium.is_empty() {
        let g = adw::PreferencesGroup::new();
        g.set_title(&tr("Warning outlook"));
        if !report.warn_short.is_empty() {
            g.add(&para(&report.warn_short));
        }
        if !report.warn_medium.is_empty() {
            g.add(&para(&report.warn_medium));
        }
        page.add(&g);
    }

    win.add(&page);
    win.present(Some(parent));
}

fn para(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_wrap(true);
    l.set_xalign(0.0);
    l.set_margin_top(10);
    l.set_margin_bottom(10);
    l.set_margin_start(12);
    l.set_margin_end(12);
    l
}
