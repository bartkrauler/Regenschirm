//! Bright Sky API client and response types. No API key needed.
//! All numeric fields are nullable in the API, so they are `Option<f64>`.

use chrono::{DateTime, FixedOffset};
use serde::Deserialize;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::sync::LazyLock;
use std::time::Duration;

pub const BASE: &str = "https://api.brightsky.dev";

/// ureq's own default; far more than any JSON answer except the radar.
const BODY_LIMIT: u64 = 10 * 1024 * 1024;

/// The radar answer holds up to 64 frames of a 601x601 grid (1001x1001 for
/// the 500 km whole-Germany request). With rain over the whole grid zlib
/// saves little, so the default limit fails exactly when the radar matters
/// most. Sized for incompressible 1001x1001 frames plus base64 expansion.
const RADAR_BODY_LIMIT: u64 = 128 * 1024 * 1024;

/// Bright Sky needs well over the shared agent's 25 s to build a 300 km radar
/// answer (measured 60–100 s). Only the radar request gets this longer budget;
/// everything else keeps failing fast.
const RADAR_TIMEOUT: Duration = Duration::from_secs(120);

pub type ApiResult<T> = Result<T, String>;

/// User agent sent to weather, tile and geocoding APIs.
pub fn user_agent() -> String {
    format!("Regenschirm/{} (+https://github.com/bartkrauler/Regenschirm)", env!("CARGO_PKG_VERSION"))
}

/// One shared agent so every request reuses the connection pool and TLS session.
static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    let config = ureq::Agent::config_builder()
        .user_agent(user_agent())
        .timeout_global(Some(Duration::from_secs(25)))
        .build();
    ureq::Agent::new_with_config(config)
});

pub fn http_agent() -> &'static ureq::Agent {
    &AGENT
}

pub fn parse_ts(s: &str) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(s).ok()
}

fn get_json<T: DeserializeOwned>(path: &str, params: &[(&str, String)]) -> ApiResult<T> {
    get_json_url(&format!("{}{}", BASE, path), params)
}

fn get_body(url: &str, params: &[(&str, String)], limit: u64) -> Result<String, ureq::Error> {
    get_body_timeout(url, params, limit, None)
}

fn get_body_timeout(
    url: &str,
    params: &[(&str, String)],
    limit: u64,
    timeout: Option<Duration>,
) -> Result<String, ureq::Error> {
    let mut req = http_agent().get(url);
    for (k, v) in params {
        req = req.query(k, v);
    }
    let mut resp = match timeout {
        Some(timeout) => req.config().timeout_global(Some(timeout)).build().call()?,
        None => req.call()?,
    };
    resp.body_mut().with_config().limit(limit).lossy_utf8(true).read_to_string()
}

/// GET raw bytes from any host with a body-size cap.
pub fn get_bytes_url(url: &str, params: &[(&str, String)], limit: u64) -> ApiResult<Vec<u8>> {
    let mut req = http_agent().get(url);
    for (k, v) in params {
        req = req.query(k, v);
    }
    let mut resp = req.call().map_err(|e| format!("request failed: {e}"))?;
    resp.body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|e| format!("request failed: {e}"))
}

/// Like `get_bytes_url`, but HTTP 404 is "not available" instead of an error.
pub fn get_bytes_url_optional(
    url: &str,
    params: &[(&str, String)],
    limit: u64,
) -> ApiResult<Option<Vec<u8>>> {
    let mut req = http_agent().get(url);
    for (k, v) in params {
        req = req.query(k, v);
    }
    let mut resp = match req.call() {
        Ok(resp) => resp,
        Err(ureq::Error::StatusCode(404)) => return Ok(None),
        Err(e) => return Err(format!("request failed: {e}")),
    };
    resp.body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map(Some)
        .map_err(|e| format!("request failed: {e}"))
}

/// GET a JSON document from any host with a custom body-size cap.
pub fn get_json_url_limited<T: DeserializeOwned>(
    url: &str,
    params: &[(&str, String)],
    limit: u64,
) -> ApiResult<T> {
    let body = get_body(url, params, limit).map_err(|e| format!("request failed: {e}"))?;
    serde_json::from_str(&body).map_err(|e| format!("parse failed: {e}"))
}

/// GET a JSON document from any host with the app's user agent.
pub fn get_json_url<T: DeserializeOwned>(url: &str, params: &[(&str, String)]) -> ApiResult<T> {
    get_json_url_limited(url, params, BODY_LIMIT)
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

/// Like `weather`, but treats HTTP 404 (no station observations for that
/// date/place) as `Ok(None)` so a single missing year does not hide the rest.
pub fn weather_optional(
    lat: f64,
    lon: f64,
    date: &str,
    last_date: &str,
    tz: &str,
) -> ApiResult<Option<WeatherResponse>> {
    let mut p = loc_params(lat, lon, tz);
    p.push(("date", date.to_string()));
    p.push(("last_date", last_date.to_string()));
    match get_body(&format!("{BASE}/weather"), &p, BODY_LIMIT) {
        Ok(body) => serde_json::from_str(&body)
            .map(Some)
            .map_err(|e| format!("parse failed: {e}")),
        Err(ureq::Error::StatusCode(404)) => Ok(None),
        Err(e) => Err(format!("request failed: {e}")),
    }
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
    // Large-area requests need much longer than small ones (300 km measured
    // ~100 s, the 500 km whole-Germany request ~140-180 s); give only those
    // the bigger budget.
    let timeout = if distance > 200_000 {
        Duration::from_secs(300)
    } else {
        RADAR_TIMEOUT
    };
    match get_body_timeout(&format!("{BASE}/radar"), &p, RADAR_BODY_LIMIT, Some(timeout)) {
        Ok(body) => serde_json::from_str(&body).map_err(|e| format!("parse failed: {e}")),
        // Bright Sky returns 404 outside radar coverage; keep the base map visible.
        Err(ureq::Error::StatusCode(404)) => Ok(RadarResponse { radar: Vec::new(), bbox: None }),
        Err(e) => Err(format!("request failed: {e}")),
    }
}

// ---- response types ----

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CurrentResponse {
    pub weather: CurrentWeather,
    #[serde(default)] pub sources: Vec<WeatherSource>,
}

impl CurrentResponse {
    /// Primary observation station matching `weather.source_id`, or the closest source.
    pub fn primary_source(&self) -> Option<&WeatherSource> {
        self.weather
            .source_id
            .and_then(|id| self.sources.iter().find(|s| s.id == id))
            .or_else(|| self.sources.first())
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WeatherSource {
    pub id: i64,
    #[serde(default)] pub station_name: Option<String>,
    #[serde(default)] pub height: Option<f64>,
    #[serde(default)] pub distance: Option<f64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CurrentWeather {
    pub timestamp: String,
    #[serde(default)] pub source_id: Option<i64>,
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
    #[serde(default)] pub solar_60: Option<f64>,
    #[serde(default)] pub wind_speed_10: Option<f64>,
    #[serde(default)] pub wind_direction_10: Option<f64>,
    #[serde(default)] pub wind_gust_speed_10: Option<f64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WeatherResponse {
    pub weather: Vec<WeatherRecord>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WeatherRecord {
    pub timestamp: String,
    #[serde(default)] pub temperature: Option<f64>,
    #[serde(default)] pub precipitation: Option<f64>,
    #[serde(default)] pub precipitation_probability: Option<f64>,
    #[serde(default)] pub relative_humidity: Option<f64>,
    #[serde(default)] pub condition: Option<String>,
    #[serde(default)] pub icon: Option<String>,
    #[serde(default)] pub solar: Option<f64>,
    /// Sunshine duration in minutes for the preceding hour.
    #[serde(default)] pub sunshine: Option<f64>,
    #[serde(default)] pub wind_speed: Option<f64>,
    #[serde(default)] pub wind_direction: Option<f64>,
    #[serde(default)] pub wind_gust_speed: Option<f64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AlertsResponse {
    pub alerts: Vec<Alert>,
    #[serde(default)] pub location: Option<PlaceLocation>,
    /// Set when the civil-protection endpoint failed while the DWD part
    /// succeeded; notification dedup keeps its seen civil keys then.
    #[serde(skip)]
    pub civil_failed: bool,
}

/// Where an alert came from. `Dwd` is the Bright Sky default; all other
/// variants are civil-protection warnings from warnung.bund.de.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
pub enum AlertSource {
    #[default]
    Dwd,
    Nina,
    Katwarn,
    Biowapp,
    Lhp,
    Police,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Alert {
    pub id: i64,
    #[serde(default)] pub severity: Option<String>,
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
    #[serde(default)] pub source: AlertSource,
    #[serde(default)] pub external_id: Option<String>,
    #[serde(default)] pub area_desc: Option<String>,
    #[serde(default)] pub sender_name: Option<String>,
    #[serde(default)] pub is_cancel: bool,
}

impl Alert {
    pub fn event(&self, de: bool) -> String {
        pick(&self.event_de, &self.event_en, de)
    }
    pub fn headline(&self, de: bool) -> String {
        pick(&self.headline_de, &self.headline_en, de)
    }
    pub fn description(&self, de: bool) -> String {
        pick(&self.description_de, &self.description_en, de)
    }
    pub fn instruction(&self, de: bool) -> Option<String> {
        pick_opt(&self.instruction_de, &self.instruction_en, de)
    }
}

fn pick_opt(de: &Option<String>, en: &Option<String>, want_de: bool) -> Option<String> {
    let (first, second) = if want_de { (de, en) } else { (en, de) };
    first.clone().or_else(|| second.clone())
}

fn pick(de: &Option<String>, en: &Option<String>, want_de: bool) -> String {
    pick_opt(de, en, want_de).unwrap_or_default()
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PlaceLocation {
    #[serde(default)] pub name: Option<String>,
    #[serde(default)] pub state: Option<String>,
    #[serde(default)] pub warn_cell_id: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RadarResponse {
    pub radar: Vec<RadarFrame>,
    #[serde(default)] pub bbox: Option<Vec<i32>>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RadarFrame {
    pub timestamp: String,
    pub precipitation_5: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_current_fixture() {
        let r: CurrentResponse = serde_json::from_str(include_str!("../../../tests/fixtures/current_weather.json")).unwrap();
        assert!(r.weather.temperature.is_some());
        assert!(r.weather.timestamp.contains('T'));
        assert!(r.weather.solar_60.is_some());
        let src = r.primary_source().expect("primary station");
        assert_eq!(src.station_name.as_deref(), Some("Berlin-Tempelhof"));
        assert!(src.distance.is_some());
    }

    #[test]
    fn parse_weather_fixture() {
        let r: WeatherResponse = serde_json::from_str(include_str!("../../../tests/fixtures/weather.json")).unwrap();
        assert!(r.weather.len() > 24);
        assert!(r.weather.iter().any(|w| w.precipitation_probability.is_some()));
    }

    #[test]
    fn parse_alerts_fixture() {
        let r: AlertsResponse = serde_json::from_str(include_str!("../../../tests/fixtures/alerts.json")).unwrap();
        if let Some(a) = r.alerts.first() {
            assert!(!a.headline(true).is_empty());
            assert!(!a.headline(false).is_empty());
        }
    }

    #[test]
    fn parse_radar_fixture() {
        let r: RadarResponse = serde_json::from_str(include_str!("../../../tests/fixtures/radar_small.json")).unwrap();
        assert_eq!(r.radar.len(), 25);
        let bbox = r.bbox.unwrap();
        assert_eq!(bbox.len(), 4);
        let roundtrip: RadarResponse = serde_json::from_slice(&serde_json::to_vec(&RadarResponse {
            radar: r.radar.clone(),
            bbox: Some(bbox.clone()),
        }).unwrap()).unwrap();
        assert_eq!(roundtrip.radar.len(), 25);
        assert_eq!(roundtrip.bbox, Some(bbox));
    }

    #[test]
    fn parse_timestamps() {
        assert!(parse_ts("2026-11-23T00:30:00+01:00").is_some());
        assert!(parse_ts("not a date").is_none());
    }

    /// A radar answer over ureq's 10 MiB default (rain over the whole grid)
    /// must still be read; the normal limit must keep rejecting it.
    #[test]
    fn radar_limit_admits_an_answer_the_default_limit_rejects() {
        use std::io::{Read, Write};

        let size = BODY_LIMIT as usize + 1024 * 1024;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for stream in listener.incoming().take(2) {
                let mut stream = stream.unwrap();
                // Read the whole request first, so closing the socket later
                // cannot reset the connection under the client.
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) == 1 {
                    head.push(byte[0]);
                }
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(reply.as_bytes());
                // The first client hangs up once it sees the size.
                let _ = stream.write_all(&vec![b'x'; size]);
            }
        });

        assert!(get_body(&url, &[], BODY_LIMIT).is_err(), "default limit must reject it");
        assert_eq!(get_body(&url, &[], RADAR_BODY_LIMIT).unwrap().len(), size);
        server.join().unwrap();
    }
}
