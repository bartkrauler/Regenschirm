//! City search results shared by the header location popover and the settings.

use crate::i18n::tr;
use crate::location::{self, Place};
use adw::prelude::*;
use std::rc::Rc;

/// Search Nominatim on a worker thread (Enter only) and fill `results`.
pub fn search_into(
    query: String,
    lang: &'static str,
    results: &gtk::ListBox,
    on_selected: impl Fn(&Place) + 'static,
) {
    let results = results.clone();
    let on_selected = Rc::new(on_selected);
    glib::MainContext::default().spawn_local(async move {
        let res = gio::spawn_blocking(move || location::search_city(&query, lang)).await;
        let places = match res { Ok(Ok(p)) => p, _ => Vec::new() };
        while let Some(c) = results.first_child() { results.remove(&c); }
        if places.is_empty() {
            let row = adw::ActionRow::new();
            row.set_title(&tr("No results"));
            results.append(&row);
        }
        for p in places {
            let row = adw::ActionRow::new();
            row.set_title(&p.name);
            row.set_subtitle(&format!("{:.3}, {:.3}", p.lat, p.lon));
            row.set_activatable(true);
            let on_selected = on_selected.clone();
            row.connect_activated(move |_| on_selected(&p));
            results.append(&row);
        }
        results.set_visible(true);
    });
}
