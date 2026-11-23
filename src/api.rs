//! Bright Sky API client and response types. No API key needed.
//! All numeric fields are nullable in the API, so they are `Option<f64>`.

use chrono::{DateTime, FixedOffset};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::time::Duration;

pub const BASE: &str = "https://api.brightsky.dev";

pub type ApiResult<T> = Result<T, String>;

/// OSM's tile policy wants a contact, but a placeholder like example.org gets
/// served "Access blocked" tiles. The app id identifies us until a public
/// contact exists; add a real URL or mail here before publishing.
pub fn user_agent() -> String {
    format!("Regenschirm/{} (de.philip.Regenschirm)", env!("CARGO_PKG_VERSION"))
}

pub fn parse_ts(s: &str) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(s).ok()
}

fn get_json<T: DeserializeOwned>(path: &str, params: &[(&str, String)]) -> ApiResult<T> {
    let config = ureq::Agent::config_builder()
        .user_agent(user_agent())
        .timeout_global(Some(Duration::from_secs(30)))
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let mut req = agent.get(format!("{}{}", BASE, path));
    for (k, v) in params {
        req = req.query(k, v);
    }
    let mut resp = req.call().map_err(|e| format!("request failed: {e}"))?;
    let body = resp.body_mut().read_to_string().map_err(|e| format!("read failed: {e}"))?;
    serde_json::from_str(&body).map_err(|e| format!("parse failed: {e}"))
}

fn loc_params(lat: f64, lon: f64, tz: &str) -> Vec<(&'static str, String)> {
    vec![("lat", lat.to_string()), ("lon", lon.to_string()), ("tz", tz.to_string())]
}

pub fn current_weather(lat: f64, lon: f64, tz: &str) -> ApiResult<CurrentResponse> {
    get_json("/current_weather", &loc_params(lat, lon, tz))
}

pub fn weather(lat: f64, lon: f64, date: &str, last_date: &str, tz: &str) -> ApiResult<WeatherResponse> {
    let mut p = loc_params(lat, lon, tz);
    p.push(("date", date.to_string()));
    p.push(("last_date", last_date.to_string()));
    get_json("/weather", &p)
}

pub fn alerts(lat: f64, lon: f64, tz: &str) -> ApiResult<AlertsResponse> {
    get_json("/alerts", &loc_params(lat, lon, tz))
}

pub fn radar(lat: f64, lon: f64, distance: u32, date: &str, last_date: &str, tz: &str) -> ApiResult<RadarResponse> {
    let mut p = loc_params(lat, lon, tz);
    p.push(("distance", distance.to_string()));
    p.push(("format", "compressed".to_string()));
    p.push(("date", date.to_string()));
    p.push(("last_date", last_date.to_string()));
    get_json("/radar", &p)
}

// ---- response types ----

#[derive(Debug, Clone, Deserialize)]
pub struct CurrentResponse {
    pub weather: CurrentWeather,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CurrentWeather {
    pub timestamp: String,
    #[serde(default)] pub icon: Option<String>,
    #[serde(default)] pub condition: Option<String>,
    #[serde(default)] pub temperature: Option<f64>,
    #[serde(default)] pub dew_point: Option<f64>,
    #[serde(default)] pub relative_humidity: Option<f64>,
    #[serde(default)] pub pressure_msl: Option<f64>,
    #[serde(default)] pub visibility: Option<f64>,
    #[serde(default)] pub cloud_cover: Option<f64>,
    #[serde(default)] pub precipitation_60: Option<f64>,
    #[serde(default)] pub sunshine_60: Option<f64>,
    #[serde(default)] pub wind_speed_10: Option<f64>,
    #[serde(default)] pub wind_direction_10: Option<f64>,
    #[serde(default)] pub wind_gust_speed_10: Option<f64>,
    #[serde(default)] pub wind_gust_direction_10: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WeatherResponse {
    pub weather: Vec<WeatherRecord>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WeatherRecord {
    pub timestamp: String,
    #[serde(default)] pub temperature: Option<f64>,
    #[serde(default)] pub precipitation: Option<f64>,
    #[serde(default)] pub precipitation_probability: Option<f64>,
    #[serde(default)] pub icon: Option<String>,
    #[serde(default)] pub wind_speed: Option<f64>,
    #[serde(default)] pub wind_direction: Option<f64>,
    #[serde(default)] pub wind_gust_speed: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AlertsResponse {
    pub alerts: Vec<Alert>,
    #[serde(default)] pub location: Option<PlaceLocation>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Alert {
    pub id: i64,
    #[serde(default)] pub severity: Option<String>,
    #[serde(default)] pub urgency: Option<String>,
    pub effective: String,
    pub onset: String,
    #[serde(default)] pub expires: Option<String>,
    #[serde(default)] pub event_de: Option<String>,
    #[serde(default)] pub event_en: Option<String>,
    #[serde(default)] pub headline_de: Option<String>,
    #[serde(default)] pub headline_en: Option<String>,
    #[serde(default)] pub description_de: Option<String>,
    #[serde(default)] pub description_en: Option<String>,
    #[serde(default)] pub instruction_de: Option<String>,
    #[serde(default)] pub instruction_en: Option<String>,
}

impl Alert {
    pub fn headline(&self, de: bool) -> String {
        pick(&self.headline_de, &self.headline_en, de)
    }
    pub fn description(&self, de: bool) -> String {
        pick(&self.description_de, &self.description_en, de)
    }
    pub fn instruction(&self, de: bool) -> Option<String> {
        if de { self.instruction_de.clone().or_else(|| self.instruction_en.clone()) }
        else { self.instruction_en.clone().or_else(|| self.instruction_de.clone()) }
    }
}

fn pick(de: &Option<String>, en: &Option<String>, want_de: bool) -> String {
    let (first, second) = if want_de { (de, en) } else { (en, de) };
    first.clone().or_else(|| second.clone()).unwrap_or_default()
}

#[derive(Debug, Clone, Deserialize)]
pub struct PlaceLocation {
    #[serde(default)] pub name: Option<String>,
    #[serde(default)] pub name_short: Option<String>,
    #[serde(default)] pub district: Option<String>,
    #[serde(default)] pub state: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RadarResponse {
    pub radar: Vec<RadarFrame>,
    #[serde(default)] pub bbox: Option<Vec<i32>>,
    #[serde(default)] pub latlon_position: Option<LatLonPos>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RadarFrame {
    pub timestamp: String,
    #[serde(default)] pub source: Option<String>,
    pub precipitation_5: String,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct LatLonPos {
    pub x: f64,
    pub y: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_current_fixture() {
        let r: CurrentResponse = serde_json::from_str(include_str!("../tests/fixtures/current_weather.json")).unwrap();
        assert!(r.weather.temperature.is_some());
        assert!(r.weather.timestamp.contains('T'));
    }

    #[test]
    fn parse_weather_fixture() {
        let r: WeatherResponse = serde_json::from_str(include_str!("../tests/fixtures/weather.json")).unwrap();
        assert!(r.weather.len() > 24);
        assert!(r.weather.iter().any(|w| w.precipitation_probability.is_some()));
    }

    #[test]
    fn parse_alerts_fixture() {
        let r: AlertsResponse = serde_json::from_str(include_str!("../tests/fixtures/alerts.json")).unwrap();
        if let Some(a) = r.alerts.first() {
            assert!(!a.headline(true).is_empty());
            assert!(!a.headline(false).is_empty());
        }
    }

    #[test]
    fn parse_radar_fixture() {
        let r: RadarResponse = serde_json::from_str(include_str!("../tests/fixtures/radar_small.json")).unwrap();
        assert_eq!(r.radar.len(), 25);
        let bbox = r.bbox.unwrap();
        assert_eq!(bbox.len(), 4);
        assert!(r.latlon_position.is_some());
    }

    #[test]
    fn parse_timestamps() {
        assert!(parse_ts("2026-11-23T00:30:00+01:00").is_some());
        assert!(parse_ts("not a date").is_none());
    }
}
