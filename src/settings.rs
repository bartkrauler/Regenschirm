//! Thin wrapper over GSettings. The schema is installed by the Flatpak build.

use gio::prelude::*;

pub const APP_ID: &str = "io.github.bartkrauler.Regenschirm";

/// Makes the build.rs-compiled schema visible to development builds. Runs
/// first in `main`, before any other thread exists.
pub fn prepare_dev_schema() {
    if std::env::var_os("GSETTINGS_SCHEMA_DIR").is_some()
        || std::path::Path::new("/.flatpak-info").exists()
    {
        return;
    }
    let Some(dir) = option_env!("REGENSCHIRM_DEV_SCHEMA_DIR") else {
        return;
    };
    let dir = std::path::Path::new(dir);
    if dir.join("gschemas.compiled").is_file() {
        // SAFETY: called at the very start of main, single-threaded.
        unsafe { std::env::set_var("GSETTINGS_SCHEMA_DIR", dir) };
    }
}

#[derive(Clone)]
pub struct Settings {
    gs: gio::Settings,
}

impl Settings {
    pub fn new() -> Self {
        Self { gs: gio::Settings::new(APP_ID) }
    }

    pub fn raw(&self) -> &gio::Settings { &self.gs }

    pub fn string(&self, key: &str) -> String { self.gs.string(key).to_string() }
    pub fn set_string(&self, key: &str, value: &str) { let _ = self.gs.set_string(key, value); }
    pub fn double(&self, key: &str) -> f64 { self.gs.double(key) }
    pub fn set_double(&self, key: &str, value: f64) { let _ = self.gs.set_double(key, value); }
    pub fn boolean(&self, key: &str) -> bool { self.gs.boolean(key) }
    pub fn set_boolean(&self, key: &str, value: bool) { let _ = self.gs.set_boolean(key, value); }
    pub fn int64(&self, key: &str) -> i64 { self.gs.int64(key) }
    pub fn set_int64(&self, key: &str, value: i64) { let _ = self.gs.set_int64(key, value); }
    pub fn strv(&self, key: &str) -> Vec<String> {
        self.gs.strv(key).iter().map(|s| s.to_string()).collect()
    }
    pub fn set_strv(&self, key: &str, value: &[String]) {
        let _ = self.gs.set_strv(key, value);
    }
    pub fn reset(&self, key: &str) { self.gs.reset(key); }

    /// Platform-free settings snapshot (see `regenschirm_core::settings`).
    pub fn app_settings(&self) -> regenschirm_core::settings::AppSettings {
        use regenschirm_core::settings::AppSettings;
        AppSettings {
            location_mode: self.string("location-mode"),
            city_name: self.string("city-name"),
            city_lat: self.double("city-lat"),
            city_lon: self.double("city-lon"),
            saved_locations: self.string("saved-locations"),
            show_state: self.boolean("show-state"),
            language: self.string("language"),
            unit_temperature: self.string("unit-temperature"),
            unit_wind: self.string("unit-wind"),
            unit_pressure: self.string("unit-pressure"),
            unit_precipitation: self.string("unit-precipitation"),
            unit_visibility: self.string("unit-visibility"),
            color_scheme: self.string("color-scheme"),
            weather_background: self.boolean("weather-background"),
            autoplay: self.boolean("autoplay"),
            radar_coverage: self.string("radar-coverage"),
            notify_warnings: self.boolean("notify-warnings"),
            notify_warning_min_severity: self.string("notify-warning-min-severity"),
            notify_rain: self.boolean("notify-rain"),
            notify_storms: self.boolean("notify-storms"),
            notify_pollen: self.boolean("notify-pollen"),
            pollen_filter: self.strv("pollen-filter"),
            hidden_tiles: self.strv("hidden-tiles"),
            pinned_tiles: self.strv("pinned-tiles"),
            map_show_warnings: self.boolean("map-show-warnings"),
            notified_alerts: self.strv("notified-alerts"),
            last_rain_notify: self.int64("last-rain-notify"),
            last_storm_notify: self.int64("last-storm-notify"),
            last_pollen_notify_date: self.string("last-pollen-notify-date"),
        }
    }

    pub fn notifications_enabled(&self) -> bool {
        self.boolean("notify-warnings")
            || self.boolean("notify-rain")
            || self.boolean("notify-storms")
            || self.boolean("notify-pollen")
    }
}
