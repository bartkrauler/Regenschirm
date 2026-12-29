//! Platform-free settings snapshot. Defaults mirror
//! `data/io.github.bartkrauler.Regenschirm.gschema.xml` exactly; adapters
//! (GSettings on Linux, DataStore on Android) read/write the same keys.

use crate::pollen::PollenKind;

/// Settings snapshot mirrored by the platform adapters; keep defaults and keys
/// in sync with the GSettings schema and Android DataStore.
#[derive(Debug, Clone, PartialEq)]
pub struct AppSettings {
    pub location_mode: String,
    pub city_name: String,
    pub city_lat: f64,
    pub city_lon: f64,
    pub saved_locations: String,
    pub show_state: bool,
    pub show_country: bool,
    pub language: String,
    pub unit_temperature: String,
    pub unit_wind: String,
    pub unit_pressure: String,
    pub unit_precipitation: String,
    pub unit_visibility: String,
    pub color_scheme: String,
    pub weather_background: bool,
    pub autoplay: bool,
    pub radar_coverage: String,
    pub notify_warnings: bool,
    pub notify_warning_min_severity: String,
    pub notify_saved_places: bool,
    pub notify_rain: bool,
    pub notify_storms: bool,
    pub notify_pollen: bool,
    pub notify_aurora: bool,
    pub pollen_filter: Vec<String>,
    pub hidden_tiles: Vec<String>,
    pub pinned_tiles: Vec<String>,
    pub map_show_warnings: bool,
    /// Fill days 4-10 from Open-Meteo where the national horizon is shorter
    /// (Austria, Denmark). On by default, switchable in the frontends.
    pub horizon_extend: bool,
    /// Opt-in 10–90 % ensemble temperature band (Open-Meteo).
    pub confidence_band: bool,
    pub notified_alerts: Vec<String>,
    pub last_rain_notify: i64,
    pub last_storm_notify: i64,
    pub last_pollen_notify_date: String,
    pub last_aurora_notify: i64,
}

pub const DEFAULT_PINNED_TILES: [&str; 3] = ["wind", "humidity", "uv-index"];
pub const MAX_PINNED_TILES: usize = 4;

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            location_mode: "auto".into(),
            city_name: String::new(),
            city_lat: 0.0,
            city_lon: 0.0,
            saved_locations: "[]".into(),
            show_state: false,
            show_country: false,
            language: "system".into(),
            unit_temperature: "c".into(),
            unit_wind: "kmh".into(),
            unit_pressure: "hpa".into(),
            unit_precipitation: "mm".into(),
            unit_visibility: "m".into(),
            color_scheme: "system".into(),
            weather_background: true,
            autoplay: false,
            radar_coverage: "150km".into(),
            notify_warnings: false,
            notify_warning_min_severity: "minor".into(),
            notify_saved_places: false,
            notify_rain: false,
            notify_storms: false,
            notify_pollen: false,
            notify_aurora: false,
            pollen_filter: Vec::new(),
            hidden_tiles: Vec::new(),
            pinned_tiles: DEFAULT_PINNED_TILES.iter().map(|s| s.to_string()).collect(),
            map_show_warnings: true,
            horizon_extend: true,
            confidence_band: false,
            notified_alerts: Vec::new(),
            last_rain_notify: 0,
            last_storm_notify: 0,
            last_pollen_notify_date: String::new(),
            last_aurora_notify: 0,
        }
    }
}

impl AppSettings {
    /// True when any background notification switch is on (saved-place alerts
    /// additionally require `notify_warnings`).
    pub fn notifications_enabled(&self) -> bool {
        self.notify_warnings
            || self.notify_rain
            || self.notify_storms
            || self.notify_pollen
            || self.notify_aurora
    }

    /// Show a hidden tile again, or hide a visible one. Hiding also unpins it,
    /// so a hidden tile cannot occupy one of the four pin slots.
    pub fn toggle_tile_visibility(&mut self, key: &str) {
        if self.hidden_tiles.iter().any(|k| k == key) {
            self.hidden_tiles.retain(|k| k != key);
        } else {
            self.hidden_tiles.push(key.to_string());
            self.pinned_tiles.retain(|k| k != key);
        }
    }

    /// Pin a tile (at most four; a fifth replaces the oldest pin) or unpin it.
    pub fn toggle_tile_pin(&mut self, key: &str) {
        if self.pinned_tiles.iter().any(|k| k == key) {
            self.pinned_tiles.retain(|k| k != key);
        } else if self.hidden_tiles.iter().any(|k| k == key) {
            // A hidden tile cannot occupy a pin slot.
        } else {
            self.pinned_tiles.push(key.to_string());
            while self.pinned_tiles.len() > MAX_PINNED_TILES {
                self.pinned_tiles.remove(0);
            }
        }
    }

    /// Toggle one pollen type in the personal filter, kept in DWD display
    /// order; provider-only species (beech, oak) sort after those eight.
    pub fn toggle_pollen_filter(&mut self, kind: PollenKind) {
        let key = kind.as_key();
        if self.pollen_filter.iter().any(|k| k == key) {
            self.pollen_filter.retain(|k| k != key);
        } else {
            self.pollen_filter.push(key.to_string());
        }
        const ORDER: [PollenKind; 11] = [
            PollenKind::Hasel, PollenKind::Erle, PollenKind::Esche, PollenKind::Birke,
            PollenKind::Graeser, PollenKind::Roggen, PollenKind::Beifuss, PollenKind::Ambrosia,
            PollenKind::Buche, PollenKind::Eiche, PollenKind::Olive,
        ];
        self.pollen_filter.sort_by_key(|k| {
            ORDER.iter().position(|p| p.as_key() == k).unwrap_or(usize::MAX)
        });
    }

    pub fn reset_tiles(&mut self) {
        self.hidden_tiles.clear();
        self.pinned_tiles = DEFAULT_PINNED_TILES.iter().map(|s| s.to_string()).collect();
    }

    pub fn radar_request_for(&self, lat: f64, lon: f64) -> (&'static str, f64, f64, u32) {
        radar_request_for(&self.radar_coverage, lat, lon)
    }
}

/// Radar radius in metres for a `radar-coverage` setting. "germany" is the
/// legacy value of "500km" (stored by older releases); 500 km is a 1001x1001
/// grid with a ~140-180 s first request.
pub fn radar_radius_m(coverage: &str) -> u32 {
    match coverage {
        "100km" => 100_000,
        "200km" => 200_000,
        "500km" | "germany" => 500_000,
        _ => 150_000,
    }
}

/// Radar request centre and radius (metres) for a `radar-coverage` setting.
pub fn radar_request_for(coverage: &str, lat: f64, lon: f64) -> (&'static str, f64, f64, u32) {
    // Round to ~1 km so GPS jitter shares the request and disk cache.
    let round2 = |v: f64| (v * 100.0).round() / 100.0;
    let bucket = match coverage {
        "100km" => "100km",
        "200km" => "200km",
        "500km" | "germany" => "500km",
        _ => "150km",
    };
    (bucket, round2(lat), round2(lon), radar_radius_m(coverage))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_gschema() {
        let s = AppSettings::default();
        assert_eq!(s.location_mode, "auto");
        assert!(!s.show_state && !s.show_country);
        assert_eq!(s.language, "system");
        assert_eq!(s.unit_wind, "kmh");
        assert_eq!(s.color_scheme, "system");
        assert!(s.weather_background && !s.autoplay && s.map_show_warnings && s.horizon_extend);
        assert_eq!(s.radar_coverage, "150km");
        assert_eq!(s.notify_warning_min_severity, "minor");
        assert!(!s.notify_saved_places);
        assert_eq!(s.pinned_tiles, vec!["wind", "humidity", "uv-index"]);
        assert!(s.hidden_tiles.is_empty() && s.pollen_filter.is_empty());
        assert!(!s.notifications_enabled());
        assert!(!s.confidence_band && !s.notify_aurora);
        assert_eq!(s.last_aurora_notify, 0);
    }

    #[test]
    fn tile_toggles_pin_fifo_and_reset() {
        let mut s = AppSettings::default();
        s.toggle_tile_visibility("wind");
        assert_eq!(s.hidden_tiles, vec!["wind"]);
        assert!(!s.pinned_tiles.contains(&"wind".to_string()), "hiding unpins");
        s.toggle_tile_visibility("wind");
        assert!(s.hidden_tiles.is_empty());
        assert!(!s.pinned_tiles.contains(&"wind".to_string()), "showing does not re-pin");

        s.pinned_tiles.clear();
        for key in ["a", "b", "c", "d"] {
            s.toggle_tile_pin(key);
        }
        s.toggle_tile_pin("e");
        assert_eq!(s.pinned_tiles, vec!["b", "c", "d", "e"], "fifth pin evicts oldest");
        s.toggle_tile_pin("c");
        assert_eq!(s.pinned_tiles, vec!["b", "d", "e"]);

        s.toggle_tile_visibility("b");
        assert_eq!(s.pinned_tiles, vec!["d", "e"], "hidden pin is removed");
        // A hidden tile cannot be pinned (would break hidden ∩ pinned export validation).
        let mut hidden = AppSettings::default();
        hidden.toggle_tile_visibility("wind");
        hidden.toggle_tile_pin("wind");
        assert!(!hidden.pinned_tiles.contains(&"wind".to_string()));
        assert_eq!(hidden.hidden_tiles, vec!["wind"]);
        s.reset_tiles();
        assert!(s.hidden_tiles.is_empty());
        assert_eq!(s.pinned_tiles, vec!["wind", "humidity", "uv-index"]);
    }

    #[test]
    fn pollen_filter_stays_in_canonical_order() {
        let mut s = AppSettings::default();
        s.toggle_pollen_filter(PollenKind::Birke);
        s.toggle_pollen_filter(PollenKind::Hasel);
        assert_eq!(s.pollen_filter, vec!["Hasel", "Birke"]);
        s.toggle_pollen_filter(PollenKind::Birke);
        assert_eq!(s.pollen_filter, vec!["Hasel"]);
    }

    #[test]
    fn radar_coverage_maps_to_request_centre_and_radius() {
        assert_eq!(radar_request_for("100km", 52.0, 8.0), ("100km", 52.0, 8.0, 100_000));
        assert_eq!(radar_request_for("150km", 52.0, 8.0), ("150km", 52.0, 8.0, 150_000));
        assert_eq!(radar_request_for("200km", 52.0191005, 8.531007), ("200km", 52.02, 8.53, 200_000));
        assert_eq!(radar_request_for("500km", 52.0, 8.0), ("500km", 52.0, 8.0, 500_000));
        assert_eq!(radar_request_for("germany", 52.0, 8.0), ("500km", 52.0, 8.0, 500_000));
        assert_eq!(radar_request_for("bogus", 52.0, 8.0), ("150km", 52.0, 8.0, 150_000));
        assert_eq!(radar_request_for("", 52.0, 8.0), ("150km", 52.0, 8.0, 150_000));
    }
}
