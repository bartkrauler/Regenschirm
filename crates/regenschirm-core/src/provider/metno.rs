//! MET Norway client (api.met.no).
//!
//! Supplies Locationforecast 2.0 (complete, hourly + 6-hourly steps), Nowcast
//! 2.0 (5-minute precipitation rate for 2 h), MetAlerts 2.0 GeoJSON warnings
//! with polygons and Textforecast 3.0 land overview reports. Strict ToS
//! caching: the `Expires` header is honoured and stale entries revalidate with
//! `If-Modified-Since`; requests use coordinates rounded to 4 decimals.
//!
//! shortcut: radar is not served (the LCC parameters of the Radar 2.0
//! images are not published, so overlays could not be georeferenced
//! correctly); the 2-hour Nowcast API covers the rain-nowcast feature.
//!
//! shortcut: history delegates to the Open-Meteo ERA5 archive (`frost.met.no` requires registration / a `client_id`, matching `nws.rs`).

use super::registry::{ProviderSpec, TzRule, AlertsHandler, AvalancheHandler, CurrentHandler, HistoryHandler, RainNowcastHandler, ReportHandler, WarningMapHandler, WeatherHandler};
use crate::api::{
    ApiResult, CurrentResponse, CurrentWeather, WeatherRecord, WeatherResponse,
    WeatherSource,
};
use crate::radar::{Nowcast, nowcast_from_samples};
use crate::provider::ProviderId;
use crate::report::{ReportForecast, TextReport};
use crate::warning_map::{WarningArea, WarningMap};
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;

const BASE: &str = "https://api.met.no/weatherapi";
const BODY_LIMIT: u64 = 10 * 1024 * 1024;

// ---- ToS-compliant HTTP cache: provider::http_cache ----

/// MET Norway ToS requires 4-decimal coordinates; this also makes nearby
/// requests share one `revalidating_get` cache entry.
fn latlon_parts(lat: f64, lon: f64) -> (String, String) {
    (format!("{lat:.4}"), format!("{lon:.4}"))
}

// ---- Locationforecast ----

#[derive(Debug, Deserialize)]
struct FcResp {
    #[serde(default)]
    properties: FcProps,
}

#[derive(Debug, Default, Deserialize)]
struct FcProps {
    #[serde(default)]
    timeseries: Vec<FcStep>,
}

#[derive(Debug, Deserialize)]
struct FcStep {
    #[serde(default)]
    time: String,
    #[serde(default)]
    data: FcData,
}

#[derive(Debug, Default, Deserialize)]
struct FcData {
    #[serde(default)]
    instant: Option<FcInstant>,
    #[serde(default, rename = "next_1_hours")]
    next_1: Option<FcBlock>,
    #[serde(default, rename = "next_6_hours")]
    next_6: Option<FcBlock>,
    #[serde(default, rename = "next_12_hours")]
    next_12: Option<FcBlock>,
}

#[derive(Debug, Deserialize)]
struct FcInstant {
    #[serde(default)]
    details: FcDetails,
}

#[derive(Debug, Default, Deserialize)]
struct FcDetails {
    #[serde(default)]
    air_temperature: Option<f64>,
    #[serde(default)]
    air_temperature_percentile_10: Option<f64>,
    #[serde(default)]
    air_temperature_percentile_90: Option<f64>,
    #[serde(default)]
    dew_point_temperature: Option<f64>,
    #[serde(default)]
    relative_humidity: Option<f64>,
    #[serde(default)]
    air_pressure_at_sea_level: Option<f64>,
    #[serde(default)]
    cloud_area_fraction: Option<f64>,
    #[serde(default)]
    wind_from_direction: Option<f64>,
    #[serde(default)]
    wind_speed: Option<f64>,
    #[serde(default)]
    wind_speed_of_gust: Option<f64>,
    #[serde(default)]
    precipitation_rate: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct FcBlock {
    #[serde(default)]
    summary: Option<FcSummary>,
    #[serde(default)]
    details: Option<FcBlockDetails>,
}

#[derive(Debug, Deserialize)]
struct FcSummary {
    #[serde(default)]
    symbol_code: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct FcBlockDetails {
    #[serde(default)]
    precipitation_amount: Option<f64>,
    #[serde(default)]
    probability_of_precipitation: Option<f64>,
}

/// MET Norway symbol codes are lowercase stems with optional `_day`/`_night`
/// suffix (e.g. `heavyrainshowers_night`); map keywords to condition+icon.
fn symbol_to_icon(symbol: &str) -> (String, String) {
    let night = symbol.ends_with("_night");
    let stem = symbol.trim_end_matches("_day").trim_end_matches("_night");
    let clear = if night { "clear-night" } else { "clear-day" };
    let partly = if night { "partly-cloudy-night" } else { "partly-cloudy-day" };
    let (condition, icon): (&str, &str) = if stem.contains("thunder") {
        ("thunderstorm", "thunderstorm")
    } else if stem.contains("hail") {
        ("hail", "hail")
    } else if stem.contains("sleet") {
        ("sleet", "sleet")
    } else if stem.contains("snow") {
        ("snow", "snow")
    } else if stem.contains("rain") || stem.contains("shower") {
        ("rain", "rain")
    } else if stem.contains("fog") {
        ("fog", "fog")
    } else if stem == "clearsky" {
        ("dry", clear)
    } else if stem.contains("partly") || stem.contains("lightcloudy") {
        ("dry", partly)
    } else {
        ("dry", "cloudy")
    };
    (condition.to_string(), icon.to_string())
}

/// Convert one Locationforecast timeseries step. Instant details give current
/// values; precipitation/probability/symbol come from `next_1_hours` when
/// present, else the 6-hour block (whose amount is a period total for the
/// daily aggregator). Wind m/s -> km/h.
fn step_record(step: &FcStep, lat: f64, lon: f64) -> WeatherRecord {
    let d = step.data.instant.as_ref().map(|i| &i.details);
    let block1 = step.data.next_1.as_ref();
    let block6 = step.data.next_6.as_ref();
    let (precip, prob) = match (block1, block6) {
        (Some(b), _) => (
            b.details.as_ref().and_then(|x| x.precipitation_amount),
            b.details.as_ref().and_then(|x| x.probability_of_precipitation),
        ),
        // A 6-hourly step carries the whole period total; daily rows sum it.
        (None, Some(b)) => (
            b.details.as_ref().and_then(|x| x.precipitation_amount),
            b.details.as_ref().and_then(|x| x.probability_of_precipitation),
        ),
        _ => (None, None),
    };
    let symbol = block1.and_then(|b| b.summary.as_ref()).and_then(|s| s.symbol_code.as_deref())
        .or_else(|| block6.and_then(|b| b.summary.as_ref()).and_then(|s| s.symbol_code.as_deref()))
        .or_else(|| step.data.next_12.as_ref().and_then(|b| b.summary.as_ref()).and_then(|s| s.symbol_code.as_deref()))
        .unwrap_or("cloudy");
    let (condition, icon) = symbol_to_icon(symbol);
    WeatherRecord {
        timestamp: crate::provider::to_local_rfc3339(&step.time, ProviderId::MetNo, lat, lon),
        temperature: d.and_then(|x| x.air_temperature),
        precipitation: precip,
        precipitation_probability: prob,
        relative_humidity: d.and_then(|x| x.relative_humidity),
        condition: Some(condition),
        icon: Some(icon),
        solar: None,
        sunshine: None,
        wind_speed: d.and_then(|x| x.wind_speed).map(|w| w * 3.6),
        wind_direction: d.and_then(|x| x.wind_from_direction),
        wind_gust_speed: d.and_then(|x| x.wind_speed_of_gust).map(|w| w * 3.6),
    }
}

fn parse_locationforecast(body: &str) -> ApiResult<Vec<FcStep>> {
    let resp: FcResp = serde_json::from_str(body).map_err(|e| format!("parse failed: {e}"))?;
    Ok(resp.properties.timeseries)
}

fn confidence_points(steps: &[FcStep], lat: f64, lon: f64) -> Vec<crate::confidence::ConfidencePoint> {
    steps.iter().filter_map(|step| {
        let d = step.data.instant.as_ref().map(|i| &i.details)?;
        let p10 = d.air_temperature_percentile_10?;
        let p90 = d.air_temperature_percentile_90?;
        if !p10.is_finite() || !p90.is_finite() {
            return None;
        }
        Some(crate::confidence::ConfidencePoint {
            timestamp: crate::provider::to_local_rfc3339(&step.time, ProviderId::MetNo, lat, lon),
            p10: p10.min(p90),
            p90: p10.max(p90),
        })
    }).collect()
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let (la, lo) = latlon_parts(lat, lon);
    let body = crate::provider::http_cache::revalidating_get(
        &format!("{BASE}/locationforecast/2.0/complete?lat={la}&lon={lo}"),
        BODY_LIMIT,
    )?;
    let steps = parse_locationforecast(&body)?;
    Ok(WeatherResponse {
        weather: steps.iter().map(|step| step_record(step, lat, lon)).collect(),
        fallback: false,
        days4_10_open_meteo: false, daily: Vec::new(), hourly_open_meteo: false,
        confidence: confidence_points(&steps, lat, lon),
        confidence_open_meteo: false,
    })
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let (la, lo) = latlon_parts(lat, lon);
    let body = crate::provider::http_cache::revalidating_get(
        &format!("{BASE}/locationforecast/2.0/complete?lat={la}&lon={lo}"),
        BODY_LIMIT,
    )?;
    let steps = parse_locationforecast(&body)?;
    let now = Utc::now();
    // Latest step at or before now; if the series somehow starts in the
    // future, use its first step.
    let step = steps.iter()
        .rev()
        .find(|s| crate::api::parse_ts(&s.time).is_some_and(|t| t.with_timezone(&Utc) <= now))
        .or_else(|| steps.first())
        .ok_or("empty locationforecast")?;
    let rec = step_record(step, lat, lon);
    let d = step.data.instant.as_ref().map(|i| &i.details);
    Ok(CurrentResponse {
        weather: CurrentWeather {
            timestamp: rec.timestamp,
            source_id: None,
            icon: rec.icon,
            condition: rec.condition,
            temperature: d.and_then(|x| x.air_temperature),
            dew_point: d.and_then(|x| x.dew_point_temperature),
            relative_humidity: d.and_then(|x| x.relative_humidity),
            pressure_msl: d.and_then(|x| x.air_pressure_at_sea_level),
            visibility: None,
            cloud_cover: d.and_then(|x| x.cloud_area_fraction),
            precipitation_60: rec.precipitation,
            sunshine_60: None,
            solar_60: None,
            wind_speed_10: rec.wind_speed,
            wind_direction_10: rec.wind_direction,
            wind_gust_speed_10: rec.wind_gust_speed,
        },
        sources: Vec::<WeatherSource>::new(),
        fallback: false,
    })
}

// ---- Nowcast (precipitation rate per 5-min step) ----

#[derive(Debug, Deserialize)]
struct NowcastResp {
    #[serde(default)]
    properties: NcProps,
}

#[derive(Debug, Default, Deserialize)]
struct NcProps {
    #[serde(default)]
    meta: Option<NcMeta>,
    #[serde(default)]
    timeseries: Vec<FcStep>,
}

#[derive(Debug, Deserialize)]
struct NcMeta {
    #[serde(default)]
    radar_coverage: Option<String>,
}

pub fn rain_nowcast(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<Option<Nowcast>> {
    let (la, lo) = latlon_parts(lat, lon);
    let body = crate::provider::http_cache::revalidating_get(
        &format!("{BASE}/nowcast/2.0/complete?lat={la}&lon={lo}"),
        BODY_LIMIT,
    )?;
    let resp: NowcastResp = serde_json::from_str(&body).map_err(|e| format!("parse failed: {e}"))?;
    // `radar_coverage != "ok"` means the point is outside the Nordic radar
    // mosaic; report no nowcast instead of claiming dry weather.
    if resp.properties.meta.as_ref()
        .and_then(|m| m.radar_coverage.as_deref())
        .is_some_and(|c| c != "ok") {
        return Ok(None);
    }
    Ok(nowcast_from_steps(&resp.properties.timeseries, lat, lon, now))
}

/// Nowcast timeseries steps are 5-minute precipitation rates (mm/h); drop old
/// samples, convert each to the shared 0.01 mm/5 min unit, and need at least
/// two consecutive samples.
fn nowcast_from_steps(steps: &[FcStep], lat: f64, lon: f64, now: DateTime<Utc>) -> Option<Nowcast> {
    let mut samples = Vec::new();
    for s in steps {
        let Some(ts) = crate::api::parse_ts(&s.time)
            .map(|p| crate::provider::to_local_dt(p.with_timezone(&Utc), ProviderId::MetNo, lat, lon)) else {
            continue;
        };
        if ts.with_timezone(&Utc) < now - Duration::minutes(30) {
            continue;
        }
        let rate = s.data.instant.as_ref()
            .and_then(|i| i.details.precipitation_rate)
            .unwrap_or(0.0);
        // mm/h for 5 min -> DWD sample units (0.01 mm / 5 min).
        samples.push((ts, (rate * 100.0 / 12.0).round() as i16));
    }
    if samples.len() < 2 {
        return None;
    }
    nowcast_from_samples(samples, now)
}

// ---- MetAlerts ----

#[derive(Debug, Deserialize)]
struct AlertsResp {
    #[serde(default)]
    features: Vec<serde_json::Value>,
}

fn severity_of(s: &str) -> String {
    match s.to_ascii_lowercase().as_str() {
        "extreme" => "extreme".into(),
        "severe" => "severe".into(),
        "moderate" => "moderate".into(),
        _ => "minor".into(),
    }
}

/// MetAlerts 2.0 `current.json` holds all currently active Norwegian alerts as
/// GeoJSON features; cached/revalidated through the shared HTTP cache.
fn fetch_alert_features() -> ApiResult<Vec<serde_json::Value>> {
    let body = crate::provider::http_cache::revalidating_get(
        &format!("{BASE}/metalerts/2.0/current.json"),
        BODY_LIMIT,
    )?;
    let resp: AlertsResp = serde_json::from_str(&body).map_err(|e| format!("parse failed: {e}"))?;
    Ok(resp.features)
}

/// MetAlerts carries validity as `when.interval: [start, end]`; convert both
/// to local RFC3339 strings.
fn feature_interval(f: &serde_json::Value, lat: f64, lon: f64) -> (String, Option<String>) {
    let interval = f.get("when").and_then(|w| w.get("interval"));
    let get = |i: usize| interval
        .and_then(|v| v.as_array())
        .and_then(|a| a.get(i))
        .and_then(|v| v.as_str());
    (
        get(0)
            .map(|ts| crate::provider::to_local_rfc3339(ts, ProviderId::MetNo, lat, lon))
            .unwrap_or_default(),
        get(1).map(|ts| crate::provider::to_local_rfc3339(ts, ProviderId::MetNo, lat, lon)),
    )
}

pub fn alerts(lat: f64, lon: f64) -> ApiResult<crate::api::AlertsResponse> {
    let features = fetch_alert_features()?;
    Ok(crate::api::AlertsResponse {
        alerts: parse_alerts(&features, lat, lon),
        location: None,
        civil_failed: false,
        civil_fetched_at: None,
    })
}

fn parse_alerts(features: &[serde_json::Value], lat: f64, lon: f64) -> Vec<crate::api::Alert> {
    let mut out = Vec::new();
    for f in features {
        let polys = crate::warning_map::geojson_polygons(f);
        // No polygon means no verifiable area. Showing such an alert for every
        // Norwegian location would be a false positive.
        // shortcut: land warnings without geometry are skipped; upgrade with a
        // county/municipality lookup if they become common.
        if polys.is_empty() || !crate::warning_map::point_in_polys(lat, lon, &polys) {
            continue;
        }
        let p = f.get("properties").cloned().unwrap_or(serde_json::Value::Null);
        let get_str = |k: &str| p.get(k).and_then(|v| v.as_str()).map(|s| s.to_string());
        // Without a provider id two alerts collapse into one notification key.
        let Some(id_str) = get_str("id").filter(|s| !s.is_empty()) else { continue };
        let (onset, expires) = feature_interval(f, lat, lon);
        out.push(crate::api::Alert {
            id: crate::provider::fnv1a_id(&id_str),
            severity: Some(severity_of(&get_str("severity").unwrap_or_default())),
            onset,
            expires,
            event_de: None,
            event_en: get_str("event"),
            headline_de: None,
            headline_en: get_str("title"),
            description_de: None,
            description_en: get_str("description"),
            instruction_de: None,
            instruction_en: get_str("instruction"),
            source: crate::api::AlertSource::Dwd,
            is_civil: Some(false),
            alert_source_label: Some("MET Norway".to_string()),
            external_id: Some(id_str),
            area_desc: get_str("area"),
            sender_name: Some("MET Norway".to_string()),
            url: None,
            is_cancel: false,
            scope: crate::api::WarningScope::Commune,
        });
    }
    out
}

pub fn warning_map(lat: f64, lon: f64) -> ApiResult<WarningMap> {
    let features = fetch_alert_features()?;
    let mut areas = Vec::new();
    for f in &features {
        // Map shows all active polygons; polygon-less alerts are skipped.
        let polys = crate::warning_map::geojson_polygons(f);
        if polys.is_empty() {
            continue;
        }
        let p = f.get("properties").cloned().unwrap_or(serde_json::Value::Null);
        let get_str = |k: &str| p.get(k).and_then(|v| v.as_str()).map(|s| s.to_string());
        let severity = severity_of(&get_str("severity").unwrap_or_default());
        let (r, g, b) = crate::alerts::severity_color(Some(&severity));
        let (_, expires) = feature_interval(f, lat, lon);
        areas.push(WarningArea {
            event: get_str("event").unwrap_or_default(),
            severity,
            color: (r, g, b),
            headline: get_str("title").unwrap_or_default(),
            description: get_str("description").unwrap_or_default(),
            instruction: get_str("instruction"),
            onset: None,
            expires,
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

// ---- Air quality (airqualityforecast/0.1, CC BY 4.0) ----

#[derive(Debug, Deserialize)]
struct AqResp {
    #[serde(default)]
    data: AqData,
}

#[derive(Debug, Default, Deserialize)]
struct AqData {
    #[serde(default)]
    time: Vec<AqStep>,
}

#[derive(Debug, Deserialize)]
struct AqStep {
    #[serde(default)]
    from: String,
    #[serde(default)]
    variables: std::collections::HashMap<String, AqVar>,
}

#[derive(Debug, Deserialize)]
struct AqVar {
    #[serde(default)]
    value: Option<f64>,
}

fn parse_air_quality(body: &str) -> ApiResult<crate::air::AirResponse> {
    parse_air_quality_at(body, Utc::now())
}

fn parse_air_quality_at(body: &str, now: DateTime<Utc>) -> ApiResult<crate::air::AirResponse> {
    let resp: AqResp = serde_json::from_str(body).map_err(|e| format!("METNO AQ parse: {e}"))?;
    let step = resp
        .data
        .time
        .iter()
        .filter_map(|s| {
            crate::api::parse_ts(&s.from)
                .map(|t| t.with_timezone(&Utc))
                .filter(|t| *t <= now)
                .map(|t| (t, s))
        })
        .max_by_key(|(t, _)| *t)
        .map(|(_, s)| s)
        .or_else(|| resp.data.time.first())
        .ok_or("METNO AQ empty timeseries")?;
    let get = |k: &str| {
        step.variables
            .get(k)
            .and_then(|v| v.value)
            .filter(|v| v.is_finite() && *v >= 0.0)
    };
    let pm2_5 = get("pm25_concentration");
    let pm10 = get("pm10_concentration");
    let ozone = get("o3_concentration");
    let no2 = get("no2_concentration");
    let european_aqi = crate::air::european_aqi_from_pollutants(pm2_5, pm10, ozone, no2);
    if european_aqi.is_none() && pm2_5.is_none() && pm10.is_none() {
        return Err("METNO AQ missing pollutant readings".to_string());
    }
    Ok(crate::air::AirResponse {
        current: crate::air::AirCurrent {
            european_aqi,
            pm2_5,
            pm10,
            ozone,
            nitrogen_dioxide: no2,
            uv_index: None,
            aqhi: None,
            aqhi_station: None,
        },
        hourly: None,
        source: Some("metno".to_string()),
    })
}

/// Official Norwegian air-quality forecast (CC BY 4.0, revalidating cache).
pub fn air_quality(lat: f64, lon: f64) -> ApiResult<crate::air::AirResponse> {
    let (la, lo) = latlon_parts(lat, lon);
    let body = crate::provider::http_cache::revalidating_get(
        &format!("{BASE}/airqualityforecast/0.1/?lat={la}&lon={lo}"),
        BODY_LIMIT,
    )?;
    parse_air_quality(&body)
}

// ---- Textforecast 3.0 land overview ----

pub fn report(lat: f64, lon: f64) -> ApiResult<Option<TextReport>> {
    let body = crate::provider::http_cache::revalidating_get(
        &format!("{BASE}/textforecast/3.0/landoverview"),
        BODY_LIMIT,
    )?;
    parse_report(&body, lat, lon)
}

fn parse_report(body: &str, lat: f64, lon: f64) -> ApiResult<Option<TextReport>> {
    let resp: serde_json::Value = serde_json::from_str(body).map_err(|e| format!("parse failed: {e}"))?;
    let last_change = resp.get("lastChange").and_then(|v| v.as_str()).unwrap_or_default();
    let features = resp.get("features").and_then(|v| v.as_array()).map(Vec::as_slice).unwrap_or_default();
    struct Entry {
        start_ts: String,
        area: String,
        title: String,
        text: String,
    }
    let mut matches: Vec<Entry> = Vec::new();
    for f in features {
        let polys = crate::warning_map::geojson_polygons(f);
        if polys.is_empty() || !crate::warning_map::point_in_polys(lat, lon, &polys) {
            continue;
        }
        let props = f.get("properties").cloned().unwrap_or(serde_json::Value::Null);
        let get_str = |k: &str| props.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_string();
        let text = get_str("text");
        if text.is_empty() {
            continue;
        }
        let start_ts = f.get("when")
            .and_then(|w| w.get("interval"))
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        matches.push(Entry { start_ts, area: get_str("area"), title: get_str("title"), text });
    }
    if matches.is_empty() {
        return Ok(None);
    }
    // Overlapping polygons may match multiple areas; keep one area only.
    if let Some(first_area) = matches.iter().map(|e| e.area.as_str()).find(|a| !a.is_empty()).map(str::to_string) {
        matches.retain(|e| e.area == first_area);
    }
    matches.sort_by(|a, b| {
        match (crate::api::parse_ts(&a.start_ts), crate::api::parse_ts(&b.start_ts)) {
            (Some(x), Some(y)) => x.with_timezone(&Utc).cmp(&y.with_timezone(&Utc)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.start_ts.cmp(&b.start_ts),
        }
    });
    let area = matches[0].area.clone();
    let headline = if matches[0].title.is_empty() { area.clone() } else { matches[0].title.clone() };
    let issued = crate::provider::to_local_rfc3339(last_change, ProviderId::MetNo, lat, lon);
    let forecasts = matches.into_iter()
        .map(|e| ReportForecast { title: e.title, text: e.text })
        .collect();
    Ok(Some(TextReport {
        region: area.clone(),
        area_name: area,
        office: "MET Norway".to_string(),
        issued,
        headline,
        synoptic: String::new(),
        warn_short: String::new(),
        warn_medium: String::new(),
        forecasts,
    }))
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["NO"],
    tz: TzRule::EuDst(60),
    base_credits: &[("MET Norway (CC BY 4.0)", "https://api.met.no")],
    forecast_days: 9,
    current: CurrentHandler::Native(super::metno::current_weather),
    weather: WeatherHandler::Native(super::metno::weather),
    history: HistoryHandler::OpenMeteoByDesign,
    alerts: AlertsHandler::Native(super::metno::alerts),
    warning_map: Some(WarningMapHandler::Coords(super::metno::warning_map)),
    rain_nowcast: RainNowcastHandler::Simple(super::metno::rain_nowcast),
    air_quality: Some(super::metno::air_quality),
    avalanche: AvalancheHandler::WithCache(crate::avalanche::fetch_norway),
    report: ReportHandler::Simple(super::metno::report),
    ..ProviderSpec::new(super::ProviderId::MetNo, "metno", "MET Norway")
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_locationforecast_fixture() {
        let body = include_str!("../../../../tests/fixtures/metno_locationforecast.json");
        let steps = parse_locationforecast(body).unwrap();
        assert!(steps.len() > 24);
        let recs: Vec<_> = steps.iter().map(|s| step_record(s, 59.91, 10.75)).collect();
        assert!(recs.iter().any(|r| r.temperature.is_some()));
        assert!(recs.iter().all(|r| r.icon.as_deref().is_some_and(|i| !i.is_empty())));
        assert!(recs[0].timestamp.ends_with("+01:00") || recs[0].timestamp.ends_with("+02:00"));
        // MET Norway already sends percent; nothing may exceed 100.
        assert!(recs.iter().filter_map(|r| r.precipitation_probability)
            .all(|p| (0.0..=100.0).contains(&p)));
        assert!(recs.iter().filter_map(|r| r.precipitation_probability).any(|p| p > 1.0));
        assert_eq!(symbol_to_icon("clearsky_day").1, "clear-day");
        assert_eq!(symbol_to_icon("partlycloudy_night").1, "partly-cloudy-night");
        assert_eq!(symbol_to_icon("heavyrainshowers_day").0, "rain");
        assert_eq!(symbol_to_icon("lightsnowshowers_day").0, "snow");
    }

    #[test]
    fn native_confidence_points_from_fixture() {
        let body = include_str!("../../../../tests/fixtures/metno_locationforecast.json");
        let steps = parse_locationforecast(body).unwrap();
        let points = confidence_points(&steps, 59.91, 10.75);
        assert!(!points.is_empty());
        assert!(points.iter().all(|p| p.timestamp.ends_with("+01:00") || p.timestamp.ends_with("+02:00")));
        assert!(points.iter().all(|p| p.p10 <= p.p90));
        assert_eq!(points[0].p10, -6.1);
        assert_eq!(points[0].p90, -4.2);
    }

    #[test]
    fn parses_nowcast_fixture() {
        let body = include_str!("../../../../tests/fixtures/metno_nowcast.json");
        let resp: NowcastResp = serde_json::from_str(body).unwrap();
        assert_eq!(resp.properties.meta.as_ref().and_then(|m| m.radar_coverage.as_deref()), Some("ok"));
        let now = resp.properties.timeseries.first()
            .and_then(|s| crate::api::parse_ts(&s.time))
            .map(|t| t.with_timezone(&Utc))
            .unwrap();
        assert!(nowcast_from_steps(&resp.properties.timeseries, 59.91, 10.75, now).is_some());
        // One unparseable timestamp must not kill the whole nowcast.
        let mut raw: serde_json::Value = serde_json::from_str(body).unwrap();
        raw["properties"]["timeseries"].as_array_mut().unwrap()
            .insert(1, serde_json::json!({"time": "not-a-date", "data": {}}));
        let broken: NowcastResp = serde_json::from_value(raw).unwrap();
        assert!(nowcast_from_steps(&broken.properties.timeseries, 59.91, 10.75, now).is_some());
    }

    #[test]
    fn parses_metalerts_fixture() {
        let body = include_str!("../../../../tests/fixtures/metno_alerts.json");
        let resp: AlertsResp = serde_json::from_str(body).unwrap();
        let f = &resp.features[0];
        assert!(!crate::warning_map::geojson_polygons(f).is_empty());
        let (onset, expires) = feature_interval(f, 61.2, 25.0);
        assert!(!onset.is_empty());
        assert!(expires.is_some());
        assert!(onset.ends_with("+01:00") || onset.ends_with("+02:00"), "{onset}");
    }

    #[test]
    fn alerts_require_a_polygon_hit() {
        let features: Vec<serde_json::Value> = vec![
            serde_json::json!({
                "type": "Feature",
                "geometry": {"type": "Polygon", "coordinates": [[[10.6, 59.9], [10.9, 59.9], [10.9, 60.0], [10.6, 60.0], [10.6, 59.9]]]},
                "properties": {"id": "poly", "title": "Oslo", "event": "snow", "severity": "Moderate"},
                "when": {"interval": ["2026-12-13T10:00:00Z", "2026-12-14T10:00:00Z"]},
            }),
            serde_json::json!({
                "type": "Feature",
                "geometry": null,
                "properties": {"id": "nopoly", "title": "Hele landet", "event": "ice", "severity": "Moderate"},
            }),
        ];
        let oslo = parse_alerts(&features, 59.91, 10.75);
        assert_eq!(oslo.len(), 1);
        assert_eq!(oslo[0].external_id.as_deref(), Some("poly"));
        // Tromsø is outside the polygon; the polygon-less alert stays hidden too.
        assert!(parse_alerts(&features, 69.65, 18.96).is_empty());
    }

    #[test]
    fn coords_truncate_to_four_decimals() {
        assert_eq!(latlon_parts(59.91395, 10.75224), ("59.9139".into(), "10.7522".into()));
    }

    #[test]
    fn metno_air_quality_parses_pollutants_and_aqi() {
        let body = r#"{"data":{"time":[{"variables":{"pm25_concentration":{"value":15.0},"pm10_concentration":{"value":20.0},"o3_concentration":{"value":40.0},"no2_concentration":{"value":30.0}}}]}}"#;
        let aq = parse_air_quality(body).expect("MET Norway AQ");
        assert_eq!(aq.source.as_deref(), Some("metno"));
        assert_eq!(aq.current.pm2_5, Some(15.0));
        assert!(aq.current.european_aqi.unwrap() > 20.0);
    }

    #[test]
    fn metno_air_quality_picks_latest_past_step() {
        let body = r#"{"data":{"time":[
            {"from":"2026-12-21T06:00:00Z","variables":{"pm25_concentration":{"value":5.0}}},
            {"from":"2026-12-21T12:00:00Z","variables":{"pm25_concentration":{"value":20.0}}},
            {"from":"2026-12-21T18:00:00Z","variables":{"pm25_concentration":{"value":99.0}}}
        ]}}"#;
        let now = crate::api::parse_ts("2026-12-21T13:00:00Z").unwrap().with_timezone(&Utc);
        let aq = parse_air_quality_at(body, now).expect("MET Norway AQ");
        assert_eq!(aq.current.pm2_5, Some(20.0));
    }

    #[test]
    fn alerts_without_provider_id_are_skipped() {
        let feature = |id: Option<&str>| {
            let mut props = serde_json::json!({"title": "Oslo", "event": "snow", "severity": "Moderate"});
            if let Some(id) = id {
                props["id"] = serde_json::json!(id);
            }
            serde_json::json!({
                "type": "Feature",
                "geometry": {"type": "Polygon", "coordinates": [[[10.6, 59.9], [10.9, 59.9], [10.9, 60.0], [10.6, 60.0], [10.6, 59.9]]]},
                "properties": props,
                "when": {"interval": ["2026-12-13T10:00:00Z", "2026-12-14T10:00:00Z"]},
            })
        };
        let features = vec![feature(None), feature(Some(""))];
        assert!(parse_alerts(&features, 59.91, 10.75).is_empty());
    }

    #[test]
    fn parses_landoverview_report_for_matching_area() {
        let body = r#"{
            "type": "FeatureCollection",
            "lastChange": "2026-12-31T11:38:09Z",
            "features": [
                {
                    "type": "Feature",
                    "geometry": {"type": "Polygon", "coordinates": [[[10.0, 59.5], [11.5, 59.5], [11.5, 60.5], [10.0, 60.5], [10.0, 59.5]]]},
                    "when": {"interval": ["2026-12-31T12:00:00Z", "2027-01-01T00:00:00Z"]},
                    "properties": {"area": "Østlandet", "title": "Varsel for Østlandet fra torsdag 31. desember 12:00", "text": "Later snow."}
                },
                {
                    "type": "Feature",
                    "geometry": {"type": "Polygon", "coordinates": [[[10.0, 59.5], [11.5, 59.5], [11.5, 60.5], [10.0, 60.5], [10.0, 59.5]]]},
                    "when": {"interval": ["2026-12-31T00:00:00Z", "2026-12-31T12:00:00Z"]},
                    "properties": {"area": "Østlandet", "title": "Varsel for Østlandet fra torsdag 31. desember 00:00", "text": "Earlier rain."}
                },
                {
                    "type": "Feature",
                    "geometry": {"type": "Polygon", "coordinates": [[[5.0, 60.0], [6.5, 60.0], [6.5, 61.0], [5.0, 61.0], [5.0, 60.0]]]},
                    "when": {"interval": ["2026-12-31T12:00:00Z", "2027-01-01T00:00:00Z"]},
                    "properties": {"area": "Vestlandet", "title": "Varsel for Vestlandet", "text": "West coast rain."}
                },
                {
                    "type": "Feature",
                    "geometry": {"type": "Polygon", "coordinates": [[[9.5, 59.5], [11.0, 59.5], [11.0, 61.0], [9.5, 61.0], [9.5, 59.5]]]},
                    "when": {"interval": ["2026-12-31T12:00:00Z", "2027-01-01T00:00:00Z"]},
                    "properties": {"area": "Fjellet i Sør-Norge", "title": "Varsel for Fjellet i Sør-Norge", "text": "Mountain wind."}
                }
            ]
        }"#;
        let report = parse_report(body, 59.91, 10.75).unwrap().expect("Østlandet report");
        assert_eq!(report.area_name, "Østlandet");
        assert_eq!(report.region, "Østlandet");
        assert_eq!(report.office, "MET Norway");
        assert!(report.issued.ends_with("+01:00"), "{}", report.issued);
        assert_eq!(report.forecasts.len(), 2);
        assert_eq!(report.forecasts[0].text, "Earlier rain.");
        assert_eq!(report.forecasts[1].text, "Later snow.");
        assert!(report.synoptic.is_empty());
        assert!(parse_report(body, 0.0, 0.0).unwrap().is_none());
    }

    #[test]
    fn six_hourly_step_keeps_the_full_amount() {
        let step: FcStep = serde_json::from_str(r#"{
            "time": "2026-12-16T00:00:00Z",
            "data": {"instant": {"details": {"air_temperature": 2.0}},
                     "next_6_hours": {"details": {"precipitation_amount": 12.0}}}
        }"#).unwrap();
        let rec = step_record(&step, 59.91, 10.75);
        assert_eq!(rec.precipitation, Some(12.0));
    }

}