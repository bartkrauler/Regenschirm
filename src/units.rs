//! Unit conversion and formatting. Input is always Bright Sky's `dwd` units:
//! temperature °C, wind km/h, pressure hPa, precipitation mm, visibility m.

use crate::settings::Settings;
use gettextrs::gettext;
use gtk::gio;
use gtk::gio::prelude::*;
use chrono::Timelike;
use std::sync::OnceLock;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq)]
pub enum TempUnit { C, F, K }
#[derive(Clone, Copy, PartialEq)]
pub enum WindUnit { Kmh, Ms, Mph, Kn, Bft }
#[derive(Clone, Copy, PartialEq)]
pub enum PressureUnit { Hpa, Mmhg, Inhg }
#[derive(Clone, Copy, PartialEq)]
pub enum PrecipUnit { Mm, In }
#[derive(Clone, Copy, PartialEq)]
pub enum VisUnit { M, Km }

/// Everything the UI needs to render numbers, snapshot of the settings.
#[derive(Clone, Copy)]
pub struct Units {
    pub temp: TempUnit,
    pub wind: WindUnit,
    pub pressure: PressureUnit,
    pub precip: PrecipUnit,
    pub vis: VisUnit,
    pub comma: bool,
    /// follow the GNOME clock preference (12h vs 24h)
    pub clock_12h: bool,
}

impl Units {
    pub fn from_settings(s: &Settings) -> Self {
        Self {
            temp: match s.string("unit-temperature").as_str() {
                "f" => TempUnit::F,
                "k" => TempUnit::K,
                _ => TempUnit::C,
            },
            wind: match s.string("unit-wind").as_str() {
                "ms" => WindUnit::Ms,
                "mph" => WindUnit::Mph,
                "kn" => WindUnit::Kn,
                "bft" => WindUnit::Bft,
                _ => WindUnit::Kmh,
            },
            pressure: match s.string("unit-pressure").as_str() {
                "mmhg" => PressureUnit::Mmhg,
                "inhg" => PressureUnit::Inhg,
                _ => PressureUnit::Hpa,
            },
            precip: match s.string("unit-precipitation").as_str() {
                "in" => PrecipUnit::In,
                _ => PrecipUnit::Mm,
            },
            vis: match s.string("unit-visibility").as_str() {
                "km" => VisUnit::Km,
                _ => VisUnit::M,
            },
            comma: is_german(s),
            clock_12h: system_clock_12h(),
        }
    }

    /// Clock time in the preference selected by the desktop.
    pub fn clock(&self, ts: &chrono::DateTime<chrono::FixedOffset>) -> String {
        let (hour, minute) = (ts.hour(), ts.minute());
        if self.clock_12h {
            let suffix = if hour < 12 { "AM" } else { "PM" };
            let hour = match hour % 12 {
                0 => 12,
                other => other,
            };
            format!("{hour}:{minute:02} {suffix}")
        } else {
            format!("{hour:02}:{minute:02}")
        }
    }

    /// Raw number with the selected decimal separator.
    pub fn number(&self, x: f64, dec: usize) -> String {
        let s = format!("{:.*}", dec, x);
        if self.comma { s.replace('.', ",") } else { s }
    }

    pub fn temperature(&self, c: f64) -> String {
        match self.temp {
            TempUnit::C => format!("{} °C", self.number(c, 1)),
            TempUnit::F => format!("{} °F", self.number(c * 9.0 / 5.0 + 32.0, 1)),
            TempUnit::K => format!("{} K", self.number(c + 273.15, 1)),
        }
    }

    /// Big temperature for the hero, no unit suffix clutter (unit shown small).
    pub fn temperature_value(&self, c: f64) -> String {
        match self.temp {
            TempUnit::C => self.number(c, 1),
            TempUnit::F => self.number(c * 9.0 / 5.0 + 32.0, 1),
            TempUnit::K => self.number(c + 273.15, 1),
        }
    }

    pub fn temperature_suffix(&self) -> &'static str {
        match self.temp { TempUnit::C => "°C", TempUnit::F => "°F", TempUnit::K => "K" }
    }

    pub fn wind(&self, kmh: f64) -> String {
        match self.wind {
            WindUnit::Kmh => format!("{} km/h", self.number(kmh, 1)),
            WindUnit::Ms => format!("{} m/s", self.number(kmh / 3.6, 1)),
            WindUnit::Mph => format!("{} mph", self.number(kmh * 0.621371, 1)),
            WindUnit::Kn => format!("{} kn", self.number(kmh / 1.852, 1)),
            WindUnit::Bft => format!("{} Bft", beaufort(kmh)),
        }
    }

    pub fn pressure(&self, hpa: f64) -> String {
        match self.pressure {
            PressureUnit::Hpa => format!("{} hPa", self.number(hpa, 0)),
            PressureUnit::Mmhg => format!("{} mmHg", self.number(hpa * 0.750062, 1)),
            PressureUnit::Inhg => format!("{} inHg", self.number(hpa * 0.029530, 2)),
        }
    }

    /// Unsigned pressure *difference* with sub-hPa precision.
    pub fn pressure_magnitude(&self, hpa: f64) -> String {
        let value = hpa.abs();
        match self.pressure {
            PressureUnit::Hpa => format!("{} hPa", self.number(value, 1)),
            PressureUnit::Mmhg => format!("{} mmHg", self.number(value * 0.750062, 1)),
            PressureUnit::Inhg => format!("{} inHg", self.number(value * 0.029530, 2)),
        }
    }

    pub fn precip(&self, mm: f64) -> String {
        match self.precip {
            PrecipUnit::Mm => format!("{} mm", self.number(mm, 1)),
            PrecipUnit::In => format!("{} in", self.number(mm / 25.4, 2)),
        }
    }

    pub fn visibility(&self, m: f64) -> String {
        match self.vis {
            VisUnit::M => format!("{} m", self.number(m, 0)),
            VisUnit::Km => format!("{} km", self.number(m / 1000.0, 1)),
        }
    }

    pub fn percent(&self, p: f64) -> String { format!("{} %", self.number(p, 0)) }
    pub fn concentration(&self, ug: f64) -> String { format!("{} µg/m³", self.number(ug, 1)) }
    pub fn minutes(&self, min: f64) -> String { format!("{} min", self.number(min, 0)) }
}

/// Beaufort number from a wind speed in km/h.
pub fn beaufort(kmh: f64) -> u8 {
    let ms = kmh / 3.6;
    const LIMITS: [f64; 12] = [0.2, 1.5, 3.3, 5.4, 7.9, 10.7, 13.8, 17.1, 20.7, 24.4, 28.4, 32.6];
    for (i, &lim) in LIMITS.iter().enumerate() {
        if ms <= lim { return i as u8; }
    }
    12
}

/// Compass label for a wind direction in degrees (0 = north, clockwise).
pub fn direction(deg: f64) -> String {
    let idx = (((deg % 360.0) + 360.0) % 360.0 / 45.0).round() as usize % 8;
    let key = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"][idx];
    gettext(key)
}

fn is_c_locale(l: &str) -> bool {
    matches!(l, "C" | "POSIX") || l.starts_with("C.")
}

fn is_de(language: Option<&str>, vars: [Option<&str>; 3]) -> bool {
    let posix = vars.into_iter().flatten().find(|l| !l.is_empty());
    // GNU gettext evaluates LANGUAGE first unless the POSIX locale is C/POSIX.
    if !posix.is_some_and(is_c_locale) {
        if let Some(first) = language.and_then(|l| l.split(':').find(|s| !s.is_empty())) {
            return first.starts_with("de");
        }
    }
    posix.map(|l| l.starts_with("de")).unwrap_or(false)
}

fn system_lang_de() -> bool {
    let language = std::env::var("LANGUAGE").ok();
    let vars = ["LC_ALL", "LC_MESSAGES", "LANG"].map(|k| std::env::var(k).ok());
    is_de(language.as_deref(), vars.each_ref().map(|v| v.as_deref()))
}

/// Is the UI German? Reads only GSettings and the environment, never the
/// Settings portal, so it is cheap enough for every settings change.
pub fn is_german(s: &Settings) -> bool {
    s.string("language") == "de" || (s.string("language") == "system" && system_lang_de())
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

/// Feels-like temperature from the current observation. Uses the Australian
/// apparent-temperature formula when humidity is known, falls back to wind
/// chill in cold windy weather, otherwise the measured value.
pub fn apparent_temperature(temp_c: f64, humidity_pct: Option<f64>, wind_kmh: Option<f64>) -> f64 {
    let wind_kmh = wind_kmh.unwrap_or(0.0).max(0.0);
    let wind_ms = wind_kmh / 3.6;
    if let Some(rh) = humidity_pct.filter(|rh| rh.is_finite()) {
        let rh = rh.clamp(0.0, 100.0);
        let vapour = (rh / 100.0) * 6.105 * ((17.27 * temp_c) / (237.7 + temp_c)).exp();
        return temp_c + 0.33 * vapour - 0.70 * wind_ms - 4.00;
    }
    if temp_c <= 10.0 && wind_kmh >= 4.8 {
        let v = wind_kmh.powf(0.16);
        return 13.12 + 0.6215 * temp_c - 11.37 * v + 0.3965 * temp_c * v;
    }
    temp_c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units() -> Units {
        Units { temp: TempUnit::C, wind: WindUnit::Kmh, pressure: PressureUnit::Hpa,
                precip: PrecipUnit::Mm, vis: VisUnit::M, comma: false, clock_12h: false }
    }

    #[test]
    fn temperature_conversions() {
        let mut u = units();
        u.temp = TempUnit::F;
        assert_eq!(u.temperature_value(0.0), "32.0");
        assert_eq!(u.temperature_value(100.0), "212.0");
        u.temp = TempUnit::K;
        assert!(u.temperature_value(0.0).starts_with("273."));
        u.temp = TempUnit::C;
        assert_eq!(u.temperature_value(2.5), "2.5");
    }

    #[test]
    fn wind_conversions() {
        let mut u = units();
        u.wind = WindUnit::Ms;
        assert_eq!(u.wind(3.6), "1.0 m/s");
        u.wind = WindUnit::Kn;
        assert_eq!(u.wind(1.852), "1.0 kn");
        u.wind = WindUnit::Mph;
        assert!(u.wind(100.0).starts_with("62.1"));
    }

    #[test]
    fn beaufort_boundaries() {
        assert_eq!(beaufort(0.0), 0);
        assert_eq!(beaufort(1.0), 1);      // 0.28 m/s
        assert_eq!(beaufort(12.0), 3);      // 3.33 m/s, just above the 3.3 limit
        assert_eq!(beaufort(118.0), 12);   // 32.8 m/s
        assert_eq!(beaufort(3.6 * 0.2), 0);
        assert_eq!(beaufort(3.6 * 32.6), 11);
    }

    #[test]
    fn pressure_and_precip() {
        let mut u = units();
        u.pressure = PressureUnit::Mmhg;
        assert!(u.pressure(1013.25).starts_with("760.0"));
        u.precip = PrecipUnit::In;
        assert_eq!(u.precip(25.4), "1.00 in");
    }

    #[test]
    fn pressure_magnitude_keeps_fraction() {
        let mut u = units();
        assert_eq!(u.pressure_magnitude(0.8), "0.8 hPa");
        assert_eq!(u.pressure_magnitude(-1.24), "1.2 hPa");
        u.comma = true;
        assert_eq!(u.pressure_magnitude(-1.24), "1,2 hPa");
    }

    #[test]
    fn decimal_comma() {
        let mut u = units();
        u.comma = true;
        assert_eq!(u.temperature_value(2.5), "2,5");
    }

    #[test]
    fn direction_labels() {
        // gettext returns the msgid when no translation is loaded.
        assert_eq!(direction(0.0), "N");
        assert_eq!(direction(90.0), "E");
        assert_eq!(direction(180.0), "S");
        assert_eq!(direction(270.0), "W");
        assert_eq!(direction(360.0), "N");
    }

    #[test]
    fn locale_precedence() {
        assert!(!is_de(None, [Some("en_US.UTF-8"), Some("en_US.UTF-8"), Some("de_DE.UTF-8")]));
        assert!(!is_de(None, [None, Some("en_US.UTF-8"), Some("de_DE.UTF-8")]));
        assert!(is_de(None, [None, Some("de_DE.UTF-8"), Some("de_DE.UTF-8")]));
        assert!(is_de(None, [None, None, Some("de_DE.UTF-8")]));
        assert!(is_de(None, [Some(""), None, Some("de_DE.UTF-8")]));
        assert!(!is_de(None, [None, None, Some("")]));
        assert!(!is_de(None, [None, None, None]));
        // LANGUAGE overrides LANG/LC_MESSAGES unless POSIX locale is C/POSIX.
        assert!(!is_de(Some("en_US:en"), [None, None, Some("de_DE.UTF-8")]));
        assert!(is_de(Some("de:en"), [None, None, Some("en_US.UTF-8")]));
        assert!(is_de(Some(":de"), [None, None, Some("en_US.UTF-8")]));
        assert!(!is_de(Some("de"), [None, None, Some("C.UTF-8")]));
        assert!(!is_de(Some("de"), [Some("C"), None, Some("de_DE.UTF-8")]));
    }

    #[test]
    fn apparent_temperature_follows_heat_and_wind() {
        // Humid heat feels warmer than the thermometer.
        let hot = apparent_temperature(30.0, Some(80.0), Some(5.0));
        assert!(hot > 30.0, "hot={hot}");

        // Calm and dry stays close to the measured value.
        let calm = apparent_temperature(20.0, Some(50.0), Some(0.0));
        assert!((calm - 20.0).abs() < 3.0, "calm={calm}");

        // Wind without humidity falls back to wind chill (km/h formula).
        let chill = apparent_temperature(0.0, None, Some(30.0));
        assert!((chill - (-6.5)).abs() < 0.2, "chill={chill}");
        assert!(apparent_temperature(0.0, None, Some(5.0)) < 0.0);
        assert!((apparent_temperature(15.0, None, Some(0.0)) - 15.0).abs() < 1e-9);
    }

    /// Needs the Settings portal of a desktop session: `cargo test -- --ignored`.
    #[test]
    #[ignore = "needs xdg-desktop-portal"]
    fn portal_answers_with_the_desktop_clock_format() {
        let format = portal_clock_format().expect("the Settings portal should answer");
        assert!(matches!(format.as_str(), "12h" | "24h"), "{format}");
    }

    #[test]
    fn clock_formats_follow_the_preference() {
        let ts = chrono::DateTime::parse_from_rfc3339("2026-11-12T18:05:00+01:00").unwrap();
        let mut u = units();
        assert_eq!(u.clock(&ts), "18:05");
        u.clock_12h = true;
        assert_eq!(u.clock(&ts), "6:05 PM");

        let midnight = chrono::DateTime::parse_from_rfc3339("2026-11-12T00:05:00+01:00").unwrap();
        assert_eq!(u.clock(&midnight), "12:05 AM");
        let noon = chrono::DateTime::parse_from_rfc3339("2026-11-12T12:00:00+01:00").unwrap();
        assert_eq!(u.clock(&noon), "12:00 PM");
    }
}
