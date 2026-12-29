//! Badan Meteorologi, Klimatologi, dan Geofisika (BMKG, Indonesia).
//!
//! Data Terbuka BMKG (`www.bmkg.go.id`): 3-day village-level forecasts for
//! major Indonesian cities (`publik/cuaca/{adm4}`, 60 req/min/IP) and
//! English/Indonesian weather warnings via RSS/CAP (`alerts/nowcast/en`).
//! Extended days (4–10) and ERA5 history come from Open-Meteo.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, HistoryHandler, HorizonExtend, WeatherHandler};
use crate::api::{ApiResult, WeatherRecord, WeatherResponse, parse_ts};
use crate::provider::{ProviderId, cached_get_bytes, to_local_rfc3339};
use serde::Deserialize;
use std::time::Duration as StdDuration;

const FORECAST_BASE: &str = "https://www.bmkg.go.id/publik/cuaca";
const BODY_LIMIT: u64 = 2 * 1024 * 1024;

/// Representative `adm4` village codes for major Indonesian cities across
/// Sumatra, Java, Bali, Kalimantan, Sulawesi, Maluku, NTT and Papua.
const ADM4_CITIES: &[(&str, &str, f64, f64)] = &[
    ("31.71.01.1001", "Jakarta", -6.1764, 106.8267),
    ("32.73.01.1001", "Bandung", -6.9175, 107.6191),
    ("35.78.01.1001", "Surabaya", -7.2575, 112.7521),
    ("33.74.01.1001", "Semarang", -6.9667, 110.4167),
    ("34.71.01.1001", "Yogyakarta", -7.7956, 110.3695),
    ("51.71.01.1001", "Denpasar", -8.6705, 115.2126),
    ("12.71.01.1001", "Medan", 3.5952, 98.6722),
    ("16.71.01.1001", "Palembang", -2.9761, 104.7754),
    ("13.71.01.1001", "Padang", -0.9471, 100.4172),
    ("21.71.02.1001", "Batam", 1.1301, 104.0529),
    ("73.71.01.1001", "Makassar", -5.1477, 119.4327),
    ("71.71.01.1001", "Manado", 1.4748, 124.8421),
    ("64.71.01.1001", "Balikpapan", -1.2379, 116.8529),
    ("63.71.01.1001", "Banjarmasin", -3.3186, 114.5944),
    ("61.71.01.1002", "Pontianak", -0.0263, 109.3425),
    ("81.71.01.2001", "Ambon", -3.6954, 128.1814),
    ("53.71.01.1001", "Kupang", -10.1772, 123.6070),
    ("91.71.01.1001", "Jayapura", -2.5916, 140.6690),
];

fn nearest_adm4(lat: f64, lon: f64) -> Option<(&'static str, &'static str)> {
    ADM4_CITIES
        .iter()
        .map(|(code, name, la, lo)| (crate::pollen::distance_km(lat, lon, *la, *lo), *code, *name))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .filter(|(d, _, _)| *d <= 450.0)
        .map(|(_, code, name)| (code, name))
}

#[derive(Debug, Deserialize)]
struct BmkgResp {
    #[serde(default)]
    data: Vec<BmkgData>,
}

#[derive(Debug, Deserialize)]
struct BmkgData {
    #[serde(default)]
    cuaca: Vec<Vec<BmkgSlot>>,
}

#[derive(Debug, Deserialize)]
struct BmkgSlot {
    #[serde(default)]
    datetime: String,
    #[serde(default)]
    t: Option<f64>,
    #[serde(default)]
    hu: Option<f64>,
    #[serde(default)]
    ws: Option<f64>,
    #[serde(default)]
    wd_deg: Option<f64>,
    #[serde(default)]
    weather: Option<i64>,
    #[serde(default)]
    weather_desc_en: String,
}

fn bmkg_condition_icon(code: Option<i64>, desc: &str) -> (&'static str, &'static str) {
    let lower = desc.to_ascii_lowercase();
    if lower.contains("thunder") || matches!(code, Some(95..=99)) {
        ("thunderstorm", "thunderstorm")
    } else if lower.contains("rain") || lower.contains("shower") || matches!(code, Some(60..=67 | 80..=82)) {
        ("rain", "rain")
    } else if lower.contains("fog") || lower.contains("mist") || lower.contains("haze") || matches!(code, Some(45 | 48)) {
        ("fog", "fog")
    } else if lower.contains("clear") || lower.contains("sunny") || code == Some(0) {
        ("dry", "clear-day")
    } else if lower.contains("partly") || matches!(code, Some(1 | 2)) {
        ("dry", "partly-cloudy-day")
    } else {
        ("dry", "cloudy")
    }
}

fn parse_records(resp: BmkgResp, lat: f64, lon: f64) -> Vec<WeatherRecord> {
    let mut out = Vec::new();
    for day in resp.data.into_iter().flat_map(|d| d.cuaca) {
        for slot in day {
            if slot.datetime.is_empty() {
                continue;
            }
            let (cond, icon) = bmkg_condition_icon(slot.weather, &slot.weather_desc_en);
            out.push(WeatherRecord {
                timestamp: to_local_rfc3339(&slot.datetime, ProviderId::Bmkg, lat, lon),
                temperature: slot.t,
                precipitation: None,
                precipitation_probability: None,
                relative_humidity: slot.hu,
                condition: Some(cond.to_string()),
                icon: Some(icon.to_string()),
                solar: None,
                sunshine: None,
                wind_speed: slot.ws,
                wind_direction: slot.wd_deg,
                wind_gust_speed: None,
            });
        }
    }
    out.sort_by_cached_key(|r| parse_ts(&r.timestamp).map(|t| t.timestamp()).unwrap_or(0));
    out
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let (_code, _name) = nearest_adm4(lat, lon).ok_or("no BMKG city code nearby")?;
    let bytes = cached_get_bytes(
        &format!("{FORECAST_BASE}/{_code}"),
        &[],
        BODY_LIMIT,
        StdDuration::from_secs(1800),
    )?;
    let resp: BmkgResp = serde_json::from_slice(&bytes).map_err(|e| format!("BMKG parse: {e}"))?;
    let records = parse_records(resp, lat, lon);
    if records.is_empty() {
        return Err("BMKG forecast empty".to_string());
    }
    Ok(WeatherResponse {
        weather: records,
        daily: Vec::new(),
        fallback: false,
        days4_10_open_meteo: false,
        hourly_open_meteo: false,
        confidence: Vec::new(),
        confidence_open_meteo: false,
    })
}

pub fn history_day(lat: f64, lon: f64, day: &str) -> ApiResult<Option<WeatherResponse>> {
    crate::provider::open_meteo::history_day(lat, lon, day)
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["ID"],
    tz: TzRule::Custom(super::time::bmkg_offset),
    base_credits: &[("BMKG (Data Terbuka)", "https://data.bmkg.go.id")],
    forecast_days: 3,
    horizon_extend: HorizonExtend::MergeOpenMeteo,
    current: CurrentHandler::OpenMeteoByDesign,
    weather: WeatherHandler::Native(super::bmkg::weather),
    history: HistoryHandler::OpenMeteoByDesign(super::bmkg::history_day),
    alerts: AlertsHandler::CapFeed,
    ..ProviderSpec::new(super::ProviderId::Bmkg, "bmkg", "BMKG (Indonesia)")
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bmkg_forecast() {
        let resp: BmkgResp = serde_json::from_str(
            r#"{"data":[{"cuaca":[[{"datetime":"2026-12-21T12:00:00Z","t":26,"tcc":100,"hu":93,"ws":10.8,"wd_deg":290,"weather":3,"weather_desc_en":"Mostly Cloudy"}]]}]}"#,
        ).unwrap();
        let recs = parse_records(resp, -6.2, 106.8);
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].temperature, Some(26.0));
        assert_eq!(recs[0].wind_speed, Some(10.8));
        assert_eq!(recs[0].icon.as_deref(), Some("cloudy"));
    }
}