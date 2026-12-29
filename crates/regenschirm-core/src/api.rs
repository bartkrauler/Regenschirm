//! Shared HTTP/JSON transport, Bright Sky response types, and compatibility
//! wrappers that route weather, alert and radar fetches through `provider`.
//!
//! Bright Sky needs no API key. All numeric fields are nullable in the API,
//! so they are `Option<f64>`. This module also owns the shared ureq agent
//! (installing the process-wide TLS provider once) and the process-wide
//! Bright Sky circuit breaker.

use chrono::{DateTime, FixedOffset};
use serde::Deserialize;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::cell::Cell;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

pub const BASE: &str = "https://api.brightsky.dev";

/// ureq's own default; far more than any JSON answer except the radar.
const BODY_LIMIT: u64 = 10 * 1024 * 1024;

/// The radar answer holds up to 64 frames of a 601x601 grid (1001x1001 for
/// the 500 km request). With rain over the whole grid zlib
/// saves little, so the default limit fails exactly when the radar matters
/// most. Sized for incompressible 1001x1001 frames plus base64 expansion.
const RADAR_BODY_LIMIT: u64 = 128 * 1024 * 1024;

/// Default radar timeout; requests above 200 km get a longer budget in `radar`.
/// Bright Sky needs well over the shared agent's 25 s to build a 300 km radar
/// answer (measured 60–100 s); everything else keeps failing fast.
const RADAR_TIMEOUT: Duration = Duration::from_secs(120);

/// Bright Sky timeouts for weather/alerts (fails fast so Open-Meteo can take over).
const BRIGHTSKY_TIMEOUT: Duration = Duration::from_secs(10);
/// After a Bright Sky failure, skip further requests for this long so a stalled
/// service does not multiply request timeouts across parallel fetches.
const BRIGHTSKY_BACKOFF_SECS: u64 = 60;

/// Process-wide breaker deadline; `None` means Bright Sky is considered up.
static BRIGHTSKY_DOWN_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);
/// Serializes tests that manipulate the process-wide breaker.
#[cfg(test)]
pub(crate) static BREAKER_TEST_LOCK: Mutex<()> = Mutex::new(());

fn reset_weather_breaker() {
    if let Ok(mut guard) = BRIGHTSKY_DOWN_UNTIL.lock() {
        *guard = None;
    }
}

/// Allow Bright Sky (including the station-sources path) to be tried again
/// immediately (e.g. manual refresh).
pub fn reset_brightsky_backoff() {
    reset_weather_breaker();
    crate::stations::reset_station_sources_backoff();
}

pub(crate) fn brightsky_is_down() -> bool {
    BRIGHTSKY_DOWN_UNTIL
        .lock()
        .ok()
        .and_then(|guard| *guard)
        .is_some_and(|until| Instant::now() < until)
}

fn trip_brightsky_backoff() {
    if let Ok(mut guard) = BRIGHTSKY_DOWN_UNTIL.lock() {
        *guard = Some(Instant::now() + Duration::from_secs(BRIGHTSKY_BACKOFF_SECS));
    }
}

/// Only real service/transport failures open the breaker; a 404 simply means
/// no station/data at this coordinate.
pub(crate) fn should_trip_breaker(error: &ureq::Error) -> bool {
    match error {
        ureq::Error::StatusCode(code) => *code == 429 || (500..=599).contains(code),
        _ => true,
    }
}

pub(crate) fn brightsky_call(
    base: &str,
    path: &str,
    params: &[(&str, String)],
    limit: u64,
    timeout: Duration,
) -> Result<String, ureq::Error> {
    if brightsky_is_down() {
        return Err(ureq::Error::StatusCode(503));
    }
    match get_body_timeout(&format!("{base}{path}"), params, limit, Some(timeout)) {
        Ok(body) => {
            reset_weather_breaker();
            Ok(body)
        }
        Err(error) => {
            if should_trip_breaker(&error) {
                trip_brightsky_backoff();
            }
            Err(error)
        }
    }
}

fn brightsky_json<T: DeserializeOwned>(
    path: &str,
    params: &[(&str, String)],
) -> ApiResult<T> {
    let body = brightsky_call(BASE, path, params, BODY_LIMIT, BRIGHTSKY_TIMEOUT)
        .map_err(|e| format!("request failed: {e}"))?;
    serde_json::from_str(&body).map_err(|e| format!("parse failed: {e}"))
}

/// Why a station-sources Bright Sky GET returned no body.
pub(crate) enum BrightskyGetError {
    /// The weather/alerts breaker is open; no request was sent.
    BreakerOpen,
    /// The request itself failed.
    Request(String),
}

/// GET a Bright Sky document with the fast timeout and no breaker side
/// effects: it fails fast while the weather/alerts breaker is open, but under
/// no circumstances opens or clears that breaker. Station tiles keep their
/// own sources-only cooldown in `stations.rs`.
pub(crate) fn brightsky_get(
    base: &str,
    path: &str,
    params: &[(&str, String)],
    limit: u64,
) -> Result<String, BrightskyGetError> {
    if brightsky_is_down() {
        return Err(BrightskyGetError::BreakerOpen);
    }
    get_body_timeout(&format!("{base}{path}"), params, limit, Some(BRIGHTSKY_TIMEOUT))
        .map_err(|e| BrightskyGetError::Request(format!("request failed: {e}")))
}

pub type ApiResult<T> = Result<T, String>;

/// User agent sent to weather, tile and geocoding APIs.
pub fn user_agent() -> String {
    format!("Regenschirm/{} (+https://github.com/bartkrauler/Regenschirm)", env!("CARGO_PKG_VERSION"))
}

/// One shared agent so every request reuses the connection pool and TLS session.
static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    // ureq uses rustls without its own provider; install ring once.
    // ring is the small provider; the deprecation warning is about missing
    // post-quantum key exchange, which this app does not need.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let config = ureq::Agent::config_builder()
        .user_agent(user_agent())
        .timeout_global(Some(Duration::from_secs(25)))
        .build();
    ureq::Agent::new_with_config(config)
});

pub fn http_agent() -> &'static ureq::Agent {
    &AGENT
}

thread_local! {
    static HTTP_DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Run `work` with every HTTP request it starts bounded by `timeout` from now.
/// Used to keep a slow station provider from holding up the rest of the map.
pub(crate) fn with_http_deadline<T>(timeout: Duration, work: impl FnOnce() -> T) -> T {
    with_http_deadline_at(Some(Instant::now() + timeout), work)
}

pub(crate) fn with_http_deadline_at<T>(deadline: Option<Instant>, work: impl FnOnce() -> T) -> T {
    struct Reset(Option<Instant>);
    impl Drop for Reset {
        fn drop(&mut self) {
            HTTP_DEADLINE.with(|cell| cell.set(self.0));
        }
    }
    let previous = HTTP_DEADLINE.with(|cell| cell.replace(deadline));
    let _reset = Reset(previous);
    work()
}

/// Current thread's HTTP deadline, if any; worker threads share it.
pub(crate) fn http_deadline() -> Option<Instant> {
    HTTP_DEADLINE.with(|cell| cell.get())
}

/// Cap an explicit request timeout by any active thread deadline.
pub(crate) fn request_timeout(explicit: Option<Duration>) -> Option<Duration> {
    let remaining = HTTP_DEADLINE.with(|cell| {
        cell.get()
            .map(|deadline| deadline.saturating_duration_since(Instant::now()))
    });
    match (explicit, remaining) {
        (Some(explicit), Some(remaining)) => Some(explicit.min(remaining)),
        (Some(explicit), None) => Some(explicit),
        (None, Some(remaining)) => Some(remaining),
        (None, None) => None,
    }
    .map(|timeout| timeout.max(Duration::from_millis(1)))
}

/// Parse RFC 3339 timestamps, tolerating providers that omit the seconds.
pub fn parse_ts(s: &str) -> Option<DateTime<FixedOffset>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt);
    }
    // Some providers (GeoSphere, ECCC) omit the seconds: 13:00+00:00.
    let bytes = s.as_bytes();
    if bytes.len() > 16 && matches!(bytes[16], b'+' | b'-' | b'Z' | b'z') {
        let with_seconds = format!("{}:00{}", &s[..16], &s[16..]);
        return DateTime::parse_from_rfc3339(&with_seconds).ok();
    }
    None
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
    let mut resp = match request_timeout(timeout) {
        Some(timeout) => req.config().timeout_global(Some(timeout)).build().call()?,
        None => req.call()?,
    };
    resp.body_mut().with_config().limit(limit).lossy_utf8(true).read_to_string()
}

fn get_bytes_url_ureq(
    url: &str,
    params: &[(&str, String)],
    limit: u64,
    timeout: Option<Duration>,
) -> Result<Vec<u8>, ureq::Error> {
    let mut req = http_agent().get(url);
    for (k, v) in params {
        req = req.query(k, v);
    }
    let mut resp = match request_timeout(timeout) {
        Some(timeout) => req.config().timeout_global(Some(timeout)).build().call(),
        None => req.call(),
    }?;
    resp.body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
}

fn get_bytes_url_inner(
    url: &str,
    params: &[(&str, String)],
    limit: u64,
    timeout: Option<Duration>,
) -> ApiResult<Vec<u8>> {
    get_bytes_url_ureq(url, params, limit, timeout).map_err(|e| format!("request failed: {e}"))
}

/// GET raw bytes, keeping the `ureq` error so callers can tell transport/5xx
/// failures from 4xx rejections.
pub(crate) fn get_bytes_url_raw(
    url: &str,
    params: &[(&str, String)],
    limit: u64,
) -> Result<Vec<u8>, ureq::Error> {
    get_bytes_url_ureq(url, params, limit, None)
}

/// GET raw bytes from any host with a body-size cap.
pub fn get_bytes_url(url: &str, params: &[(&str, String)], limit: u64) -> ApiResult<Vec<u8>> {
    get_bytes_url_inner(url, params, limit, None)
}

/// Like [`get_bytes_url`], but with an explicit per-request timeout so slow
/// national endpoints fail fast without blocking the rest of the dashboard.
pub fn get_bytes_url_timeout(
    url: &str,
    params: &[(&str, String)],
    limit: u64,
    timeout: Duration,
) -> ApiResult<Vec<u8>> {
    get_bytes_url_inner(url, params, limit, Some(timeout))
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
    let response = match request_timeout(None) {
        Some(timeout) => req.config().timeout_global(Some(timeout)).build().call(),
        None => req.call(),
    };
    let mut resp = match response {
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
    crate::provider::current_weather(lat, lon, tz)
}

pub(crate) fn brightsky_current_weather(lat: f64, lon: f64, tz: &str) -> ApiResult<CurrentResponse> {
    brightsky_json("/current_weather", &loc_params(lat, lon, tz))
}

#[allow(clippy::too_many_arguments)]
pub fn weather(
    cache: &crate::cache::Cache,
    lat: f64,
    lon: f64,
    date: &str,
    last_date: &str,
    tz: &str,
    extend: bool,
    confidence: bool,
) -> ApiResult<WeatherResponse> {
    crate::provider::weather(cache, lat, lon, date, last_date, tz, extend, confidence)
}

pub(crate) fn brightsky_weather(lat: f64, lon: f64, date: &str, last_date: &str, tz: &str) -> ApiResult<WeatherResponse> {
    let mut p = loc_params(lat, lon, tz);
    p.push(("date", date.to_string()));
    p.push(("last_date", last_date.to_string()));
    brightsky_json("/weather", &p)
}

/// Like `weather`, but treats HTTP 404 (no station observations for that
/// date/place) as `Ok(None)` so a single missing year does not hide the rest.
pub fn weather_optional(
    cache: &crate::cache::Cache,
    lat: f64,
    lon: f64,
    date: &str,
    last_date: &str,
    tz: &str,
) -> ApiResult<Option<WeatherResponse>> {
    crate::provider::history_day(cache, lat, lon, date, last_date, tz)
}

pub(crate) fn brightsky_weather_optional(
    lat: f64,
    lon: f64,
    date: &str,
    last_date: &str,
    tz: &str,
) -> ApiResult<Option<WeatherResponse>> {
    let mut p = loc_params(lat, lon, tz);
    p.push(("date", date.to_string()));
    p.push(("last_date", last_date.to_string()));
    match brightsky_call(BASE, "/weather", &p, BODY_LIMIT, BRIGHTSKY_TIMEOUT) {
        Ok(body) => serde_json::from_str(&body)
            .map(Some)
            .map_err(|e| format!("parse failed: {e}")),
        Err(ureq::Error::StatusCode(404)) => Ok(None),
        Err(e) => Err(format!("request failed: {e}")),
    }
}

pub(crate) fn brightsky_alerts(lat: f64, lon: f64, tz: &str) -> ApiResult<AlertsResponse> {
    brightsky_json("/alerts", &loc_params(lat, lon, tz))
}

fn radar_params(
    lat: f64,
    lon: f64,
    distance: u32,
    date: &str,
    last_date: &str,
) -> Vec<(&'static str, String)> {
    let mut p = loc_params(lat, lon, crate::provider::DWD_TZ);
    p.push(("distance", distance.to_string()));
    p.push(("format", "compressed".to_string()));
    p.push(("date", date.to_string()));
    p.push(("last_date", last_date.to_string()));
    p
}

pub fn radar(lat: f64, lon: f64, distance: u32, date: &str, last_date: &str) -> ApiResult<RadarResponse> {
    if crate::provider::resolve(lat, lon) != crate::provider::ProviderId::Dwd {
        return Ok(RadarResponse { radar: Vec::new(), bbox: None });
    }
    let p = radar_params(lat, lon, distance, date, last_date);
    // Large-area requests need much longer than small ones (300 km measured
    // ~100 s, the 500 km request ~140-180 s); give only those
    // the bigger budget.
    let timeout = if distance > 200_000 {
        Duration::from_secs(300)
    } else {
        RADAR_TIMEOUT
    };
    // Radar skips a known Bright Sky outage, but its own long timeouts must not
    // open the breaker for the fast weather/alerts endpoints.
    if brightsky_is_down() {
        return Err("request failed: brightsky backoff active".into());
    }
    match get_body_timeout(&format!("{BASE}/radar"), &p, RADAR_BODY_LIMIT, Some(timeout)) {
        // Radar can take a minute or more; its late success must not clear a
        // breaker opened meanwhile by a fast weather/alerts failure.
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
    /// Open-Meteo supplied this answer because the national provider failed.
    #[serde(default)] pub fallback: bool,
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
    /// Open-Meteo supplied this answer because the national provider failed.
    #[serde(default)] pub fallback: bool,
    /// Days after the national horizon came from the Open-Meteo extension
    /// (Austria/Denmark, enabled by default), labelled in the UI.
    #[serde(default)] pub days4_10_open_meteo: bool,
    /// Provider-supplied daily values (MeteoSwiss local forecast or
    /// SwissMetNet history). Empty means derive days from the hourly records.
    #[serde(default)] pub daily: Vec<DailyForecast>,
    /// The hourly records came from Open-Meteo (MeteoSwiss ICON-CH1 model).
    #[serde(default)] pub hourly_open_meteo: bool,
    /// Opt-in 10–90 % ensemble temperature band (Open-Meteo Ensemble API).
    #[serde(default)] pub confidence: Vec<crate::confidence::ConfidencePoint>,
    #[serde(default)] pub confidence_open_meteo: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DailyForecast {
    pub date: String,
    #[serde(default)] pub tmin: Option<f64>,
    #[serde(default)] pub tmax: Option<f64>,
    #[serde(default)] pub precipitation: Option<f64>,
    /// Native 10 % / 90 % quantiles (MeteoSwiss local forecast).
    #[serde(default)] pub precipitation_q10: Option<f64>,
    #[serde(default)] pub precipitation_q90: Option<f64>,
    #[serde(default)] pub sunshine_min: Option<f64>,
    #[serde(default)] pub icon: Option<String>,
    #[serde(default)] pub condition: Option<String>,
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
    /// Persisted so a cached partial answer is not mistaken for a complete one.
    #[serde(default)]
    pub civil_failed: bool,
    /// Epoch seconds of the last complete civil-protection fetch. A partial
    /// answer keeps its previous civil alerts for at most 24 hours, and this
    /// time lets the next failure still honour that limit.
    #[serde(default)]
    pub civil_fetched_at: Option<i64>,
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

/// Spatial scope of an alert: municipal/land warnings, coastal waters or
/// inland lakes. Non-German coastal providers can reuse the same scopes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WarningScope {
    #[default]
    Commune,
    Coastal,
    InlandLake,
}

impl WarningScope {
    pub fn as_key(self) -> &'static str {
        match self {
            Self::Commune => "commune",
            Self::Coastal => "coastal",
            Self::InlandLake => "inland_lake",
        }
    }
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
    /// Explicit civil-protection flag for non-DE providers (None = legacy
    /// rule: everything except DWD is civil).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_civil: Option<bool>,
    /// Free-form source badge for non-DE providers ("VMA", "NWS Civil", …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alert_source_label: Option<String>,
    #[serde(default)] pub external_id: Option<String>,
    #[serde(default)] pub area_desc: Option<String>,
    #[serde(default)] pub sender_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default)] pub is_cancel: bool,
    #[serde(default)] pub scope: WarningScope,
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
    fn http_agent_installs_the_tls_provider() {
        // ureq's rustls has no provider of its own; without this every HTTPS
        // request would panic at runtime.
        let _ = http_agent();
        assert!(rustls::crypto::CryptoProvider::get_default().is_some());
    }

    #[test]
    fn parse_current_fixture() {        let r: CurrentResponse = serde_json::from_str(include_str!("../../../tests/fixtures/current_weather.json")).unwrap();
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
    fn civil_failed_flag_round_trips_through_the_cache_format() {
        let resp = AlertsResponse {
            alerts: Vec::new(),
            location: None,
            civil_failed: true,
            civil_fetched_at: Some(1_700_000_000),
        };
        let json = serde_json::to_string(&resp).unwrap();
        let back: AlertsResponse = serde_json::from_str(&json).unwrap();
        assert!(back.civil_failed);
        assert_eq!(back.civil_fetched_at, Some(1_700_000_000));
        // Old cached files without the fields still load as complete answers.
        let old: AlertsResponse = serde_json::from_str(r#"{"alerts":[]}"#).unwrap();
        assert!(!old.civil_failed);
        assert_eq!(old.civil_fetched_at, None);
    }

    #[test]
    fn alert_scope_defaults_to_commune_for_old_cache_entries() {
        let resp: AlertsResponse = serde_json::from_str(include_str!("../../../tests/fixtures/alerts.json")).unwrap();
        assert!(resp.alerts.iter().all(|a| a.scope == WarningScope::Commune));
        let json = serde_json::to_string(&resp.alerts[0]).unwrap();
        assert!(json.contains("\"scope\":\"commune\""), "{json}");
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
    fn brightsky_breaker_skips_requests_and_respects_404() {
        let _guard = BREAKER_TEST_LOCK.lock().unwrap();
        reset_brightsky_backoff();
        let call = |path: &str, status: u16| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            std::thread::spawn(move || {
                if let Ok((mut stream, _)) = listener.accept() {
                    use std::io::{Read, Write};
                    let mut head = Vec::new();
                    let mut byte = [0u8; 1];
                    while !head.ends_with(b"\r\n\r\n") {
                        if stream.read(&mut byte).unwrap_or(0) == 0 { break; }
                        head.push(byte[0]);
                    }
                    let reply = format!("HTTP/1.1 {status} X\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}");
                    let _ = stream.write_all(reply.as_bytes());
                }
            });
            get_body_timeout(&format!("http://{addr}/{path}"), &[], 1024, Some(Duration::from_secs(2)))
                .map(|_| ())
        };
        // 404 must not trip the breaker.
        let _ = call("missing", 404).inspect_err(|e| { assert!(!should_trip_breaker(e)); });
        reset_brightsky_backoff();
        // 502 trips the breaker.
        let err = call("down", 502).unwrap_err();
        assert!(should_trip_breaker(&err));
        trip_brightsky_backoff();
        assert!(brightsky_is_down());
        // While down, calls fail immediately.
        let started = Instant::now();
        assert!(brightsky_call(BASE, "/current_weather", &[], 1024, Duration::from_secs(2)).is_err());
        assert!(started.elapsed() < Duration::from_secs(1));
        // Station tile GETs report the open breaker without sending a request
        // and must not clear it.
        let started = Instant::now();
        assert!(matches!(
            brightsky_get(BASE, "/sources", &[], 1024),
            Err(BrightskyGetError::BreakerOpen)
        ));
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(brightsky_is_down());
        reset_brightsky_backoff();
        assert!(!brightsky_is_down());
        // A real weather-path transport failure still opens the breaker.
        let dead = "http://127.0.0.1:1";
        let _ = brightsky_call(dead, "/weather", &[], 1024, Duration::from_secs(2)).unwrap_err();
        assert!(brightsky_is_down());
        assert!(matches!(
            brightsky_get(BASE, "/sources", &[], 1024),
            Err(BrightskyGetError::BreakerOpen)
        ));
        reset_brightsky_backoff();
        assert!(!brightsky_is_down());
        // A real station GET failure is reported as Request and never trips
        // the weather breaker.
        assert!(matches!(
            brightsky_get(dead, "/sources", &[], 1024),
            Err(BrightskyGetError::Request(_))
        ));
        assert!(!brightsky_is_down());
    }

    #[test]
    fn parse_timestamps() {
        assert!(parse_ts("2026-11-23T00:30:00+01:00").is_some());
        assert!(parse_ts("2026-12-13T13:00+00:00").is_some());
        assert!(parse_ts("2026-12-13T13:15+01:00").is_some());
        assert!(parse_ts("2026-12-13T13:00Z").is_some());
        assert!(parse_ts("not a date").is_none());
    }

    #[test]
    fn radar_params_always_request_german_local_time() {
        let params = radar_params(52.52, 13.405, 20_000, "2026-12-27T10:00:00Z", "2026-12-27T12:00:00Z");
        let get = |key: &str| params.iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_str());
        assert_eq!(get("tz"), Some("Europe/Berlin"));
        assert_eq!(get("distance"), Some("20000"));
    }

    #[test]
    fn http_deadline_caps_slow_requests() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    if stream.read(&mut byte).unwrap_or(0) == 0 { break; }
                    head.push(byte[0]);
                }
                std::thread::sleep(Duration::from_millis(400));
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                );
            }
        });
        let started = Instant::now();
        let result = with_http_deadline(Duration::from_millis(80), || {
            get_bytes_url(&format!("http://{addr}/slow"), &[], 1024)
        });
        assert!(result.is_err());
        assert!(started.elapsed() < Duration::from_millis(350), "{:?}", started.elapsed());
        server.join().unwrap();
        // The thread-local deadline is cleared once the closure returns.
        assert_eq!(request_timeout(Some(Duration::from_secs(5))), Some(Duration::from_secs(5)));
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
