//! Deutscher Wetterdienst (DWD) provider adapter.
//!
//! Bright Sky supplies current conditions, hourly/daily weather, history and
//! radar samples (rain nowcast), plus DWD weather alerts (with BBK/NINA civil
//! warnings merged). The crate modules for storms, warning_map, uv, pollen,
//! biowetter, fire_danger and report supply the DWD Open Data / GeoServer
//! products.
//!
//! `provider/fetch.rs` routes German coordinates here and `capabilities.rs`
//! defines which features exist. The facade passes `DWD_TZ`
//! (`Europe/Berlin`) because Bright Sky timestamps and daily grouping depend
//! on it. Bright Sky weather, alert and history calls share a 60 s circuit
//! breaker in `api.rs` so repeated failures fall back to Open-Meteo quickly;
//! radar calls honour an open breaker (skipping the request during a known
//! outage) but neither trip nor reset it.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, FireDangerHandler, FloodHandler, HistoryHandler, RadarHandler, RainNowcastHandler, ReportHandler, StationMarkersHandler, WeatherHandler};
use crate::api::{ApiResult, AlertsResponse, CurrentResponse, WeatherResponse};
use crate::biowetter::BiowetterReport;
use crate::cache::Cache;
use crate::fire_danger::FireDangerReport;
use crate::pollen::PollenReport;
use crate::radar::Nowcast;
use crate::report::DwdReport;
use crate::storms::StormData;
use crate::uv::DwdUvReport;
use crate::warning_map::WarningMap;
use chrono::{DateTime, Utc};

/// Current conditions from Bright Sky; `tz` is `DWD_TZ`.
pub fn current_weather(lat: f64, lon: f64, tz: &str) -> ApiResult<CurrentResponse> {
    crate::api::brightsky_current_weather(lat, lon, tz)
}

/// Hourly/daily weather for the `date..last_date` window from Bright Sky.
pub fn weather(lat: f64, lon: f64, date: &str, last_date: &str, tz: &str) -> ApiResult<WeatherResponse> {
    crate::api::brightsky_weather(lat, lon, date, last_date, tz)
}

/// Past day from Bright Sky; a 404 (no station observations for that
/// date/place) becomes `Ok(None)` so one missing day does not fail history.
pub fn history_day(lat: f64, lon: f64, date: &str, last_date: &str, tz: &str) -> ApiResult<Option<WeatherResponse>> {
    crate::api::brightsky_weather_optional(lat, lon, date, last_date, tz)
}

/// DWD weather warnings plus BBK/NINA civil-protection warnings.
pub fn alerts(lat: f64, lon: f64, tz: &str) -> ApiResult<AlertsResponse> {
    crate::alerts::fetch_combined(lat, lon, tz)
}

/// Bright Sky radar samples (`distance` in metres) converted to a short
/// precipitation nowcast around `now`.
pub fn rain_nowcast(lat: f64, lon: f64, distance: u32, date: &str, last_date: &str, now: DateTime<Utc>) -> ApiResult<Option<Nowcast>> {
    let resp = crate::api::radar(lat, lon, distance, date, last_date)?;
    Ok(crate::radar::samples_from_response(&resp, lat, lon, now)
        .and_then(|samples| crate::radar::nowcast_from_samples(samples, now)))
}

/// Storm cells and lightning forecast within ~350 km from DWD GeoServer.
pub fn storms(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<StormData> {
    crate::storms::fetch(lat, lon, now)
}

/// Lightweight local storm fetch for the watch/notification path.
pub fn storms_local(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<StormData> {
    crate::storms::fetch_local(lat, lon, now)
}

/// Active warning polygons around the point from the DWD GeoServer.
pub fn warning_map(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<WarningMap> {
    crate::warning_map::fetch(lat, lon, now)
}

/// Official DWD UV index for the nearest station, if available.
pub fn official_uv(lat: f64, lon: f64) -> ApiResult<Option<DwdUvReport>> {
    crate::uv::fetch(lat, lon)
}

/// DWD pollen report for the nearest region, if available.
pub fn pollen(lat: f64, lon: f64) -> ApiResult<Option<PollenReport>> {
    crate::pollen::fetch(lat, lon)
}

/// DWD bioweather report for the nearest zone, if available.
pub fn biowetter(lat: f64, lon: f64) -> ApiResult<Option<BiowetterReport>> {
    crate::biowetter::fetch(lat, lon)
}

/// Forest-fire danger from the nearest WBI station (cache-backed).
pub fn fire_danger(cache: &Cache, lat: f64, lon: f64) -> ApiResult<Option<FireDangerReport>> {
    crate::fire_danger::fetch(cache, lat, lon)
}

/// Regional DWD text forecast report; `state` selects an optional German
/// federal state.
pub fn report(lat: f64, lon: f64, state: Option<&str>) -> ApiResult<Option<DwdReport>> {
    crate::report::fetch(lat, lon, state)
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["DE"],
    tz: TzRule::ProviderOwned,
    base_credits: &[
        (
            "Deutscher Wetterdienst (DWD) via Bright Sky",
            "https://brightsky.dev",
        ),
        ("BBK / NINA (warnung.bund.de)", "https://warnung.bund.de"),
    ],
    active_credits: Some(&[
        (
            "Deutscher Wetterdienst (DWD) via Bright Sky",
            "https://brightsky.dev",
        ),
        ("DWD Open Data", "https://opendata.dwd.de"),
        ("DWD GeoServer", "https://maps.dwd.de"),
    ]),
    civil_credit: Some(("BBK / NINA (warnung.bund.de)", "https://warnung.bund.de")),
    history_source_label: Some("DWD via Bright Sky"),
    forecast_days: 10,
    civil_alerts: true,
    map_layers: true,
    road_weather: true,
    precip_type_radar: true,
    wind_particles: true,
    current: CurrentHandler::Dwd,
    weather: WeatherHandler::Dwd,
    history: HistoryHandler::Dwd,
    alerts: AlertsHandler::Dwd,
    radar: RadarHandler::DwdBrightSky,
    rain_nowcast: RainNowcastHandler::Dwd,
    storms: Some((super::dwd::storms, super::dwd::storms_local)),
    official_uv: Some(super::dwd::official_uv),
    pollen: Some(super::dwd::pollen),
    biowetter: Some(super::dwd::biowetter),
    fire_danger: FireDangerHandler::WithCache(super::dwd::fire_danger),
    report: ReportHandler::WithState(super::dwd::report),
    flood: FloodHandler::SharedFlood,
    station_markers: StationMarkersHandler::DwdBrightSky,
    ..ProviderSpec::new(
        super::ProviderId::Dwd,
        "dwd",
        "Deutscher Wetterdienst (DWD)",
    )
};
