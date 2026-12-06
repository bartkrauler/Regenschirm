//! Optional GNOME Shell notification-center widget.
//!
//! Embeds the standalone GNOME Shell extension, keeps its files and a small
//! `widget-config.json` in sync with Regenschirm's settings, and talks to
//! `org.gnome.Shell.Extensions` over D-Bus to enable/disable it.

use crate::settings::Settings;
use crate::units::Units;
use gio::prelude::*;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const EXTENSION_UUID: &str = "regenschirm@bartkrauler.github.io";

const BUS_NAME: &str = "org.gnome.Shell.Extensions";
const OBJECT_PATH: &str = "/org/gnome/Shell/Extensions";
const IFACE: &str = "org.gnome.Shell.Extensions";

/// Startup and the settings window can both ask GNOME Shell to toggle the
/// extension. Serialize the side effects so the last requested state wins.
static EXTENSION_OP_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

const EXTENSION_FILES: &[(&str, &str)] = &[
    ("metadata.json", include_str!("../data/gnome-shell-extension/metadata.json")),
    ("extension.js", include_str!("../data/gnome-shell-extension/extension.js")),
    ("weatherLogic.js", include_str!("../data/gnome-shell-extension/weatherLogic.js")),
    ("stylesheet.css", include_str!("../data/gnome-shell-extension/stylesheet.css")),
];

/// Icons installed next to the extension. GNOME Shell runs outside the
/// Flatpak sandbox, so the bundled SVGs are embedded here and copied into the
/// extension's `icons/` directory on install/update.
const EXTENSION_ICONS: &[(&str, &str)] = &[
    ("regenschirm-clear-day.svg", include_str!("../data/icons/hicolor/scalable/actions/regenschirm-clear-day.svg")),
    ("regenschirm-clear-night.svg", include_str!("../data/icons/hicolor/scalable/actions/regenschirm-clear-night.svg")),
    ("regenschirm-partly-cloudy-day.svg", include_str!("../data/icons/hicolor/scalable/actions/regenschirm-partly-cloudy-day.svg")),
    ("regenschirm-partly-cloudy-night.svg", include_str!("../data/icons/hicolor/scalable/actions/regenschirm-partly-cloudy-night.svg")),
    ("regenschirm-cloudy.svg", include_str!("../data/icons/hicolor/scalable/actions/regenschirm-cloudy.svg")),
    ("regenschirm-fog.svg", include_str!("../data/icons/hicolor/scalable/actions/regenschirm-fog.svg")),
    ("regenschirm-rain.svg", include_str!("../data/icons/hicolor/scalable/actions/regenschirm-rain.svg")),
    ("regenschirm-sleet.svg", include_str!("../data/icons/hicolor/scalable/actions/regenschirm-sleet.svg")),
    ("regenschirm-snow.svg", include_str!("../data/icons/hicolor/scalable/actions/regenschirm-snow.svg")),
    ("regenschirm-hail.svg", include_str!("../data/icons/hicolor/scalable/actions/regenschirm-hail.svg")),
    ("regenschirm-thunderstorm.svg", include_str!("../data/icons/hicolor/scalable/actions/regenschirm-thunderstorm.svg")),
    ("regenschirm-wind.svg", include_str!("../data/icons/hicolor/scalable/actions/regenschirm-wind.svg")),
    ("rain-symbolic.svg", include_str!("../data/icons/hicolor/scalable/actions/rain-symbolic.svg")),
    ("storm-symbolic.svg", include_str!("../data/icons/hicolor/scalable/actions/storm-symbolic.svg")),
    ("warning-symbolic.svg", include_str!("../data/icons/hicolor/scalable/actions/warning-symbolic.svg")),
    ("sun-times-symbolic.svg", include_str!("../data/icons/hicolor/scalable/actions/sun-times-symbolic.svg")),
    ("wind-symbolic.svg", include_str!("../data/icons/hicolor/scalable/actions/wind-symbolic.svg")),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionStatus {
    /// GNOME Shell extensions D-Bus service is not reachable (e.g. non-GNOME desktop).
    Unavailable,
    /// User extensions are globally disabled in GNOME Shell.
    UserExtensionsDisabled,
    /// Files are installed on disk, but GNOME Shell has not loaded them yet (Wayland relogin needed).
    NeedsRelogin,
    /// Extension is active (or activating).
    Active,
    /// Extension is known to GNOME Shell, but currently disabled.
    Inactive,
    /// Extension failed to load or is incompatible with this GNOME Shell version.
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WidgetConfig {
    pub location_mode: String,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub place: Option<String>,
    pub unit_temperature: String,
    pub unit_wind: String,
    pub language: String,
    #[serde(default)]
    pub pollen_filter: Vec<String>,
    #[serde(default = "default_weather_background")]
    pub weather_background: bool,
}

fn default_weather_background() -> bool {
    true
}

/// Host directory for this user's GNOME Shell extensions.
/// Inside Flatpak, `--filesystem=xdg-data/gnome-shell/extensions:create` mounts
/// into `$HOME/.local/share/gnome-shell/extensions`, whereas `XDG_DATA_HOME`
/// points to `~/.var/app/<app-id>/data`.
pub fn extension_dir() -> PathBuf {
    let base = if Path::new("/.flatpak-info").exists() {
        glib::home_dir().join(".local").join("share")
    } else {
        glib::user_data_dir()
    };
    base.join("gnome-shell").join("extensions").join(EXTENSION_UUID)
}

/// Path to `widget-config.json` inside Regenschirm's cache directory.
pub fn config_path() -> PathBuf {
    glib::user_cache_dir().join("regenschirm").join("widget-config.json")
}

/// Write `widget-config.json` atomically so the extension always mirrors the
/// app's location mode, units and language.
pub fn write_config(settings: &Settings, last_auto: Option<(f64, f64, &str)>) {
    let path = config_path();
    let existing = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<WidgetConfig>(&s).ok());
    let cfg = build_config(settings, last_auto, existing.as_ref());
    if let Ok(json) = serde_json::to_string_pretty(&cfg) {
        let _ = crate::cache::write_atomic(&path, json.as_bytes());
    }
}

fn build_config(
    settings: &Settings,
    last_auto: Option<(f64, f64, &str)>,
    existing: Option<&WidgetConfig>,
) -> WidgetConfig {
    let mode = settings.string("location-mode");
    let (lat, lon, place) = if mode == "city" {
        let name = settings.string("city-name");
        let lat = settings.double("city-lat");
        let lon = settings.double("city-lon");
        if !name.is_empty() || lat != 0.0 || lon != 0.0 {
            (Some(lat), Some(lon), (!name.is_empty()).then_some(name))
        } else {
            (None, None, None)
        }
    } else if let Some((lat, lon, place)) = last_auto {
        (Some(lat), Some(lon), (!place.is_empty()).then(|| place.to_string()))
    } else if let Some(prev) = existing.filter(|c| c.location_mode == "auto") {
        (prev.lat, prev.lon, prev.place.clone())
    } else {
        (None, None, None)
    };

    let language = if Units::from_settings(settings).comma { "de" } else { "en" }.to_string();
    WidgetConfig {
        location_mode: mode,
        lat,
        lon,
        place,
        unit_temperature: settings.string("unit-temperature"),
        unit_wind: settings.string("unit-wind"),
        language,
        pollen_filter: settings.strv("pollen-filter"),
        weather_background: settings.boolean("weather-background"),
    }
}

/// Install or update the bundled GNOME Shell extension files in `dir`.
/// Returns `Ok(true)` if any file was created or updated.
pub fn install_or_update_files(dir: &Path) -> Result<bool, String> {
    fs::create_dir_all(dir).map_err(|e| format!("create extension dir: {e}"))?;
    let icons_dir = dir.join("icons");
    fs::create_dir_all(&icons_dir).map_err(|e| format!("create icon dir: {e}"))?;
    let mut changed = false;
    for (name, content) in EXTENSION_FILES {
        let dest = dir.join(name);
        let up_to_date = fs::read_to_string(&dest).ok().as_deref() == Some(*content);
        if !up_to_date {
            crate::cache::write_atomic(&dest, content.as_bytes())
                .map_err(|e| format!("write {}: {e}", dest.display()))?;
            changed = true;
        }
    }
    for (name, content) in EXTENSION_ICONS {
        let dest = icons_dir.join(name);
        let up_to_date = fs::read_to_string(&dest).ok().as_deref() == Some(*content);
        if !up_to_date {
            crate::cache::write_atomic(&dest, content.as_bytes())
                .map_err(|e| format!("write {}: {e}", dest.display()))?;
            changed = true;
        }
    }
    Ok(changed)
}

/// Query GNOME Shell over D-Bus for the extension's current status.
/// Blocking: call from a worker thread (`gio::spawn_blocking`).
pub fn query_status() -> ExtensionStatus {
    let Ok(conn) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return ExtensionStatus::Unavailable;
    };
    query_status_on(&conn)
}

fn query_status_on(conn: &gio::DBusConnection) -> ExtensionStatus {
    let Some(user_enabled) = get_user_extensions_enabled(conn) else {
        return ExtensionStatus::Unavailable;
    };
    let Ok(reply) = conn.call_sync(
        Some(BUS_NAME),
        OBJECT_PATH,
        IFACE,
        "GetExtensionInfo",
        Some(&(EXTENSION_UUID,).to_variant()),
        None,
        // org.gnome.Shell.Extensions is D-Bus-activated on demand and exits when idle.
        gio::DBusCallFlags::NONE,
        3000,
        gio::Cancellable::NONE,
    ) else {
        return ExtensionStatus::Unavailable;
    };

    let info = reply.child_value(0);
    parse_extension_info(&info, user_enabled)
}

fn get_user_extensions_enabled(conn: &gio::DBusConnection) -> Option<bool> {
    let reply = conn
        .call_sync(
            Some(BUS_NAME),
            OBJECT_PATH,
            "org.freedesktop.DBus.Properties",
            "Get",
            Some(&(IFACE, "UserExtensionsEnabled").to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            3000,
            gio::Cancellable::NONE,
        )
        .ok()?;
    parse_bool_property(&reply)
}

fn parse_bool_property(reply: &glib::Variant) -> Option<bool> {
    reply.child_value(0).get::<glib::Variant>().and_then(|v| v.get::<bool>())
}

fn parse_extension_info(info: &glib::Variant, user_extensions_enabled: bool) -> ExtensionStatus {
    let dict = glib::VariantDict::new(Some(info));
    // GNOME Shell's ExtensionUtils.serializeExtension packs JS numbers as `d` (f64).
    let state = dict.lookup_value("state", None).and_then(|v| {
        v.get::<f64>()
            .map(|x| x.round() as i32)
            .or_else(|| v.get::<i32>())
            .or_else(|| v.get::<u32>().map(|x| x as i32))
    });

    if !user_extensions_enabled {
        return ExtensionStatus::UserExtensionsDisabled;
    }

    match state {
        None => ExtensionStatus::NeedsRelogin,
        Some(1) | Some(8) => ExtensionStatus::Active,          // ACTIVE / ACTIVATING
        Some(2) | Some(6) | Some(7) => ExtensionStatus::Inactive, // INACTIVE / INITIALIZED / DEACTIVATING
        Some(3) | Some(4) => {                                 // ERROR / OUT_OF_DATE
            let err = dict
                .lookup_value("error", None)
                .and_then(|v| v.get::<String>())
                .unwrap_or_default();
            ExtensionStatus::Error(err)
        }
        Some(_) => ExtensionStatus::Inactive,
    }
}

fn call_extension_toggle(conn: &gio::DBusConnection, method: &str) -> Option<bool> {
    let reply = conn
        .call_sync(
            Some(BUS_NAME),
            OBJECT_PATH,
            IFACE,
            method,
            Some(&(EXTENSION_UUID,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            3000,
            gio::Cancellable::NONE,
        )
        .ok()?;
    reply.child_value(0).get::<bool>()
}

/// Install/update extension files and try to enable the extension in GNOME Shell.
/// Blocking: call from a worker thread (`gio::spawn_blocking`).
pub fn enable_extension_blocking() -> Result<ExtensionStatus, String> {
    let _guard = EXTENSION_OP_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    // A running extension keeps its old code until the next login (GNOME Shell
    // cannot reload it) and then loads the new files. Never switch it off for
    // that: GNOME Shell saves "disabled", and the widget would stay gone.
    install_or_update_files(&extension_dir())?;

    let Ok(conn) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return Ok(ExtensionStatus::Unavailable);
    };
    let status = query_status_on(&conn);
    match status {
        ExtensionStatus::Unavailable
        | ExtensionStatus::UserExtensionsDisabled
        | ExtensionStatus::NeedsRelogin
        | ExtensionStatus::Active
        | ExtensionStatus::Error(_) => Ok(status),
        ExtensionStatus::Inactive => {
            if call_extension_toggle(&conn, "EnableExtension") == Some(true) {
                // GNOME Shell enables extensions on the next main-loop idle.
                std::thread::sleep(std::time::Duration::from_millis(100));
                let after = query_status_on(&conn);
                Ok(if after == ExtensionStatus::Inactive { ExtensionStatus::Active } else { after })
            } else {
                Ok(query_status_on(&conn))
            }
        }
    }
}

/// Disable the extension in GNOME Shell without deleting its files so turning
/// it back on later works immediately without logging out again.
/// Blocking: call from a worker thread (`gio::spawn_blocking`).
pub fn disable_extension_blocking() -> ExtensionStatus {
    let _guard = EXTENSION_OP_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let Ok(conn) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return ExtensionStatus::Unavailable;
    };
    let _ = call_extension_toggle(&conn, "DisableExtension");
    query_status_on(&conn)
}

/// Keep installed extension files up to date on startup and finish the one-time
/// activation after the user logged back in.
pub fn sync_on_startup(settings: &Settings) {
    if !settings.boolean("shell-widget") {
        return;
    }
    write_config(settings, None);
    let pending_enable = settings.boolean("shell-widget-pending-enable");
    let settings = settings.clone();

    glib::MainContext::default().spawn_local(async move {
        let (changed, clear_pending) = gio::spawn_blocking(move || {
            let _guard = EXTENSION_OP_LOCK.lock().unwrap_or_else(|error| error.into_inner());
            let changed = match install_or_update_files(&extension_dir()) {
                Ok(changed) => changed,
                Err(error) => {
                    eprintln!("regenschirm: could not install shell widget: {error}");
                    return (false, false);
                }
            };
            if changed {
                // An active extension stays enabled: it loads the new files at
                // the next login. Disabling it here would persist as "disabled".
                return (true, false);
            }
            if !pending_enable || !Settings::new().boolean("shell-widget") {
                return (false, false);
            }
            let Ok(conn) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
                return (false, false);
            };
            let clear = match query_status_on(&conn) {
                ExtensionStatus::Inactive => {
                    call_extension_toggle(&conn, "EnableExtension").unwrap_or(false)
                }
                ExtensionStatus::Active => true,
                _ => false,
            };
            (false, clear)
        })
        .await
        .unwrap_or((false, false));

        if changed {
            settings.set_boolean("shell-widget-pending-enable", true);
        } else if clear_pending {
            settings.set_boolean("shell-widget-pending-enable", false);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_info(state: Option<glib::Variant>, error: Option<&str>) -> glib::Variant {
        let dict = glib::VariantDict::new(None);
        if let Some(s) = state {
            dict.insert_value("state", &s);
        }
        if let Some(e) = error {
            dict.insert("error", e);
        }
        dict.end()
    }

    #[test]
    fn parse_extension_states() {
        assert_eq!(
            parse_extension_info(&make_info(None, None), true),
            ExtensionStatus::NeedsRelogin
        );
        assert_eq!(
            parse_extension_info(&make_info(Some(1.0_f64.to_variant()), None), true),
            ExtensionStatus::Active
        );
        assert_eq!(
            parse_extension_info(&make_info(Some(8.0_f64.to_variant()), None), true),
            ExtensionStatus::Active
        );
        assert_eq!(
            parse_extension_info(&make_info(Some(2.0_f64.to_variant()), None), true),
            ExtensionStatus::Inactive
        );
        assert_eq!(
            parse_extension_info(&make_info(Some(6_i32.to_variant()), None), true),
            ExtensionStatus::Inactive
        );
        assert_eq!(
            parse_extension_info(&make_info(Some(3.0_f64.to_variant()), Some("boom")), true),
            ExtensionStatus::Error("boom".into())
        );
        assert_eq!(
            parse_extension_info(&make_info(Some(1.0_f64.to_variant()), None), false),
            ExtensionStatus::UserExtensionsDisabled
        );
        // Properties.Get replies with a 1-tuple `(v,)` wrapping the boolean.
        let prop_true = (true.to_variant(),).to_variant();
        let prop_false = (false.to_variant(),).to_variant();
        assert_eq!(parse_bool_property(&prop_true), Some(true));
        assert_eq!(parse_bool_property(&prop_false), Some(false));
    }

    #[test]
    fn install_is_idempotent() {
        let uniq = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("regenschirm-ext-test-{uniq}"));
        assert_eq!(install_or_update_files(&dir), Ok(true));
        for (name, content) in EXTENSION_FILES {
            assert_eq!(fs::read_to_string(dir.join(name)).unwrap(), *content);
        }
        for (name, content) in EXTENSION_ICONS {
            assert_eq!(fs::read_to_string(dir.join("icons").join(name)).unwrap(), *content);
        }
        // Second call sees identical files and does no writes.
        assert_eq!(install_or_update_files(&dir), Ok(false));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn metadata_matches_uuid() {
        let meta: serde_json::Value =
            serde_json::from_str(EXTENSION_FILES[0].1).expect("valid metadata.json");
        assert_eq!(meta["uuid"].as_str(), Some(EXTENSION_UUID));
        assert!(meta["shell-version"].as_array().unwrap().iter().any(|v| v == "51"));
    }

    #[test]
    fn widget_config_defaults_and_preserves_pollen_filter() {
        let old = r#"{"location_mode":"auto","lat":52.5,"lon":13.4,"place":"Berlin","unit_temperature":"c","unit_wind":"kmh","language":"de"}"#;
        let parsed: WidgetConfig = serde_json::from_str(old).unwrap();
        assert!(parsed.pollen_filter.is_empty());
        assert!(parsed.weather_background);
        let with_filter = WidgetConfig {
            pollen_filter: vec!["Birke".into(), "Graeser".into()],
            ..parsed
        };
        let round: WidgetConfig = serde_json::from_str(&serde_json::to_string(&with_filter).unwrap()).unwrap();
        assert_eq!(round.pollen_filter, vec!["Birke", "Graeser"]);
        assert!(round.weather_background);
    }
}
