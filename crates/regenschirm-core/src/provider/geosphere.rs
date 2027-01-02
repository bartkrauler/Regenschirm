//! GeoSphere Austria client (ZAMG) open-data hub, CC BY 4.0.
//!
//! Supplies TAWES station observations, AROME NWP forecasts (61 h hourly),
//! INCA rain nowcast (+3 h, 15 min), ZAMG warnings (coordinate text feed plus
//! national WarnAPI EPSG:31287 polygons) and SPARTACUS daily history. All
//! endpoints are keyless. Timeseries GeoJSON returns parameter arrays aligned
//! with one shared `timestamps` list.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, HistoryHandler, HorizonExtend, RainNowcastHandler, StationMarkersHandler, WarningMapHandler, WeatherHandler};
use crate::api::{
    ApiResult, CurrentResponse, CurrentWeather, WeatherRecord, WeatherResponse,
    WeatherSource, get_json_url_limited,
};
use crate::pollen::distance_km;
use crate::provider::ProviderId;
use crate::radar::{Nowcast, nowcast_from_samples};
use crate::warning_map::{WarningArea, WarningMap, WarningPoly};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{OnceLock, Mutex};
use std::time::{Duration, Instant};

const HUB: &str = "https://dataset.api.hub.geosphere.at/v1";
const BODY_LIMIT: u64 = 10 * 1024 * 1024;

// ---- shared timeseries-GeoJSON shape ----

#[derive(Debug, Deserialize)]
struct TsResp {
    #[serde(default)]
    timestamps: Vec<String>,
    #[serde(default)]
    features: Vec<TsFeature>,
}

#[derive(Debug, Deserialize)]
struct TsFeature {
    #[serde(default)]
    properties: TsProps,
}

#[derive(Debug, Default, Deserialize)]
struct TsProps {
    #[serde(default)]
    parameters: HashMap<String, TsParam>,
}

#[derive(Debug, Deserialize)]
struct TsParam {
    #[serde(default)]
    data: Vec<Option<f64>>,
}

/// Values of one parameter from the single GeoJSON feature, aligned with
/// `resp.timestamps`; missing parameters yield an empty slice.
fn param<'a>(resp: &'a TsResp, name: &str) -> &'a [Option<f64>] {
    resp.features
        .first()
        .and_then(|f| f.properties.parameters.get(name))
        .map(|p| p.data.as_slice())
        .unwrap_or(&[])
}

fn at(data: &[Option<f64>], i: usize) -> Option<f64> {
    data.get(i).copied().flatten()
}

/// Convert u/v wind components (m/s) to speed (km/h) and meteorological
/// direction (degrees the wind blows from).
fn wind_from_uv(u: Option<f64>, v: Option<f64>) -> (Option<f64>, Option<f64>) {
    match (u, v) {
        (Some(u), Some(v)) => {
            let speed = (u * u + v * v).sqrt() * 3.6;
            let dir = ((-u).atan2(-v)).to_degrees().rem_euclid(360.0);
            (Some(speed), Some(dir))
        }
        _ => (None, None),
    }
}

/// Rain/snow/cloud icon derivation from amounts (the `sy` symbol codes are
/// undocumented; amounts + cloud cover + radiation are stable). Snow dominates
/// when it makes up at least half of the precipitation, and CAPE above
/// 250 J/kg promotes any precipitation to a thunderstorm.
fn derive_icon(precip: Option<f64>, snow: Option<f64>, cape: Option<f64>, cloud: Option<f64>, day: bool) -> (&'static str, &'static str) {
    let p = precip.unwrap_or(0.0);
    let s = snow.unwrap_or(0.0);
    if p > 0.0 && cape.unwrap_or(0.0) > 250.0 {
        return ("thunderstorm", "thunderstorm");
    }
    if p > 0.0 {
        if s >= 0.5 * p && s > 0.0 {
            return ("snow", "snow");
        }
        if s > 0.0 {
            return ("sleet", "sleet");
        }
        return ("rain", "rain");
    }
    match cloud.unwrap_or(50.0) {
        c if c >= 90.0 => ("dry", "cloudy"),
        c if c >= 40.0 => ("dry", if day { "partly-cloudy-day" } else { "partly-cloudy-night" }),
        _ => ("dry", if day { "clear-day" } else { "clear-night" }),
    }
}

// ---- forecast (AROME NWP, 61 h hourly) ----

/// AROME parameters: 2 m temp, rain, snowfall, total precip, 10 m u/v wind,
/// gust, 2 m RH, cloud cover, global radiation, sunshine duration, CAPE.
const NWP_PARAMS: &str = "2t,rain,sf,tp,10u,10v,10fg,2r,tcc,ssrd,sund,cape";

fn parse_nwp(body: &str, lat: f64, lon: f64) -> ApiResult<Vec<WeatherRecord>> {
    let resp: TsResp = serde_json::from_str(body).map_err(|e| format!("parse failed: {e}"))?;
    Ok(records_from_nwp(&resp, lat, lon))
}

fn records_from_nwp(resp: &TsResp, lat: f64, lon: f64) -> Vec<WeatherRecord> {
    let temp = param(resp, "2t");
    let rain = param(resp, "rain");
    let snow = param(resp, "sf");
    let tp = param(resp, "tp");
    let u = param(resp, "10u");
    let v = param(resp, "10v");
    let gust = param(resp, "10fg");
    let rh = param(resp, "2r");
    let cloud = param(resp, "tcc");
    let ssrd = param(resp, "ssrd");
    let sund = param(resp, "sund");
    let cape = param(resp, "cape");
    resp.timestamps.iter().enumerate().map(|(i, ts)| {
        // `tp` is total precipitation; if absent, sum rain + snowfall.
        let precip = at(tp, i).or_else(|| match (at(rain, i), at(snow, i)) {
            (Some(r), Some(s)) => Some(r + s),
            (Some(r), None) => Some(r),
            (None, Some(s)) => Some(s),
            _ => None,
        });
        let (wind_speed, wind_dir) = wind_from_uv(at(u, i), at(v, i));
        // Radiation or sunshine duration > 0 marks a daytime step.
        let day = at(ssrd, i).unwrap_or(0.0) > 0.0 || at(sund, i).unwrap_or(0.0) > 0.0;
        let (condition, icon) = derive_icon(precip, at(snow, i), at(cape, i), at(cloud, i), day);
        WeatherRecord {
            timestamp: crate::provider::to_local_rfc3339(ts, ProviderId::GeoSphere, lat, lon),
            temperature: at(temp, i),
            precipitation: precip,
            precipitation_probability: None,
            relative_humidity: at(rh, i),
            condition: Some(condition.to_string()),
            icon: Some(icon.to_string()),
            // Radiation W/m² -> kW/m²; sunshine seconds -> minutes.
            solar: at(ssrd, i).map(|w| w / 1000.0),
            sunshine: at(sund, i).map(|s| s / 60.0),
            wind_speed,
            wind_direction: wind_dir,
            wind_gust_speed: at(gust, i).map(|g| g * 3.6),
        }
    }).collect()
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let body = crate::api::get_bytes_url(
        &format!("{HUB}/timeseries/forecast/nwp-v2-1h-1km"),
        &[
            ("lat_lon", format!("{lat},{lon}")),
            ("parameters", NWP_PARAMS.to_string()),
            ("output_format", "geojson".to_string()),
        ],
        BODY_LIMIT,
    )?;
    let text = String::from_utf8_lossy(&body).into_owned();
    Ok(WeatherResponse { weather: parse_nwp(&text, lat, lon)?, fallback: false, days4_10_open_meteo: false, daily: Vec::new(), hourly_open_meteo: false, confidence: Vec::new(), confidence_open_meteo: false, })
}

// ---- C-LAEF AlpeAdria ensemble confidence band ----

const CONFIDENCE_BODY_LIMIT: u64 = 2 * 1024 * 1024;

fn parse_confidence(body: &str, lat: f64, lon: f64) -> ApiResult<Vec<crate::confidence::ConfidencePoint>> {
    let resp: TsResp = serde_json::from_str(body).map_err(|e| format!("parse failed: {e}"))?;
    let p10 = param(&resp, "2t_p10");
    let p90 = param(&resp, "2t_p90");
    let mut points = Vec::new();
    for (i, ts) in resp.timestamps.iter().enumerate() {
        let (Some(a), Some(b)) = (at(p10, i), at(p90, i)) else { continue };
        if !a.is_finite() || !b.is_finite() {
            continue;
        }
        points.push(crate::confidence::ConfidencePoint {
            timestamp: crate::provider::to_local_rfc3339(ts, ProviderId::GeoSphere, lat, lon),
            p10: a.min(b),
            p90: a.max(b),
        });
    }
    if points.is_empty() {
        return Err("ensemble response had no temperature percentiles".to_string());
    }
    Ok(points)
}

pub fn confidence(lat: f64, lon: f64) -> ApiResult<Vec<crate::confidence::ConfidencePoint>> {
    let body = crate::api::get_bytes_url(
        &format!("{HUB}/timeseries/forecast/ensemble-v2-1h-1km"),
        &[
            ("lat_lon", format!("{lat},{lon}")),
            ("parameters", "2t_p10,2t_p90".to_string()),
            ("output_format", "geojson".to_string()),
        ],
        CONFIDENCE_BODY_LIMIT,
    )?;
    let text = String::from_utf8_lossy(&body);
    parse_confidence(&text, lat, lon)
}

// ---- current weather from the nearest TAWES station ----

#[derive(Debug, Clone)]
struct TawesStation {
    id: String,
    name: String,
    lat: f64,
    lon: f64,
    height: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct TawesMeta {
    #[serde(default)]
    stations: Vec<TawesStationRaw>,
}

#[derive(Debug, Deserialize)]
struct TawesStationRaw {
    id: serde_json::Value,
    #[serde(default)]
    name: String,
    #[serde(default)]
    lat: f64,
    #[serde(default)]
    lon: f64,
    #[serde(default)]
    altitude: Option<f64>,
    #[serde(default)]
    is_active: Option<bool>,
}

type StationCache = Option<(Instant, Vec<TawesStation>)>;
static STATION_CACHE: OnceLock<Mutex<StationCache>> = OnceLock::new();

/// Active TAWES stations, cached in-process for 24 h; station ids may arrive
/// as JSON numbers or strings, so normalise them to strings.
fn tawes_stations() -> ApiResult<Vec<TawesStation>> {
    let cell = STATION_CACHE.get_or_init(|| Mutex::new(None));
    if let Some((at, stations)) = cell.lock().unwrap().as_ref()
        && at.elapsed() < Duration::from_secs(24 * 3600) {
            return Ok(stations.clone());
        }
    let meta: TawesMeta = get_json_url_limited(
        &format!("{HUB}/station/current/tawes-v1-10min/metadata"),
        &[],
        BODY_LIMIT,
    )?;
    let stations: Vec<TawesStation> = meta.stations.into_iter()
        .filter(|s| s.is_active.unwrap_or(true) && s.lat != 0.0)
        .map(|s| TawesStation {
            id: match &s.id {
                serde_json::Value::String(v) => v.clone(),
                serde_json::Value::Number(v) => v.to_string(),
                _ => String::new(),
            },
            name: s.name,
            lat: s.lat,
            lon: s.lon,
            height: s.altitude,
        })
        .filter(|s| !s.id.is_empty())
        .collect();
    if stations.is_empty() {
        return Err("TAWES station list is empty".into());
    }
    *cell.lock().unwrap() = Some((Instant::now(), stations.clone()));
    Ok(stations)
}

/// Upstream station names are ALL CAPS; title-case them for display.
fn title_case(s: &str) -> String {
    s.to_lowercase()
        .split_whitespace()
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Active TAWES stations as map markers.
pub fn station_markers_in_bbox(_north: f64, _south: f64, _west: f64, _east: f64) -> ApiResult<Vec<crate::stations::StationMarker>> {
    Ok(tawes_stations()?
        .into_iter()
        .map(|s| crate::stations::StationMarker {
            id: format!("geosphere:{}", s.id),
            name: title_case(&s.name),
            lat: s.lat,
            lon: s.lon,
            elevation_m: s.height.filter(|h| h.is_finite()),
        })
        .collect())
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["AT"],
    tz: TzRule::EuDst(60),
    base_credits: &[(
        "GeoSphere Austria (CC BY 4.0)",
        "https://data.hub.geosphere.at",
    )],
    history_source_label: Some("GeoSphere Austria"),
    forecast_days: 3,
    map_layers: true,
    horizon_extend: HorizonExtend::MergeOpenMeteo,
    current: CurrentHandler::Native(super::geosphere::current_weather),
    weather: WeatherHandler::Native(super::geosphere::weather),
    history: HistoryHandler::Native(super::geosphere::history_day),
    alerts: AlertsHandler::Native(super::geosphere::alerts),
    warning_map: Some(WarningMapHandler::Coords(super::geosphere::warning_map)),
    rain_nowcast: RainNowcastHandler::Simple(super::geosphere::rain_nowcast),
    station_markers: StationMarkersHandler::Bbox(super::geosphere::station_markers_in_bbox),
    ..ProviderSpec::new(
        super::ProviderId::GeoSphere,
        "geosphere",
        "GeoSphere Austria",
    )
};

#[cfg(test)]
fn parse_tawes(body: &str) -> ApiResult<TsResp> {
    serde_json::from_str(body).map_err(|e| format!("parse failed: {e}"))
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let stations = tawes_stations()?;
    let station = stations.iter()
        .map(|s| (distance_km(lat, lon, s.lat, s.lon), s))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, s)| s.clone())
        .ok_or("no TAWES station")?;
    let resp: TsResp = get_json_url_limited(
        &format!("{HUB}/station/current/tawes-v1-10min"),
        &[
            ("station_ids", station.id.clone()),
            ("parameters", "TL,FF,FFX,DD,RR,PRED,RF,SO".to_string()),
            ("output_format", "geojson".to_string()),
        ],
        BODY_LIMIT,
    )?;
    let temp = at(param(&resp, "TL"), 0);
    let rh = at(param(&resp, "RF"), 0);
    let dew_point = super::dew_point_c(temp, rh);
    let dist_m = distance_km(lat, lon, station.lat, station.lon) * 1000.0;
    // RR is the 10-minute precipitation sum in mm; ×6 gives an hourly rate.
    let precip = at(param(&resp, "RR"), 0);
    let (condition, icon) = crate::provider::current_icon(
        temp,
        precip.map(|r| r * 6.0),
        None,
        at(param(&resp, "SO"), 0).map(|s| s > 0.0),
        lon,
    );
    let timestamp = resp.timestamps.first()
        .map(|ts| crate::provider::to_local_rfc3339(ts, ProviderId::GeoSphere, lat, lon))
        .unwrap_or_else(|| {
            crate::provider::to_local_dt(Utc::now(), ProviderId::GeoSphere, lat, lon).to_rfc3339()
        });
    Ok(CurrentResponse {
        weather: CurrentWeather {
            timestamp,
            source_id: None,
            icon,
            condition,
            temperature: temp,
            dew_point,
            relative_humidity: rh,
            // PRED is the station's sea-level pressure (QFF), already in hPa.
            pressure_msl: at(param(&resp, "PRED"), 0),
            visibility: None,
            cloud_cover: None,
            precipitation_60: precip.map(|r| r * 6.0),
            sunshine_60: None,
            solar_60: None,
            wind_speed_10: at(param(&resp, "FF"), 0).map(|w| w * 3.6),
            wind_direction_10: at(param(&resp, "DD"), 0),
            wind_gust_speed_10: at(param(&resp, "FFX"), 0).map(|w| w * 3.6),
        },
        sources: vec![WeatherSource {
            id: -1,
            station_name: Some(title_case(&station.name)),
            height: station.height,
            distance: Some(dist_m),
        }],
        fallback: false,
    })
}

// ---- INCA nowcast (+3 h, 15 min) ----

#[cfg(test)]
fn parse_nowcast(body: &str) -> ApiResult<Vec<(String, f64)>> {
    let resp: TsResp = serde_json::from_str(body).map_err(|e| format!("parse failed: {e}"))?;
    let data = param(&resp, "rr");
    Ok(resp.timestamps.iter().zip(data.iter())
        .filter_map(|(t, v)| v.map(|x| (t.clone(), x)))
        .collect())
}

pub fn rain_nowcast(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<Option<Nowcast>> {
    let resp: TsResp = get_json_url_limited(
        &format!("{HUB}/timeseries/forecast/nowcast-v1-15min-1km"),
        &[
            ("lat_lon", format!("{lat},{lon}")),
            ("parameters", "rr".to_string()),
            ("output_format", "geojson".to_string()),
        ],
        BODY_LIMIT,
    )?;
    let series: Vec<(String, f64)> = resp.timestamps.iter()
        .zip(param(&resp, "rr").iter())
        .filter_map(|(t, v)| v.map(|x| (t.clone(), x)))
        .collect();
    Ok(nowcast_from_series(&series, lat, lon, now))
}

fn nowcast_from_series(series: &[(String, f64)], lat: f64, lon: f64, now: DateTime<Utc>) -> Option<Nowcast> {
    // INCA `rr` is the precipitation sum per 15-minute interval (kg/m² = mm).
    let mut samples: Vec<(DateTime<chrono::FixedOffset>, i16)> = Vec::new();
    for (ts, amount) in series {
        let Some(parsed) = crate::api::parse_ts(ts)
            .map(|p| crate::provider::to_local_dt(p.with_timezone(&Utc), ProviderId::GeoSphere, lat, lon)) else {
            continue;
        };
        if parsed.with_timezone(&Utc) < now - chrono::Duration::minutes(30) {
            continue;
        }
        // mm per 15 min -> 0.01 mm per 5 min sample unit: (mm/15min / 3) * 100.
        samples.push((parsed, (amount * 100.0 / 3.0).round() as i16));
    }
    if samples.len() < 2 {
        return None;
    }
    nowcast_from_samples(samples, now)
}

// ---- ZAMG warnings (EPSG:31287 polygons) ----

/// Per-coordinate warnings: carries the localized text for the alerts list.
#[derive(Debug, Deserialize)]
struct ZamgResp {
    #[serde(default)]
    properties: ZamgProps,
}

/// National current warning status: one feature per warning with the merged
/// municipality MultiPolygon, but no text (only type/level/validity).
#[derive(Debug, Default, Deserialize)]
struct WarnstatusResp {
    #[serde(default)]
    features: Vec<WarnstatusFeature>,
}

#[derive(Debug, Default, Deserialize)]
struct WarnstatusFeature {
    #[serde(default)]
    geometry: Option<serde_json::Value>,
    #[serde(default)]
    properties: WarnstatusProps,
}

#[derive(Debug, Default, Deserialize)]
struct WarnstatusProps {
    #[serde(default)]
    warnid: String,
    #[serde(default)]
    wtype: Option<i64>,
    #[serde(default)]
    wlevel: Option<i64>,
    // The OpenAPI documents epoch seconds as strings, the live feed sends
    // numbers; accept both.
    #[serde(default)]
    end: Option<serde_json::Value>,
}

const WARNSTATUS_URL: &str = "https://warnungen.zamg.at/wsapp/api/getWarnstatus";
const WARNSTATUS_BODY_LIMIT: u64 = 16 * 1024 * 1024;

#[derive(Debug, Default, Deserialize)]
struct ZamgProps {
    #[serde(default)]
    location: Option<ZamgLocation>,
    #[serde(default)]
    warnings: Vec<ZamgWarning>,
}

#[derive(Debug, Default, Deserialize)]
struct ZamgLocation {
    #[serde(default)]
    properties: ZamgLocProps,
}

#[derive(Debug, Default, Deserialize)]
struct ZamgLocProps {
    #[serde(default)]
    name: String,
}

#[derive(Debug, Deserialize)]
struct ZamgWarning {
    #[serde(default)]
    properties: ZamgWarningProps,
}

#[derive(Debug, Default, Deserialize)]
struct ZamgWarningProps {
    #[serde(default)]
    warnid: i64,
    #[serde(default)]
    text: String,
    #[serde(default)]
    auswirkungen: Option<String>,
    #[serde(default)]
    empfehlungen: Option<String>,
    #[serde(default)]
    warnstufeid: Option<i64>,
    #[serde(default)]
    rawinfo: Option<ZamgRaw>,
}

#[derive(Debug, Deserialize)]
struct ZamgRaw {
    #[serde(default)]
    start: Option<String>,
    #[serde(default)]
    end: Option<String>,
}

fn zamg_lang_for(lang: crate::i18n::Lang) -> &'static str {
    match lang {
        crate::i18n::Lang::De => "de",
        _ => "en",
    }
}

fn zamg_lang() -> &'static str {
    zamg_lang_for(crate::i18n::lang())
}

/// Coordinate warning feed returns localized text per warning (`text`,
/// `auswirkungen`, `empfehlungen`) in German or English; cache for 1 minute.
fn fetch_zamg(lat: f64, lon: f64) -> ApiResult<ZamgResp> {
    let lang = zamg_lang();
    let body = crate::provider::cached_get_bytes(
        "https://warnungen.zamg.at/wsapp/api/getWarningsForCoords",
        &[
            ("lon", lon.to_string()),
            ("lat", lat.to_string()),
            ("lang", lang.to_string()),
        ],
        BODY_LIMIT,
        std::time::Duration::from_secs(60),
    )?;
    serde_json::from_slice(&body).map_err(|e| format!("parse failed: {e}"))
}

fn epoch_secs_rfc3339(secs: i64) -> Option<String> {
    DateTime::<Utc>::from_timestamp(secs, 0).map(|d| d.to_rfc3339())
}

fn epoch_rfc3339(epoch_str: &str) -> Option<String> {
    epoch_str.trim().parse::<i64>().ok().and_then(epoch_secs_rfc3339)
}

/// Epoch seconds carried as a JSON number (live feed) or string (docs example).
fn epoch_value(value: &serde_json::Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.trim().parse().ok())
}

/// WarnAPI `WarnLevel`: 1=yellow, 2=orange, 3=red (4 kept for older feeds).
fn severity_for_level(level: Option<i64>) -> &'static str {
    match level.unwrap_or(1) {
        4 => "extreme",
        3 => "severe",
        2 => "moderate",
        _ => "minor",
    }
}

/// WarnAPI `WarnType`: 1=storm, 2=rain, 3=snow, 4=black ice,
/// 5=thunderstorm, 6=heat, 7=cold.
fn warn_type_label(wtype: Option<i64>) -> String {
    match wtype {
        Some(1) => crate::i18n::tr("Storm"),
        Some(2) => crate::i18n::tr("Rain"),
        Some(3) => crate::i18n::tr("Snow"),
        Some(4) => crate::i18n::tr("Black ice"),
        Some(5) => crate::i18n::tr("Thunderstorm"),
        Some(6) => crate::i18n::tr("Heat"),
        Some(7) => crate::i18n::tr("Cold"),
        _ => crate::i18n::tr("Weather warning"),
    }
}

pub fn alerts(lat: f64, lon: f64) -> ApiResult<crate::api::AlertsResponse> {
    let resp = fetch_zamg(lat, lon)?;
    let de = matches!(crate::i18n::lang(), crate::i18n::Lang::De);
    let area = resp.properties.location.as_ref().map(|l| l.properties.name.clone());
    let mut alerts = Vec::new();
    for item in &resp.properties.warnings {
        let w = &item.properties;
        // Without a provider id two alerts collapse into one notification key.
        if w.warnid == 0 {
            continue;
        }
        let severity = severity_for_level(w.warnstufeid).to_string();
        let (onset, expires) = match &w.rawinfo {
            Some(raw) => (
                raw.start.as_deref()
                    .and_then(epoch_rfc3339)
                    .map(|s| crate::provider::to_local_rfc3339(&s, ProviderId::GeoSphere, lat, lon))
                    .unwrap_or_default(),
                raw.end.as_deref()
                    .and_then(epoch_rfc3339)
                    .map(|s| crate::provider::to_local_rfc3339(&s, ProviderId::GeoSphere, lat, lon)),
            ),
            None => (String::new(), None),
        };
        let headline = w.text.clone();
        alerts.push(crate::api::Alert {
            id: w.warnid,
            severity: Some(severity),
            onset,
            expires,
            event_de: if de { Some(headline.clone()) } else { None },
            event_en: if de { None } else { Some(headline.clone()) },
            headline_de: if de { Some(headline.clone()) } else { None },
            headline_en: if de { None } else { Some(headline) },
            description_de: if de { w.auswirkungen.clone() } else { None },
            description_en: if de { None } else { w.auswirkungen.clone() },
            instruction_de: if de { w.empfehlungen.clone() } else { None },
            instruction_en: if de { None } else { w.empfehlungen.clone() },
            source: crate::api::AlertSource::Dwd,
            is_civil: Some(false),
            alert_source_label: Some("GeoSphere".to_string()),
            external_id: Some(w.warnid.to_string()),
            area_desc: area.clone(),
            sender_name: Some("GeoSphere Austria".to_string()),
            url: None,
            is_cancel: false,
            scope: crate::api::WarningScope::Commune,
        });
    }
    Ok(crate::api::AlertsResponse {
        alerts,
        location: None,
        civil_failed: false,
        civil_fetched_at: None,
    })
}

/// Project one EPSG:31287 ring to WGS84 (lat, lon) pairs; fewer than 3
/// points cannot form a polygon.
fn project_ring(coords: &serde_json::Value) -> Option<Vec<(f64, f64)>> {
    let pts = coords.as_array()?;
    let mut ring = Vec::with_capacity(pts.len());
    for p in pts {
        let xy = p.as_array()?;
        let (x, y) = (xy.first()?.as_f64()?, xy.get(1)?.as_f64()?);
        ring.push(crate::provider::projection::lcc31287_inverse(x, y));
    }
    (ring.len() >= 3).then_some(ring)
}

fn project_rings(coords: &serde_json::Value) -> Option<Vec<Vec<(f64, f64)>>> {
    let rings_arr = coords.as_array()?;
    let mut rings = vec![project_ring(rings_arr.first()?)?];
    for hole in rings_arr.iter().skip(1) {
        if let Some(r) = project_ring(hole) {
            rings.push(r);
        }
    }
    Some(rings)
}

/// Project a WarnAPI MultiPolygon/Polygon from EPSG:31287 to WGS84.
fn projected_polygons(geometry: &serde_json::Value) -> Vec<WarningPoly> {
    let kind = geometry.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let Some(coords) = geometry.get("coordinates") else { return Vec::new() };
    let polygons: Vec<Vec<Vec<(f64, f64)>>> = match kind {
        "Polygon" => project_rings(coords).into_iter().collect(),
        "MultiPolygon" => coords
            .as_array()
            .map(|arr| arr.iter().filter_map(project_rings).collect())
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    polygons
        .into_iter()
        .filter_map(|rings| {
            let first = rings.first()?;
            let (mut min_lat, mut max_lat) = (f64::INFINITY, f64::NEG_INFINITY);
            let (mut min_lon, mut max_lon) = (f64::INFINITY, f64::NEG_INFINITY);
            for &(la, lo) in first {
                min_lat = min_lat.min(la);
                max_lat = max_lat.max(la);
                min_lon = min_lon.min(lo);
                max_lon = max_lon.max(lo);
            }
            Some(WarningPoly { bbox: (min_lat, max_lat, min_lon, max_lon), rings })
        })
        .collect()
}

/// National warning status is a multi-megabyte merged-municipality polygon
/// feed; `revalidating_get` keeps it cached and revalidates conditionally.
fn fetch_warnstatus() -> ApiResult<WarnstatusResp> {
    let body = crate::provider::http_cache::revalidating_get(
        WARNSTATUS_URL,
        WARNSTATUS_BODY_LIMIT,
    )?;
    serde_json::from_str(&body).map_err(|e| format!("parse failed: {e}"))
}

pub fn warning_map(lat: f64, lon: f64) -> ApiResult<WarningMap> {
    let resp = fetch_warnstatus()?;
    let mut areas = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for feature in &resp.features {
        let p = &feature.properties;
        // Warnstatus can repeat a warning id across features; draw it once.
        if p.warnid.is_empty() || !seen.insert(p.warnid.clone()) {
            continue;
        }
        let Some(geometry) = &feature.geometry else { continue };
        let polys = projected_polygons(geometry);
        if polys.is_empty() {
            continue;
        }
        let severity = severity_for_level(p.wlevel);
        let (r, g, b) = crate::alerts::severity_color(Some(severity));
        let label = warn_type_label(p.wtype);
        areas.push(WarningArea {
            event: label.clone(),
            severity: severity.to_string(),
            color: (r, g, b),
            headline: label,
            description: String::new(),
            instruction: None,
            onset: None,
            expires: p.end.as_ref()
                .and_then(epoch_value)
                .and_then(epoch_secs_rfc3339)
                .map(|s| crate::provider::to_local_rfc3339(&s, ProviderId::GeoSphere, lat, lon)),
            polygons: polys,
            hit_iso: None,
            hit_emma_ids: Vec::new(),
            scope: crate::api::WarningScope::Commune,
            identifier: None,
            area_desc: None,
            sender_name: None,
        });
    }
    areas.sort_by_key(|a| crate::alerts::severity_rank(Some(&a.severity)));
    Ok(WarningMap { areas })
}

// ---- SPARTACUS daily history (synthesised hourly records) ----

pub fn history_day(lat: f64, lon: f64, date: &str) -> ApiResult<Option<WeatherResponse>> {
    let resp: TsResp = get_json_url_limited(
        &format!("{HUB}/timeseries/historical/spartacus-v3-1d-1km"),
        &[
            ("lat_lon", format!("{lat},{lon}")),
            ("parameters", "TM,TN,TX,RR,SA".to_string()),
            ("start", date.to_string()),
            ("end", date.to_string()),
            ("output_format", "geojson".to_string()),
        ],
        BODY_LIMIT,
    )?;
    let tm = at(param(&resp, "TM"), 0);
    let tn = at(param(&resp, "TN"), 0);
    let tx = at(param(&resp, "TX"), 0);
    if tm.is_none() && tn.is_none() && tx.is_none() {
        return Ok(None);
    }
    let off = crate::provider::local_date_offset(ProviderId::GeoSphere, lat, lon, date);
    // Synthesise three local-time rows from the daily product: TN at 03:00,
    // TM + sunshine at 12:00, TX + RR at 15:00. The explicit 0.0 precipitation
    // on the first two rows marks the daily total as known without duplicating
    // RR when the daily aggregator sums records.
    let rec = |hour: u32, temperature: Option<f64>, precip: Option<f64>, sunshine_min: Option<f64>| WeatherRecord {
        timestamp: crate::provider::local_stamp(date, hour, off),
        temperature,
        precipitation: precip,
        precipitation_probability: None,
        relative_humidity: None,
        condition: None,
        icon: None,
        solar: None,
        sunshine: sunshine_min,
        wind_speed: None,
        wind_direction: None,
        wind_gust_speed: None,
    };
    Ok(Some(WeatherResponse {
        weather: vec![
            rec(3, tn, Some(0.0), None),
            // SA (sunshine duration) is in seconds -> minutes.
            rec(12, tm, Some(0.0), at(param(&resp, "SA"), 0).map(|s| s / 60.0)),
            rec(15, tx, at(param(&resp, "RR"), 0), None),
        ],
        fallback: false,
        days4_10_open_meteo: false, daily: Vec::new(), hourly_open_meteo: false, confidence: Vec::new(), confidence_open_meteo: false,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nwp_fixture() {
        let body = include_str!("../../../../tests/fixtures/geosphere_nwp.json");
        let records = parse_nwp(body, 48.21, 16.37).unwrap();
        assert!(records.len() > 24, "records={}", records.len());
        assert!(records.iter().any(|r| r.temperature.is_some()));
        assert!(records.iter().any(|r| r.wind_speed.is_some_and(|w| w > 0.0)));
        assert!(records.iter().all(|r| r.icon.as_deref().is_some_and(|i| !i.is_empty())));
        // Seconds-less Austrian stamps must parse and land in local time.
        assert!(records.iter().all(|r| crate::api::parse_ts(&r.timestamp).is_some()));
        assert!(records[0].timestamp.ends_with("+01:00") || records[0].timestamp.ends_with("+02:00"));
        assert!(!crate::daily::aggregate(&records).is_empty());
    }

    #[test]
    fn parses_tawes_and_nowcast_fixtures() {
        let resp = parse_tawes(include_str!("../../../../tests/fixtures/geosphere_tawes.json")).unwrap();
        assert!(at(param(&resp, "TL"), 0).is_some());
        assert!(at(param(&resp, "FF"), 0).is_some());
        let series = parse_nowcast(include_str!("../../../../tests/fixtures/geosphere_nowcast.json")).unwrap();
        assert!(series.len() >= 8);
        // rr is a per-interval sum in mm (values may dip between intervals).
        assert!(series.iter().all(|(_, v)| *v >= 0.0));
        let now = crate::api::parse_ts("2026-12-13T13:15:00Z").unwrap().with_timezone(&Utc);
        assert!(matches!(
            nowcast_from_series(&series, 48.21, 16.37, now),
            Some(Nowcast::Starting { .. })
        ));
        // One unparseable timestamp must not kill the whole nowcast.
        let mut broken = series.clone();
        broken.insert(1, ("not-a-date".to_string(), 1.0));
        assert!(matches!(
            nowcast_from_series(&broken, 48.21, 16.37, now),
            Some(Nowcast::Starting { .. })
        ));
        // A regular dry quarter-hour series is covered for the whole window.
        let dry: Vec<(String, f64)> = (0..=8)
            .map(|i| ((now + chrono::Duration::minutes(15 * i)).to_rfc3339(), 0.0))
            .collect();
        assert_eq!(nowcast_from_series(&dry, 48.21, 16.37, now), Some(Nowcast::Dry));
        // 0.02 mm per 15 minutes is 0.08 mm/h: below the 0.24 mm/h rain
        // threshold, so it must stay dry instead of being treated as 3x.
        let drizzle: Vec<(String, f64)> = (0..=8)
            .map(|i| ((now + chrono::Duration::minutes(15 * i)).to_rfc3339(), 0.02))
            .collect();
        assert_eq!(nowcast_from_series(&drizzle, 48.21, 16.37, now), Some(Nowcast::Dry));
    }

    #[test]
    fn provider_language_follows_the_ui() {
        use crate::i18n::Lang;
        assert_eq!(zamg_lang_for(Lang::De), "de");
        assert_eq!(zamg_lang_for(Lang::En), "en");
        assert_eq!(zamg_lang_for(Lang::Fr), "en");
        assert_eq!(zamg_lang_for(Lang::Fi), "en");
        assert_eq!(zamg_lang_for(Lang::Pl), "en");
    }

    #[test]
    fn zamg_coordinate_warnings_parse_text() {
        let body = include_str!("../../../../tests/fixtures/zamg_warnings.json");
        let resp: ZamgResp = serde_json::from_str(body).unwrap();
        assert!(!resp.properties.warnings.is_empty());
        let w = &resp.properties.warnings[0].properties;
        assert_eq!(w.warnid, 4894);
        assert!(!w.text.is_empty());
        assert!(w.auswirkungen.is_some());
        assert!(w.rawinfo.as_ref().and_then(|r| r.start.as_deref()).is_some());
    }

    #[test]
    fn warnstatus_fixture_projects_municipality_polygons() {
        let body = include_str!("../../../../tests/fixtures/zamg_warnstatus.json");
        let resp: WarnstatusResp = serde_json::from_str(body).unwrap();
        assert_eq!(resp.features.len(), 2);
        let first = &resp.features[0];
        assert_eq!(first.properties.warnid, "w4893c2v1");
        assert_eq!(first.properties.wtype, Some(3));
        assert_eq!(first.properties.wlevel, Some(1));
        assert_eq!(first.properties.end.as_ref().and_then(epoch_value), Some(1_797_318_000));
        let polys = projected_polygons(first.geometry.as_ref().unwrap());
        assert!(!polys.is_empty());
        let (min_lat, max_lat, min_lon, max_lon) = polys[0].bbox;
        // Snow warning over western Austria: WGS84 and inside the country.
        assert!((46.3..=49.1).contains(&min_lat) && (46.3..=49.1).contains(&max_lat),
            "lat bbox {min_lat}..{max_lat}");
        assert!((9.4..=17.2).contains(&min_lon) && (9.4..=17.2).contains(&max_lon),
            "lon bbox {min_lon}..{max_lon}");
    }

    #[test]
    fn warnstatus_epochs_accept_numbers_and_strings() {
        assert_eq!(epoch_value(&serde_json::json!(1_679_889_600)), Some(1_679_889_600));
        assert_eq!(epoch_value(&serde_json::json!("1679889600")), Some(1_679_889_600));
        assert_eq!(epoch_value(&serde_json::json!(null)), None);
        assert_eq!(severity_for_level(Some(3)), "severe");
        assert_eq!(severity_for_level(Some(1)), "minor");
    }

    #[test]
    fn claef_confidence_parses_percentiles_and_normalizes() {
        let body = r#"{
            "timestamps": [
                "2027-01-02T18:00+00:00",
                "2027-01-02T19:00+00:00",
                "2027-01-02T20:00+00:00",
                "2027-01-02T21:00+00:00"
            ],
            "features": [{"properties": {"parameters": {
                "2t_p10": {"data": [1.0, 5.0, null, 2.0]},
                "2t_p90": {"data": [3.0, -1.0, 4.0, 2.5]}
            }}}]
        }"#;
        let points = parse_confidence(body, 48.21, 16.37).unwrap();
        assert_eq!(points.len(), 3);
        assert_eq!(points[0].timestamp, "2027-01-02T19:00:00+01:00");
        assert_eq!((points[0].p10, points[0].p90), (1.0, 3.0));
        // Inverted percentiles are normalized to p10 <= p90.
        assert_eq!(points[1].timestamp, "2027-01-02T20:00:00+01:00");
        assert_eq!((points[1].p10, points[1].p90), (-1.0, 5.0));
        // The step with a null p10 is skipped.
        assert_eq!(points[2].timestamp, "2027-01-02T22:00:00+01:00");
        assert_eq!((points[2].p10, points[2].p90), (2.0, 2.5));

        let err = parse_confidence(
            r#"{"timestamps":["2027-01-02T18:00+00:00"],"features":[]}"#,
            48.21,
            16.37,
        )
        .unwrap_err();
        assert_eq!(err, "ensemble response had no temperature percentiles");
    }

    #[test]
    fn spartacus_fixture_synthesises_a_day() {
        let resp: TsResp = serde_json::from_str(include_str!("../../../../tests/fixtures/geosphere_spartacus.json")).unwrap();
        let tn = at(param(&resp, "TN"), 0);
        let tx = at(param(&resp, "TX"), 0);
        let rr = at(param(&resp, "RR"), 0);
        assert!(tn.is_some() && tx.is_some() && rr.is_some(), "TN={tn:?} TX={tx:?} RR={rr:?}");
        assert!(tn.unwrap() <= tx.unwrap());
    }
}