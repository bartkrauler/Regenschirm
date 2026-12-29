//! Met Éireann (Ireland) open data.
//!
//! Supplies OGC EDR-style point forecasts from `openaccess.pf.api.met.ie`
//! (HARMONIE + ECMWF, up to 10 days), present weather observations
//! (`obs_present.xml`), county warnings (`warning_IRELAND.json`, matched by
//! county code; polygons come from the bundled county shapes) and the national
//! JSON text forecast. Station coordinates come from a local table because
//! `obs_present.xml` only contains station names.
//!
//! shortcut: radar is not included; Met Éireann's open data portal requires an
//! account/login for radar products. upgrade if a public radar feed appears.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, ReportHandler, StationMarkersHandler, WarningMapHandler, WeatherHandler};
use crate::api::{
    Alert, AlertSource, AlertsResponse, ApiResult, CurrentResponse, CurrentWeather, WeatherRecord,
    WeatherResponse, WeatherSource, get_json_url_limited,
};
use crate::provider::xml as xmlscan;
use crate::provider::ProviderId;
use crate::report::{ReportForecast, TextReport};
use crate::warning_map::{WarningArea, WarningMap, WarningPoly};
use chrono::{DateTime, Timelike, Utc};
use serde::Deserialize;
use std::collections::BTreeMap;

const EDR_POSITION: &str = "https://openaccess.pf.api.met.ie/collections/locationforecast/position";
const WARNINGS_URL: &str = "https://www.met.ie/Open_Data/json/warning_IRELAND.json";
const OBS_URL: &str = "https://www.met.ie/Open_Data/xml/obs_present.xml";
const NATIONAL_URL: &str = "https://www.met.ie/Open_Data/json/National.json";
const BODY_LIMIT: u64 = 2 * 1024 * 1024;

/// The 25 main Met Éireann observation stations (`obs_present.xml` names).
/// Coordinates are the station/town locations (OpenStreetMap, ODbL).
const STATIONS: &[(&str, f64, f64)] = &[
    ("Athenry", 53.3015, -8.7486),
    ("Ballyhaise", 54.0470, -7.3172),
    ("Belmullet", 54.2241, -9.9872),
    ("Casement", 53.3077, -6.4309),
    ("Claremorris", 53.7197, -8.9988),
    ("Cork", 51.8417, -8.4938),
    ("Dublin", 53.4283, -6.2473),
    ("Dunsany", 53.5438, -6.6194),
    ("Finner", 54.4927, -8.2436),
    ("Gurteen", 53.1191, -8.0065),
    ("Johnstown Castle", 52.2941, -6.5055),
    ("Knock", 53.9116, -8.8131),
    ("Mace Head", 53.3263, -9.9000),
    ("Malin Head", 55.3748, -7.3998),
    ("Markree Castle", 54.1742, -8.4616),
    ("Moore Park", 52.1681, -8.2421),
    ("Mt Dillon", 53.6341, -8.1815),
    ("Mullingar", 53.5258, -7.3413),
    ("NewportMayo", 53.8848, -9.5467),
    ("Oak Park", 52.8648, -6.9113),
    ("Phoenix Park", 53.3589, -6.3307),
    ("Roche's Point", 51.7936, -8.2545),
    ("Shannon", 52.6987, -8.9216),
    ("Sherkin Island", 51.4716, -9.4175),
    ("Valentia", 51.9383, -10.2401),
];

fn station_coords(name: &str) -> Option<(f64, f64)> {
    STATIONS.iter()
        .find(|(n, _, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, lat, lon)| (*lat, *lon))
}

// ---- forecast (OGC EDR position query, HARMONIE + ECMWF) ----

#[derive(Deserialize)]
struct EdrResponse {
    #[serde(default)]
    features: Vec<EdrFeature>,
}

#[derive(Deserialize)]
struct EdrFeature {
    #[serde(default)]
    properties: EdrProps,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EdrProps {
    #[serde(default)]
    datetime: String,
    #[serde(default)]
    time_period: Option<TimePeriod>,
    #[serde(default)]
    parameters: BTreeMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct TimePeriod {
    from: String,
    #[allow(dead_code)]
    to: String,
}

/// EDR parameters are `{"value": ..., "probability": ...}` objects whose
/// values may be JSON numbers or numeric strings.
fn param_f64(params: &BTreeMap<String, serde_json::Value>, key: &str) -> Option<f64> {
    let raw = params.get(key)?.get("value")?;
    let value = match raw {
        serde_json::Value::String(s) => s.trim().parse::<f64>().ok()?,
        serde_json::Value::Number(n) => n.as_f64()?,
        _ => return None,
    };
    value.is_finite().then_some(value)
}

fn param_prob(params: &BTreeMap<String, serde_json::Value>, key: &str) -> Option<f64> {
    let raw = params.get(key)?.get("probability")?;
    let value = match raw {
        serde_json::Value::String(s) => s.trim().parse::<f64>().ok()?,
        serde_json::Value::Number(n) => n.as_f64()?,
        _ => return None,
    };
    value.is_finite().then_some(value)
}

/// Legacy MET Norway / Met Éireann symbol number (1..50) -> (condition, icon).
fn legacy_symbol(code: i64, is_day: bool) -> (&'static str, &'static str) {
    match code {
        1 => ("dry", if is_day { "clear-day" } else { "clear-night" }),
        2 | 3 => ("dry", if is_day { "partly-cloudy-day" } else { "partly-cloudy-night" }),
        4 => ("dry", "cloudy"),
        15 => ("fog", "fog"),
        // Thunder variants (rain/sleet/snow with thunder).
        6 | 11 | 14 | 20..=34 => ("thunderstorm", "thunderstorm"),
        7 | 12 | 42 | 43 | 47 | 48 => ("sleet", "sleet"),
        8 | 13 | 44 | 45 | 49 | 50 => ("snow", "snow"),
        5 | 9 | 10 | 40 | 41 | 46 => ("rain", "rain"),
        _ => ("dry", "cloudy"),
    }
}

/// Parse the EDR FeatureCollection: every timestep has an instantaneous
/// feature and an accumulated feature whose `timePeriod.from` is the start of
/// the precipitation interval ending at its own `datetime`. Precipitation and
/// symbol of period `[T, T+len)` are attached to the record at `T`, so daily
/// totals by local date do not shift across midnight.
fn parse_forecast(json: &str, lat: f64, lon: f64) -> ApiResult<Vec<WeatherRecord>> {
    let resp: EdrResponse = serde_json::from_str(json).map_err(|e| format!("parse failed: {e}"))?;
    let mut instants: Vec<(DateTime<Utc>, &EdrProps)> = Vec::new();
    let mut periods: BTreeMap<DateTime<Utc>, &EdrProps> = BTreeMap::new();
    for feature in &resp.features {
        let props = &feature.properties;
        let Some(ts) = crate::api::parse_ts(&props.datetime).map(|t| t.with_timezone(&Utc)) else {
            continue;
        };
        if props.parameters.is_empty() {
            continue;
        }
        if let Some(period) = &props.time_period {
            if let Some(from) = crate::api::parse_ts(&period.from).map(|t| t.with_timezone(&Utc)) {
                periods.insert(from, props);
                continue;
            }
        }
        if props.parameters.contains_key("temperature") {
            instants.push((ts, props));
        }
    }
    instants.sort_by_key(|(ts, _)| *ts);
    let mut records = Vec::new();
    for (ts, instant) in instants {
        let p = &instant.parameters;
        let period = periods.get(&ts).map(|props| &props.parameters);
        let temperature = param_f64(p, "temperature");
        let humidity = param_f64(p, "humidity");
        let wind_ms = param_f64(p, "windSpeed");
        let gust_ms = param_f64(p, "windGust");
        let radiation = param_f64(p, "globalRadiation");
        let symbol_code = period
            .and_then(|pp| param_f64(pp, "symbol"))
            .or_else(|| param_f64(p, "weatherSymbol"))
            .map(|v| v.round() as i64);
        let local = crate::provider::to_local_dt(ts, ProviderId::MetEireann, lat, lon);
        // Use measured radiation (> 5 W/m²) for day/night when present;
        // otherwise approximate with 07:00..19:00 local hours.
        let is_day = radiation
            .map(|r| r > 5.0)
            .unwrap_or_else(|| (7..=19).contains(&local.hour()));
        let (condition, icon) = legacy_symbol(symbol_code.unwrap_or(4), is_day);
        records.push(WeatherRecord {
            timestamp: local.to_rfc3339(),
            temperature,
            precipitation: period.and_then(|pp| param_f64(pp, "precipitation")),
            precipitation_probability: period.and_then(|pp| param_prob(pp, "precipitation")),
            relative_humidity: humidity,
            condition: Some(condition.to_string()),
            icon: Some(icon.to_string()),
            // Global radiation W/m² -> kW/m²; wind m/s -> km/h.
            solar: radiation.map(|r| r / 1000.0),
            sunshine: None,
            wind_speed: wind_ms.map(|v| v * 3.6),
            wind_direction: param_f64(p, "windDirection"),
            wind_gust_speed: gust_ms.map(|v| v * 3.6),
        });
    }
    if records.is_empty() {
        return Err("Met Éireann forecast had no data".to_string());
    }
    Ok(records)
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let bytes = crate::api::get_bytes_url(
        EDR_POSITION,
        &[("lat", format!("{lat:.4}")), ("lon", format!("{lon:.4}"))],
        BODY_LIMIT,
    )?;
    let raw = String::from_utf8_lossy(&bytes);
    let records = parse_forecast(&raw, lat, lon)?;
    Ok(WeatherResponse {
        weather: records,
        fallback: false,
        days4_10_open_meteo: false,
        daily: Vec::new(),
        hourly_open_meteo: false, confidence: Vec::new(), confidence_open_meteo: false,
    })
}

// ---- present observations (obs_present.xml) ----

/// 16-point compass name -> degrees.
fn compass_degrees(text: &str) -> Option<f64> {
    let index = [
        "N", "NNE", "NE", "ENE", "E", "ESE", "SE", "SSE", "S", "SSW", "SW", "WSW", "W", "WNW", "NW", "NNW",
    ]
    .iter()
    .position(|d| *d == text.trim().to_ascii_uppercase())?;
    Some(index as f64 * 22.5)
}

/// Observations provide an icon filename (`clear.png`,
/// `scattered_clouds.png`, ...) plus a short text; match substrings of both.
fn obs_condition(symbol: &str, text: &str, is_day: bool) -> (&'static str, &'static str) {
    let raw = format!("{} {}", symbol.to_ascii_lowercase(), text.to_ascii_lowercase());
    let up = symbol.to_ascii_lowercase();
    if up.contains("no_data") || raw.trim().is_empty() {
        return ("dry", "cloudy");
    }
    if raw.contains("thunder") || raw.contains("lightning") {
        return ("thunderstorm", "thunderstorm");
    }
    if raw.contains("snow") {
        return ("snow", "snow");
    }
    if raw.contains("sleet") {
        return ("sleet", "sleet");
    }
    if raw.contains("hail") {
        return ("hail", "hail");
    }
    if raw.contains("rain") || raw.contains("drizzle") || raw.contains("shower") {
        return ("rain", "rain");
    }
    if raw.contains("fog") || raw.contains("mist") {
        return ("fog", "fog");
    }
    if raw.contains("partly") || raw.contains("scattered") || raw.contains("bright") {
        return ("dry", if is_day { "partly-cloudy-day" } else { "partly-cloudy-night" });
    }
    if raw.contains("cloud") || raw.contains("overcast") {
        return ("dry", "cloudy");
    }
    if raw.contains("sun") || raw.contains("clear") || raw.contains("fair") {
        return ("dry", if is_day { "clear-day" } else { "clear-night" });
    }
    ("dry", "cloudy")
}

/// Parse `obs_present.xml`: the shared observation time is the root `time`
/// attribute, stations are `<station name="...">` blocks with wind in knots
/// (converted to km/h); entries whose symbol is `no_data` are skipped.
fn parse_obs(xml: &str, lat: f64, lon: f64) -> Option<CurrentResponse> {
    let observed = xml
        .split("time=\"")
        .nth(1)
        .and_then(|s| s.split('"').next())
        .unwrap_or("")
        .to_string();
    let mut rest = xml;
    let mut best: Option<(f64, CurrentResponse)> = None;
    while let Some(start) = rest.find("<station ") {
        let after = &rest[start..];
        let Some(end) = after.find("</station>") else { break };
        let block = &after[..end];
        rest = &after[end + "</station>".len()..];
        let name = block
            .split("name=\"")
            .nth(1)
            .and_then(|s| s.split('"').next())
            .unwrap_or("");
        let Some((s_lat, s_lon)) = station_coords(name) else { continue };
        let symbol = xmlscan::text(block, "symbol").unwrap_or_default();
        if symbol.contains("no_data") {
            continue;
        }
        let temperature = xmlscan::f64(block, "temp");
        let humidity = xmlscan::f64(block, "humidity");
        let wind_kts = xmlscan::f64(block, "wind_speed");
        let wind_dir = xmlscan::text(block, "wind_direction").and_then(|v| compass_degrees(&v));
        let rainfall = xmlscan::f64(block, "rainfall");
        let pressure = xmlscan::f64(block, "pressure");
        let weather_text = xmlscan::text(block, "weather_text").unwrap_or_default();
        let dew_point = super::dew_point_c(temperature, humidity);
        let observed_ts = crate::api::parse_ts(&observed)
            .map(|ts| crate::provider::to_local_dt(ts.with_timezone(&Utc), ProviderId::MetEireann, lat, lon));
        let is_day = observed_ts
            .map(|ts| (7..=19).contains(&ts.hour()))
            .unwrap_or(true);
        let (condition, icon) = obs_condition(&symbol, &weather_text, is_day);
        let timestamp = observed_ts
            .map(|ts| ts.to_rfc3339())
            .unwrap_or(observed.clone());
        let dist_km = crate::pollen::distance_km(lat, lon, s_lat, s_lon);
        let response = CurrentResponse {
            weather: CurrentWeather {
                timestamp,
                source_id: Some(1),
                icon: Some(icon.to_string()),
                condition: Some(condition.to_string()),
                temperature,
                dew_point,
                relative_humidity: humidity,
                pressure_msl: pressure,
                visibility: None,
                cloud_cover: None,
                precipitation_60: rainfall,
                sunshine_60: None,
                solar_60: None,
                wind_speed_10: wind_kts.map(|v| v * 1.852),
                wind_direction_10: wind_dir,
                wind_gust_speed_10: None,
            },
            sources: vec![WeatherSource {
                id: 1,
                station_name: Some(name.to_string()),
                height: None,
                distance: Some(dist_km * 1000.0),
            }],
            fallback: false,
        };
        if best.as_ref().is_none_or(|(d, _)| dist_km < *d) {
            best = Some((dist_km, response));
        }
    }
    best.map(|(_, response)| response)
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let bytes = crate::api::get_bytes_url(OBS_URL, &[], BODY_LIMIT)?;
    let xml = String::from_utf8_lossy(&bytes).into_owned();
    parse_obs(&xml, lat, lon).ok_or_else(|| "no Met Éireann observation near this place".to_string())
}

// ---- warnings (county based, polygons from county rings) ----

/// The live warning feed sends numeric `id`s while fixtures/older payloads used
/// strings; normalise both to a string.
fn string_or_number<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::String(s) => s,
        serde_json::Value::Number(n) => n.to_string(),
        _ => String::new(),
    })
}

#[derive(Debug, Clone, Deserialize)]
struct IeWarning {
    #[serde(default, deserialize_with = "string_or_number")]
    id: String,
    #[serde(rename = "capId", default)]
    cap_id: String,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    severity: String,
    #[serde(default)]
    level: String,
    #[serde(default)]
    issued: String,
    #[serde(default)]
    onset: String,
    #[serde(default)]
    expiry: String,
    #[serde(default)]
    headline: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    regions: Vec<String>,
}

/// Met Éireann warning colours/levels: red is extreme, orange severe,
/// yellow (and anything else) moderate.
fn severity_for(level: &str) -> &'static str {
    match level.trim().to_ascii_lowercase().as_str() {
        "red" | "extreme" => "extreme",
        "orange" | "severe" => "severe",
        _ => "moderate",
    }
}

/// Warning descriptions arrive as small HTML fragments; drop tags, decode
/// entities and collapse whitespace. `&bull;` is replaced before unescaping
/// so double-escaped `&amp;bull;` stays visible as literal text.
fn strip_html(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    let cleaned = out.replace("&bull;", "•").replace("&nbsp;", " ");
    let cleaned = xmlscan::unescape(&cleaned);
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn county_for(lat: f64, lon: f64) -> Option<(&'static str, &'static str)> {
    let counties = crate::provider::geo_regions::ie_counties();
    for region in counties {
        if region.rings.iter().any(|ring| crate::storms::point_in_ring(lat, lon, ring)) {
            return Some((region.code.as_str(), region.name.as_str()));
        }
    }
    // Near a simplified border: fall back to the nearest county centroid.
    let mut best: Option<(f64, (&'static str, &'static str))> = None;
    for region in counties {
        for ring in region.rings.iter() {
            if ring.is_empty() {
                continue;
            }
            let (mut slat, mut slon) = (0.0, 0.0);
            for &(la, lo) in ring.iter() {
                slat += la;
                slon += lo;
            }
            let n = ring.len() as f64;
            let d = crate::pollen::distance_km(lat, lon, slat / n, slon / n);
            if best.as_ref().is_none_or(|(bd, _)| d < *bd) {
                best = Some((d, (region.code.as_str(), region.name.as_str())));
            }
        }
    }
    best.filter(|(d, _)| *d < 120.0).map(|(_, county)| county)
}

/// Warnings are joined to the point's county code (not polygons): keep rows
/// with status `warning` (or empty), unexpired, and covering that county (an
/// empty region list means nationwide).
fn fetch_warnings(lat: f64, lon: f64) -> ApiResult<Vec<IeWarning>> {
    let all: Vec<IeWarning> = get_json_url_limited(WARNINGS_URL, &[], BODY_LIMIT)?;
    let now = Utc::now();
    let Some((county_code, _)) = county_for(lat, lon) else {
        return Ok(Vec::new());
    };
    Ok(all
        .into_iter()
        .filter(|w| {
            if !w.status.is_empty() && !w.status.eq_ignore_ascii_case("warning") {
                return false;
            }
            if let Some(expiry) = crate::api::parse_ts(&w.expiry) {
                if expiry.with_timezone(&Utc) < now {
                    return false;
                }
            }
            w.regions.is_empty() || w.regions.iter().any(|r| r.eq_ignore_ascii_case(county_code))
        })
        .collect())
}

fn county_names(regions: &[String]) -> String {
    let counties = crate::provider::geo_regions::ie_counties();
    let names: Vec<&str> = regions
        .iter()
        .filter_map(|code| counties.iter().find(|r| r.code.eq_ignore_ascii_case(code)).map(|r| r.name.as_str()))
        .collect();
    names.join(", ")
}

fn local_ts(ts: &str, lat: f64, lon: f64) -> Option<String> {
    crate::api::parse_ts(ts).map(|parsed| {
        crate::provider::to_local_dt(parsed.with_timezone(&Utc), ProviderId::MetEireann, lat, lon).to_rfc3339()
    })
}

pub fn alerts(lat: f64, lon: f64) -> ApiResult<AlertsResponse> {
    let alerts = fetch_warnings(lat, lon)?
        .into_iter()
        .map(|w| {
            // `level` is the colour word when present; fall back to `severity`.
            let severity = severity_for(if w.level.is_empty() { &w.severity } else { &w.level });
            // Prefer the issuing time + type as the notification identity so
            // an updated warning replaces the old one; otherwise use CAP id/id.
            let identity = if w.issued.is_empty() {
                if w.cap_id.is_empty() { w.id.clone() } else { w.cap_id.clone() }
            } else {
                format!("{}|{}", w.issued, w.kind)
            };
            Alert {
                id: crate::provider::fnv1a_id(&identity),
                severity: Some(severity.to_string()),
                onset: local_ts(&w.onset, lat, lon).unwrap_or_default(),
                expires: local_ts(&w.expiry, lat, lon),
                event_de: None,
                event_en: (!w.kind.is_empty()).then_some(w.kind.clone()),
                headline_de: None,
                headline_en: (!w.headline.is_empty()).then_some(w.headline.clone()),
                description_de: None,
                description_en: (!w.description.is_empty()).then(|| strip_html(&w.description)),
                instruction_de: None,
                instruction_en: None,
                source: AlertSource::Dwd,
                is_civil: Some(false),
                alert_source_label: Some("Met Éireann".to_string()),
                external_id: Some(if w.cap_id.is_empty() { identity } else { w.cap_id.clone() }),
                area_desc: (!w.regions.is_empty()).then(|| county_names(&w.regions)),
                sender_name: Some("Met Éireann".to_string()),
                url: None,
                is_cancel: false,
                scope: crate::api::WarningScope::Commune,
            }
        })
        .collect();
    Ok(AlertsResponse { alerts, location: None, civil_failed: false, civil_fetched_at: None })
}

fn county_polygons(regions: &[String]) -> Vec<WarningPoly> {
    let counties = crate::provider::geo_regions::ie_counties();
    regions
        .iter()
        .filter_map(|code| {
            let region = counties.iter().find(|r| r.code.eq_ignore_ascii_case(code))?;
            let (mut min_lat, mut max_lat) = (f64::INFINITY, f64::NEG_INFINITY);
            let (mut min_lon, mut max_lon) = (f64::INFINITY, f64::NEG_INFINITY);
            for &(la, lo) in region.rings.iter().flat_map(|r| r.iter()) {
                min_lat = min_lat.min(la);
                max_lat = max_lat.max(la);
                min_lon = min_lon.min(lo);
                max_lon = max_lon.max(lo);
            }
            Some(WarningPoly {
                bbox: (min_lat, max_lat, min_lon, max_lon),
                rings: region.rings.iter().map(|r| r.to_vec()).collect(),
            })
        })
        .collect()
}

pub fn warning_map(lat: f64, lon: f64) -> ApiResult<WarningMap> {
    let mut areas: Vec<WarningArea> = fetch_warnings(lat, lon)?
        .into_iter()
        .filter_map(|w| {
            let polygons = county_polygons(&w.regions);
            if polygons.is_empty() {
                return None;
            }
            let severity = severity_for(if w.level.is_empty() { &w.severity } else { &w.level });
            let (r, g, b) = crate::alerts::severity_color(Some(severity));
            Some(WarningArea {
                event: w.kind.clone(),
                severity: severity.to_string(),
                color: (r, g, b),
                headline: w.headline.clone(),
                description: strip_html(&w.description),
                instruction: None,
                onset: None,
                expires: local_ts(&w.expiry, lat, lon),
                polygons,
                hit_iso: None,
                hit_emma_ids: Vec::new(),
                scope: crate::api::WarningScope::Commune,
                identifier: None,
                area_desc: None,
                sender_name: None,
            })
        })
        .collect();
    areas.sort_by_key(|area| crate::alerts::severity_rank(Some(&area.severity)));
    Ok(WarningMap { areas })
}

// ---- national text forecast ----

fn first_sentence(text: &str, max: usize) -> String {
    let cut = text
        .split_once(". ")
        .map(|(first, _)| first)
        .unwrap_or(text)
        .trim();
    if cut.chars().count() > max {
        let mut s: String = cut.chars().take(max.saturating_sub(1)).collect();
        s.push('…');
        s
    } else {
        cut.to_string()
    }
}

/// National forecast JSON nests `forecasts[0].regions` as a list of
/// single-key objects; flatten every string into one field map (`today`,
/// `tonight`, `tomorrow`, `outlook`, `issued`, `region`, ...).
pub fn report(lat: f64, lon: f64) -> ApiResult<Option<TextReport>> {
    let raw = crate::api::get_json_url_limited::<serde_json::Value>(NATIONAL_URL, &[], BODY_LIMIT)?;
    let regions = raw
        .get("forecasts")
        .and_then(|f| f.get(0))
        .and_then(|f| f.get("regions"))
        .and_then(|r| r.as_array());
    let mut fields: BTreeMap<String, String> = BTreeMap::new();
    if let Some(regions) = regions {
        for entry in regions {
            if let Some(map) = entry.as_object() {
                for (k, v) in map {
                    if let Some(text) = v.as_str() {
                        fields.insert(k.clone(), text.trim().to_string());
                    }
                }
            }
        }
    }
    let today = fields.get("today").cloned().unwrap_or_default();
    if today.is_empty() && fields.get("tomorrow").map_or(true, |v| v.is_empty()) {
        return Ok(None);
    }
    let issued = fields
        .get("issued")
        .and_then(|ts| local_ts(ts, lat, lon))
        .unwrap_or_default();
    let forecasts = [
        ("Today", fields.get("today")),
        ("Tonight", fields.get("tonight")),
        ("Tomorrow", fields.get("tomorrow")),
        ("Outlook", fields.get("outlook")),
    ]
    .into_iter()
    .filter_map(|(title, text)| {
        let text = text.filter(|t| !t.is_empty())?;
        Some(ReportForecast { title: crate::i18n::tr(title), text: text.clone() })
    })
    .collect();
    Ok(Some(TextReport {
        region: fields.get("region").cloned().unwrap_or_else(|| "National".to_string()),
        area_name: "Ireland".to_string(),
        office: "Met Éireann".to_string(),
        issued,
        headline: first_sentence(&today, 120),
        synoptic: String::new(),
        warn_short: String::new(),
        warn_medium: String::new(),
        forecasts,
    }))
}

/// Met Éireann observation stations as map markers.
pub fn station_markers_in_bbox(_north: f64, _south: f64, _west: f64, _east: f64) -> ApiResult<Vec<crate::stations::StationMarker>> {
    Ok(STATIONS
        .iter()
        .map(|&(name, lat, lon)| crate::stations::StationMarker {
            id: format!("meteireann:{name}"),
            name: name.to_string(),
            lat,
            lon,
            elevation_m: None,
        })
        .collect())
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["IE"],
    tz: TzRule::EuDst(0),
    base_credits: &[("Met Éireann Open Data", "https://www.met.ie")],
    forecast_days: 10,
    current: CurrentHandler::Native(super::met_eireann::current_weather),
    weather: WeatherHandler::Native(super::met_eireann::weather),
    alerts: AlertsHandler::Native(super::met_eireann::alerts),
    warning_map: Some(WarningMapHandler::Coords(super::met_eireann::warning_map)),
    report: ReportHandler::Simple(super::met_eireann::report),
    station_markers: StationMarkersHandler::Bbox(super::met_eireann::station_markers_in_bbox),
    ..ProviderSpec::new(
        super::ProviderId::MetEireann,
        "meteireann",
        "Met Éireann",
    )
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forecast_parser_reads_temp_wind_precip_and_symbols() {
        let json = include_str!("../../../../tests/fixtures/met_eireann_forecast.json");
        let records = parse_forecast(json, 53.27, -9.04).expect("forecast");
        assert_eq!(records.len(), 5);
        let first = &records[0];
        // 16:00Z in December is 16:00 local (UTC+0).
        assert!(first.timestamp.starts_with("2026-12-15T16:00:00"), "{}", first.timestamp);
        assert_eq!(first.temperature, Some(10.7));
        assert!((first.wind_speed.unwrap() - 4.8 * 3.6).abs() < 0.01);
        assert!((first.wind_gust_speed.unwrap() - 8.4 * 3.6).abs() < 0.01);
        assert_eq!(first.wind_direction, Some(247.6));
        assert_eq!(first.relative_humidity, Some(70.8));
        assert_eq!(first.precipitation, Some(0.0));
        assert_eq!(first.precipitation_probability, Some(9.9));
        assert_eq!(first.icon.as_deref(), Some("cloudy"));
        // The 3h ECMWF step at 18:00 carries the accumulated rain of its own
        // period [18:00, 21:00) and the night-time rain symbol.
        let three_h = &records[2];
        assert!(three_h.timestamp.starts_with("2026-12-18T18:00:00"), "{}", three_h.timestamp);
        assert_eq!(three_h.temperature, Some(7.4));
        assert_eq!(three_h.precipitation, Some(2.4));
        assert_eq!(three_h.precipitation_probability, Some(92.2));
        assert_eq!(three_h.condition.as_deref(), Some("rain"));
        assert_eq!(three_h.icon.as_deref(), Some("rain"));
        // The last timestep has no following period; precipitation stays absent.
        assert_eq!(records.last().unwrap().precipitation, None);
    }

    #[test]
    fn legacy_symbols_map_to_conditions() {
        assert_eq!(legacy_symbol(1, true), ("dry", "clear-day"));
        assert_eq!(legacy_symbol(1, false), ("dry", "clear-night"));
        assert_eq!(legacy_symbol(3, true), ("dry", "partly-cloudy-day"));
        assert_eq!(legacy_symbol(4, true), ("dry", "cloudy"));
        assert_eq!(legacy_symbol(9, true), ("rain", "rain"));
        assert_eq!(legacy_symbol(10, true), ("rain", "rain"));
        assert_eq!(legacy_symbol(13, true), ("snow", "snow"));
        assert_eq!(legacy_symbol(12, true), ("sleet", "sleet"));
        assert_eq!(legacy_symbol(6, true), ("thunderstorm", "thunderstorm"));
        assert_eq!(legacy_symbol(22, true), ("thunderstorm", "thunderstorm"));
        assert_eq!(legacy_symbol(15, true), ("fog", "fog"));
        assert_eq!(legacy_symbol(40, true), ("rain", "rain"));
    }

    #[test]
    fn observation_icons_follow_day_and_night() {
        assert_eq!(obs_condition("clear.png", "CLEAR", true), ("dry", "clear-day"));
        assert_eq!(obs_condition("clear.png", "CLEAR", false), ("dry", "clear-night"));
        assert_eq!(
            obs_condition("scattered_clouds.png", "FAIR", true),
            ("dry", "partly-cloudy-day")
        );
        assert_eq!(
            obs_condition("scattered_clouds.png", "FAIR", false),
            ("dry", "partly-cloudy-night")
        );
        assert_eq!(obs_condition("fog.png", "FOG", false), ("fog", "fog"));
    }

    #[test]
    fn present_observations_pick_the_nearest_station() {
        let xml = include_str!("../../../../tests/fixtures/met_eireann_obs.xml");
        // Near Athenry -> Athenry station.
        let athenry = parse_obs(xml, 53.30, -8.75).expect("obs");
        assert_eq!(athenry.sources[0].station_name.as_deref(), Some("Athenry"));
        assert_eq!(athenry.weather.temperature, Some(9.0));
        assert_eq!(athenry.weather.relative_humidity, Some(96.0));
        assert!(athenry.weather.wind_speed_10.unwrap() > 0.0);
        assert_eq!(athenry.weather.wind_direction_10, Some(180.0));
        assert_eq!(athenry.weather.pressure_msl, Some(1012.0));
        assert_eq!(athenry.weather.precipitation_60, Some(0.2));
        assert!(athenry.weather.dew_point.is_some());
        assert!(athenry.weather.timestamp.starts_with("2026-12-15T15:00:00"));
        // Near Ballyhaise -> that station instead.
        let ballyhaise = parse_obs(xml, 54.05, -7.32).expect("obs");
        assert_eq!(ballyhaise.sources[0].station_name.as_deref(), Some("Ballyhaise"));
    }

    #[test]
    fn warnings_are_filtered_by_county_and_build_polygons() {
        let all: Vec<IeWarning> = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/met_eireann_warnings.json"
        ))
        .unwrap();
        assert_eq!(all.len(), 2);
        // The live feed now sends numeric ids.
        let numeric: IeWarning = serde_json::from_str(r#"{"id":7,"type":"Wind"}"#).unwrap();
        assert_eq!(numeric.id, "7");
        // Cork is covered by the rain warning (EI04), not by the Donegal wind one.
        let cork = county_for(51.898, -8.475).expect("county");
        assert_eq!(cork.0, "EI04");
        assert!(all[0].regions.contains(&cork.0.to_string()));
        assert!(!all[1].regions.contains(&cork.0.to_string()));
        // Donegal gets the wind warning and not the Cork rain one.
        let donegal = county_for(54.95, -7.734).expect("county");
        assert_eq!(donegal.0, "EI06");
        // Polygons exist for every region code in the warning.
        let polys = county_polygons(&all[0].regions);
        assert_eq!(polys.len(), 3);
        assert!(polys.iter().all(|p| p.bbox.0 < p.bbox.1 && p.bbox.2 < p.bbox.3));
        assert!(crate::storms::point_in_rings(51.898, -8.475, &polys[1].rings));
    }

    #[test]
    fn warning_severity_and_html_strip() {
        assert_eq!(severity_for("yellow"), "moderate");
        assert_eq!(severity_for("Orange"), "severe");
        assert_eq!(severity_for("red"), "extreme");
        assert_eq!(strip_html("<p>Heavy rain &amp; wind.<br/>Stay safe.</p>"), "Heavy rain & wind. Stay safe.");
        assert_eq!(
            strip_html("<p>Strong winds.</p><p>&bull; Debris displaced</p><p>&bull; Difficult travel&nbsp;conditions</p>"),
            "Strong winds. • Debris displaced • Difficult travel conditions"
        );
        assert_eq!(strip_html("&amp;bull;"), "&bull;");
    }

    #[test]
    fn national_report_maps_sections() {
        let raw: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/met_eireann_national.json"
        ))
        .unwrap();
        let regions = raw["forecasts"][0]["regions"].as_array().unwrap();
        let mut fields: BTreeMap<String, String> = BTreeMap::new();
        for entry in regions {
            for (k, v) in entry.as_object().unwrap() {
                if let Some(t) = v.as_str() {
                    fields.insert(k.clone(), t.to_string());
                }
            }
        }
        assert!(fields.contains_key("today") && fields.contains_key("tonight"));
        assert!(fields.contains_key("tomorrow") && fields.contains_key("outlook"));
        assert!(first_sentence(&fields["today"], 120).len() <= 120);
    }
}