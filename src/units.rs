//! Linux adapter: reads GSettings + the desktop clock preference, then
//! delegates all conversions to `regenschirm_core::units`.

use crate::settings::Settings;
use gtk::gio;
use gtk::gio::prelude::*;
use std::sync::OnceLock;
use std::time::Duration;

pub use regenschirm_core::units::*;

pub fn from_settings(s: &Settings) -> Units {
    Units::from_keys(
        &s.string("unit-temperature"),
        &s.string("unit-wind"),
        &s.string("unit-pressure"),
        &s.string("unit-precipitation"),
        &s.string("unit-visibility"),
        crate::i18n::is_german(s),
        system_clock_12h(),
    )
}

/// Is the UI German? Kept for callers that only need the decimal comma.
pub fn is_german(s: &Settings) -> bool {
    crate::i18n::is_german(s)
}

/// Does the desktop use a 12-hour clock? A Flatpak's GSettings only ever sees
/// schema defaults, so the Settings portal is asked for the desktop's own value;
/// GSettings stays as the fallback for builds without a portal.
///
/// shortcut: the portal (or its GSettings fallback) is read once, so a changed
/// clock format applies after a restart; listen to SettingChanged to make it live.
fn system_clock_12h() -> bool {
    static FROM_PORTAL: OnceLock<bool> = OnceLock::new();
    if let Some(twelve) = FROM_PORTAL.get() {
        return *twelve;
    }
    // Cache a missing portal answer too. Otherwise every settings read blocks
    // the GTK main thread on the same 1-second portal timeout again.
    let resolved = portal_clock_format()
        .map(|format| format == "12h")
        .unwrap_or_else(gsettings_clock_12h);
    *FROM_PORTAL.get_or_init(|| resolved)
}

fn portal_clock_format() -> Option<String> {
    crate::location::run_portal(async {
        let read = async {
            ashpd::desktop::settings::Settings::new()
                .await?
                .read::<String>("org.gnome.desktop.interface", "clock-format")
                .await
        };
        tokio::time::timeout(Duration::from_secs(1), read).await.ok()?.ok()
    })
    .flatten()
}

fn gsettings_clock_12h() -> bool {
    let Some(source) = gio::SettingsSchemaSource::default() else {
        return false;
    };
    let Some(schema) = source.lookup("org.gnome.desktop.interface", true) else {
        return false;
    };
    if !schema.has_key("clock-format") {
        return false;
    }
    let settings = gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None);
    settings.string("clock-format") == "12h"
}

#[cfg(test)]
mod tests {
    /// Needs the Settings portal of a desktop session: `cargo test -- --ignored`.
    #[test]
    #[ignore = "needs xdg-desktop-portal"]
    fn portal_answers_with_the_desktop_clock_format() {
        let format = super::portal_clock_format().expect("the Settings portal should answer");
        assert!(matches!(format.as_str(), "12h" | "24h"), "{format}");
    }
}
