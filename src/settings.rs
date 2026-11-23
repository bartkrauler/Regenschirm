//! Thin wrapper over GSettings. The schema is installed by the Flatpak build.

use gio::prelude::*;

pub const APP_ID: &str = "de.philip.Regenschirm";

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
}
