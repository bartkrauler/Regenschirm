//! About window: version, description, data sources, credits and links.

use crate::i18n::tr;
use adw::prelude::*;

pub fn build(parent: &impl IsA<gtk::Window>) -> adw::AboutWindow {
    let about = adw::AboutWindow::new();
    about.set_transient_for(Some(parent));
    about.set_modal(true);
    about.set_application_name("Regenschirm");
    about.set_application_icon("de.philip.Regenschirm");
    about.set_version(env!("CARGO_PKG_VERSION"));
    about.set_developer_name("Philip");
    about.set_developers(&["Philip"]);
    about.set_comments(&tr(
        "Weather forecast and rain radar for Germany, using DWD data via Bright Sky.",
    ));
    about.set_copyright("© 2026 Philip");

    about.add_link("Deutscher Wetterdienst (DWD)", "https://www.dwd.de");
    about.add_link("Bright Sky", "https://brightsky.dev");
    about.add_link("OpenStreetMap", "https://www.openstreetmap.org/copyright");
    about.add_link("ipwho.is", "https://ipwho.is");

    about.add_acknowledgement_section(
        Some(&tr("Weather data")),
        &["Deutscher Wetterdienst (DWD)", "Bright Sky"],
    );
    about.add_acknowledgement_section(
        Some(&tr("Maps")),
        &["OpenStreetMap contributors", "libshumate"],
    );
    about.add_acknowledgement_section(
        Some(&tr("Location")),
        &["XDG Desktop Portal", "Nominatim", "ipwho.is"],
    );
    about.add_acknowledgement_section(
        Some(&tr("Built with")),
        &["GTK", "libadwaita", "Rust", "Cairo"],
    );

    about.set_release_notes_version(env!("CARGO_PKG_VERSION"));
    about.set_release_notes(&tr(
        "First release: current conditions, 48-hour forecast with icons, 10-day outlook, DWD warnings, rain radar with playback, dark mode and switchable units.",
    ));

    about
}
