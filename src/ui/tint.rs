//! Traffic-light tints for dashboard tiles. Values map to CSS classes that are
//! installed once by `ui::install_tints`; neutral readings get no tint.
//!
//! The limit constants are also used to build the legends in `ui::details`, so
//! colours and explanatory thresholds cannot drift apart.

use crate::air::{AqiLevel, UvLevel};
use crate::biowetter::BioLevel;
use crate::pollen::PollenLevel;

pub const GREEN: &str = "tint-green";
pub const YELLOW: &str = "tint-yellow";
pub const ORANGE: &str = "tint-orange";
pub const RED: &str = "tint-red";
pub const VIOLET: &str = "tint-violet";
pub const BLUE: &str = "tint-blue-2";

pub const WIND_LIMITS: [f64; 3] = [20.0, 39.0, 62.0];
pub const VISIBILITY_LIMITS: [f64; 3] = [10_000.0, 4_000.0, 1_000.0];
pub const HUMIDITY_COMFORT: [f64; 2] = [30.0, 70.0];
pub const HUMIDITY_BOUNDS: [f64; 2] = [20.0, 80.0];
pub const DEW_POINT_LIMITS: [f64; 4] = [10.0, 16.0, 18.0, 21.0];
pub const DAYLIGHT_LIMITS: [f64; 2] = [10.0 * 3600.0, 14.0 * 3600.0];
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

/// Day length in seconds. Gold intensity, not a good/bad rating.
pub fn day_length(seconds: f64) -> Option<&'static str> {
    Some(if seconds < DAYLIGHT_LIMITS[0] {
        "tint-gold-1"
    } else if seconds < DAYLIGHT_LIMITS[1] {
        "tint-gold-2"
    } else {
        "tint-gold-3"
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
    fn day_length_bands() {
        assert_eq!(day_length(DAYLIGHT_LIMITS[0] - 1.0), Some("tint-gold-1"));
        assert_eq!(day_length(DAYLIGHT_LIMITS[0]), Some("tint-gold-2"));
        assert_eq!(day_length(DAYLIGHT_LIMITS[1]), Some("tint-gold-3"));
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
}
