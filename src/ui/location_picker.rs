//! City search results shared by the header location popover and the settings.

use crate::i18n::tr;
use crate::location::{self, Place};
use adw::prelude::*;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

thread_local! {
    /// Newest city search wins; older responses are dropped.
    static SEARCH_GEN: Cell<u64> = const { Cell::new(0) };
    static LAST_SEARCH: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Search Nominatim on a worker thread (Enter only) and fill `results`.
pub fn search_into(
    query: String,
    lang: &'static str,
    results: &gtk::ListBox,
    on_selected: impl Fn(&Place) + 'static,
) {
    let generation = SEARCH_GEN.with(|g| { let n = g.get() + 1; g.set(n); n });
    let results = results.clone();
    let on_selected = Rc::new(on_selected);
    let delay = LAST_SEARCH.with(|last| last.get()
        .map(|started| Duration::from_secs(1).saturating_sub(started.elapsed()))
        .unwrap_or_default());
    glib::timeout_add_local_once(delay, move || {
        // A newer search replaced this one while it waited for the rate limit.
        if SEARCH_GEN.with(|g| g.get()) != generation { return; }
        LAST_SEARCH.with(|last| last.set(Some(Instant::now())));
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || location::search_city(&query, lang)).await;
            if SEARCH_GEN.with(|g| g.get()) != generation { return; }
            // Offline or blocked by Nominatim must not read as "no such place".
            let (places, failed) = match res { Ok(Ok(p)) => (p, false), _ => (Vec::new(), true) };
            while let Some(c) = results.first_child() { results.remove(&c); }
            if places.is_empty() {
                let row = adw::ActionRow::new();
                row.set_title(&tr(if failed { "Search failed. Check your connection." } else { "No results" }));
                results.append(&row);
            }
            for p in places {
                let row = adw::ActionRow::builder().use_markup(false).build();
                row.set_title(&p.name);
                row.set_subtitle(&format!("{:.3}, {:.3}", p.lat, p.lon));
                row.set_activatable(true);
                let on_selected = on_selected.clone();
                row.connect_activated(move |_| on_selected(&p));
                results.append(&row);
            }
            results.set_visible(true);
        });
    });
}
