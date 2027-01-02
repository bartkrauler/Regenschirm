//! Air quality from Open-Meteo (CAMS European/global forecast). No API key.
//! Data: CC BY 4.0, attribution to Open-Meteo and CAMS required.
//!
//! Also holds the canonical UV and European AQI band classifiers shared with
//! the `tone` colours and the `viewmodel` legends.

use crate::api::{get_json_url, ApiResult};
use serde::{Deserialize, Serialize};

pub const URL: &str = "https://air-quality-api.open-meteo.com/v1/air-quality";

/// Fetch current air-quality values and today's hourly UV forecast.
pub fn fetch(lat: f64, lon: f64) -> ApiResult<AirResponse> {
    let mut resp: AirResponse = get_json_url(URL, &[
        ("latitude", lat.to_string()),
        ("longitude", lon.to_string()),
        ("current", "european_aqi,pm2_5,pm10,ozone,nitrogen_dioxide,uv_index".to_string()),
        ("hourly", "uv_index".to_string()),
        ("forecast_days", "1".to_string()),
        ("timezone", "auto".to_string()),
    ])?;
    resp.source = Some("open-meteo".to_string());
    Ok(resp)
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AirResponse {
    pub current: AirCurrent,
    #[serde(default)] pub hourly: Option<AirHourly>,
    /// Data source tag (`"open-meteo"`, `"fmi"`, `"metno"`, etc.); `None` for older cache files.
    #[serde(default)] pub source: Option<String>,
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
            // Byte-boundary safe: a malformed multi-byte time must not panic.
            let Some(clock5) = clock.get(..5) else { continue };
            if best.is_none_or(|(b, _)| val > b) {
                best = Some((val, clock5));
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
    #[serde(default)] pub aqhi: Option<f64>,
    #[serde(default)] pub aqhi_station: Option<String>,
}

/// WHO UV index boundaries; shared with the popup legend. `UvLevel::from_index`
/// uses strict `<` comparisons against these bounds.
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

/// European AQI boundaries; shared with the popup legend. `AqiLevel::from_aqi`
/// uses inclusive `<=` comparisons against these bounds.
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

/// Map Canada's official 1–10+ AQHI health-risk scale onto the shared
/// European AQI tone bands (low = good, moderate = moderate, high = poor, 10+ =
/// extremely poor).
pub fn aqhi_to_european_aqi(aqhi: f64) -> f64 {
    match aqhi_level(aqhi).1 {
        AqiLevel::Good => 15.0,
        AqiLevel::Moderate => 50.0,
        AqiLevel::Poor => 75.0,
        _ => 105.0,
    }
}

/// Canadian AQHI health-risk band and its translated label key. Strict `<`
/// bounds keep rounded display numbers (3.5 -> 4, 6.5 -> 7) in their bands.
pub fn aqhi_level(aqhi: f64) -> (&'static str, AqiLevel) {
    if aqhi < 3.5 {
        ("Low", AqiLevel::Good)
    } else if aqhi < 6.5 {
        ("Moderate", AqiLevel::Moderate)
    } else if aqhi <= 10.0 {
        ("High", AqiLevel::Poor)
    } else {
        ("Very high", AqiLevel::ExtremelyPoor)
    }
}

/// Display number for an AQHI value (`1`–`10`, with `10+` above the scale).
pub fn format_aqhi_number(aqhi: f64) -> String {
    let value = if aqhi.is_finite() { aqhi } else { 1.0 };
    if value > 10.0 {
        "10+".to_string()
    } else {
        (value.max(1.0).round() as i64).to_string()
    }
}

/// Tile summary for an official Canadian AQHI value (e.g. `AQHI 2 · Low`).
pub fn format_aqhi_summary(aqhi: f64) -> String {
    let value = if aqhi.is_finite() { aqhi } else { 1.0 };
    let (label, _) = aqhi_level(value);
    format!("AQHI {} · {}", format_aqhi_number(value), crate::i18n::tr(label))
}

/// Compute an approximate European AQI (0–100+ EEA scale) from pollutant
/// concentrations in µg/m³ when a national provider reports raw concentrations
/// without an EU index. Takes the worst (maximum) pollutant sub-index.
pub(crate) fn european_aqi_from_pollutants(
    pm2_5: Option<f64>,
    pm10: Option<f64>,
    o3: Option<f64>,
    no2: Option<f64>,
) -> Option<f64> {
    let sub = |val: Option<f64>, b: [f64; 5]| -> Option<f64> {
        let v = val.filter(|x| x.is_finite() && *x >= 0.0)?;
        let aqi = [0.0, 20.0, 40.0, 60.0, 80.0, 100.0];
        let mut prev = 0.0;
        for (i, &hi) in b.iter().enumerate() {
            if v <= hi {
                return Some(aqi[i] + (v - prev) / (hi - prev) * 20.0);
            }
            prev = hi;
        }
        Some(100.0 + (v - b[4]) / b[4] * 20.0)
    };
    [
        sub(pm2_5, [10.0, 20.0, 25.0, 50.0, 75.0]),
        sub(pm10, [20.0, 40.0, 50.0, 100.0, 150.0]),
        sub(o3, [50.0, 100.0, 130.0, 240.0, 380.0]),
        sub(no2, [40.0, 90.0, 120.0, 230.0, 340.0]),
    ]
    .into_iter()
    .flatten()
    .reduce(f64::max)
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

    #[test]
    fn today_uv_peak_skips_malformed_times_without_panicking() {
        let mut r: AirResponse = serde_json::from_str(include_str!("../../../tests/fixtures/air.json")).unwrap();
        r.hourly = Some(AirHourly {
            time: vec![
                "2026-06-21T12:5é".into(),
                "2026-06-21T11".into(),
                "2026-06-21T14:00".into(),
            ],
            uv_index: vec![Some(9.0), Some(9.0), Some(4.0)],
        });
        assert_eq!(r.today_uv_peak(), Some((4.0, "14:00".into())));
    }

    #[test]
    fn aqhi_bands_and_european_mapping() {
        let cases = [
            (1.2, 15.0, "Low", AqiLevel::Good),
            (3.4, 15.0, "Low", AqiLevel::Good),
            (3.5, 50.0, "Moderate", AqiLevel::Moderate),
            (5.0, 50.0, "Moderate", AqiLevel::Moderate),
            (6.4, 50.0, "Moderate", AqiLevel::Moderate),
            (6.5, 75.0, "High", AqiLevel::Poor),
            (8.4, 75.0, "High", AqiLevel::Poor),
            (10.0, 75.0, "High", AqiLevel::Poor),
            (10.1, 105.0, "Very high", AqiLevel::ExtremelyPoor),
            (11.2, 105.0, "Very high", AqiLevel::ExtremelyPoor),
        ];
        for (aqhi, eu, label, level) in cases {
            assert_eq!(aqhi_to_european_aqi(aqhi), eu, "{aqhi}");
            assert_eq!(aqhi_level(aqhi), (label, level), "{aqhi}");
        }
        assert_eq!(format_aqhi_summary(1.2), "AQHI 1 · Low");
        assert_eq!(format_aqhi_summary(2.34), "AQHI 2 · Low");
        assert_eq!(format_aqhi_summary(3.5), "AQHI 4 · Moderate");
        assert_eq!(format_aqhi_summary(5.0), "AQHI 5 · Moderate");
        assert_eq!(format_aqhi_summary(6.5), "AQHI 7 · High");
        assert_eq!(format_aqhi_summary(8.4), "AQHI 8 · High");
        assert_eq!(format_aqhi_summary(11.2), "AQHI 10+ · Very high");
        assert_eq!(format_aqhi_summary(0.0), "AQHI 1 · Low");
    }

    #[test]
    fn european_aqi_picks_worst_pollutant_subindex() {
        assert_eq!(european_aqi_from_pollutants(None, None, None, None), None);
        // PM2.5 = 20 -> 40.0; NO2 = 40 -> 20.0 => max is 40.0
        let aqi = european_aqi_from_pollutants(Some(20.0), None, None, Some(40.0)).unwrap();
        assert!((aqi - 40.0).abs() < 1e-6);
    }
}
