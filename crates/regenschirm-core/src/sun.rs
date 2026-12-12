//! Sunrise, sunset and moon data from sunrise-sunset.org v2. No API key.
//! Attribution with a visible link to sunrise-sunset.org is required.

use crate::api::{self, get_json_url, ApiResult};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

pub const URL: &str = "https://api.sunrise-sunset.org/v2";

pub fn fetch(lat: f64, lon: f64) -> ApiResult<SunResponse> {
    get_json_url(URL, &[
        ("lat", lat.to_string()),
        ("lng", lon.to_string()),
        ("date", "today".to_string()),
    ])
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SunResponse {
    #[serde(default)] pub sunrise: Option<String>,
    #[serde(default)] pub sunset: Option<String>,
    #[serde(default)] pub day_length: Option<u64>,
    #[serde(default)] pub moon_phase: Option<String>,
    #[serde(default)] pub moon_illumination: Option<f64>,
}

/// Message id for an API moon phase name.
pub fn moon_phase_key(name: &str) -> &'static str {
    match name {
        "New Moon" => "New moon",
        "Waxing Crescent" => "Waxing crescent",
        "First Quarter" => "First quarter",
        "Waxing Gibbous" => "Waxing gibbous",
        "Full Moon" => "Full moon",
        "Waning Gibbous" => "Waning gibbous",
        "Last Quarter" => "Last quarter",
        "Waning Crescent" => "Waning crescent",
        _ => "Unknown",
    }
}

/// Whether the lit side grows (right) for a waxing phase.
pub fn is_waxing(name: &str) -> bool {
    matches!(name, "Waxing Crescent" | "First Quarter" | "Waxing Gibbous")
}

/// True between sunrise and sunset; defaults to daytime when times are missing.
pub fn is_daytime(resp: &SunResponse, now: DateTime<Utc>) -> bool {
    let sunrise = resp.sunrise.as_deref().and_then(api::parse_ts);
    let sunset = resp.sunset.as_deref().and_then(api::parse_ts);
    match (sunrise, sunset) {
        (Some(sr), Some(ss)) => {
            let sr = sr.with_timezone(&Utc);
            let ss = ss.with_timezone(&Utc);
            sr <= now && now <= ss
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_fixture() {
        let r: SunResponse = serde_json::from_str(include_str!("../../../tests/fixtures/sun.json")).unwrap();
        assert!(r.sunrise.as_deref().unwrap().contains('T'));
        assert!(r.sunset.is_some());
        assert!(r.moon_phase.is_some());
        assert!(r.moon_illumination.unwrap() > 0.0);
    }

    #[test]
    fn phase_names() {
        assert_eq!(moon_phase_key("Full Moon"), "Full moon");
        assert_eq!(moon_phase_key("Waning Crescent"), "Waning crescent");
        assert_eq!(moon_phase_key("strange"), "Unknown");
        assert!(is_waxing("Waxing Gibbous"));
        assert!(!is_waxing("Waning Gibbous"));
    }

    #[test]
    fn daytime_between_sunrise_and_sunset() {
        let resp = SunResponse {
            sunrise: Some("2026-06-21T05:00:00+02:00".into()),
            sunset: Some("2026-06-21T21:30:00+02:00".into()),
            day_length: None,
            moon_phase: None,
            moon_illumination: None,
        };
        let noon = chrono::DateTime::parse_from_rfc3339("2026-06-21T12:00:00+02:00")
            .unwrap()
            .with_timezone(&Utc);
        let night = chrono::DateTime::parse_from_rfc3339("2026-06-21T23:00:00+02:00")
            .unwrap()
            .with_timezone(&Utc);
        assert!(is_daytime(&resp, noon));
        assert!(!is_daytime(&resp, night));
        let empty = SunResponse {
            sunrise: None,
            sunset: None,
            day_length: None,
            moon_phase: None,
            moon_illumination: None,
        };
        assert!(is_daytime(&empty, night));
    }

}
