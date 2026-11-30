//! Air quality from Open-Meteo (CAMS European/global forecast). No API key.
//! Data: CC BY 4.0, attribution to Open-Meteo and CAMS required.

use crate::api::{get_json_url, ApiResult};
use serde::{Deserialize, Serialize};

pub const URL: &str = "https://air-quality-api.open-meteo.com/v1/air-quality";

pub fn fetch(lat: f64, lon: f64) -> ApiResult<AirResponse> {
    get_json_url(URL, &[
        ("latitude", lat.to_string()),
        ("longitude", lon.to_string()),
        ("current", "european_aqi,pm2_5,pm10,ozone,nitrogen_dioxide,uv_index".to_string()),
        ("timezone", "auto".to_string()),
    ])
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AirResponse {
    pub current: AirCurrent,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AirCurrent {
    #[serde(default)] pub european_aqi: Option<f64>,
    #[serde(default)] pub pm2_5: Option<f64>,
    #[serde(default)] pub pm10: Option<f64>,
    #[serde(default)] pub ozone: Option<f64>,
    #[serde(default)] pub nitrogen_dioxide: Option<f64>,
    #[serde(default)] pub uv_index: Option<f64>,
}

/// WHO UV index boundaries; shared with the popup legend.
pub const UV_BOUNDS: [f64; 4] = [3.0, 6.0, 8.0, 11.0];

/// WHO UV index bands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UvLevel { Low, Moderate, High, VeryHigh, Extreme }

impl UvLevel {
    pub fn from_index(v: f64) -> Self {
        match v {
            v if v < UV_BOUNDS[0] => Self::Low,
            v if v < UV_BOUNDS[1] => Self::Moderate,
            v if v < UV_BOUNDS[2] => Self::High,
            v if v < UV_BOUNDS[3] => Self::VeryHigh,
            _ => Self::Extreme,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Moderate => "Moderate",
            Self::High => "High",
            Self::VeryHigh => "Very high",
            Self::Extreme => "Extreme",
        }
    }
}

/// European AQI boundaries; shared with the popup legend.
pub const AQI_BOUNDS: [f64; 5] = [20.0, 40.0, 60.0, 80.0, 100.0];

/// European AQI band, as defined by the EEA.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AqiLevel { Good, Fair, Moderate, Poor, VeryPoor, ExtremelyPoor }

impl AqiLevel {
    pub fn from_aqi(aqi: f64) -> Self {
        match aqi {
            v if v <= AQI_BOUNDS[0] => Self::Good,
            v if v <= AQI_BOUNDS[1] => Self::Fair,
            v if v <= AQI_BOUNDS[2] => Self::Moderate,
            v if v <= AQI_BOUNDS[3] => Self::Poor,
            v if v <= AQI_BOUNDS[4] => Self::VeryPoor,
            _ => Self::ExtremelyPoor,
        }
    }

    /// Message id for the translated band name.
    pub fn key(self) -> &'static str {
        match self {
            Self::Good => "Good",
            Self::Fair => "Fair",
            Self::Moderate => "Moderate",
            Self::Poor => "Poor",
            Self::VeryPoor => "Very poor",
            Self::ExtremelyPoor => "Extremely poor",
        }
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_fixture() {
        let r: AirResponse = serde_json::from_str(include_str!("../tests/fixtures/air.json")).unwrap();
        assert!(r.current.european_aqi.is_some());
        assert!(r.current.pm2_5.is_some());
        assert!(r.current.uv_index.is_some());
    }

    #[test]
    fn uv_bands() {
        assert_eq!(UvLevel::from_index(0.0), UvLevel::Low);
        assert_eq!(UvLevel::from_index(2.9), UvLevel::Low);
        assert_eq!(UvLevel::from_index(3.0), UvLevel::Moderate);
        assert_eq!(UvLevel::from_index(5.9), UvLevel::Moderate);
        assert_eq!(UvLevel::from_index(6.0), UvLevel::High);
        assert_eq!(UvLevel::from_index(7.9), UvLevel::High);
        assert_eq!(UvLevel::from_index(8.0), UvLevel::VeryHigh);
        assert_eq!(UvLevel::from_index(10.9), UvLevel::VeryHigh);
        assert_eq!(UvLevel::from_index(11.0), UvLevel::Extreme);
    }

    #[test]
    fn aqi_bands() {
        assert_eq!(AqiLevel::from_aqi(0.0), AqiLevel::Good);
        assert_eq!(AqiLevel::from_aqi(20.0), AqiLevel::Good);
        assert_eq!(AqiLevel::from_aqi(20.1), AqiLevel::Fair);
        assert_eq!(AqiLevel::from_aqi(40.0), AqiLevel::Fair);
        assert_eq!(AqiLevel::from_aqi(60.0), AqiLevel::Moderate);
        assert_eq!(AqiLevel::from_aqi(80.0), AqiLevel::Poor);
        assert_eq!(AqiLevel::from_aqi(100.0), AqiLevel::VeryPoor);
        assert_eq!(AqiLevel::from_aqi(100.1), AqiLevel::ExtremelyPoor);
    }
}
