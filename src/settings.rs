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

    pub fn notifications_enabled(&self) -> bool {
        self.boolean("notify-warnings")
            || self.boolean("notify-rain")
            || self.boolean("notify-storms")
            || self.boolean("notify-pollen")
    }
}
