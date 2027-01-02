//! Traffic-light classification for dashboard tiles. The `*_LIMITS` constants
//! are the single source of truth for both tile colours and detail legends.
//! Linux renders `Tone` via its CSS classes; other platforms map `Tone` to
//! native colours. Neutral readings get no tint (`None`).

use crate::air::{AqiLevel, UvLevel};
use crate::biowetter::BioLevel;
use crate::pollen::PollenLevel;

pub const GREEN: &str = "tint-green";
pub const YELLOW: &str = "tint-yellow";
pub const ORANGE: &str = "tint-orange";
pub const RED: &str = "tint-red";
pub const VIOLET: &str = "tint-violet";
pub const BLUE: &str = "tint-blue-2";

// Thresholds use the app's canonical input units: km/h, metres, percent, °C,
// mm/h, minutes of sunshine per hour, and µg/m³ for pollutants.
pub const WIND_LIMITS: [f64; 3] = [20.0, 39.0, 62.0];
pub const VISIBILITY_LIMITS: [f64; 3] = [10_000.0, 4_000.0, 1_000.0];
pub const HUMIDITY_COMFORT: [f64; 2] = [30.0, 70.0];
pub const HUMIDITY_BOUNDS: [f64; 2] = [20.0, 80.0];
pub const DEW_POINT_LIMITS: [f64; 4] = [10.0, 16.0, 18.0, 21.0];
pub const PRECIPITATION_LIMITS: [f64; 2] = [0.5, 2.0];
pub const SUNSHINE_LIMITS: [f64; 2] = [15.0, 40.0];
pub const PM2_5_LIMITS: [f64; 4] = [10.0, 25.0, 50.0, 75.0];
pub const PM10_LIMITS: [f64; 4] = [20.0, 40.0, 50.0, 100.0];
pub const OZONE_LIMITS: [f64; 4] = [50.0, 100.0, 130.0, 240.0];
pub const NITROGEN_DIOXIDE_LIMITS: [f64; 4] = [40.0, 90.0, 120.0, 230.0];

pub fn aqi(level: AqiLevel) -> &'static str {
    match level {
        AqiLevel::Good => GREEN,
        AqiLevel::Fair => YELLOW,
        AqiLevel::Moderate => ORANGE,
        AqiLevel::Poor => RED,
        AqiLevel::VeryPoor | AqiLevel::ExtremelyPoor => VIOLET,
    }
}

const TRAFFIC: [&str; 5] = [GREEN, YELLOW, ORANGE, RED, VIOLET];

/// Five bands from four ascending limits.
fn band4(v: f64, limits: &[f64; 4], colors: [&'static str; 5]) -> &'static str {
    if v < limits[0] {
        colors[0]
    } else if v < limits[1] {
        colors[1]
    } else if v < limits[2] {
        colors[2]
    } else if v < limits[3] {
        colors[3]
    } else {
        colors[4]
    }
}

/// WHO UV index bands: low, moderate, high, very high, extreme.
pub fn uv(level: UvLevel) -> &'static str {
    match level {
        UvLevel::Low => GREEN,
        UvLevel::Moderate => YELLOW,
        UvLevel::High => ORANGE,
        UvLevel::VeryHigh => RED,
        UvLevel::Extreme => VIOLET,
    }
}

/// DWD pollen hazard index, a traffic-light orientation for the current day.
pub fn pollen(level: PollenLevel) -> Option<&'static str> {
    match level {
        PollenLevel::None => None,
        PollenLevel::NoneToLow | PollenLevel::Low => Some(YELLOW),
        PollenLevel::LowToModerate | PollenLevel::Moderate => Some(ORANGE),
        PollenLevel::ModerateToHigh | PollenLevel::High => Some(RED),
    }
}

/// DWD Biowetter risk level tint.
pub fn biowetter(level: BioLevel) -> Option<&'static str> {
    match level {
        BioLevel::Positive | BioLevel::None => None,
        BioLevel::Low => Some(YELLOW),
        BioLevel::High => Some(ORANGE),
    }
}

/// DWD Forest Fire Danger Index (WBI 1..=5); only tinted when shown (>= 3).
pub fn fire_danger(level: u8) -> Option<&'static str> {
    match level {
        3 => Some(YELLOW),
        4 => Some(ORANGE),
        5 => Some(RED),
        _ => None,
    }
}

/// Avalanche danger level 1..=5 on the EAWS / North American scale.
pub fn avalanche(level: u8) -> Option<&'static str> {
    match level {
        1 => Some(GREEN),
        2 => Some(YELLOW),
        3 => Some(ORANGE),
        4 => Some(RED),
        5 => Some(VIOLET),
        _ => None,
    }
}

/// NVE landslide warning level 1..=4; level 1 (green) is hidden in the UI.
pub fn landslide(level: u8) -> Option<&'static str> {
    match level {
        2 => Some(YELLOW),
        3 => Some(ORANGE),
        4 => Some(RED),
        _ => None,
    }
}

/// Aurora chance score (0..100): subtle blue for low, violet for a strong chance.
pub fn aurora(score: u8) -> Option<&'static str> {
    if score < crate::aurora::MIN_SCORE {
        return None;
    }
    Some(if score >= 60 {
        VIOLET
    } else if score >= 30 {
        BLUE
    } else {
        "tint-blue-1"
    })
}

/// Wind speed and gusts in km/h, as an everyday orientation rather than an
/// official warning scale.
pub fn wind(kmh: f64) -> Option<&'static str> {
    Some(match kmh {
        v if v < WIND_LIMITS[0] => GREEN,
        v if v < WIND_LIMITS[1] => YELLOW,
        v if v < WIND_LIMITS[2] => ORANGE,
        _ => RED,
    })
}

/// Visibility in metres.
pub fn visibility(m: f64) -> Option<&'static str> {
    Some(match m {
        v if v >= VISIBILITY_LIMITS[0] => GREEN,
        v if v >= VISIBILITY_LIMITS[1] => YELLOW,
        v if v >= VISIBILITY_LIMITS[2] => ORANGE,
        _ => RED,
    })
}

/// Relative humidity in percent; comfortable range green, edges yellow/orange.
pub fn humidity(p: f64) -> Option<&'static str> {
    Some(match p {
        v if (HUMIDITY_COMFORT[0]..=HUMIDITY_COMFORT[1]).contains(&v) => GREEN,
        v if (HUMIDITY_BOUNDS[0]..=HUMIDITY_BOUNDS[1]).contains(&v) => YELLOW,
        _ => ORANGE,
    })
}

/// Dew point in °C. This is an outdoor-comfort orientation, not a health rating.
pub fn dew_point(c: f64) -> Option<&'static str> {
    Some(match c {
        v if v < DEW_POINT_LIMITS[0] => "tint-blue-2",
        v if v < DEW_POINT_LIMITS[1] => GREEN,
        v if v < DEW_POINT_LIMITS[2] => YELLOW,
        v if v < DEW_POINT_LIMITS[3] => ORANGE,
        _ => RED,
    })
}

/// Rain in mm per hour; blue intensity, no traffic light.
pub fn precipitation(mm: f64) -> Option<&'static str> {
    if mm <= 0.0 { return None; }
    Some(if mm < PRECIPITATION_LIMITS[0] {
        "tint-blue-1"
    } else if mm < PRECIPITATION_LIMITS[1] {
        "tint-blue-2"
    } else {
        "tint-blue-3"
    })
}

/// Sunshine in minutes per hour; gold intensity.
pub fn sunshine(min: f64) -> Option<&'static str> {
    if min <= 0.0 { return None; }
    Some(if min < SUNSHINE_LIMITS[0] {
        "tint-gold-1"
    } else if min < SUNSHINE_LIMITS[1] {
        "tint-gold-2"
    } else {
        "tint-gold-3"
    })
}

/// Cloud cover as one of the 101 generated grayscale classes.
pub fn cloud_cover(percent: f64) -> Option<String> {
    Some(format!("cloud-cover-{}", percent.round().clamp(0.0, 100.0) as u32))
}

/// Sun tile tint: warm gold by day, cool blue at night.
pub fn sun(is_day: bool) -> &'static str {
    if is_day { "tint-gold-2" } else { "tint-blue-1" }
}

/// `#rrggbb` interpolated from sky blue (clear) to slate grey (overcast).
pub fn cloud_tint_hex(percent: f64) -> String {
    let p = percent.clamp(0.0, 100.0) / 100.0;
    let (r0, g0, b0) = (0x38u32, 0xbdu32, 0xf8u32);
    let (r1, g1, b1) = (0x64u32, 0x74u32, 0x8bu32);
    let mix = |a: u32, b: u32| (a as f64 + (b as f64 - a as f64) * p).round() as u32;
    format!("#{:02x}{:02x}{:02x}", mix(r0, r1), mix(g0, g1), mix(b0, b1))
}

// shortcut: simplified app bands per pollutant rather than the full EEA
// pollutant table; replace when exact AQI equivalence is needed.
pub fn pm2_5(v: f64) -> &'static str {
    band4(v, &PM2_5_LIMITS, TRAFFIC)
}

pub fn pm10(v: f64) -> &'static str {
    band4(v, &PM10_LIMITS, TRAFFIC)
}

pub fn ozone(v: f64) -> &'static str {
    band4(v, &OZONE_LIMITS, TRAFFIC)
}

pub fn nitrogen_dioxide(v: f64) -> &'static str {
    band4(v, &NITROGEN_DIOXIDE_LIMITS, TRAFFIC)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aqi_bands() {
        assert_eq!(aqi(AqiLevel::Good), GREEN);
        assert_eq!(aqi(AqiLevel::Moderate), ORANGE);
        assert_eq!(aqi(AqiLevel::ExtremelyPoor), VIOLET);
    }

    #[test]
    fn uv_bands() {
        assert_eq!(uv(UvLevel::Low), GREEN);
        assert_eq!(uv(UvLevel::Moderate), YELLOW);
        assert_eq!(uv(UvLevel::High), ORANGE);
        assert_eq!(uv(UvLevel::VeryHigh), RED);
        assert_eq!(uv(UvLevel::Extreme), VIOLET);
    }

    #[test]
    fn pollen_bands() {
        assert_eq!(pollen(PollenLevel::None), None);
        assert_eq!(pollen(PollenLevel::Low), Some(YELLOW));
        assert_eq!(pollen(PollenLevel::Moderate), Some(ORANGE));
        assert_eq!(pollen(PollenLevel::High), Some(RED));
    }

    #[test]
    fn wind_bands() {
        assert_eq!(wind(10.0), Some(GREEN));
        assert_eq!(wind(30.0), Some(YELLOW));
        assert_eq!(wind(50.0), Some(ORANGE));
        assert_eq!(wind(80.0), Some(RED));
        assert_eq!(wind(WIND_LIMITS[0] - 0.1), Some(GREEN));
        assert_eq!(wind(WIND_LIMITS[0]), Some(YELLOW));
    }

    #[test]
    fn visibility_bands() {
        assert_eq!(visibility(20_000.0), Some(GREEN));
        assert_eq!(visibility(5_000.0), Some(YELLOW));
        assert_eq!(visibility(2_000.0), Some(ORANGE));
        assert_eq!(visibility(500.0), Some(RED));
    }

    #[test]
    fn humidity_bands() {
        assert_eq!(humidity(45.0), Some(GREEN));
        assert_eq!(humidity(25.0), Some(YELLOW));
        assert_eq!(humidity(15.0), Some(ORANGE));
        assert_eq!(humidity(30.0), Some(GREEN));
        assert_eq!(humidity(70.0), Some(GREEN));
        assert_eq!(humidity(20.0), Some(YELLOW));
        assert_eq!(humidity(80.0), Some(YELLOW));
    }

    #[test]
    fn dew_point_bands() {
        assert_eq!(dew_point(5.0), Some("tint-blue-2"));
        assert_eq!(dew_point(10.0), Some(GREEN));
        assert_eq!(dew_point(16.0), Some(YELLOW));
        assert_eq!(dew_point(18.0), Some(ORANGE));
        assert_eq!(dew_point(21.0), Some(RED));
    }

    #[test]
    fn rain_and_sun() {
        assert_eq!(precipitation(0.0), None);
        assert_eq!(precipitation(0.2), Some("tint-blue-1"));
        assert_eq!(precipitation(1.0), Some("tint-blue-2"));
        assert_eq!(precipitation(5.0), Some("tint-blue-3"));
        assert_eq!(sunshine(0.0), None);
        assert_eq!(sunshine(10.0), Some("tint-gold-1"));
        assert_eq!(sunshine(30.0), Some("tint-gold-2"));
        assert_eq!(sunshine(50.0), Some("tint-gold-3"));
    }

    #[test]
    fn cloud_classes_are_clamped() {
        assert_eq!(cloud_cover(-9.0).as_deref(), Some("cloud-cover-0"));
        assert_eq!(cloud_cover(49.6).as_deref(), Some("cloud-cover-50"));
        assert_eq!(cloud_cover(101.0).as_deref(), Some("cloud-cover-100"));
    }

    #[test]
    fn pollutant_bands() {
        assert_eq!(pm2_5(5.0), GREEN);
        assert_eq!(pm2_5(30.0), ORANGE);
        assert_eq!(pm2_5(80.0), VIOLET);
        assert_eq!(pm10(45.0), ORANGE);
        assert_eq!(ozone(120.0), ORANGE);
        assert_eq!(nitrogen_dioxide(100.0), ORANGE);
    }

    #[test]
    fn biowetter_and_fire_danger_tints() {
        assert_eq!(biowetter(BioLevel::None), None);
        assert_eq!(biowetter(BioLevel::Low), Some(YELLOW));
        assert_eq!(biowetter(BioLevel::High), Some(ORANGE));
        assert_eq!(fire_danger(2), None);
        assert_eq!(fire_danger(3), Some(YELLOW));
        assert_eq!(fire_danger(4), Some(ORANGE));
        assert_eq!(fire_danger(5), Some(RED));
    }

    #[test]
    fn avalanche_and_landslide_tints() {
        assert_eq!(avalanche(0), None);
        assert_eq!(avalanche(1), Some(GREEN));
        assert_eq!(avalanche(2), Some(YELLOW));
        assert_eq!(avalanche(3), Some(ORANGE));
        assert_eq!(avalanche(4), Some(RED));
        assert_eq!(avalanche(5), Some(VIOLET));
        assert_eq!(avalanche(6), None);
        assert_eq!(landslide(1), None);
        assert_eq!(landslide(2), Some(YELLOW));
        assert_eq!(landslide(3), Some(ORANGE));
        assert_eq!(landslide(4), Some(RED));
        assert_eq!(landslide(5), None);
    }

    #[test]
    fn aurora_tints_follow_the_score() {
        assert_eq!(aurora(5), None);
        assert_eq!(aurora(10), Some("tint-blue-1"));
        assert_eq!(aurora(30), Some(BLUE));
        assert_eq!(aurora(60), Some(VIOLET));
    }
}

/// Platform-free tile tone. `Blue`/`Gold`/`CloudGray` carry an intensity
/// (1..=3 for blue/gold, 0..=100 percent for cloud gray).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Green,
    Yellow,
    Orange,
    Red,
    Violet,
    Blue(u8),
    Gold(u8),
    CloudGray(u8),
}

impl Tone {
    /// The Linux CSS class for this tone.
    pub fn css_class(self) -> String {
        match self {
            Tone::Green => GREEN.to_string(),
            Tone::Yellow => YELLOW.to_string(),
            Tone::Orange => ORANGE.to_string(),
            Tone::Red => RED.to_string(),
            Tone::Violet => VIOLET.to_string(),
            Tone::Blue(n) => format!("tint-blue-{n}"),
            Tone::Gold(n) => format!("tint-gold-{n}"),
            Tone::CloudGray(p) => format!("cloud-cover-{p}"),
        }
    }

    pub fn from_class(class: &str) -> Option<Self> {
        match class {
            "tint-green" => Some(Tone::Green),
            "tint-yellow" => Some(Tone::Yellow),
            "tint-orange" => Some(Tone::Orange),
            "tint-red" => Some(Tone::Red),
            "tint-violet" => Some(Tone::Violet),
            _ => {
                if let Some(n) = class.strip_prefix("tint-blue-").and_then(|s| s.parse().ok()) {
                    Some(Tone::Blue(n))
                } else if let Some(n) = class.strip_prefix("tint-gold-").and_then(|s| s.parse().ok()) {
                    Some(Tone::Gold(n))
                } else { class.strip_prefix("cloud-cover-").and_then(|s| s.parse().ok()).map(Tone::CloudGray) }
            }
        }
    }

    /// `#rrggbb` of the app-icon palette (rainbow umbrella).
    pub fn hex_color(self) -> &'static str {
        match self {
            Tone::Green => "#22c55e",
            Tone::Yellow => "#fbbf24",
            Tone::Orange => "#f97316",
            Tone::Red => "#ef4444",
            Tone::Violet => "#8b5cf6",
            Tone::Blue(_) => "#38bdf8",
            Tone::Gold(_) => "#fbbf24",
            Tone::CloudGray(_) => "#64748b",
        }
    }

    /// Opaque tile-mix intensity (fraction of `hex_color` over the card surface).
    pub fn tint_alpha(self) -> f32 {
        match self {
            Tone::Green => 0.16,
            Tone::Blue(1) => 0.14,
            Tone::Blue(2) => 0.18,
            Tone::Blue(3) => 0.24,
            Tone::Blue(_) => 0.18,
            Tone::Gold(1) => 0.15,
            Tone::Gold(2) => 0.20,
            Tone::Gold(3) => 0.25,
            Tone::Gold(_) => 0.20,
            Tone::Yellow => 0.20,
            Tone::Orange => 0.22,
            Tone::Red => 0.24,
            Tone::Violet => 0.24,
            Tone::CloudGray(_) => 0.16,
        }
    }
}

/// Coarse weather backdrop for window/screen tinting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeatherBackdrop {
    ClearDay,
    ClearNight,
    Cloudy,
    Fog,
    Rain,
    Snow,
    Storm,
    CivilAlert,
}

impl WeatherBackdrop {
    pub fn from_icon(icon: Option<&str>) -> Self {
        match icon.unwrap_or("") {
            "clear-day" | "partly-cloudy-day" => WeatherBackdrop::ClearDay,
            "clear-night" | "partly-cloudy-night" => WeatherBackdrop::ClearNight,
            "fog" => WeatherBackdrop::Fog,
            "rain" | "sleet" => WeatherBackdrop::Rain,
            "snow" => WeatherBackdrop::Snow,
            "thunderstorm" | "hail" => WeatherBackdrop::Storm,
            _ => WeatherBackdrop::Cloudy,
        }
    }

    /// Linux window CSS class (`window.weather-*`).
    pub fn css_class(self) -> &'static str {
        match self {
            WeatherBackdrop::ClearDay => "weather-clear-day",
            WeatherBackdrop::ClearNight => "weather-clear-night",
            WeatherBackdrop::Cloudy => "weather-cloudy",
            WeatherBackdrop::Fog => "weather-fog",
            WeatherBackdrop::Rain => "weather-rain",
            WeatherBackdrop::Snow => "weather-snow",
            WeatherBackdrop::Storm => "weather-storm",
            WeatherBackdrop::CivilAlert => "weather-civil-alert",
        }
    }
}

/// A civil alert outranks every weather icon.
pub fn backdrop_for(icon: Option<&str>, has_active_civil_alert: bool) -> WeatherBackdrop {
    if has_active_civil_alert {
        WeatherBackdrop::CivilAlert
    } else {
        WeatherBackdrop::from_icon(icon)
    }
}

#[cfg(test)]
mod tone_tests {
    use super::*;

    #[test]
    fn tone_class_round_trip() {
        for tone in [Tone::Green, Tone::Yellow, Tone::Orange, Tone::Red, Tone::Violet,
                     Tone::Blue(2), Tone::Gold(3), Tone::CloudGray(50)] {
            assert_eq!(Tone::from_class(&tone.css_class()), Some(tone));
        }
        assert_eq!(Tone::from_class("bogus"), None);
        assert_eq!(Tone::Blue(1).hex_color(), "#38bdf8");
        assert_eq!(Tone::Green.hex_color(), "#22c55e");
        assert_eq!(Tone::Red.tint_alpha(), 0.24);
        assert_eq!(Tone::Blue(1).tint_alpha(), 0.14);
    }

    #[test]
    fn sun_and_cloud_helpers() {
        assert_eq!(sun(true), "tint-gold-2");
        assert_eq!(sun(false), "tint-blue-1");
        assert_eq!(cloud_tint_hex(0.0), "#38bdf8");
        assert_eq!(cloud_tint_hex(100.0), "#64748b");
        assert_eq!(cloud_tint_hex(50.0), "#4e99c2");
        assert_eq!(cloud_tint_hex(-10.0), "#38bdf8");
        assert_eq!(cloud_tint_hex(110.0), "#64748b");
    }

    #[test]
    fn backdrop_maps_icons() {
        assert_eq!(WeatherBackdrop::from_icon(Some("rain")), WeatherBackdrop::Rain);
        assert_eq!(WeatherBackdrop::from_icon(Some("snow")), WeatherBackdrop::Snow);
        assert_eq!(WeatherBackdrop::from_icon(Some("thunderstorm")), WeatherBackdrop::Storm);
        assert_eq!(WeatherBackdrop::from_icon(Some("clear-night")), WeatherBackdrop::ClearNight);
        assert_eq!(WeatherBackdrop::from_icon(None), WeatherBackdrop::Cloudy);
        assert_eq!(WeatherBackdrop::Rain.css_class(), "weather-rain");
        assert_eq!(backdrop_for(Some("rain"), false), WeatherBackdrop::Rain);
        assert_eq!(backdrop_for(Some("rain"), true), WeatherBackdrop::CivilAlert);
        assert_eq!(WeatherBackdrop::CivilAlert.css_class(), "weather-civil-alert");
    }
}
