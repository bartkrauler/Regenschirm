//! About dialog: version, description, data sources, credits and links.

use crate::i18n::tr;

pub fn build() -> adw::AboutDialog {
    let about = adw::AboutDialog::new();
    about.set_application_name("Regenschirm");
    about.set_application_icon(crate::settings::APP_ID);
    about.set_version(env!("CARGO_PKG_VERSION"));
    about.set_developer_name("Philip");
    about.set_developers(&["Philip"]);
    about.set_license_type(gtk::License::Gpl30);
    about.set_website("https://github.com/bartkrauler/Regenschirm");
    about.set_issue_url("https://github.com/bartkrauler/Regenschirm/issues");
    about.set_comments(&tr(
        "Weather forecast and rain radar for Germany, using DWD data via Bright Sky.",
    ));
    about.set_copyright("© 2026 Philip");

    about.add_link("Deutscher Wetterdienst (DWD)", "https://www.dwd.de");
    about.add_link("DWD Open Data", "https://opendata.dwd.de");
    about.add_link("DWD GeoServer", "https://maps.dwd.de");
    about.add_link("Bright Sky", "https://brightsky.dev");
    about.add_link("Open-Meteo (CAMS)", "https://open-meteo.com");
    about.add_link("DWD Pollenflug", "https://www.dwd.de/DE/leistungen/pollenflug/pollenflug.html");
    about.add_link("sunrise-sunset.org", "https://sunrise-sunset.org");
    about.add_link("OpenFreeMap", "https://openfreemap.org");
    about.add_link("OpenStreetMap", "https://www.openstreetmap.org/copyright");
    about.add_link("ipwho.is", "https://ipwho.is");

    about.add_acknowledgement_section(
        Some(&tr("Weather data")),
        &["Deutscher Wetterdienst (DWD)", "DWD Open Data", "DWD GeoServer", "Bright Sky"],
    );
    about.add_acknowledgement_section(
        Some(&tr("Air quality")),
        &["Open-Meteo", "Copernicus Atmosphere Monitoring Service (CAMS)"],
    );
    about.add_acknowledgement_section(
        Some(&tr("Health & environment")),
        &["Deutscher Wetterdienst (DWD)"],
    );
    about.add_acknowledgement_section(
        Some(&tr("Sun and moon")),
        &["sunrise-sunset.org"],
    );
    about.add_acknowledgement_section(
        Some(&tr("Maps")),
        &["OpenFreeMap", "© OpenMapTiles", &tr("OpenStreetMap contributors"), "libshumate"],
    );
    about.add_acknowledgement_section(
        Some(&tr("Location")),
        &["XDG Desktop Portal", "Nominatim", "ipwho.is"],
    );
    about.add_acknowledgement_section(
        Some(&tr("Built with")),
        &["GTK", "libadwaita", "Rust", "Cairo"],
    );

    about
}
