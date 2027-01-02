//! Environment and Climate Change Canada client (MSC GeoMet OGC API).
//!
//! Supplies Citypage weather (current + hourly + 7-day half-day periods),
//! weather alerts with polygons, climate-daily history and GeoMet-WMS radar
//! (past composite + extrapolation nowcast). GeoMet wraps text and numbers in
//! bilingual `{en, fr}` objects (or flat `_en`/`_fr` fields on alerts) and
//! follows the UI language. Citypage responses are cached per 0.01° point.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, AvalancheHandler, CurrentHandler, FireDangerHandler, FloodHandler, HistoryHandler, RadarHandler, RainNowcastHandler, ReportHandler, StationMarkersHandler, WarningMapHandler, WeatherHandler};
use crate::api::{
    ApiResult, CurrentResponse, CurrentWeather, DailyForecast, WeatherRecord, WeatherResponse,
    WeatherSource, get_json_url_limited,
};
use crate::air::{AirCurrent, AirResponse};
use crate::fire_danger::{FireDangerDay, FireDangerReport, NearbyWildfires};
use crate::pollen::distance_km;
use crate::provider::{finite_f64, limit_radar_frames, ProviderId};
use crate::provider::nws::compass_deg_pub;
use crate::radar::{
    Nowcast, RadarFrameData, RadarFrames, WIDGET_FALLBACK_6_10MIN, WidgetRadarRequest,
};
use crate::report::{ReportForecast, TextReport};
use crate::uv::OfficialUvReport;
use crate::warning_map::{WarningArea, WarningMap};
use chrono::{DateTime, Duration, FixedOffset, NaiveDate, Timelike, Utc};
use serde_json::Value;
use std::collections::HashMap;
use std::io::Read;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration as StdDuration, Instant};

const BASE: &str = "https://api.weather.gc.ca";
const BODY_LIMIT: u64 = 12 * 1024 * 1024;

// ---- bilingual value helpers ({en, fr} wrappers everywhere) ----

fn eccc_fr() -> bool {
    matches!(crate::i18n::lang(), crate::i18n::Lang::Fr)
}

/// Extract text from a GeoMet value: plain string/number or a `{en, fr}`
/// object, preferring the requested language and falling back to English.
fn txt_lang(v: &Value, fr: bool) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Object(_) => {
            let key = if fr { "fr" } else { "en" };
            v.get(key)
                .and_then(|x| txt_lang(x, fr))
                .or_else(|| v.get("en").and_then(|x| txt_lang(x, false)))
        }
        _ => None,
    }
}

/// Numeric counterpart of `txt_lang`: accepts number, numeric string, or a
/// `{en, fr}` wrapper with English fallback.
fn num_lang(v: &Value, fr: bool) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => finite_f64(s),
        Value::Object(_) => {
            let key = if fr { "fr" } else { "en" };
            v.get(key)
                .and_then(|x| num_lang(x, fr))
                .or_else(|| v.get("en").and_then(|x| num_lang(x, false)))
        }
        _ => None,
    }
}

fn en_str(v: &Value) -> Option<String> {
    txt_lang(v, eccc_fr())
}

fn en_f64(v: &Value) -> Option<f64> {
    num_lang(v, eccc_fr())
}

/// Alerts use flat `{base}_en` / `{base}_fr` properties instead of nested
/// wrappers; fall back to `_en` when the requested language is absent.
fn localized_field(p: &Value, base: &str, fr: bool) -> Option<String> {
    let suffix = if fr { "fr" } else { "en" };
    p.get(format!("{base}_{suffix}"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            p.get(format!("{base}_en"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
}

fn at<'a>(v: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut cur = v;
    for key in path {
        cur = cur.get(*key)?;
    }
    Some(cur)
}

fn f_at(v: &Value, path: &[&str]) -> Option<f64> {
    en_f64(at(v, path)?)
}

fn s_at(v: &Value, path: &[&str]) -> Option<String> {
    en_str(at(v, path)?)
}

/// Classify English or French forecast/observation text into condition+icon.
/// French `éclaircie` (sunny interval) contains `clair`; the clear branch
/// explicitly excludes it and treats it as partly cloudy instead.
fn icon_from_text(text: &str, day: bool) -> (String, String) {
    let t = text.to_ascii_lowercase();
    let clear = if day { "clear-day" } else { "clear-night" };
    let partly = if day { "partly-cloudy-day" } else { "partly-cloudy-night" };
    if t.contains("thunder") || t.contains("orage") || t.contains("tonnerre") {
        ("thunderstorm".into(), "thunderstorm".into())
    } else if t.contains("snow") || t.contains("blizzard") || t.contains("neige") || t.contains("poudrerie") {
        ("snow".into(), "snow".into())
    } else if t.contains("sleet") || t.contains("freezing") || t.contains("ice pellet")
        || t.contains("grésil") || t.contains("verglas") || t.contains("verglaçante")
    {
        ("sleet".into(), "sleet".into())
    } else if t.contains("rain") || t.contains("shower") || t.contains("drizzle")
        || t.contains("pluie") || t.contains("averse") || t.contains("bruine")
    {
        ("rain".into(), "rain".into())
    } else if t.contains("fog") || t.contains("mist") || t.contains("haze")
        || t.contains("brouillard") || t.contains("brume")
    {
        ("fog".into(), "fog".into())
    } else if t.contains("sunny") || t.contains("clear")
        || t.contains("ensoleillé") || t.contains("dégagé") || (t.contains("clair") && !t.contains("éclaircie"))
    {
        if t.contains("mainly") || t.contains("periods of sun") || t.contains("mix of sun")
            || t.contains("généralement") || t.contains("périodes de soleil") || t.contains("alternance")
            || t.contains("éclaircie")
        {
            ("dry".into(), partly.into())
        } else {
            ("dry".into(), clear.into())
        }
    } else if t.contains("cloudy") || t.contains("overcast") || t.contains("nuageux") || t.contains("couvert")
    {
        if t.contains("mostly") || t.contains("mainly cloudy")
            || t.contains("généralement") || t.contains("surtout") || t.contains("couvert")
        {
            ("dry".into(), "cloudy".into())
        } else {
            ("dry".into(), partly.into())
        }
    } else {
        ("dry".into(), partly.into())
    }
}

fn is_day_at(ts: &str, lon: f64) -> bool {
    crate::provider::is_solar_day_ts(ts, lon)
}

// ---- Citypage (cached per rounded coordinate) ----

type CitypageCache = HashMap<(i64, i64), (Instant, Value)>;
static CITYPAGE_CACHE: OnceLock<Mutex<CitypageCache>> = OnceLock::new();
const MAX_CITYPAGE_CACHE: usize = 32;

fn citypage_key(lat: f64, lon: f64) -> (i64, i64) {
    ((lat * 100.0).round() as i64, (lon * 100.0).round() as i64)
}

fn cached_citypage(key: &(i64, i64)) -> Option<Value> {
    let cell = CITYPAGE_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let map = cell.lock().unwrap_or_else(|e| e.into_inner());
    let (at, v) = map.get(key)?;
    (at.elapsed().as_secs() < 600).then(|| v.clone())
}

/// Citypage feature nearest to `lat`/`lon` (cached for 10 minutes per 0.01°
/// grid cell, at most 32 entries).
fn citypage(lat: f64, lon: f64) -> ApiResult<Value> {
    let key = citypage_key(lat, lon);
    if let Some(v) = cached_citypage(&key) {
        return Ok(v);
    }
    let cell = CITYPAGE_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    // shortcut: ECCC ignores distance ordering and the site network is sparse,
    // so ask for a small box with a high limit and widen once; upgrade to a
    // nearest-site endpoint if the collection ever gains one.
    let mut features = features_near(lat, lon, 0.5)?;
    if features.is_empty() {
        features = features_near(lat, lon, 3.0)?;
    }
    let best = nearest_feature(&features, lat, lon).ok_or("no Citypage feature nearby")?;
    {
        let mut map = cell.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= MAX_CITYPAGE_CACHE {
            map.retain(|_, (at, _)| at.elapsed().as_secs() < 600);
            if map.len() >= MAX_CITYPAGE_CACHE {
                map.clear();
            }
        }
        map.insert(key, (Instant::now(), best.clone()));
    }
    Ok(best)
}

fn features_near(lat: f64, lon: f64, radius: f64) -> ApiResult<Vec<Value>> {
    let resp: Value = get_json_url_limited(
        &format!("{BASE}/collections/citypageweather-realtime/items"),
        &[
            ("bbox", format!("{},{},{},{}", lon - radius, lat - radius, lon + radius, lat + radius)),
            ("f", "json".to_string()),
            ("lang", if eccc_fr() { "fr" } else { "en" }.to_string()),
            ("limit", "50".to_string()),
        ],
        BODY_LIMIT,
    )?;
    Ok(resp.get("features").and_then(|f| f.as_array()).cloned().unwrap_or_default())
}

/// Nearest citypage site; one without a current observation (no temperature)
/// loses against a nearby site that reports values.
fn nearest_feature(features: &[Value], lat: f64, lon: f64) -> Option<Value> {
    features.iter()
        .filter_map(|f| {
            let c = f.get("geometry")?.get("coordinates")?.as_array()?;
            let (flon, flat) = (c.first()?.as_f64()?, c.get(1)?.as_f64()?);
            let observed = f_at(f, &["properties", "currentConditions", "temperature", "value"]).is_some();
            Some(((flat - lat).powi(2) + (flon - lon).powi(2), !observed, f.clone()))
        })
        .min_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.total_cmp(&b.0)))
        .map(|(_, _, f)| f)
}

fn props(feature: &Value) -> &Value {
    feature.get("properties").unwrap_or(&Value::Null)
}

fn current_from_feature(feature: &Value, lat: f64, lon: f64) -> CurrentResponse {
    let p = props(feature);
    let cc = at(p, &["currentConditions"]).cloned().unwrap_or(Value::Null);
    // currentConditions carries no weather text; use the first hourly
    // forecast's condition (and its timestamp for day/night) for the icon.
    let hourly0 = at(p, &["hourlyForecastGroup", "hourlyForecasts"])
        .and_then(|v| v.as_array())
        .and_then(|a| a.first().cloned());
    let (condition, icon) = match &hourly0 {
        Some(h) => {
            let text = s_at(h, &["condition"]).unwrap_or_default();
            let ts = s_at(h, &["timestamp"]).unwrap_or_default();
            icon_from_text(&text, is_day_at(&ts, lon))
        }
        None => (String::new(), String::new()),
    };
    let station_name = s_at(&cc, &["station", "value"]);
    let timestamp = s_at(&cc, &["timestamp"])
        .map(|ts| crate::provider::to_local_rfc3339(&ts, ProviderId::Eccc, lat, lon))
        .unwrap_or_else(|| crate::provider::to_local_dt(Utc::now(), ProviderId::Eccc, lat, lon).to_rfc3339());
    CurrentResponse {
        weather: CurrentWeather {
            timestamp,
            source_id: None,
            icon: Some(icon).filter(|s| !s.is_empty()),
            condition: Some(condition).filter(|s| !s.is_empty()),
            temperature: f_at(&cc, &["temperature", "value"]),
            dew_point: f_at(&cc, &["dewpoint", "value"]),
            relative_humidity: f_at(&cc, &["relativeHumidity", "value"]),
            // GeoMet pressure is kPa; Regenschirm stores hPa.
            pressure_msl: f_at(&cc, &["pressure", "value"]).map(|kpa| kpa * 10.0),
            visibility: f_at(&cc, &["visibility", "value"]),
            cloud_cover: None,
            precipitation_60: None,
            sunshine_60: None,
            solar_60: None,
            wind_speed_10: f_at(&cc, &["wind", "speed", "value"]),
            // Prefer the numeric bearing; some sites only give a compass word.
            wind_direction_10: f_at(&cc, &["wind", "direction", "bearing", "value"])
                .or_else(|| s_at(&cc, &["wind", "direction", "value"]).and_then(|s| compass_deg_pub(&s))),
            wind_gust_speed_10: f_at(&cc, &["wind", "gust", "value"]),
        },
        sources: vec![WeatherSource {
            id: -1,
            station_name,
            height: None,
            distance: None,
        }],
        fallback: false,
    }
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let feature = citypage(lat, lon)?;
    Ok(current_from_feature(&feature, lat, lon))
}

fn period_temp(period: &Value, class: &str) -> Option<f64> {
    let temps = at(period, &["temperatures", "temperature"])?.as_array()?;
    temps.iter()
        .find(|t| s_at(t, &["class"]).as_deref() == Some(class))
        .and_then(|t| f_at(t, &["value"]))
}

fn period_precip_mm(period: &Value) -> Option<f64> {
    let acc = at(period, &["precipitation", "accumulation"])?;
    let entries: &[Value] = match acc {
        Value::Array(a) => a,
        other => std::slice::from_ref(other),
    };
    let mut total = 0.0;
    let mut found = false;
    for entry in entries {
        let Some(v) = f_at(entry, &["amount", "value"]).filter(|v| v.is_finite() && *v >= 0.0) else {
            continue;
        };
        let unit = s_at(entry, &["amount", "units"]).unwrap_or_default().to_lowercase();
        let mm = match unit.as_str() {
            "" | "mm" => v,
            // ECCC reports snow in cm; 10:1 snow-to-liquid gives 1 mm per cm.
            "cm" => v,
            _ => continue,
        };
        total += mm;
        found = true;
    }
    found.then_some(total)
}

fn weather_from_feature(feature: &Value, lat: f64, lon: f64) -> Vec<WeatherRecord> {
    let p = props(feature);
    let mut records: Vec<WeatherRecord> = Vec::new();
    if let Some(hours) = at(p, &["hourlyForecastGroup", "hourlyForecasts"]).and_then(|v| v.as_array()) {
        for h in hours {
            let ts = s_at(h, &["timestamp"]).unwrap_or_default();
            let text = s_at(h, &["condition"]).unwrap_or_default();
            let (condition, icon) = icon_from_text(&text, is_day_at(&ts, lon));
            records.push(WeatherRecord {
                timestamp: crate::provider::to_local_rfc3339(&ts, ProviderId::Eccc, lat, lon),
                temperature: f_at(h, &["temperature", "value"]),
                precipitation: None,
                precipitation_probability: f_at(h, &["lop", "value"]),
                relative_humidity: None,
                condition: Some(condition),
                icon: Some(icon),
                solar: None,
                sunshine: None,
                wind_speed: f_at(h, &["wind", "speed", "value"]),
                wind_direction: s_at(h, &["wind", "direction", "value"]).and_then(|s| compass_deg_pub(&s)),
                wind_gust_speed: f_at(h, &["wind", "gust", "value"]),
            });
        }
    }
    records
}

fn period_is_night(period: &Value, high: Option<f64>, low: Option<f64>) -> bool {
    let name = s_at(period, &["period", "value"])
        .filter(|s| !s.is_empty())
        .or_else(|| s_at(period, &["period", "textForecastName"]).filter(|s| !s.is_empty()));
    match name {
        Some(name) => {
            let name = name.to_lowercase();
            name.contains("night") || name.contains("nuit")
        }
        None => high.is_none() && low.is_some(),
    }
}

fn daily_from_feature(feature: &Value, lat: f64, lon: f64) -> Vec<DailyForecast> {
    let p = props(feature);
    let fg_ts = s_at(p, &["forecastGroup", "timestamp"]).unwrap_or_default();
    let base_date = crate::api::parse_ts(&fg_ts)
        .map(|t| crate::provider::to_local_dt(t.with_timezone(&Utc), ProviderId::Eccc, lat, lon).date_naive())
        .or_else(|| NaiveDate::parse_from_str(fg_ts.get(..10).unwrap_or(""), "%Y-%m-%d").ok());
    let (Some(base), Some(periods)) = (base_date,
        at(p, &["forecastGroup", "forecasts"]).and_then(|v| v.as_array())) else {
        return Vec::new();
    };
    let mut days: Vec<DailyForecast> = Vec::new();
    let mut date = base;
    for period in periods {
        let high = period_temp(period, "high");
        let low = period_temp(period, "low");
        let precip = period_precip_mm(period);
        let is_night = period_is_night(period, high, low);
        if high.is_none() && low.is_none() && precip.is_none() {
            if is_night {
                date += chrono::Duration::days(1);
            }
            continue;
        }
        let date_str = date.to_string();
        if days.last().is_none_or(|d| d.date != date_str) {
            days.push(DailyForecast {
                date: date_str,
                tmin: None,
                tmax: None,
                precipitation: None,
                precipitation_q10: None,
                precipitation_q90: None,
                sunshine_min: None,
                icon: None,
                condition: None,
            });
        }
        let day = days.last_mut().unwrap();
        let text = s_at(period, &["abbreviatedForecast", "textSummary"]).unwrap_or_default();
        if let Some(t) = high {
            day.tmax = Some(day.tmax.map_or(t, |cur| cur.max(t)));
        }
        if let Some(t) = low {
            day.tmin = Some(day.tmin.map_or(t, |cur| cur.min(t)));
        }
        if let (Some(lo), Some(hi)) = (day.tmin, day.tmax)
            && lo > hi
        {
            day.tmin = Some(hi);
            day.tmax = Some(lo);
        }
        if !is_night || day.icon.is_none() {
            let (condition, icon) = icon_from_text(&text, !is_night);
            day.condition = Some(condition);
            day.icon = Some(icon);
        }
        if let Some(mm) = precip {
            day.precipitation = Some(day.precipitation.unwrap_or(0.0) + mm);
        }
        if is_night {
            date += chrono::Duration::days(1);
        }
    }
    days
}

fn weather_response_from_feature(feature: &Value, lat: f64, lon: f64) -> WeatherResponse {
    let weather = weather_from_feature(feature, lat, lon);
    let mut daily = daily_from_feature(feature, lat, lon);
    if let Some(first) = daily.first_mut()
        && (first.tmax.is_none() || first.tmin.is_none())
    {
        let agg = crate::daily::aggregate(&weather);
        if let Some(d) = agg.iter().find(|d| d.date.to_string() == first.date) {
            if first.tmax.is_none() {
                first.tmax = d.tmax.map(|t| first.tmin.map_or(t, |lo| t.max(lo)));
            }
            if first.tmin.is_none() {
                first.tmin = d.tmin.map(|t| first.tmax.map_or(t, |hi| t.min(hi)));
            }
        }
    }
    WeatherResponse {
        weather,
        fallback: false,
        days4_10_open_meteo: false,
        daily,
        hourly_open_meteo: false,
        confidence: Vec::new(),
        confidence_open_meteo: false,
    }
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let feature = citypage(lat, lon)?;
    Ok(weather_response_from_feature(&feature, lat, lon))
}

pub fn official_uv(lat: f64, lon: f64) -> ApiResult<Option<OfficialUvReport>> {
    let feature = citypage(lat, lon)?;
    Ok(uv_from_feature(&feature, lat, lon))
}

fn uv_from_feature(feature: &Value, lat: f64, lon: f64) -> Option<OfficialUvReport> {
    let p = props(feature);
    let hours = at(p, &["hourlyForecastGroup", "hourlyForecasts"]).and_then(|v| v.as_array())?;
    // ECCC sends UTC; slice the local wall-clock date so the Canadian
    // evening does not roll over into tomorrow's UTC day.
    let local_ts = |h: &Value| s_at(h, &["timestamp"])
        .map(|ts| crate::provider::to_local_rfc3339(&ts, ProviderId::Eccc, lat, lon));
    let today_str = hours.first()
        .and_then(local_ts)
        .and_then(|t| t.get(..10).map(|s| s.to_string()));
    // ECCC has no daily UV product here: take the max hourly index per local
    // calendar date for today, tomorrow and the day after.
    let uv_on = |date: &str| -> Option<u8> {
        hours.iter()
            .filter(|h| local_ts(h).is_some_and(|t| t.starts_with(date)))
            .filter_map(|h| f_at(h, &["uv", "index", "value"]))
            .fold(None::<f64>, |a, v| Some(a.unwrap_or(0.0).max(v)))
            .map(|v| v.round() as u8)
    };
    let today = today_str?;
    let today_uv = uv_on(&today)?;
    let date = NaiveDate::parse_from_str(&today, "%Y-%m-%d").ok();
    let tomorrow = date.and_then(|d| uv_on(&(d + chrono::Duration::days(1)).to_string()));
    let dayafter = date.and_then(|d| uv_on(&(d + chrono::Duration::days(2)).to_string()));
    Some(OfficialUvReport {
        last_update: s_at(p, &["lastUpdated"]).unwrap_or_default(),
        forecast_day: today,
        station: s_at(p, &["name"]).unwrap_or_default(),
        today: today_uv,
        tomorrow,
        dayafter,
    })
}

// ---- Official Canadian AQHI (observations, forecasts fallback) ----

const AQHI_BODY_LIMIT: u64 = 2 * 1024 * 1024;
const AQHI_TTL: StdDuration = StdDuration::from_secs(15 * 60);
const AQHI_MAX_DISTANCE_KM: f64 = 150.0;

fn aqhi_bbox(lat: f64, lon: f64) -> String {
    let dlat = AQHI_MAX_DISTANCE_KM / 111.0;
    let dlon = AQHI_MAX_DISTANCE_KM / (111.0 * lat.to_radians().cos().abs().max(0.15));
    let west = (lon - dlon).clamp(-180.0, 180.0);
    let south = (lat - dlat).clamp(-90.0, 90.0);
    let east = (lon + dlon).clamp(-180.0, 180.0);
    let north = (lat + dlat).clamp(-90.0, 90.0);
    format!("{west:.3},{south:.3},{east:.3},{north:.3}")
}

fn aqhi_request(
    collection: &str,
    lat: f64,
    lon: f64,
    mut params: Vec<(&'static str, String)>,
) -> ApiResult<Value> {
    let mut all = vec![
        ("f", "json".to_string()),
        ("bbox", aqhi_bbox(lat, lon)),
    ];
    all.append(&mut params);
    let body = crate::provider::cached_get_bytes(
        &format!("{BASE}/collections/{collection}/items"),
        &all,
        AQHI_BODY_LIMIT,
        AQHI_TTL,
    )?;
    serde_json::from_slice(&body).map_err(|e| format!("parse failed: {e}"))
}

fn aqhi_station_name(p: &Value, french: bool) -> Option<String> {
    let preferred = if french { "location_name_fr" } else { "location_name_en" };
    let fallback = if french { "location_name_en" } else { "location_name_fr" };
    [preferred, fallback].iter().find_map(|key| {
        p.get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
    })
}

fn aqhi_coords(feature: &Value) -> Option<(f64, f64)> {
    let coords = feature.get("geometry")?.get("coordinates")?.as_array()?;
    let lon = coords.first()?.as_f64()?;
    let lat = coords.get(1)?.as_f64()?;
    (lat.is_finite() && lon.is_finite()).then_some((lat, lon))
}

fn aqhi_response(aqhi: f64, station_name: Option<String>) -> AirResponse {
    AirResponse {
        current: AirCurrent {
            european_aqi: Some(crate::air::aqhi_to_european_aqi(aqhi)),
            pm2_5: None,
            pm10: None,
            ozone: None,
            nitrogen_dioxide: None,
            uv_index: None,
            aqhi: Some(aqhi),
            aqhi_station: station_name,
        },
        hourly: None,
        source: Some("eccc".to_string()),
    }
}

/// Parse `aqhi-observations-realtime`: nearest station within 150 km whose
/// latest observation is at most 6 hours old.
pub fn parse_aqhi_observations(
    val: &Value,
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
    french: bool,
) -> Option<AirResponse> {
    let features = val.get("features")?.as_array()?;
    let mut best: Option<(f64, f64, Option<String>)> = None;
    for feature in features {
        let p = props(feature);
        if p.get("latest").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let Some(aqhi) = p
            .get("aqhi")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.0)
        else {
            continue;
        };
        let Some(observed) = p
            .get("observation_datetime")
            .and_then(Value::as_str)
            .and_then(crate::api::parse_ts)
            .map(|ts| ts.with_timezone(&Utc))
        else {
            continue;
        };
        if now.signed_duration_since(observed).num_seconds() > 6 * 3600 {
            continue;
        }
        let Some((flat, flon)) = aqhi_coords(feature) else { continue };
        let distance = distance_km(lat, lon, flat, flon);
        if distance <= AQHI_MAX_DISTANCE_KM
            && best.as_ref().is_none_or(|(closest, _, _)| distance < *closest)
        {
            best = Some((distance, aqhi, aqhi_station_name(p, french)));
        }
    }
    best.map(|(_, aqhi, station)| aqhi_response(aqhi, station))
}

/// Parse `aqhi-forecasts-realtime`: nearest station within 150 km, using the
/// forecast timestamp closest to `now` within +/- 12 hours.
pub fn parse_aqhi_forecasts(
    val: &Value,
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
    french: bool,
) -> Option<AirResponse> {
    let features = val.get("features")?.as_array()?;
    let mut best: Option<(f64, i64, f64, Option<String>)> = None;
    for feature in features {
        let p = props(feature);
        let Some(aqhi) = p
            .get("aqhi")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.0)
        else {
            continue;
        };
        let Some(forecast) = p
            .get("forecast_datetime")
            .and_then(Value::as_str)
            .and_then(crate::api::parse_ts)
            .map(|ts| ts.with_timezone(&Utc))
        else {
            continue;
        };
        let delta = now.signed_duration_since(forecast).num_seconds().abs();
        if delta > 12 * 3600 {
            continue;
        }
        let Some((flat, flon)) = aqhi_coords(feature) else { continue };
        let distance = distance_km(lat, lon, flat, flon);
        if distance > AQHI_MAX_DISTANCE_KM {
            continue;
        }
        let better = match &best {
            None => true,
            Some((closest, closest_delta, _, _)) => {
                distance < *closest || (distance == *closest && delta < *closest_delta)
            }
        };
        if better {
            best = Some((distance, delta, aqhi, aqhi_station_name(p, french)));
        }
    }
    best.map(|(_, _, aqhi, station)| aqhi_response(aqhi, station))
}

pub fn air_quality(lat: f64, lon: f64) -> ApiResult<AirResponse> {
    let now = Utc::now();
    let fr = eccc_fr();
    let observations = aqhi_request(
        "aqhi-observations-realtime",
        lat,
        lon,
        vec![("latest", "true".to_string()), ("limit", "50".to_string())],
    );
    if let Ok(val) = observations
        && let Some(resp) = parse_aqhi_observations(&val, lat, lon, now, fr)
    {
        return Ok(resp);
    }
    let val = aqhi_request(
        "aqhi-forecasts-realtime",
        lat,
        lon,
        vec![
            ("sortby", "-publication_datetime".to_string()),
            ("limit", "40".to_string()),
        ],
    )?;
    parse_aqhi_forecasts(&val, lat, lon, now, fr)
        .ok_or_else(|| "no AQHI station within 150 km".to_string())
}

pub fn report(lat: f64, lon: f64) -> ApiResult<Option<TextReport>> {
    let feature = citypage(lat, lon)?;
    let p = props(&feature);
    let Some(periods) = at(p, &["forecastGroup", "forecasts"]).and_then(|v| v.as_array()) else {
        return Ok(None);
    };
    let texts: Vec<String> = periods.iter()
        .filter_map(|per| s_at(per, &["textSummary"]))
        .collect();
    if texts.is_empty() {
        return Ok(None);
    }
    let forecasts: Vec<ReportForecast> = periods.iter()
        .filter_map(|per| {
            let title = s_at(per, &["period", "textForecastName"]).unwrap_or_default();
            let text = s_at(per, &["cloudPrecip"]).or_else(|| s_at(per, &["textSummary"]))?;
            Some(ReportForecast { title, text })
        })
        .collect();
    Ok(Some(TextReport {
        region: s_at(p, &["region"]).unwrap_or_default(),
        area_name: s_at(p, &["name"]).unwrap_or_default(),
        office: "Environment and Climate Change Canada".to_string(),
        issued: s_at(p, &["forecastGroup", "timestamp"])
            .map(|ts| crate::provider::to_local_rfc3339(&ts, ProviderId::Eccc, lat, lon))
            .unwrap_or_default(),
        headline: texts.first().cloned().unwrap_or_default(),
        synoptic: texts.join("\n\n"),
        warn_short: String::new(),
        warn_medium: String::new(),
        forecasts,
    }))
}

// ---- alerts ----

fn fetch_alert_features(lat: f64, lon: f64) -> ApiResult<Vec<Value>> {
    let body = crate::provider::cached_get_bytes(
        &format!("{BASE}/collections/weather-alerts/items"),
        &[
            ("bbox", format!("{},{},{},{}", lon - 2.0, lat - 2.0, lon + 2.0, lat + 2.0)),
            ("f", "json".to_string()),
            ("lang", if eccc_fr() { "fr" } else { "en" }.to_string()),
            ("limit", "50".to_string()),
        ],
        BODY_LIMIT,
        std::time::Duration::from_secs(60),
    )?;
    let resp: Value = serde_json::from_slice(&body)
        .map_err(|e| format!("parse failed: {e}"))?;
    Ok(resp.get("features").and_then(|f| f.as_array()).cloned().unwrap_or_default())
}

/// True when an active (not expired) ECCC flood/inondation alert polygon
/// covers the point.
fn features_have_active_flood_alert(
    features: &[Value],
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> bool {
    features.iter().any(|feature| {
        let polys = crate::warning_map::geojson_polygons(feature);
        if polys.is_empty() || !crate::warning_map::point_in_polys(lat, lon, &polys) {
            return false;
        }
        let p = props(feature);
        if let Some(expires) = p.get("expiration_datetime").and_then(Value::as_str)
            && let Some(ts) = crate::api::parse_ts(expires)
            && ts.with_timezone(&Utc) <= now
        {
            return false;
        }
        [
            "alert_name_en",
            "alert_short_name_en",
            "alert_name_fr",
            "alert_short_name_fr",
        ]
        .iter()
        .filter_map(|key| p.get(*key).and_then(Value::as_str))
        .any(|name| {
            let lower = name.to_ascii_lowercase();
            lower.contains("flood") || lower.contains("inondation")
        })
    })
}

pub(crate) fn has_active_flood_alert(lat: f64, lon: f64) -> ApiResult<bool> {
    let features = fetch_alert_features(lat, lon)?;
    Ok(features_have_active_flood_alert(&features, lat, lon, Utc::now()))
}

/// Map ECCC risk colours (red/orange/yellow) to Regenschirm severities; if
/// the colour is missing, fall back to warning/watch wording.
fn alert_severity(props: &Value) -> &'static str {
    match props.get("risk_colour_en").and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "red" => "severe",
        "orange" => "moderate",
        "yellow" => "minor",
        _ => match props.get("alert_type").and_then(|v| v.as_str()).unwrap_or("") {
            "warning" => "severe",
            "watch" => "moderate",
            _ => "minor",
        },
    }
}

fn alert_from_feature_lang(f: &Value, lat: f64, lon: f64, fr: bool) -> Option<crate::api::Alert> {
    let p = props(f);
    let get_str = |k: &str| p.get(k).and_then(|v| v.as_str()).map(|s| s.to_string());
    // Without a provider id two alerts collapse into one notification key.
    let fid = get_str("feature_id").filter(|s| !s.is_empty())?;
    Some(crate::api::Alert {
        id: crate::provider::fnv1a_id(&fid),
        severity: Some(alert_severity(p).to_string()),
        onset: get_str("publication_datetime")
            .map(|ts| crate::provider::to_local_rfc3339(&ts, ProviderId::Eccc, lat, lon))
            .unwrap_or_default(),
        expires: get_str("expiration_datetime")
            .map(|ts| crate::provider::to_local_rfc3339(&ts, ProviderId::Eccc, lat, lon)),
        event_de: None,
        event_en: localized_field(p, "alert_name", fr),
        headline_de: None,
        headline_en: localized_field(p, "alert_short_name", fr)
            .or_else(|| localized_field(p, "alert_name", fr)),
        description_de: None,
        description_en: localized_field(p, "alert_text", fr),
        instruction_de: None,
        instruction_en: None,
        source: crate::api::AlertSource::Dwd,
        is_civil: Some(false),
        alert_source_label: Some("ECCC".to_string()),
        external_id: Some(fid),
        area_desc: localized_field(p, "feature_name", fr),
        sender_name: Some("Environment Canada".to_string()),
        url: None,
        is_cancel: false,
        scope: crate::api::WarningScope::Commune,
    })
}

fn alert_from_feature(f: &Value, lat: f64, lon: f64) -> Option<crate::api::Alert> {
    alert_from_feature_lang(f, lat, lon, eccc_fr())
}

fn alerts_from_features(features: &[Value], lat: f64, lon: f64) -> Vec<crate::api::Alert> {
    let mut out = Vec::new();
    for f in features {
        let polys = crate::warning_map::geojson_polygons(f);
        // No polygon means no verifiable area; showing such an alert would
        // leak it to every Canadian location fetched from the ±2° box.
        if polys.is_empty() || !crate::warning_map::point_in_polys(lat, lon, &polys) {
            continue;
        }
        out.extend(alert_from_feature(f, lat, lon));
    }
    out
}

pub fn alerts(lat: f64, lon: f64) -> ApiResult<crate::api::AlertsResponse> {
    let features = fetch_alert_features(lat, lon)?;
    Ok(crate::api::AlertsResponse {
        alerts: alerts_from_features(&features, lat, lon),
        location: None,
        civil_failed: false,
        civil_fetched_at: None,
    })
}

fn warning_map_from_features(features: &[Value], lat: f64, lon: f64, fr: bool) -> WarningMap {
    let mut areas = Vec::new();
    for f in features {
        let polys = crate::warning_map::geojson_polygons(f);
        if polys.is_empty() {
            continue;
        }
        let p = props(f);
        let get_str = |k: &str| p.get(k).and_then(|v| v.as_str()).map(|s| s.to_string());
        let severity = alert_severity(p);
        let (r, g, b) = crate::alerts::severity_color(Some(severity));
        areas.push(WarningArea {
            event: localized_field(p, "alert_name", fr).unwrap_or_default(),
            severity: severity.to_string(),
            color: (r, g, b),
            headline: localized_field(p, "alert_short_name", fr).unwrap_or_default(),
            description: localized_field(p, "alert_text", fr).unwrap_or_default(),
            instruction: None,
            onset: None,
            expires: get_str("expiration_datetime")
                .map(|ts| crate::provider::to_local_rfc3339(&ts, ProviderId::Eccc, lat, lon)),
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
    WarningMap { areas }
}

pub fn warning_map(lat: f64, lon: f64) -> ApiResult<WarningMap> {
    let features = fetch_alert_features(lat, lon)?;
    Ok(warning_map_from_features(&features, lat, lon, eccc_fr()))
}

// ---- climate-daily history ----

pub fn history_day(lat: f64, lon: f64, date: &str) -> ApiResult<Option<WeatherResponse>> {
    let resp: Value = get_json_url_limited(
        &format!("{BASE}/collections/climate-daily/items"),
        &[
            ("bbox", format!("{},{},{},{}", lon - 0.5, lat - 0.5, lon + 0.5, lat + 0.5)),
            ("datetime", format!("{date}T00:00:00Z")),
            ("f", "json".to_string()),
            ("limit", "100".to_string()),
        ],
        BODY_LIMIT,
    )?;
    let features = resp.get("features").and_then(|f| f.as_array()).cloned().unwrap_or_default();
    // Climate features are station-day rows; pick the nearest station that
    // reports a mean temperature, then synthesise 03:00/12:00/15:00 local
    // records for the daily aggregator.
    let mut best: Option<(f64, Value)> = None;
    for f in &features {
        let p = props(f);
        let mean = p.get("MEAN_TEMPERATURE").and_then(|v| v.as_f64());
        if mean.is_none() {
            continue;
        }
        let Some(coords) = f.get("geometry").and_then(|g| g.get("coordinates")).and_then(|c| c.as_array()) else {
            continue;
        };
        let (slon, slat) = (coords.first().and_then(|v| v.as_f64()).unwrap_or(lon),
                             coords.get(1).and_then(|v| v.as_f64()).unwrap_or(lat));
        let d = distance_km(lat, lon, slat, slon);
        if best.as_ref().is_none_or(|(bd, _)| d < *bd) {
            best = Some((d, f.clone()));
        }
    }
    let Some((_, feature)) = best else { return Ok(None) };
    let p = props(&feature);
    let num = |k: &str| p.get(k).and_then(|v| v.as_f64());
    let off = crate::provider::local_date_offset(ProviderId::Eccc, lat, lon, date);
    let rec = |hour: u32, temp: Option<f64>, precip: Option<f64>| WeatherRecord {
        timestamp: crate::provider::local_stamp(date, hour, off),
        temperature: temp,
        precipitation: precip,
        precipitation_probability: None,
        relative_humidity: None,
        condition: None,
        icon: None,
        solar: None,
        sunshine: None,
        wind_speed: None,
        wind_direction: None,
        wind_gust_speed: None,
    };
    Ok(Some(WeatherResponse {
        weather: vec![
            rec(3, num("MIN_TEMPERATURE"), None),
            rec(12, num("MEAN_TEMPERATURE"), None),
            rec(15, num("MAX_TEMPERATURE"), num("TOTAL_PRECIPITATION")),
        ],
        fallback: false,
        days4_10_open_meteo: false, daily: Vec::new(), hourly_open_meteo: false, confidence: Vec::new(), confidence_open_meteo: false,
    }))
}

// ---- GeoMet-WMS radar (past composite + extrapolation) ----

const RADAR_RAIN_PAST: &str = "RADAR_1KM_RRAI";
const RADAR_RAIN_EXTRAP: &str = "Radar_1km_RainPrecipRate-Extrapolation";
const RADAR_SNOW_PAST: &str = "RADAR_1KM_RSNO";
const RADAR_SNOW_EXTRAP: &str = "Radar_1km_SnowPrecipRate-Extrapolation";

/// Current temperature from a Citypage feature, falling back to the first
/// hourly forecast when `currentConditions` has no temperature.
fn feature_temp_c(feature: &Value) -> Option<f64> {
    let p = props(feature);
    f_at(p, &["currentConditions", "temperature", "value"]).or_else(|| {
        at(p, &["hourlyForecastGroup", "hourlyForecasts"])
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|h| f_at(h, &["temperature", "value"]))
    })
}

fn radar_layers(temp_c: Option<f64>) -> (&'static str, &'static str) {
    if temp_c.is_some_and(|t| t < 1.0) {
        (RADAR_SNOW_PAST, RADAR_SNOW_EXTRAP)
    } else {
        (RADAR_RAIN_PAST, RADAR_RAIN_EXTRAP)
    }
}

type RadarTempFailures = HashMap<(i64, i64), Instant>;
static RADAR_TEMP_FAILURES: OnceLock<Mutex<RadarTempFailures>> = OnceLock::new();
const RADAR_TEMP_TIMEOUT: StdDuration = StdDuration::from_secs(4);
const RADAR_TEMP_FAILURE_BACKOFF: StdDuration = StdDuration::from_secs(60);

fn tight_deadline(now: Instant, outer: Option<Instant>) -> Instant {
    let cap = now + RADAR_TEMP_TIMEOUT;
    outer.map_or(cap, |outer| outer.min(cap))
}

fn radar_layers_with_state(
    key: (i64, i64),
    now: Instant,
    failures: &Mutex<RadarTempFailures>,
    cached: Option<Value>,
    fetch: impl FnOnce() -> ApiResult<Value>,
) -> (&'static str, &'static str) {
    if let Some(v) = cached {
        return radar_layers(feature_temp_c(&v));
    }
    {
        let map = failures.lock().unwrap_or_else(|e| e.into_inner());
        if map.get(&key).is_some_and(|at| {
            now.saturating_duration_since(*at) < RADAR_TEMP_FAILURE_BACKOFF
        }) {
            return radar_layers(None);
        }
    }
    match fetch() {
        Ok(v) => {
            failures.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
            radar_layers(feature_temp_c(&v))
        }
        Err(_) => {
            let mut map = failures.lock().unwrap_or_else(|e| e.into_inner());
            if map.len() >= MAX_CITYPAGE_CACHE {
                map.retain(|_, at| {
                    now.saturating_duration_since(*at) < RADAR_TEMP_FAILURE_BACKOFF
                });
                if map.len() >= MAX_CITYPAGE_CACHE {
                    map.clear();
                }
            }
            map.insert(key, now);
            radar_layers(None)
        }
    }
}

/// Pick snow or rain radar layers from the cached Citypage temperature; a
/// failed lookup always falls back to rain.
fn radar_layers_for(lat: f64, lon: f64) -> (&'static str, &'static str) {
    let key = citypage_key(lat, lon);
    let cached = cached_citypage(&key);
    let failures = RADAR_TEMP_FAILURES.get_or_init(|| Mutex::new(HashMap::new()));
    radar_layers_with_state(key, Instant::now(), failures, cached, || {
        let deadline = tight_deadline(Instant::now(), crate::api::http_deadline());
        crate::api::with_http_deadline_at(Some(deadline), || citypage(lat, lon))
    })
}

fn wms_url(layer: &str, bbox: (f64, f64, f64, f64), time: DateTime<Utc>) -> String {
    format!(
        "https://geo.weather.gc.ca/geomet?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS={layer}&FORMAT=image/png&TRANSPARENT=true&CRS=EPSG:3857&BBOX={},{},{},{}&WIDTH=512&HEIGHT=512&TIME={}",
        bbox.0, bbox.1, bbox.2, bbox.3,
        time.format("%Y-%m-%dT%H:%M:%SZ")
    )
}

pub fn radar_frames(lat: f64, lon: f64, coverage: &str) -> ApiResult<RadarFrames> {
    radar_frames_limited(lat, lon, coverage, Utc::now(), None)
}

pub(crate) fn widget_radar_frames(
    lat: f64,
    lon: f64,
    coverage: &str,
    now: DateTime<Utc>,
    request: WidgetRadarRequest,
) -> ApiResult<RadarFrames> {
    radar_frames_limited(lat, lon, coverage, now, Some(request))
}

fn radar_frames_limited(
    lat: f64,
    lon: f64,
    coverage: &str,
    now: DateTime<Utc>,
    widget: Option<WidgetRadarRequest>,
) -> ApiResult<RadarFrames> {
    // ECCC composites update every 6 minutes; fetch 20 past frames (2 h) and
    // 10 extrapolated frames (1 h) in local timestamps.
    let floor6 = now - Duration::minutes(now.minute() as i64 % 6) - Duration::seconds(now.second() as i64);
    let (past_layer, extrap_layer) = radar_layers_for(lat, lon);
    let mut jobs: Vec<(DateTime<Utc>, &'static str)> = Vec::new();
    for i in (0..20).rev() {
        jobs.push((floor6 - Duration::minutes(6 * i), past_layer));
    }
    for i in 1..=10 {
        jobs.push((floor6 + Duration::minutes(6 * i), extrap_layer));
    }
    if widget.is_some() {
        let timestamps: Vec<String> = jobs.iter()
            .map(|(t, _)| crate::provider::to_local_rfc3339(&t.to_rfc3339(), ProviderId::Eccc, lat, lon))
            .collect();
        jobs = limit_radar_frames(jobs, &timestamps, now, widget, WIDGET_FALLBACK_6_10MIN);
    }
    let frames = fetch_frames(lat, lon, coverage, &jobs);
    if frames.is_empty() {
        return Err("ECCC radar unavailable".into());
    }
    let has_forecast = frames.iter().any(|(ts, _)| {
        crate::api::parse_ts(ts).is_some_and(|t| t.with_timezone(&Utc) > floor6)
    });
    Ok(RadarFrames { frames, has_forecast, quota: None })
}

/// Rain within the next hour from the radar's extrapolated frames.
///
/// Only the current three frames plus the ten extrapolated ones are fetched;
/// a foreground map fetch shares the overlapping bodies through the
/// short-lived response cache.
pub fn rain_nowcast(
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
    coverage: &str,
) -> ApiResult<Option<Nowcast>> {
    let floor6 = now - Duration::minutes(now.minute() as i64 % 6) - Duration::seconds(now.second() as i64);
    let (past_layer, extrap_layer) = radar_layers_for(lat, lon);
    let mut jobs: Vec<(DateTime<Utc>, &'static str)> = Vec::new();
    for i in (0..3).rev() {
        jobs.push((floor6 - Duration::minutes(6 * i), past_layer));
    }
    for i in 1..=10 {
        jobs.push((floor6 + Duration::minutes(6 * i), extrap_layer));
    }
    let frames = fetch_frames(lat, lon, coverage, &jobs);
    if frames.is_empty() {
        return Err("ECCC radar unavailable".into());
    }
    Ok(nowcast_from_frames(&frames, lat, lon, now))
}

fn fetch_frames(
    lat: f64,
    lon: f64,
    coverage: &str,
    jobs: &[(DateTime<Utc>, &'static str)],
) -> Vec<(String, RadarFrameData)> {
    let radius = crate::settings::radar_radius_m(coverage) as f64;
    let (min_x, min_y, max_x, max_y, north, south, west, east) =
        crate::provider::wms_mercator_box(lat, lon, radius);
    let bbox = (min_x, min_y, max_x, max_y);
    crate::provider::map_ordered(jobs, 6, |(t, layer)| {
        let url = wms_url(layer, bbox, *t);
        // GeoMet returns a 200 text/xml ServiceException when a layer is
        // unavailable; only pass and cache real PNGs.
        let bytes = crate::provider::cached_get_bytes_if(
            &url, &[], 4 * 1024 * 1024, std::time::Duration::from_secs(300),
            |b| b.starts_with(b"\x89PNG\r\n\x1a\n"),
        ).ok()??;
        Some((crate::provider::to_local_rfc3339(
            &t.to_rfc3339(), ProviderId::Eccc, lat, lon,
        ), RadarFrameData::Png {
            bytes, north, south, west, east, dim: true,
        }))
    }).into_iter().flatten().collect()
}

/// Convert each radar PNG frame to a wet/dry sample (10/0 in the shared
/// classifier's units) at the requested point and run the shared nowcast
/// logic over the 6-minute cadence.
fn nowcast_from_frames(
    frames: &[(String, RadarFrameData)],
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> Option<Nowcast> {
    let mut samples: Vec<(DateTime<FixedOffset>, i16)> = frames.iter().filter_map(|(ts, data)| {
        let ts = crate::api::parse_ts(ts)?;
        let RadarFrameData::Png { bytes, north, south, west, east, dim } = data else { return None };
        let img = crate::radar::overlay_from_png(bytes, *north, *south, *west, *east, *dim)?;
        let wet = crate::radar::overlay_is_wet(&img, lat, lon)?;
        Some((ts, if wet { 10 } else { 0 }))
    }).collect();
    if samples.is_empty() {
        return None;
    }
    samples.sort_by_key(|(ts, _)| *ts);
    // The extrapolation covers one hour only; the shared "dry for two hours"
    // wording would overstate it, so dry weather keeps the line hidden.
    match crate::radar::nowcast_from_samples(samples, now) {
        Some(Nowcast::Raining { ends_at }) => Some(Nowcast::Raining { ends_at }),
        Some(Nowcast::Starting { starts_in_min, ends_at }) => Some(Nowcast::Starting { starts_in_min, ends_at }),
        Some(Nowcast::Dry) | None => None,
    }
}

type SwobStationsCache = Option<(Instant, Vec<crate::stations::StationMarker>)>;
static SWOB_STATIONS: OnceLock<Mutex<SwobStationsCache>> = OnceLock::new();

fn parse_swob_stations(resp: &Value) -> Vec<crate::stations::StationMarker> {
    resp.get("features")
        .and_then(|f| f.as_array())
        .into_iter()
        .flatten()
        .filter_map(|f| {
            let p = f.get("properties")?;
            let coords = f.get("geometry")?.get("coordinates")?.as_array()?;
            let lon = coords.first()?.as_f64()?;
            let lat = coords.get(1)?.as_f64()?;
            if !lat.is_finite() || !lon.is_finite() {
                return None;
            }
            let name = p.get("name").and_then(|v| v.as_str())?.trim();
            if name.is_empty() {
                return None;
            }
            let id = p
                .get("msc_id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| p.get("iata_id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()))
                .unwrap_or(name);
            Some(crate::stations::StationMarker {
                id: format!("eccc:{id}"),
                name: name.to_string(),
                lat,
                lon,
                elevation_m: coords.get(2).and_then(|v| v.as_f64()).filter(|h| h.is_finite()),
            })
        })
        .collect()
}

/// SWOB station network markers, cached in-process for 24 h.
pub fn station_markers_in_bbox(_north: f64, _south: f64, _west: f64, _east: f64) -> ApiResult<Vec<crate::stations::StationMarker>> {
    let cell = SWOB_STATIONS.get_or_init(|| Mutex::new(None));
    if let Some((at, stations)) = cell.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && at.elapsed().as_secs() < 24 * 3600 {
            return Ok(stations.clone());
        }
    let resp: Value = get_json_url_limited(
        &format!("{BASE}/collections/swob-stations/items"),
        &[("f", "json".to_string()), ("limit", "10000".to_string())],
        BODY_LIMIT,
    )?;
    let stations = parse_swob_stations(&resp);
    if stations.is_empty() {
        return Err("ECCC SWOB station list is empty".to_string());
    }
    *cell.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), stations.clone()));
    Ok(stations)
}

// ---- NRCan CWFIS forest fire danger (zipped shapefile) ----

// shortcut: uses static 43 KB fdr_current.zip shapefile because cwfis.cfs.nrcan.gc.ca/geoserver returned 502; upgrade if NRCan restores a point WFS/WMS endpoint.
const CWFIS_ZIP_URL: &str = "https://cwfis.cfs.nrcan.gc.ca/downloads/fire_danger/fdr_current.zip";
const CWFIS_BODY_LIMIT: u64 = 4 * 1024 * 1024;
const CWFIS_UNZIPPED_LIMIT: usize = 4 * 1024 * 1024;
const CWFIS_HOTSPOTS_BASE: &str = "https://cwfis.cfs.nrcan.gc.ca/downloads/hotspots";
const CWFIS_HOTSPOTS_TTL: StdDuration = StdDuration::from_secs(3 * 60 * 60);

// shortcut: CWFIS/CWFIF GeoServer WMS/WFS returns 502/403, so use NRCan's daily hotspot CSVs instead; upgrade if a point WFS endpoint returns.
fn fetch_cwfis_hotspots(today: NaiveDate) -> ApiResult<String> {
    let mut last_err = None;
    for date in [today, today - Duration::days(1)] {
        let url = format!("{CWFIS_HOTSPOTS_BASE}/{}.csv", date.format("%Y%m%d"));
        match super::http_cache::cached_get_bytes_optional(
            &url,
            &[],
            CWFIS_BODY_LIMIT,
            CWFIS_HOTSPOTS_TTL,
        ) {
            Ok(Some(bytes)) if !bytes.is_empty() => {
                return Ok(String::from_utf8_lossy(&bytes).into_owned());
            }
            Ok(_) => {}
            Err(error) => last_err = Some(error),
        }
    }
    Err(last_err.unwrap_or_else(|| "no CWFIS hotspot CSV available".to_string()))
}

/// Count today's CWFIS active wildfire hotspots within `radius_km` of the point.
pub fn parse_cwfis_hotspots(
    csv: &str,
    lat: f64,
    lon: f64,
    radius_km: f64,
) -> Option<NearbyWildfires> {
    let mut count = 0u32;
    let mut nearest = f64::INFINITY;
    for line in csv.lines() {
        let mut cols = line.trim().split(',');
        let (Some(lat_col), Some(lon_col)) = (cols.next(), cols.next()) else {
            continue;
        };
        let (Ok(flat), Ok(flon)) = (lat_col.trim().parse::<f64>(), lon_col.trim().parse::<f64>())
        else {
            continue;
        };
        if !flat.is_finite()
            || !flon.is_finite()
            || !(-90.0..=90.0).contains(&flat)
            || !(-180.0..=180.0).contains(&flon)
        {
            continue;
        }
        let distance = distance_km(lat, lon, flat, flon);
        if distance.is_finite() && distance <= radius_km {
            count += 1;
            nearest = nearest.min(distance);
        }
    }
    (count > 0).then_some(NearbyWildfires {
        count,
        nearest_km: nearest,
        radius_km: radius_km.round() as u32,
    })
}

fn fetch_cwfis_zip() -> ApiResult<Vec<u8>> {
    crate::provider::cached_get_bytes_if(
        CWFIS_ZIP_URL,
        &[],
        CWFIS_BODY_LIMIT,
        StdDuration::from_secs(60 * 60),
        |b| b.starts_with(b"PK"),
    )?
    .ok_or_else(|| "CWFIS response is not a ZIP archive".into())
}

struct CwfisZip {
    file_date: NaiveDate,
    shp: Vec<u8>,
    dbf: Vec<u8>,
}

struct ZipEntry {
    name: String,
    method: u16,
    comp_size: usize,
    local_offset: usize,
}

fn parse_zip_entries(zip: &[u8]) -> ApiResult<Vec<ZipEntry>> {
    if zip.len() < 22 {
        return Err("ZIP truncated".into());
    }
    let search_start = zip.len().saturating_sub(65_557);
    let rel = zip[search_start..]
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .ok_or("ZIP has no end-of-central-directory")?;
    let eocd = search_start + rel;
    if eocd + 22 > zip.len() {
        return Err("ZIP EOCD truncated".into());
    }
    let count = u16::from_le_bytes(zip[eocd + 10..eocd + 12].try_into().expect("slice")) as usize;
    let cd_size =
        u32::from_le_bytes(zip[eocd + 12..eocd + 16].try_into().expect("slice")) as usize;
    let cd_offset =
        u32::from_le_bytes(zip[eocd + 16..eocd + 20].try_into().expect("slice")) as usize;
    cd_offset
        .checked_add(cd_size)
        .filter(|&end| end <= zip.len())
        .ok_or("ZIP central directory out of bounds")?;
    let mut entries = Vec::with_capacity(count.min(64));
    let mut pos = cd_offset;
    for _ in 0..count {
        if pos.checked_add(46).is_none_or(|end| end > zip.len()) {
            return Err("ZIP central directory truncated".into());
        }
        if &zip[pos..pos + 4] != b"PK\x01\x02" {
            return Err("ZIP central directory entry invalid".into());
        }
        let method = u16::from_le_bytes(zip[pos + 10..pos + 12].try_into().expect("slice"));
        let comp_size =
            u32::from_le_bytes(zip[pos + 20..pos + 24].try_into().expect("slice")) as usize;
        let name_len =
            u16::from_le_bytes(zip[pos + 28..pos + 30].try_into().expect("slice")) as usize;
        let extra_len =
            u16::from_le_bytes(zip[pos + 30..pos + 32].try_into().expect("slice")) as usize;
        let comment_len =
            u16::from_le_bytes(zip[pos + 32..pos + 34].try_into().expect("slice")) as usize;
        let local_offset =
            u32::from_le_bytes(zip[pos + 42..pos + 46].try_into().expect("slice")) as usize;
        let name_start = pos + 46;
        let name_end = name_start
            .checked_add(name_len)
            .filter(|&end| end <= zip.len())
            .ok_or("ZIP entry name truncated")?;
        let entry_end = name_end
            .checked_add(extra_len)
            .and_then(|end| end.checked_add(comment_len))
            .filter(|&end| end <= zip.len())
            .ok_or("ZIP central directory entry truncated")?;
        entries.push(ZipEntry {
            name: String::from_utf8_lossy(&zip[name_start..name_end]).into_owned(),
            method,
            comp_size,
            local_offset,
        });
        pos = entry_end;
    }
    Ok(entries)
}

fn extract_zip_member(zip: &[u8], entry: &ZipEntry) -> ApiResult<Vec<u8>> {
    let header = entry.local_offset;
    if header.checked_add(30).is_none_or(|end| end > zip.len()) {
        return Err("ZIP local header truncated".into());
    }
    if &zip[header..header + 4] != b"PK\x03\x04" {
        return Err("ZIP local header invalid".into());
    }
    let name_len =
        u16::from_le_bytes(zip[header + 26..header + 28].try_into().expect("slice")) as usize;
    let extra_len =
        u16::from_le_bytes(zip[header + 28..header + 30].try_into().expect("slice")) as usize;
    let data_start = header
        .checked_add(30)
        .and_then(|pos| pos.checked_add(name_len))
        .and_then(|pos| pos.checked_add(extra_len))
        .filter(|&end| end <= zip.len())
        .ok_or("ZIP local header out of bounds")?;
    let data_end = data_start
        .checked_add(entry.comp_size)
        .filter(|&end| end <= zip.len())
        .ok_or("ZIP member data out of bounds")?;
    let raw = &zip[data_start..data_end];
    match entry.method {
        0 => {
            if raw.len() > CWFIS_UNZIPPED_LIMIT {
                return Err("ZIP member exceeds size limit".into());
            }
            Ok(raw.to_vec())
        }
        8 => {
            let mut out = Vec::new();
            flate2::read::DeflateDecoder::new(raw)
                .take(CWFIS_UNZIPPED_LIMIT as u64 + 1)
                .read_to_end(&mut out)
                .map_err(|e| format!("ZIP deflate: {e}"))?;
            if out.len() > CWFIS_UNZIPPED_LIMIT {
                return Err("ZIP member exceeds size limit".into());
            }
            Ok(out)
        }
        method => Err(format!("unsupported ZIP compression method {method}")),
    }
}

fn cwfis_date_from_name(name: &str) -> Option<NaiveDate> {
    let stem = name.rsplit('/').next().unwrap_or(name);
    stem.split(|c: char| !c.is_ascii_alphanumeric())
        .find(|token| token.len() == 8 && token.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|token| NaiveDate::parse_from_str(token, "%Y%m%d").ok())
}

fn parse_cwfis_zip_members(zip: &[u8]) -> ApiResult<CwfisZip> {
    let entries = parse_zip_entries(zip)?;
    let shp_entry = entries
        .iter()
        .find(|entry| entry.name.to_ascii_lowercase().ends_with(".shp"))
        .ok_or("CWFIS ZIP has no .shp member")?;
    let dbf_entry = entries
        .iter()
        .find(|entry| entry.name.to_ascii_lowercase().ends_with(".dbf"))
        .ok_or("CWFIS ZIP has no .dbf member")?;
    let file_date =
        cwfis_date_from_name(&shp_entry.name).ok_or("CWFIS shapefile name has no date")?;
    Ok(CwfisZip {
        file_date,
        shp: extract_zip_member(zip, shp_entry)?,
        dbf: extract_zip_member(zip, dbf_entry)?,
    })
}

fn parse_dbf_gridcodes(dbf: &[u8]) -> ApiResult<Vec<Option<u8>>> {
    if dbf.len() < 32 {
        return Err("DBF header truncated".into());
    }
    let nrec = u32::from_le_bytes(dbf[4..8].try_into().expect("slice")) as usize;
    let hlen = u16::from_le_bytes(dbf[8..10].try_into().expect("slice")) as usize;
    let rlen = u16::from_le_bytes(dbf[10..12].try_into().expect("slice")) as usize;
    if hlen < 33 || hlen > dbf.len() || rlen == 0 {
        return Err("DBF header invalid".into());
    }
    nrec.checked_mul(rlen)
        .and_then(|size| hlen.checked_add(size))
        .filter(|&end| end <= dbf.len())
        .ok_or("DBF records truncated")?;
    let mut field_off = 1usize;
    let mut grid: Option<(usize, usize)> = None;
    let mut pos = 32usize;
    loop {
        if pos >= hlen {
            return Err("DBF field descriptors unterminated".into());
        }
        if dbf[pos] == 0x0D {
            break;
        }
        if pos + 32 > hlen {
            return Err("DBF field descriptor truncated".into());
        }
        let desc = &dbf[pos..pos + 32];
        let name_end = desc[..11].iter().position(|&b| b == 0).unwrap_or(11);
        let name = String::from_utf8_lossy(&desc[..name_end]);
        let len = desc[16] as usize;
        if name.eq_ignore_ascii_case("GRIDCODE") {
            grid = Some((field_off, len));
        }
        field_off = field_off.checked_add(len).ok_or("DBF record size overflow")?;
        pos += 32;
    }
    let (off, len) = grid.ok_or("DBF has no GRIDCODE field")?;
    if len == 0 || off.checked_add(len).is_none_or(|end| end > rlen) {
        return Err("DBF GRIDCODE field out of bounds".into());
    }
    let mut out = Vec::with_capacity(nrec);
    for i in 0..nrec {
        let start = hlen + i * rlen;
        let rec = &dbf[start..start + rlen];
        if rec.first() == Some(&b'*') {
            out.push(None);
            continue;
        }
        let field = &rec[off..off + len];
        let text = String::from_utf8_lossy(field);
        out.push(
            text.trim_matches(|c: char| c.is_whitespace() || c == '\0')
                .parse::<u8>()
                .ok(),
        );
    }
    Ok(out)
}

fn shp_polygon_contains(rec: &[u8], x: f64, y: f64) -> ApiResult<bool> {
    if rec.len() < 44 {
        return Err("SHP polygon record truncated".into());
    }
    let num_parts =
        u32::from_le_bytes(rec[36..40].try_into().expect("slice")) as usize;
    let num_points =
        u32::from_le_bytes(rec[40..44].try_into().expect("slice")) as usize;
    let parts_bytes = num_parts.checked_mul(4).ok_or("SHP part count overflow")?;
    let points_bytes = num_points.checked_mul(16).ok_or("SHP point count overflow")?;
    let points_start = 44usize.checked_add(parts_bytes).ok_or("SHP polygon overflow")?;
    let end = points_start
        .checked_add(points_bytes)
        .ok_or("SHP polygon overflow")?;
    if end > rec.len() {
        return Err("SHP polygon record truncated".into());
    }
    if num_parts == 0 || num_points == 0 {
        return Ok(false);
    }
    let mut parts = Vec::with_capacity(num_parts);
    for i in 0..num_parts {
        let idx = u32::from_le_bytes(rec[44 + i * 4..48 + i * 4].try_into().expect("slice")) as usize;
        parts.push(idx);
    }
    let mut points = Vec::with_capacity(num_points);
    for i in 0..num_points {
        let base = points_start + i * 16;
        let px = f64::from_le_bytes(rec[base..base + 8].try_into().expect("slice"));
        let py = f64::from_le_bytes(rec[base + 8..base + 16].try_into().expect("slice"));
        points.push((px, py));
    }
    for (i, &start) in parts.iter().enumerate() {
        let end_part = parts.get(i + 1).copied().unwrap_or(num_points);
        if start > end_part || end_part > num_points {
            return Err("SHP part index out of bounds".into());
        }
    }
    let mut inside = false;
    for (i, &start) in parts.iter().enumerate() {
        let end_part = parts.get(i + 1).copied().unwrap_or(num_points);
        if end_part - start < 2 {
            continue;
        }
        for j in start..end_part {
            let (x1, y1) = points[j];
            let next = if j + 1 == end_part { start } else { j + 1 };
            let (x2, y2) = points[next];
            if (y1 > y) != (y2 > y) {
                let x_int = x1 + (y - y1) * (x2 - x1) / (y2 - y1);
                if x < x_int {
                    inside = !inside;
                }
            }
        }
    }
    Ok(inside)
}

fn shp_highest_level(
    shp: &[u8],
    gridcodes: &[Option<u8>],
    x: f64,
    y: f64,
) -> ApiResult<Option<u8>> {
    if shp.len() < 100 {
        return Err("SHP header truncated".into());
    }
    let header_type = i32::from_le_bytes(shp[32..36].try_into().expect("slice"));
    if header_type != 5 {
        return Err(format!("SHP is not Polygon (shape type {header_type})"));
    }
    let mut best: Option<u8> = None;
    let mut pos = 100usize;
    let mut index = 0usize;
    while pos < shp.len() {
        if pos + 8 > shp.len() {
            return Err("SHP record header truncated".into());
        }
        let content_words =
            u32::from_be_bytes(shp[pos + 4..pos + 8].try_into().expect("slice")) as usize;
        let content_len = content_words.checked_mul(2).ok_or("SHP record size overflow")?;
        let start = pos + 8;
        let end = start
            .checked_add(content_len)
            .filter(|&end| end <= shp.len())
            .ok_or("SHP record truncated")?;
        let rec = &shp[start..end];
        if rec.len() < 4 {
            return Err("SHP record truncated".into());
        }
        let shape_type = i32::from_le_bytes(rec[0..4].try_into().expect("slice"));
        if shape_type == 5 {
            let code = gridcodes.get(index).copied().flatten();
            if let Some(code) = code.filter(|c| {
                (1..=5).contains(c) && best.is_none_or(|current| *c > current)
            }) {
                if rec.len() < 44 {
                    return Err("SHP polygon record truncated".into());
                }
                let xmin = f64::from_le_bytes(rec[4..12].try_into().expect("slice"));
                let ymin = f64::from_le_bytes(rec[12..20].try_into().expect("slice"));
                let xmax = f64::from_le_bytes(rec[20..28].try_into().expect("slice"));
                let ymax = f64::from_le_bytes(rec[28..36].try_into().expect("slice"));
                if (xmin..=xmax).contains(&x)
                    && (ymin..=ymax).contains(&y)
                    && shp_polygon_contains(rec, x, y)?
                {
                    best = Some(best.map_or(code, |current| current.max(code)));
                }
            }
        }
        index += 1;
        pos = end;
    }
    Ok(best)
}

fn parse_cwfis_fire_danger(
    zip: &[u8],
    lat: f64,
    lon: f64,
    today: NaiveDate,
) -> ApiResult<Option<FireDangerReport>> {
    let data = parse_cwfis_zip_members(zip)?;
    if (today - data.file_date).num_days().abs() > 3 {
        return Ok(None);
    }
    let gridcodes = parse_dbf_gridcodes(&data.dbf)?;
    let (x, y) = super::projection::lcc3978_forward(lat, lon);
    let Some(level) = shp_highest_level(&data.shp, &gridcodes, x, y)? else {
        return Ok(None);
    };
    Ok(Some(FireDangerReport {
        station_name: "NRCan CWFIS".into(),
        distance_km: 0.0,
        issued_date: data.file_date.to_string(),
        days: vec![FireDangerDay { date: today.to_string(), level }],
        grassland: None,
        nearby_fires: None,
    }))
}

pub fn fire_danger(lat: f64, lon: f64) -> ApiResult<Option<FireDangerReport>> {
    let bytes = fetch_cwfis_zip()?;
    let today = crate::provider::local_date(lat, lon, Utc::now());
    let Some(mut report) = parse_cwfis_fire_danger(&bytes, lat, lon, today)? else {
        return Ok(None);
    };
    report.nearby_fires = fetch_cwfis_hotspots(Utc::now().date_naive())
        .ok()
        .and_then(|csv| parse_cwfis_hotspots(&csv, lat, lon, 100.0));
    Ok(Some(report))
}

pub fn cwfis_fire_danger_probe() -> ApiResult<String> {
    let bytes = fetch_cwfis_zip()?;
    let data = parse_cwfis_zip_members(&bytes)?;
    let gridcodes = parse_dbf_gridcodes(&data.dbf)?;
    let (x, y) = super::projection::lcc3978_forward(43.6532, -79.3832);
    let _ = shp_highest_level(&data.shp, &gridcodes, x, y)?;
    Ok(format!("{} records, file date {}", gridcodes.len(), data.file_date))
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["CA"],
    tz: TzRule::Custom(super::time::eccc_offset),
    base_credits: &[(
        "Environment and Climate Change Canada",
        "https://api.weather.gc.ca",
    )],
    history_source_label: Some("Environment and Climate Change Canada"),
    forecast_days: 7,
    map_layers: true,
    precip_type_radar: true,
    wind_particles: true,
    current: CurrentHandler::Native(super::eccc::current_weather),
    weather: WeatherHandler::Native(super::eccc::weather),
    history: HistoryHandler::Native(super::eccc::history_day),
    alerts: AlertsHandler::Native(super::eccc::alerts),
    fire_danger: FireDangerHandler::Simple(super::eccc::fire_danger),
    avalanche: AvalancheHandler::Simple(crate::avalanche::fetch_canada),
    warning_map: Some(WarningMapHandler::Coords(super::eccc::warning_map)),
    rain_nowcast: RainNowcastHandler::WithCoverage(super::eccc::rain_nowcast),
    flood: FloodHandler::SharedFlood,
    official_uv: Some(super::eccc::official_uv),
    air_quality: Some(super::eccc::air_quality),
    report: ReportHandler::Simple(super::eccc::report),
    radar: RadarHandler::Coverage {
        frames: super::eccc::radar_frames,
        widget: super::eccc::widget_radar_frames,
    },
    station_markers: StationMarkersHandler::Bbox(super::eccc::station_markers_in_bbox),
    ..ProviderSpec::new(
        super::ProviderId::Eccc,
        "eccc",
        "Environment and Climate Change Canada",
    )
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radar_layers_choose_snow_below_freezing() {
        for temp in [Some(-2.5), Some(0.9)] {
            assert_eq!(
                radar_layers(temp),
                (RADAR_SNOW_PAST, RADAR_SNOW_EXTRAP),
                "{temp:?}"
            );
        }
        for temp in [Some(1.0), Some(12.0), None] {
            assert_eq!(
                radar_layers(temp),
                (RADAR_RAIN_PAST, RADAR_RAIN_EXTRAP),
                "{temp:?}"
            );
        }
    }

    #[test]
    fn feature_temp_prefers_current_then_hourly_fallback() {
        let v: Value = serde_json::from_str(include_str!("../../../../tests/fixtures/eccc_citypage.json")).unwrap();
        let feature = &v["features"][0];
        assert_eq!(feature_temp_c(feature), Some(10.0));

        let mut no_current = feature.clone();
        no_current["properties"]["currentConditions"]
            .as_object_mut()
            .unwrap()
            .remove("temperature");
        assert_eq!(feature_temp_c(&no_current), Some(9.0));
    }

    fn cold_feature() -> Value {
        serde_json::json!({
            "properties": { "currentConditions": { "temperature": { "value": -5.0 } } }
        })
    }

    #[test]
    fn radar_temp_failure_backs_off_for_60s() {
        let key = (43, -79);
        let now = Instant::now();
        let failures = Mutex::new(RadarTempFailures::new());
        let calls = std::cell::Cell::new(0);
        let first = radar_layers_with_state(key, now, &failures, None, || {
            calls.set(calls.get() + 1);
            Err("timeout".into())
        });
        assert_eq!(first, radar_layers(None));
        let second = radar_layers_with_state(key, now + StdDuration::from_secs(59), &failures, None, || {
            calls.set(calls.get() + 1);
            Ok(cold_feature())
        });
        assert_eq!(second, radar_layers(None));
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn radar_temp_cached_citypage_overrides_backoff() {
        let key = (43, -79);
        let now = Instant::now();
        let failures = Mutex::new(RadarTempFailures::new());
        failures.lock().unwrap().insert(key, now);
        let layers = radar_layers_with_state(key, now, &failures, Some(cold_feature()), || {
            panic!("fetch must not run on cache hit")
        });
        assert_eq!(layers, (RADAR_SNOW_PAST, RADAR_SNOW_EXTRAP));
    }

    #[test]
    fn radar_temp_backoff_expires_after_60s() {
        let key = (43, -79);
        let now = Instant::now();
        let failures = Mutex::new(RadarTempFailures::new());
        let calls = std::cell::Cell::new(0);
        let _ = radar_layers_with_state(key, now, &failures, None, || {
            calls.set(calls.get() + 1);
            Err("timeout".into())
        });
        let layers = radar_layers_with_state(
            key,
            now + StdDuration::from_secs(60),
            &failures,
            None,
            || {
                calls.set(calls.get() + 1);
                Ok(cold_feature())
            },
        );
        assert_eq!(layers, (RADAR_SNOW_PAST, RADAR_SNOW_EXTRAP));
        assert_eq!(calls.get(), 2);
        assert!(failures.lock().unwrap().get(&key).is_none());
    }

    #[test]
    fn radar_tight_deadline_never_extends_outer_deadline() {
        let now = Instant::now();
        let outer = now + StdDuration::from_secs(1);
        assert_eq!(tight_deadline(now, Some(outer)), outer);
        assert_eq!(
            tight_deadline(now, Some(now + StdDuration::from_secs(60))),
            now + RADAR_TEMP_TIMEOUT
        );
        assert_eq!(tight_deadline(now, None), now + RADAR_TEMP_TIMEOUT);
    }

    #[test]
    fn radar_nowcast_reads_wet_pixels_from_the_fixture() {
        let bytes = include_bytes!("../../../../tests/fixtures/eccc_radar_frame.png").to_vec();
        let (north, south, west, east) = crate::radar::mercator_m_bbox_to_latlon(
            -9_113_296.287742589, 5_135_478.077861387, -8_560_453.987542279, 5_688_320.378061695,
        );
        let now = crate::api::parse_ts("2026-12-14T21:00:00Z").unwrap().with_timezone(&Utc);
        let frame = |minutes: i64| {
            let ts = crate::provider::to_local_rfc3339(
                &(now + Duration::minutes(minutes)).to_rfc3339(), ProviderId::Eccc, 43.65, -79.38,
            );
            (ts, RadarFrameData::Png { bytes: bytes.clone(), north, south, west, east, dim: true })
        };
        let frames = vec![frame(-12), frame(-6), frame(0), frame(6), frame(12)];
        let rainy = nowcast_from_frames(&frames, 43.64949, -79.37815, now);
        assert!(matches!(rainy, Some(Nowcast::Raining { .. })), "{rainy:?}");
        // A transparent point stays quiet: one hour of extrapolation must not
        // claim the shared two-hour dry wording.
        assert_eq!(nowcast_from_frames(&frames, 43.40334, -80.08623, now), None);
    }

    #[test]
    fn parses_citypage_fixture() {
        let v: Value = serde_json::from_str(include_str!("../../../../tests/fixtures/eccc_citypage.json")).unwrap();
        let feature = v.get("features").and_then(|f| f.as_array()).unwrap().first().unwrap();
        let current = current_from_feature(feature, 43.65, -79.38);
        assert!(current.weather.temperature.is_some());
        assert!(current.weather.icon.is_some());
        assert!(current.sources.first().and_then(|s| s.station_name.as_ref()).is_some());
        assert!(
            current.weather.timestamp.ends_with("-05:00") || current.weather.timestamp.ends_with("-04:00"),
            "{}", current.weather.timestamp
        );
        let resp = weather_response_from_feature(feature, 43.65, -79.38);
        assert_eq!(resp.weather.len(), 24);
        assert!(resp.weather.iter().any(|r| r.temperature.is_some()));
        assert!(resp.weather.iter().all(|r| r.precipitation.is_none()));
        assert!(
            resp.weather.iter().all(|r| r.timestamp.ends_with("-05:00") || r.timestamp.ends_with("-04:00")),
            "{}", resp.weather[0].timestamp
        );
        let days = crate::daily::days_for(&resp);
        assert_eq!(days.len(), 7, "{days:?}");
        let monday = days.iter().find(|d| d.date.to_string() == "2026-12-14").expect("Monday");
        assert!(monday.precip_known);
        assert!((monday.precip_sum - 15.0).abs() < 1e-6, "{}", monday.precip_sum);
        let thursday = days.iter().find(|d| d.date.to_string() == "2026-12-17").expect("Thursday");
        assert!(!thursday.precip_known);
    }

    #[test]
    fn period_precip_parses_objects_arrays_and_units() {
        let single = serde_json::json!({
            "precipitation": { "accumulation": {
                "name": { "en": "rain" },
                "amount": { "units": { "en": "mm" }, "value": { "en": 15 } }
            } }
        });
        assert_eq!(period_precip_mm(&single), Some(15.0));

        let snow = serde_json::json!({
            "precipitation": { "accumulation": {
                "name": { "en": "snow" },
                "amount": { "units": { "en": "cm" }, "value": { "en": 4 } }
            } }
        });
        assert_eq!(period_precip_mm(&snow), Some(4.0));

        let array = serde_json::json!({
            "precipitation": { "accumulation": [
                { "amount": { "units": { "en": "mm" }, "value": { "en": 2.5 } } },
                { "amount": { "units": { "en": "cm" }, "value": { "en": 3 } } },
            ] }
        });
        assert_eq!(period_precip_mm(&array), Some(5.5));

        let missing = serde_json::json!({ "precipitation": {} });
        assert_eq!(period_precip_mm(&missing), None);

        let negative = serde_json::json!({
            "precipitation": { "accumulation": {
                "amount": { "units": { "en": "mm" }, "value": { "en": -1 } }
            } }
        });
        assert_eq!(period_precip_mm(&negative), None);

        let unknown = serde_json::json!({
            "precipitation": { "accumulation": {
                "amount": { "units": { "en": "in" }, "value": { "en": 1 } }
            } }
        });
        assert_eq!(period_precip_mm(&unknown), None);
    }

    #[test]
    fn citypage_period_accumulation_sums_day_and_night() {
        let mut v: Value = serde_json::from_str(include_str!("../../../../tests/fixtures/eccc_citypage.json")).unwrap();
        let forecasts = v["features"][0]["properties"]["forecastGroup"]["forecasts"]
            .as_array_mut()
            .unwrap();
        forecasts[3]["precipitation"] = serde_json::json!({
            "accumulation": {
                "name": { "en": "snow", "fr": "neige" },
                "amount": { "units": { "en": "cm", "fr": "cm" }, "value": { "en": 2, "fr": 2 } }
            }
        });
        let resp = weather_response_from_feature(&v["features"][0], 43.65, -79.38);
        let days = crate::daily::days_for(&resp);
        let monday = days.iter().find(|d| d.date.to_string() == "2026-12-14").expect("Monday");
        assert!(monday.precip_known);
        assert!((monday.precip_sum - 17.0).abs() < 1e-6, "{}", monday.precip_sum);
        let tuesday = days.iter().find(|d| d.date.to_string() == "2026-12-15").expect("Tuesday");
        assert!(!tuesday.precip_known);
    }

    #[test]
    fn night_periods_advance_date_and_day_bounds_merge() {
        let feature = serde_json::json!({
            "properties": {
                "forecastGroup": {
                    "timestamp": { "en": "2026-12-14T15:00:00Z" },
                    "forecasts": [
                        {
                            "period": { "value": { "en": "Monday" } },
                            "abbreviatedForecast": { "textSummary": { "en": "Rain" } },
                            "temperatures": { "temperature": [
                                { "class": { "en": "low" }, "value": { "en": -3 } }
                            ] }
                        },
                        {
                            "period": { "value": { "en": "Monday night" } },
                            "abbreviatedForecast": { "textSummary": { "en": "Cloudy" } },
                            "temperatures": { "temperature": [
                                { "class": { "en": "low" }, "value": { "en": 2 } }
                            ] }
                        },
                        {
                            "period": { "value": { "en": "Tuesday night" } },
                            "precipitation": { "accumulation": {
                                "amount": { "units": { "en": "mm" }, "value": { "en": 4 } }
                            } }
                        },
                        {
                            "period": { "value": { "en": "Wednesday" } },
                            "abbreviatedForecast": { "textSummary": { "en": "Sunny" } },
                            "temperatures": { "temperature": [
                                { "class": { "en": "high" }, "value": { "en": 5 } }
                            ] }
                        },
                        {
                            "period": { "value": { "en": "Wednesday night" } }
                        },
                        {
                            "period": { "value": { "en": "Thursday" } },
                            "temperatures": { "temperature": [
                                { "class": { "en": "high" }, "value": { "en": -5 } }
                            ] }
                        },
                        {
                            "period": { "value": { "en": "Thursday night" } },
                            "temperatures": { "temperature": [
                                { "class": { "en": "low" }, "value": { "en": -2 } }
                            ] }
                        }
                    ]
                }
            }
        });
        let days = daily_from_feature(&feature, 43.65, -79.38);
        assert_eq!(days.len(), 4, "{days:?}");
        let monday = days.iter().find(|d| d.date == "2026-12-14").expect("Monday");
        assert_eq!(monday.tmin, Some(-3.0));
        let tuesday = days.iter().find(|d| d.date == "2026-12-15").expect("Tuesday");
        assert_eq!(tuesday.precipitation, Some(4.0));
        let wednesday = days.iter().find(|d| d.date == "2026-12-16").expect("Wednesday");
        assert_eq!(wednesday.tmax, Some(5.0));
        let thursday = days.iter().find(|d| d.date == "2026-12-17").expect("Thursday");
        assert_eq!(thursday.tmin, Some(-5.0));
        assert_eq!(thursday.tmax, Some(-2.0));
    }

    #[test]
    fn probability_only_citypage_builds_precip_probability_chart() {
        // ECCC publishes hourly rain probability (`lop`) but never hourly
        // amounts; Toronto's chart must stay probability-only.
        let v: Value = serde_json::from_str(include_str!("../../../../tests/fixtures/eccc_citypage.json")).unwrap();
        let resp = weather_response_from_feature(&v["features"][0], 43.65, -79.38);
        let now = crate::api::parse_ts("2026-12-13T14:00:00Z").unwrap();
        let units = crate::units::Units::from_keys("c", "kmh", "hpa", "mm", "m", false, false);
        let chart = crate::viewmodel::precip_chart(&resp.weather, None, now, &units);
        assert!(chart.points.is_empty(), "ECCC has no hourly precipitation amounts");
        assert_eq!(chart.probabilities.len(), 24);
        assert_eq!(chart.probabilities[0].probability, 60.0);
        assert_eq!(chart.probabilities[23].probability, 80.0);
        assert_eq!(chart.columns, 24.0, "24 published hours, no empty padding");
        assert_eq!(chart.summary, "Peak rain probability 80 %");
    }

    #[test]
    fn nearest_site_prefers_observed_sites() {
        let site = |lon: f64, lat: f64, temp: Option<f64>| serde_json::json!({
            "geometry": { "type": "Point", "coordinates": [lon, lat] },
            "properties": { "currentConditions": {
                "temperature": { "value": { "en": temp } },
            } },
        });
        let near_without = site(-79.39, 43.65, None);
        let near_with_temp = site(-79.38, 43.66, Some(11.5));
        let far_with_temp = site(-79.6, 43.8, Some(8.5));

        // A site with an observation beats a slightly nearer one without.
        let pick = nearest_feature(&[near_without.clone(), far_with_temp.clone()], 43.653, -79.384).unwrap();
        assert_eq!(pick, far_with_temp);
        let pick = nearest_feature(&[near_without.clone(), far_with_temp, near_with_temp.clone()], 43.653, -79.384).unwrap();
        assert_eq!(pick, near_with_temp);
        // With no observed site at all the nearest one is still used.
        assert_eq!(nearest_feature(std::slice::from_ref(&near_without), 43.653, -79.384).unwrap(), near_without);
        assert!(nearest_feature(&[], 43.653, -79.384).is_none());
    }

    #[test]
    fn evening_forecast_starting_with_tonight_keeps_all_days() {
        let mut v: Value = serde_json::from_str(include_str!("../../../../tests/fixtures/eccc_citypage.json")).unwrap();
        let feature = &mut v["features"][0];
        let forecasts = feature["properties"]["forecastGroup"]["forecasts"].as_array_mut().unwrap();
        // Evening issuance: no "Today" pair, the array starts with "Tonight".
        forecasts.remove(0);
        let resp = weather_response_from_feature(feature, 43.65, -79.38);
        let days = crate::daily::days_for(&resp);
        assert_eq!(days.len(), 7, "{days:?}");
        assert!(days[0].tmax.is_some(), "{:?}", days[0]);
        assert!(days[0].tmin.is_some(), "{:?}", days[0]);
        assert!(days[0].tmin <= days[0].tmax, "{:?}", days[0]);
        let monday = days.iter().find(|d| d.date.to_string() == "2026-12-14").expect("Monday rows");
        assert!(monday.tmax.is_some(), "{monday:?}");
        assert!(monday.tmin.is_some(), "{monday:?}");
    }

    #[test]
    fn parses_alerts_fixture() {
        let v: Value = serde_json::from_str(include_str!("../../../../tests/fixtures/eccc_alerts.json")).unwrap();
        let features = v.get("features").and_then(|f| f.as_array()).unwrap();
        assert!(!features.is_empty());
        let polys = crate::warning_map::geojson_polygons(&features[0]);
        assert!(!polys.is_empty());
        assert_eq!(alert_severity(props(&features[0])), "minor");
        let alert = alert_from_feature(&features[0], 43.65, -79.38).unwrap();
        assert_eq!(alert.alert_source_label.as_deref(), Some("ECCC"));
        assert!(alert.onset.ends_with("-05:00"), "{}", alert.onset);
    }

    fn flood_alert_feature(name_key: &str, name: &str, expires: Option<&str>) -> Value {
        let mut properties = serde_json::Map::new();
        properties.insert(name_key.to_string(), Value::String(name.to_string()));
        if let Some(expires) = expires {
            properties.insert(
                "expiration_datetime".to_string(),
                Value::String(expires.to_string()),
            );
        }
        serde_json::json!({
            "type": "Feature",
            "properties": Value::Object(properties),
            "geometry": {
                "type": "Polygon",
                "coordinates": [[[-80.0, 43.0], [-79.0, 43.0], [-79.0, 44.0], [-80.0, 44.0], [-80.0, 43.0]]]
            }
        })
    }

    #[test]
    fn flood_alert_gate_requires_active_flood_polygon_at_point() {
        let now = crate::api::parse_ts("2026-12-14T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let future = Some("2026-12-14T13:00:00Z");
        let active = vec![flood_alert_feature("alert_name_en", "Flood Warning", future)];
        assert!(features_have_active_flood_alert(&active, 43.65, -79.38, now));
        assert!(!features_have_active_flood_alert(&active, 44.5, -79.5, now));

        let french = vec![flood_alert_feature(
            "alert_short_name_fr",
            "Avertissement d'inondation",
            future,
        )];
        assert!(features_have_active_flood_alert(&french, 43.65, -79.38, now));

        let upper = vec![flood_alert_feature("alert_name_en", "FLOOD WATCH", future)];
        assert!(features_have_active_flood_alert(&upper, 43.65, -79.38, now));

        let other = vec![flood_alert_feature(
            "alert_name_en",
            "Special weather statement",
            future,
        )];
        assert!(!features_have_active_flood_alert(&other, 43.65, -79.38, now));

        let expired = vec![flood_alert_feature(
            "alert_name_en",
            "Flood Warning",
            Some("2026-12-14T12:00:00Z"),
        )];
        assert!(!features_have_active_flood_alert(&expired, 43.65, -79.38, now));

        let mut polygonless = flood_alert_feature("alert_name_en", "Flood Warning", future);
        polygonless["geometry"] = Value::Null;
        assert!(!features_have_active_flood_alert(&[polygonless], 43.65, -79.38, now));
    }

    #[test]
    fn polygonless_alerts_are_skipped() {
        let v: Value = serde_json::from_str(include_str!("../../../../tests/fixtures/eccc_alerts.json")).unwrap();
        let with_poly = v["features"][0].clone();
        let mut polygonless = with_poly.clone();
        polygonless["geometry"] = Value::Null;
        let features = vec![with_poly.clone(), polygonless];
        let polygons = crate::warning_map::geojson_polygons(&with_poly);
        assert!(!polygons.is_empty());
        // Inside the polygon: only the polygon-bearing alert survives.
        let inside = polygons[0].bbox;
        let (lat, lon) = ((inside.0 + inside.1) / 2.0, (inside.2 + inside.3) / 2.0);
        let alerts = alerts_from_features(&features, lat, lon);
        assert_eq!(alerts.len(), 1);
        // Far away: the polygon-less alert must not appear either.
        assert!(alerts_from_features(&features, 0.0, 0.0).is_empty());
        // An alert without a provider id cannot be deduplicated; skip it.
        let mut no_id = with_poly.clone();
        no_id["properties"].as_object_mut().unwrap().remove("feature_id");
        assert!(alert_from_feature(&no_id, lat, lon).is_none());
    }

    #[test]
    fn uv_days_use_local_dates() {
        let v: Value = serde_json::from_str(include_str!("../../../../tests/fixtures/eccc_citypage.json")).unwrap();
        let report = uv_from_feature(&v["features"][0], 43.65, -79.38).expect("UV report");
        // First hourly step is 14:00Z = 09:00 in Toronto, so the local date
        // must not be taken from the UTC slice.
        assert_eq!(report.forecast_day, "2026-12-13");
        assert_eq!(report.today, 1);
    }

    #[test]
    fn icon_keywords() {
        assert_eq!(icon_from_text("Chance of showers", true).0, "rain");
        assert_eq!(icon_from_text("Mainly sunny", false).1, "partly-cloudy-night");
        assert_eq!(icon_from_text("Blowing snow", true).0, "snow");
        // French citypage texts (UI language French).
        assert_eq!(icon_from_text("Possibilité d'averses", true).0, "rain");
        assert_eq!(icon_from_text("Neige", true).0, "snow");
        assert_eq!(icon_from_text("Orage", true).0, "thunderstorm");
        assert_eq!(icon_from_text("Ensoleillé", true).1, "clear-day");
        assert_eq!(icon_from_text("Généralement nuageux", true).1, "cloudy");
        assert_eq!(icon_from_text("Nuageux avec éclaircies", true).1, "partly-cloudy-day");
        assert_eq!(icon_from_text("Ensoleillé avec quelques éclaircies", true).1, "partly-cloudy-day");
        assert_eq!(icon_from_text("Ciel dégagé", false).1, "clear-night");
    }

    #[test]
    fn numeric_text_must_be_finite() {
        assert_eq!(num_lang(&serde_json::json!("-4.5"), false), Some(-4.5));
        assert_eq!(num_lang(&serde_json::json!({"en": "30"}), true), Some(30.0));
        assert_eq!(num_lang(&serde_json::json!("NaN"), false), None);
        assert_eq!(num_lang(&serde_json::json!({"en": "NaN"}), false), None);
    }

    #[test]
    fn french_selection_uses_fr_wrappers_and_alert_fields() {
        let v: Value = serde_json::from_str(include_str!("../../../../tests/fixtures/eccc_citypage.json")).unwrap();
        let feature = &v["features"][0];
        let fr_text = txt_lang(&feature["properties"]["name"], true);
        let en_text = txt_lang(&feature["properties"]["name"], false);
        assert!(fr_text.is_some() && en_text.is_some());
        let alerts: Value = serde_json::from_str(include_str!("../../../../tests/fixtures/eccc_alerts.json")).unwrap();
        let en = alert_from_feature_lang(&alerts["features"][0], 43.65, -79.38, false).unwrap();
        let fr = alert_from_feature_lang(&alerts["features"][0], 43.65, -79.38, true).unwrap();
        assert_eq!(en.event_en.as_deref(), Some("special weather statement"));
        assert_eq!(fr.event_en.as_deref(), Some("bulletin météorologique spécial"));
        assert!(fr.description_en.as_deref().is_some_and(|t| t.contains("Beaucoup de pluie")));
        assert_eq!(fr.headline_en.as_deref(), Some("Météorologique spécial"));
        assert_eq!(fr.area_desc.as_deref(), Some("Burgeo - Ramea"));
        let map_en = warning_map_from_features(alerts["features"].as_array().unwrap(), 43.65, -79.38, false);
        let map_fr = warning_map_from_features(alerts["features"].as_array().unwrap(), 43.65, -79.38, true);
        assert_eq!(map_en.areas[0].event, "special weather statement");
        assert_eq!(map_fr.areas[0].event, "bulletin météorologique spécial");
    }

    fn build_zip(entries: &[(&str, &[u8], u16, bool)]) -> Vec<u8> {
        use std::io::Write;
        let mut out = Vec::new();
        let mut central = Vec::new();
        let mut count = 0u16;
        for &(name, data, method, descriptor) in entries {
            let local_offset = out.len() as u32;
            let compressed = match method {
                0 => data.to_vec(),
                8 => {
                    let mut enc =
                        flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
                    enc.write_all(data).unwrap();
                    enc.finish().unwrap()
                }
                _ => unreachable!(),
            };
            let flags: u16 = if descriptor { 0x08 } else { 0 };
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&flags.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            let (cs, us) = if descriptor {
                (0u32, 0u32)
            } else {
                (compressed.len() as u32, data.len() as u32)
            };
            out.extend_from_slice(&cs.to_le_bytes());
            out.extend_from_slice(&us.to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&compressed);
            if descriptor {
                out.extend_from_slice(b"PK\x07\x08");
                out.extend_from_slice(&0u32.to_le_bytes());
                out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
                out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            }
            central.extend_from_slice(b"PK\x01\x02");
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&flags.to_le_bytes());
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&local_offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
            count += 1;
        }
        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    type Ring = Vec<(f64, f64)>;

    fn make_shp(records: &[Vec<Ring>]) -> Vec<u8> {
        let mut shp = vec![0u8; 100];
        shp[32..36].copy_from_slice(&5i32.to_le_bytes());
        for (idx, rings) in records.iter().enumerate() {
            let mut points = Vec::new();
            let mut parts = Vec::new();
            let (mut xmin, mut ymin) = (f64::INFINITY, f64::INFINITY);
            let (mut xmax, mut ymax) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
            for ring in rings {
                parts.push(points.len() as u32);
                for &(x, y) in ring {
                    xmin = xmin.min(x);
                    ymin = ymin.min(y);
                    xmax = xmax.max(x);
                    ymax = ymax.max(y);
                    points.push((x, y));
                }
            }
            let mut content = Vec::new();
            content.extend_from_slice(&5i32.to_le_bytes());
            for v in [xmin, ymin, xmax, ymax] {
                content.extend_from_slice(&v.to_le_bytes());
            }
            content.extend_from_slice(&(parts.len() as u32).to_le_bytes());
            content.extend_from_slice(&(points.len() as u32).to_le_bytes());
            for part in &parts {
                content.extend_from_slice(&part.to_le_bytes());
            }
            for (x, y) in &points {
                content.extend_from_slice(&x.to_le_bytes());
                content.extend_from_slice(&y.to_le_bytes());
            }
            shp.extend_from_slice(&((idx + 1) as u32).to_be_bytes());
            shp.extend_from_slice(&((content.len() / 2) as u32).to_be_bytes());
            shp.extend_from_slice(&content);
        }
        let len_words = (shp.len() / 2) as u32;
        shp[24..28].copy_from_slice(&len_words.to_be_bytes());
        shp
    }

    fn make_dbf(codes: &[Option<u8>]) -> Vec<u8> {
        let hlen: u16 = 65;
        let field_len = 2usize;
        let rlen: u16 = (1 + field_len) as u16;
        let mut dbf = vec![0u8; 32];
        dbf[0] = 0x03;
        dbf[4..8].copy_from_slice(&(codes.len() as u32).to_le_bytes());
        dbf[8..10].copy_from_slice(&hlen.to_le_bytes());
        dbf[10..12].copy_from_slice(&rlen.to_le_bytes());
        let mut desc = vec![0u8; 32];
        desc[..8].copy_from_slice(b"GRIDCODE");
        desc[11] = b'N';
        desc[16] = field_len as u8;
        dbf.extend_from_slice(&desc);
        dbf.push(0x0D);
        for code in codes {
            match code {
                Some(v) => {
                    dbf.push(b' ');
                    dbf.extend_from_slice(format!("{v:>field_len$}").as_bytes());
                }
                None => {
                    dbf.push(b'*');
                    dbf.extend_from_slice(b"  ");
                }
            }
        }
        dbf
    }

    fn square(cx: f64, cy: f64, half: f64) -> Ring {
        vec![
            (cx - half, cy - half),
            (cx + half, cy - half),
            (cx + half, cy + half),
            (cx - half, cy + half),
            (cx - half, cy - half),
        ]
    }

    fn cwfis_zip(file_date: &str, shp: &[u8], dbf: &[u8]) -> Vec<u8> {
        let shp_name = format!("fdr_scribe_{file_date}.shp");
        let dbf_name = format!("fdr_scribe_{file_date}.dbf");
        build_zip(&[
            (&shp_name, shp, 8, true),
            (&dbf_name, dbf, 0, false),
        ])
    }

    #[test]
    fn cwfis_zip_shapefile_hits_highest_gridcode_and_ignores_holes() {
        let (lat, lon) = (45.4215, -75.6972);
        let (cx, cy) = crate::provider::projection::lcc3978_forward(lat, lon);
        let shp = make_shp(&[
            vec![square(cx, cy, 10_000.0), square(cx, cy, 2_000.0)],
            vec![square(cx, cy, 5_000.0)],
            vec![square(cx, cy, 8_000.0)],
            vec![square(cx, cy, 9_000.0)],
        ]);
        let dbf = make_dbf(&[Some(2), Some(4), Some(0), None]);
        let zip = cwfis_zip("20260710", &shp, &dbf);
        let members = parse_cwfis_zip_members(&zip).expect("zip members");
        assert_eq!(members.file_date, NaiveDate::from_ymd_opt(2026, 7, 10).unwrap());
        let gridcodes = parse_dbf_gridcodes(&members.dbf).unwrap();
        assert_eq!(gridcodes, vec![Some(2), Some(4), Some(0), None]);

        let today = NaiveDate::from_ymd_opt(2026, 7, 10).unwrap();
        let report = parse_cwfis_fire_danger(&zip, lat, lon, today)
            .unwrap()
            .expect("report");
        assert_eq!(report.station_name, "NRCan CWFIS");
        assert_eq!(report.issued_date, "2026-07-10");
        assert_eq!(report.days, vec![FireDangerDay { date: "2026-07-10".into(), level: 4 }]);

        // Deleted DBF row and GRIDCODE 0 are ignored; point inside only the hole misses.
        let hole_only = cwfis_zip(
            "20260710",
            &make_shp(&[vec![square(cx, cy, 10_000.0), square(cx, cy, 2_000.0)]]),
            &make_dbf(&[Some(2)]),
        );
        let members = parse_cwfis_zip_members(&hole_only).unwrap();
        let codes = parse_dbf_gridcodes(&members.dbf).unwrap();
        assert_eq!(shp_highest_level(&members.shp, &codes, cx, cy).unwrap(), None);
        assert_eq!(
            shp_highest_level(&members.shp, &codes, cx + 5_000.0, cy).unwrap(),
            Some(2)
        );
        assert!(parse_cwfis_fire_danger(&hole_only, lat, lon, today).unwrap().is_none());
    }

    #[test]
    fn cwfis_rejects_stale_and_corrupt_zips() {
        let (lat, lon) = (45.4215, -75.6972);
        let (cx, cy) = crate::provider::projection::lcc3978_forward(lat, lon);
        let zip = cwfis_zip(
            "20260710",
            &make_shp(&[vec![square(cx, cy, 5_000.0)]]),
            &make_dbf(&[Some(3)]),
        );
        let fresh = NaiveDate::from_ymd_opt(2026, 7, 13).unwrap();
        assert!(parse_cwfis_fire_danger(&zip, lat, lon, fresh).unwrap().is_some());
        let stale = NaiveDate::from_ymd_opt(2026, 7, 14).unwrap();
        assert!(parse_cwfis_fire_danger(&zip, lat, lon, stale).unwrap().is_none());

        let today = NaiveDate::from_ymd_opt(2026, 7, 10).unwrap();
        assert!(parse_cwfis_fire_danger(b"not a zip", lat, lon, today).is_err());
        assert!(parse_cwfis_fire_danger(&zip[..zip.len() / 2], lat, lon, today).is_err());

        let oversized = vec![0u8; CWFIS_UNZIPPED_LIMIT + 1];
        let big_zip = build_zip(&[
            ("fdr_scribe_20260710.shp", &oversized, 8, false),
            ("fdr_scribe_20260710.dbf", &make_dbf(&[Some(1)]), 0, false),
        ]);
        assert!(parse_cwfis_fire_danger(&big_zip, lat, lon, today).is_err());
    }
}

#[cfg(test)]
mod aqhi_and_hotspot_tests {
    use super::*;

    fn feature(lon: f64, lat: f64, aqhi: f64, time_key: &str, time: &str) -> Value {
        serde_json::json!({
            "geometry": { "type": "Point", "coordinates": [lon, lat] },
            "properties": {
                "aqhi": aqhi,
                time_key: time,
                "location_name_en": "Toronto",
                "location_name_fr": "Toronto FR",
                "latest": true,
            }
        })
    }

    #[test]
    fn aqhi_bbox_covers_full_search_radius() {
        for (lat, lon) in [(45.42, -75.70), (62.45, -114.37)] {
            let bbox = aqhi_bbox(lat, lon);
            let coords: Vec<f64> = bbox.split(',').map(|v| v.parse().unwrap()).collect();
            let (west, south, east, north) = (coords[0], coords[1], coords[2], coords[3]);
            for (dlat, dlon) in [(north, lon), (south, lon), (lat, east), (lat, west)] {
                let d = distance_km(lat, lon, dlat, dlon);
                assert!(d >= AQHI_MAX_DISTANCE_KM, "{lat},{lon}: {d} km < 150 km");
            }
        }
    }

    #[test]
    fn aqhi_observations_pick_nearest_fresh_localized_station() {
        let now = crate::api::parse_ts("2027-01-02T15:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let val = serde_json::json!({
            "features": [
                // Stale > 6 h at the exact point is skipped.
                feature(-79.38, 43.65, 9.0, "observation_datetime", "2027-01-02T06:00:00Z"),
                feature(-79.40, 43.70, 2.34, "observation_datetime", "2027-01-02T14:00:00Z"),
                feature(-79.38, 43.65, -999.0, "observation_datetime", "2027-01-02T14:45:00Z"),
                feature(-79.40, 44.50, 5.0, "observation_datetime", "2027-01-02T14:30:00Z"),
                feature(-79.40, 46.00, 1.0, "observation_datetime", "2027-01-02T14:30:00Z"),
            ]
        });
        let en = parse_aqhi_observations(&val, 43.65, -79.38, now, false).expect("station");
        assert_eq!(en.current.aqhi, Some(2.34));
        assert_eq!(en.current.european_aqi, Some(15.0));
        assert_eq!(en.current.aqhi_station.as_deref(), Some("Toronto"));
        assert_eq!(en.source.as_deref(), Some("eccc"));
        let fr = parse_aqhi_observations(&val, 43.65, -79.38, now, true).expect("station");
        assert_eq!(fr.current.aqhi_station.as_deref(), Some("Toronto FR"));

        let empty = serde_json::json!({ "features": [
            feature(-79.40, 43.70, 2.34, "observation_datetime", "2027-01-02T06:00:00Z"),
            feature(-79.40, 46.00, 1.0, "observation_datetime", "2027-01-02T14:30:00Z"),
        ]});
        assert!(parse_aqhi_observations(&empty, 43.65, -79.38, now, false).is_none());
    }

    #[test]
    fn aqhi_forecasts_pick_nearest_station_and_closest_hour() {
        let now = crate::api::parse_ts("2027-01-02T15:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let val = serde_json::json!({
            "features": [
                feature(-79.40, 43.70, 3.0, "forecast_datetime", "2027-01-02T13:00:00Z"),
                feature(-79.38, 43.65, -999.0, "forecast_datetime", "2027-01-02T15:00:00Z"),
                feature(-79.40, 43.70, 4.0, "forecast_datetime", "2027-01-02T14:00:00Z"),
                feature(-79.40, 44.00, 9.0, "forecast_datetime", "2027-01-02T15:00:00Z"),
                feature(-79.40, 43.70, 8.0, "forecast_datetime", "2027-01-03T05:00:00Z"),
                feature(-79.40, 46.00, 1.0, "forecast_datetime", "2027-01-02T15:00:00Z"),
            ]
        });
        let resp = parse_aqhi_forecasts(&val, 43.65, -79.38, now, false).expect("forecast");
        assert_eq!(resp.current.aqhi, Some(4.0));
        assert_eq!(resp.current.aqhi_station.as_deref(), Some("Toronto"));
    }

    #[test]
    fn cwfis_hotspots_count_within_radius_and_skip_malformed_rows() {
        let csv = "lat,lon,rep_date,source,sensor,fwi,fuel,ros,sfc,tfc,bfc,hfi,estarea\n\
                   43.65,-79.38,20270102,NRCan,NOAA-20,0,0,0,0,0,0,0,0\n\
                   43.70,-79.40,20270102,NRCan,NOAA-20,0,0,0,0,0,0,0,0\n\
                   NaN,NaN,20270102,NRCan,NOAA-20,0,0,0,0,0,0,0,0\n\
                   malformed\n\
                   95.00,-79.00,20270102,NRCan,NOAA-20,0,0,0,0,0,0,0,0\n\
                   45.00,-79.00,20270102,NRCan,NOAA-20,0,0,0,0,0,0,0,0\n";
        let fires = parse_cwfis_hotspots(csv, 43.65, -79.38, 100.0).expect("hotspots");
        assert_eq!(fires.count, 2);
        assert_eq!(fires.radius_km, 100);
        assert!(fires.nearest_km < 0.01, "{}", fires.nearest_km);
        assert!(parse_cwfis_hotspots("lat,lon\n45.0,-79.0\n", 43.65, -79.38, 100.0).is_none());
    }
}

#[cfg(test)]
mod station_marker_tests {
    use super::*;

    #[test]
    fn parses_swob_station_collection() {
        let v: Value = serde_json::from_str(r#"{
            "features": [{
                "geometry": {"type": "Point", "coordinates": [-55.861122, 47.85773, 186.874]},
                "properties": {"iata_id": "CAAB", "name": "ST ALBAN'S", "msc_id": "8400416"}
            }]
        }"#).unwrap();
        let markers = parse_swob_stations(&v);
        assert_eq!(markers.len(), 1);
        assert_eq!(markers[0].id, "eccc:8400416");
        assert_eq!(markers[0].name, "ST ALBAN'S");
        assert_eq!(markers[0].lat, 47.85773);
        assert_eq!(markers[0].lon, -55.861122);
        assert_eq!(markers[0].elevation_m, Some(186.874));
    }
}