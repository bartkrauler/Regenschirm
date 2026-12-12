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
        ("hourly", "uv_index".to_string()),
        ("forecast_days", "1".to_string()),
        ("timezone", "auto".to_string()),
    ])
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AirResponse {
    pub current: AirCurrent,
    #[serde(default)] pub hourly: Option<AirHourly>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AirHourly {
    #[serde(default)] pub time: Vec<String>,
    #[serde(default)] pub uv_index: Vec<Option<f64>>,
}

impl AirResponse {
    /// Peak UV index today and its local `"HH:MM"` clock string, when > 0.
    pub fn today_uv_peak(&self) -> Option<(f64, String)> {
        let h = self.hourly.as_ref()?;
        let mut best: Option<(f64, &str)> = None;
        for (ts, uv) in h.time.iter().zip(h.uv_index.iter()) {
            let Some(val) = (*uv).filter(|v| v.is_finite() && *v > 0.0) else { continue };
            let clock = ts.split('T').nth(1).unwrap_or("");
            if clock.len() < 5 {
                continue;
            }
            if best.is_none_or(|(b, _)| val > b) {
                best = Some((val, &clock[..5]));
            }
        }
        best.map(|(v, c)| (v, c.to_string()))
    }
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
        let r: AirResponse = serde_json::from_str(include_str!("../../../tests/fixtures/air.json")).unwrap();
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

    #[test]
    fn today_uv_peak_finds_highest_hour() {
        let mut r: AirResponse = serde_json::from_str(include_str!("../../../tests/fixtures/air.json")).unwrap();
        assert_eq!(r.today_uv_peak(), None);
        r.hourly = Some(AirHourly {
            time: vec![
                "2026-06-21T06:00".into(),
                "2026-06-21T13:00".into(),
                "2026-06-21T14:00".into(),
            ],
            uv_index: vec![Some(0.4), Some(6.8), Some(6.8)],
        });
        assert_eq!(r.today_uv_peak(), Some((6.8, "13:00".into())));
    }
}
