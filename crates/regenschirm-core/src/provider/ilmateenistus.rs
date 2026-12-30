//! Estonian Environment Agency (Keskkonnaagentuur / Ilmateenistus).
//!
//! Supplies XML station observations (`observations.php`), a 4-day XML text
//! forecast (`forecast.php`), official UV from the observation feed, and
//! county warnings (`hoiatus.php`) merged with the shared MeteoAlarm Estonia
//! polygons without duplicates. The hourly forecast comes from Open-Meteo.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, RadarHandler, RainNowcastHandler, ReportHandler, StationMarkersHandler, WeatherHandler};
use crate::api::{
    Alert, AlertSource, AlertsResponse, ApiResult, CurrentResponse, CurrentWeather,
    WeatherResponse, WeatherSource, parse_ts,
};
use crate::provider::{ProviderId, cached_get_bytes, limit_radar_frames, map_ordered};
use crate::radar::{
    Nowcast, RadarFrameData, RadarFrames, RadarOverlayImage, WIDGET_FALLBACK_5MIN,
    WidgetRadarRequest, color_rgba_for, decode_png_rgba,
};
use crate::report::{DwdReport, ReportForecast};
use crate::uv::OfficialUvReport;
use chrono::{DateTime, Duration, FixedOffset, NaiveDate, NaiveTime, TimeZone, Timelike, Utc};
use std::time::Duration as StdDuration;

const OBS_URL: &str = "https://www.ilmateenistus.ee/ilma_andmed/xml/observations.php";
const FORECAST_URL: &str = "https://www.ilmateenistus.ee/ilma_andmed/xml/forecast.php";
const WARN_URL: &str = "https://www.ilmateenistus.ee/ilma_andmed/xml/hoiatus.php";
const BODY_LIMIT: u64 = 4 * 1024 * 1024;
const OBS_TTL: StdDuration = StdDuration::from_secs(600);

#[derive(Clone)]
struct ObsStation {
    name: String,
    lat: f64,
    lon: f64,
    temperature: Option<f64>,
    humidity: Option<f64>,
    pressure: Option<f64>,
    visibility_m: Option<f64>,
    precipitation: Option<f64>,
    wind_speed: Option<f64>,
    wind_direction: Option<f64>,
    wind_gust: Option<f64>,
    phenomenon: String,
    uvindex: Option<f64>,
    global_radiation: Option<f64>,
}

fn parse_number(block: &str, tag: &str) -> Option<f64> {
    let raw = crate::provider::xml::text(block, tag)?;
    let value: f64 = raw.trim().replace(',', ".").parse().ok()?;
    value.is_finite().then_some(value)
}

/// The observation feed carries one shared Unix-seconds timestamp on the root
/// `<observations timestamp="...">` tag.
fn observations_timestamp(xml: &str) -> Option<DateTime<Utc>> {
    let marker = "timestamp=\"";
    let start = xml.find(marker)? + marker.len();
    let rest = &xml[start..];
    let end = rest.find('"')?;
    let secs: i64 = rest[..end].trim().parse().ok()?;
    DateTime::<Utc>::from_timestamp(secs, 0)
}

/// Parse `<station>` blocks; unit quirks: visibility is km (-> m), wind is
/// m/s (-> km/h), global radiation is W/m² (negative values are sensor faults).
fn parse_observations(xml: &str) -> (Option<DateTime<Utc>>, Vec<ObsStation>) {
    let mut stations = Vec::new();
    for block in crate::provider::xml::blocks(xml, "<station>", "</station>") {
        let Some(name) = crate::provider::xml::text(block, "name").filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        let (Some(lat), Some(lon)) = (parse_number(block, "latitude"), parse_number(block, "longitude")) else {
            continue;
        };
        if !(57.0..=60.0).contains(&lat) || !(21.0..=29.0).contains(&lon) {
            continue;
        }
        let visibility_m = parse_number(block, "visibility").map(|km| km * 1000.0);
        let global_radiation = parse_number(block, "globalradiation").filter(|v| *v >= 0.0);
        stations.push(ObsStation {
            name: name.trim().to_string(),
            lat,
            lon,
            temperature: parse_number(block, "airtemperature"),
            humidity: parse_number(block, "relativehumidity"),
            pressure: parse_number(block, "airpressure"),
            visibility_m,
            precipitation: parse_number(block, "precipitations"),
            wind_speed: parse_number(block, "windspeed").map(|v| v * 3.6),
            wind_direction: parse_number(block, "winddirection"),
            wind_gust: parse_number(block, "windspeedmax").map(|v| v * 3.6),
            phenomenon: crate::provider::xml::text(block, "phenomenon").unwrap_or_default(),
            uvindex: parse_number(block, "uvindex"),
            global_radiation,
        });
    }
    (observations_timestamp(xml), stations)
}

fn fetch_observations() -> ApiResult<(Option<DateTime<Utc>>, Vec<ObsStation>)> {
    let bytes = cached_get_bytes(OBS_URL, &[], BODY_LIMIT, OBS_TTL)?;
    let xml = String::from_utf8_lossy(&bytes);
    let parsed = parse_observations(&xml);
    if parsed.1.is_empty() {
        return Err("Ilmateenistus observations had no stations".to_string());
    }
    Ok(parsed)
}

/// Nearest station satisfying `keep`, capped at 150 km.
fn nearest_where(
    stations: &[ObsStation],
    lat: f64,
    lon: f64,
    keep: impl Fn(&ObsStation) -> bool,
) -> Option<(f64, &ObsStation)> {
    stations
        .iter()
        .filter(|s| keep(s))
        .map(|s| (crate::pollen::distance_km(lat, lon, s.lat, s.lon), s))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .filter(|(d, _)| *d <= 150.0)
}

/// Synoptic weather stations measure temperature, pressure and wind; the
/// feed also lists river/coastal gauges that only report temperature.
fn complete_station(s: &ObsStation) -> bool {
    s.temperature.is_some() && s.pressure.is_some() && s.wind_speed.is_some()
}

fn condition_icon(phenomenon: &str, is_day: bool) -> (&'static str, &'static str) {
    let p = phenomenon.trim().to_ascii_lowercase();
    let clear = if is_day { "clear-day" } else { "clear-night" };
    let partly = if is_day { "partly-cloudy-day" } else { "partly-cloudy-night" };
    if p.contains("thunder") {
        ("thunderstorm", "thunderstorm")
    } else if p.contains("hail") {
        ("hail", "hail")
    } else if p.contains("sleet") {
        ("sleet", "sleet")
    } else if p.contains("snow") {
        ("snow", "snow")
    } else if p.contains("rain") || p.contains("drizzle") || p.contains("shower") {
        ("rain", "rain")
    } else if p.contains("fog") || p.contains("mist") || p.contains("haze") {
        ("fog", "fog")
    } else if p.contains("clear spells") || p.contains("partly") || p.contains("variable") {
        ("dry", partly)
    } else if p.contains("clear") || p.contains("sunny") {
        ("dry", clear)
    } else if p.contains("cloud") || p.contains("overcast") {
        ("dry", "cloudy")
    } else {
        ("dry", partly)
    }
}

fn local_timestamp(utc: DateTime<Utc>, lat: f64, lon: f64) -> String {
    crate::provider::to_local_dt(utc, ProviderId::Ilmateenistus, lat, lon).to_rfc3339()
}

fn current_condition(station: &ObsStation, is_day: bool, lon: f64) -> (Option<String>, Option<String>) {
    // Gauges without a phenomenon text fall back to an icon derived from
    // temperature, precipitation and visibility.
    if station.phenomenon.trim().is_empty() {
        crate::provider::current_icon_at(
            station.temperature,
            station.precipitation,
            station.visibility_m,
            None,
            lon,
            Some(is_day),
        )
    } else {
        let (condition, icon) = condition_icon(&station.phenomenon, is_day);
        (Some(condition.to_string()), Some(icon.to_string()))
    }
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let (stamp, stations) = fetch_observations()?;
    // Prefer synoptic weather stations with pressure and wind; the feed also
    // lists river/coastal gauges that only measure temperature.
    let (dist_km, station) = nearest_where(&stations, lat, lon, complete_station)
        .or_else(|| nearest_where(&stations, lat, lon, |s| s.temperature.is_some()))
        .ok_or_else(|| "no Estonian station nearby".to_string())?;
    let utc = stamp.unwrap_or_else(Utc::now);
    let timestamp = local_timestamp(utc, lat, lon);
    let is_day = crate::provider::is_solar_day_ts(&timestamp, lon);
    let (condition, icon) = current_condition(station, is_day, lon);
    let precipitation_60 = station.precipitation;
    Ok(CurrentResponse {
        weather: CurrentWeather {
            timestamp,
            source_id: Some(1),
            icon,
            condition,
            temperature: station.temperature,
            dew_point: super::dew_point_c(station.temperature, station.humidity),
            relative_humidity: station.humidity,
            pressure_msl: station.pressure,
            visibility: station.visibility_m,
            cloud_cover: None,
            precipitation_60,
            sunshine_60: None,
            solar_60: station.global_radiation.map(|w| w / 1000.0),
            wind_speed_10: station.wind_speed,
            wind_direction_10: station.wind_direction,
            wind_gust_speed_10: station.wind_gust,
        },
        sources: vec![WeatherSource {
            id: 1,
            station_name: Some(station.name.clone()),
            height: None,
            distance: Some(dist_km * 1000.0),
        }],
        fallback: false,
    })
}

fn parse_forecast_daily(xml: &str) -> Vec<crate::api::DailyForecast> {
    forecast_blocks(xml)
        .into_iter()
        .filter_map(|(date, body)| {
            let day = crate::provider::xml::blocks(body, "<day>", "</day>").into_iter().next();
            let night = crate::provider::xml::blocks(body, "<night>", "</night>").into_iter().next();
            let t_max = day.and_then(|d| crate::provider::xml::f64(d, "tempmax"));
            let t_min = night
                .and_then(|n| crate::provider::xml::f64(n, "tempmin"))
                .or_else(|| day.and_then(|d| crate::provider::xml::f64(d, "tempmin")));
            let phen = day.and_then(|d| crate::provider::xml::text(d, "phenomenon")).unwrap_or_default();
            let (cond, icon) = {
                let l = phen.to_ascii_lowercase();
                if l.contains("thunder") {
                    ("thunderstorm", "thunderstorm")
                } else if l.contains("snow") || l.contains("sleet") {
                    ("snow", "snow")
                } else if l.contains("rain") || l.contains("shower") {
                    ("rain", "rain")
                } else if l.contains("fog") {
                    ("fog", "fog")
                } else if l.contains("clear") {
                    ("dry", "clear-day")
                } else if l.contains("few") || l.contains("variable") {
                    ("dry", "partly-cloudy-day")
                } else {
                    ("dry", "cloudy")
                }
            };
            if t_min.is_none() && t_max.is_none() {
                return None;
            }
            Some(crate::api::DailyForecast {
                date: date.to_string(),
                tmin: t_min,
                tmax: t_max,
                precipitation: None,
                precipitation_q10: None,
                precipitation_q90: None,
                sunshine_min: None,
                condition: Some(cond.to_string()),
                icon: Some(icon.to_string()),
            })
        })
        .collect()
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    // Hourly curves come from Open-Meteo; populate the 4-day official daily
    // summary from Ilmateenistus's cached `forecast.php` XML and fill days
    // 5–10 from the Open-Meteo hourly records.
    let mut resp = crate::provider::open_meteo::weather(lat, lon)?;
    resp.hourly_open_meteo = true;
    if let Ok(bytes) = cached_get_bytes(
        FORECAST_URL,
        &[("lang", "eng".to_string())],
        BODY_LIMIT,
        StdDuration::from_secs(900),
    ) {
        let daily = parse_forecast_daily(&String::from_utf8_lossy(&bytes));
        if !daily.is_empty() {
            let daily = crate::provider::ensure_today_daily(daily, &resp.weather, lat, lon, Utc::now());
            let (daily, _) =
                crate::provider::append_aggregated_daily_tail(daily, &resp.weather, 10);
            resp.daily = daily;
        }
    }
    Ok(resp)
}

fn uv_report(
    station: &ObsStation,
    timestamp: String,
    lat: f64,
    lon: f64,
    utc: DateTime<Utc>,
) -> Option<OfficialUvReport> {
    // shortcut: observations only carry the current UV index at Pärnu and
    // Haapsalu, not a daily forecast; a positive reading stands in for the
    // official daily value until a daily peak feed exists.
    let today = station.uvindex?.round().clamp(0.0, 255.0) as u8;
    if today == 0 {
        return None;
    }
    let forecast_day = parse_ts(&timestamp)
        .map(|ts| ts.date_naive().to_string())
        .unwrap_or_else(|| crate::provider::local_date(lat, lon, utc).to_string());
    Some(OfficialUvReport {
        last_update: timestamp,
        forecast_day,
        station: station.name.clone(),
        today,
        tomorrow: None,
        dayafter: None,
    })
}

pub fn official_uv(lat: f64, lon: f64) -> ApiResult<Option<OfficialUvReport>> {
    let (stamp, stations) = fetch_observations()?;
    let Some((_, station)) = nearest_where(&stations, lat, lon, |s| s.uvindex.is_some()) else {
        return Ok(None);
    };
    let utc = stamp.unwrap_or_else(Utc::now);
    let timestamp = local_timestamp(utc, lat, lon);
    Ok(uv_report(station, timestamp, lat, lon, utc))
}

// ---- 4-day text report ----

/// Split the forecast XML into `(date, inner_xml)` pairs using the
/// `<forecast date="...">` wrapper; the inner text contains `<day>`/`<night>`.
fn forecast_blocks(xml: &str) -> Vec<(String, &str)> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(index) = rest.find("<forecast date=\"") {
        let after = &rest[index + "<forecast date=\"".len()..];
        let Some(quote) = after.find('"') else { break };
        let date = after[..quote].to_string();
        let Some(gt) = after[quote + 1..].find('>') else { break };
        let body = &after[quote + 1 + gt + 1..];
        let Some(end) = body.find("</forecast>") else { break };
        out.push((date, &body[..end]));
        rest = &body[end + "</forecast>".len()..];
    }
    out
}

fn parse_forecast_report(xml: &str) -> Option<DwdReport> {
    let mut forecasts = Vec::new();
    let mut headline = String::new();
    for (date, body) in forecast_blocks(xml) {
        for (tag, label) in [("night", "Night"), ("day", "Day")] {
            let Some(part) = crate::provider::xml::blocks(body, &format!("<{tag}>"), &format!("</{tag}>"))
                .into_iter()
                .next()
            else {
                continue;
            };
            let phenomenon = crate::provider::xml::text(part, "phenomenon").unwrap_or_default();
            let text = crate::provider::xml::text(part, "text").unwrap_or_default();
            if phenomenon.trim().is_empty() && text.trim().is_empty() {
                continue;
            }
            if headline.is_empty() && !phenomenon.trim().is_empty() {
                headline = format!("Forecast for Estonia: {}", phenomenon.trim());
            }
            let tmin = crate::provider::xml::f64(part, "tempmin");
            let tmax = crate::provider::xml::f64(part, "tempmax");
            let mut content = String::new();
            if !phenomenon.trim().is_empty() {
                content.push_str(phenomenon.trim());
            }
            if let (Some(lo), Some(hi)) = (tmin, tmax) {
                if !content.is_empty() {
                    content.push_str(" · ");
                }
                content.push_str(&format!("{lo}…{hi} °C"));
            }
            if !text.trim().is_empty() {
                if !content.is_empty() {
                    content.push_str("\n\n");
                }
                content.push_str(text.trim());
            }
            forecasts.push(ReportForecast {
                title: format!("{date} – {label}"),
                text: content,
            });
        }
    }
    if forecasts.is_empty() {
        return None;
    }
    if headline.is_empty() {
        headline = "Forecast for Estonia".to_string();
    }
    Some(DwdReport {
        region: "EE".to_string(),
        area_name: "Estonia".to_string(),
        office: "Estonian Environment Agency".to_string(),
        issued: String::new(),
        headline,
        synoptic: String::new(),
        warn_short: String::new(),
        warn_medium: String::new(),
        forecasts,
    })
}

pub fn report(_lat: f64, _lon: f64) -> ApiResult<Option<DwdReport>> {
    let bytes = cached_get_bytes(
        FORECAST_URL,
        &[("lang", "eng".to_string())],
        BODY_LIMIT,
        StdDuration::from_secs(900),
    )?;
    let xml = String::from_utf8_lossy(&bytes);
    Ok(parse_forecast_report(&xml))
}

// ---- warnings: MeteoAlarm polygons + county warning feed ----

const COUNTIES: [(&str, f64, f64); 15] = [
    ("harju", 59.437, 24.754),
    ("hiiu", 58.999, 22.747),
    ("ida-viru", 59.377, 27.413),
    ("jogeva", 58.746, 26.395),
    ("jarva", 58.886, 25.557),
    ("laane", 58.944, 23.541),
    ("laane-viru", 59.351, 26.361),
    ("polva", 58.060, 27.070),
    ("parnu", 58.386, 24.497),
    ("rapla", 59.007, 24.793),
    ("saare", 58.248, 22.504),
    ("tartu", 58.378, 26.729),
    ("valga", 57.778, 26.047),
    ("viljandi", 58.364, 25.590),
    ("voru", 57.846, 27.019),
];

fn ascii_fold(s: &str) -> String {
    s.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'õ' | 'ö' => 'o',
            'ä' => 'a',
            'ü' => 'u',
            'š' => 's',
            'ž' => 'z',
            other => other,
        })
        .collect()
}

/// Normalise `"Jõgeva maakond"` / `"Jogeva county"` to `"jogeva"` so county
/// names in the feed match the hardcoded `COUNTIES` keys.
fn county_key(raw: &str) -> String {
    let lower = ascii_fold(raw.trim());
    let trimmed = lower
        .strip_suffix(" maakond")
        .or_else(|| lower.strip_suffix(" county"))
        .unwrap_or(&lower)
        .trim();
    trimmed.to_string()
}

fn nearest_county(lat: f64, lon: f64) -> &'static str {
    COUNTIES
        .iter()
        .min_by(|a, b| {
            crate::pollen::distance_km(lat, lon, a.1, a.2)
                .total_cmp(&crate::pollen::distance_km(lat, lon, b.1, b.2))
        })
        .map(|(name, _, _)| *name)
        .unwrap_or("harju")
}

/// The warning feed lists multiple counties per row separated by `,` or `;`;
/// check either the Estonian or English area string.
fn area_matches(area_est: &str, area_eng: &str, county: &str) -> bool {
    [area_est, area_eng].into_iter().any(|area| {
        area.split([',', ';']).any(|part| {
            let key = county_key(part);
            !key.is_empty() && key == county
        })
    })
}

fn local_wall_time(date: NaiveDate, time: NaiveTime, lat: f64, lon: f64) -> Option<DateTime<FixedOffset>> {
    let offset = crate::provider::local_date_offset(
        ProviderId::Ilmateenistus,
        lat,
        lon,
        &date.to_string(),
    );
    offset.from_local_datetime(&date.and_time(time)).single()
}

/// Warning text is free-form: the phenomenon is everything before the first
/// `YYYY-MM-DD HH:MM` pair, and the first two timestamps are onset and
/// expiry (expiry may be absent).
fn parse_content(
    content: &str,
    lat: f64,
    lon: f64,
) -> (String, Option<DateTime<FixedOffset>>, Option<DateTime<FixedOffset>>) {
    // Scan whitespace tokens so date/time pairs split by punctuation still parse.
    let tokens: Vec<&str> = content.split_whitespace().collect();
    let mut times = Vec::new();
    let mut first_time_token = None;
    let mut i = 0;
    while i + 1 < tokens.len() {
        let date_tok = tokens[i].trim_end_matches(['.', ',']);
        let time_tok = tokens[i + 1].trim_end_matches(['.', ',']);
        if let (Ok(date), Ok(time)) = (
            NaiveDate::parse_from_str(date_tok, "%Y-%m-%d"),
            NaiveTime::parse_from_str(time_tok, "%H:%M"),
        ) {
            if first_time_token.is_none() {
                first_time_token = Some(i);
            }
            if let Some(dt) = local_wall_time(date, time, lat, lon) {
                times.push(dt);
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    let phenomenon = first_time_token
        .map(|end| tokens[..end].join(" "))
        .unwrap_or_default()
        .trim_matches(|c: char| c.is_whitespace() || c == '.' || c == ',' || c == '-' || c == ':')
        .to_string();
    (phenomenon, times.first().copied(), times.get(1).copied())
}

/// Heuristic severity: the county feed has no numeric scale, only text.
fn severity_for(phenomenon: &str) -> &'static str {
    let p = ascii_fold(phenomenon);
    if p.contains("thunder") || p.contains("storm") || p.contains("heavy rain") || p.contains("flood") {
        "severe"
    } else {
        "moderate"
    }
}

/// Map English/Estonian warning text to coarse hazard categories for
/// deduplicating `hoiatus.php` rows against MeteoAlarm alerts.
fn hazard_categories(text: &str) -> Vec<&'static str> {
    let lower = ascii_fold(text);
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphabetic())
        .filter(|w| !w.is_empty())
        .collect();
    let has = |stems: &[&str]| words.iter().any(|word| stems.iter().any(|stem| word.starts_with(stem)));
    let mut out = Vec::new();
    let mut add = |category: &'static str, stems: &[&str]| {
        if has(stems) && !out.contains(&category) {
            out.push(category);
        }
    };
    add("fog", &["fog", "mist", "udu"]);
    add("wind", &["wind", "gust", "tuul"]);
    add("rain", &["rain", "shower", "vihm"]);
    add("snow_ice", &["snow", "sleet", "ice", "icy", "icing", "slippery", "lumi", "lobjakas", "jaa", "libed"]);
    add("thunder", &["thunder", "lightning", "aike", "storm", "torm"]);
    add("heat", &["heat", "kuum"]);
    add("cold", &["cold", "kulm"]);
    add("flood", &["flood", "uleujutus"]);
    out
}

fn parse_hoiatus(xml: &str) -> Vec<(i64, String, String, String, String)> {
    let mut out = Vec::new();
    for block in crate::provider::xml::blocks(xml, "<warning>", "</warning>") {
        let timestamp = crate::provider::xml::text(block, "timestamp")
            .and_then(|s| s.trim().parse::<i64>().ok())
            .unwrap_or(0);
        let area_est = crate::provider::xml::text(block, "area_est").unwrap_or_default();
        let area_eng = crate::provider::xml::text(block, "area_eng").unwrap_or_default();
        let content_est = crate::provider::xml::text(block, "content_est").unwrap_or_default();
        let content_eng = crate::provider::xml::text(block, "content_eng").unwrap_or_default();
        if content_est.trim().is_empty() && content_eng.trim().is_empty() {
            continue;
        }
        out.push((timestamp, area_est, area_eng, content_est, content_eng));
    }
    out
}

fn alert_text(alert: &Alert) -> String {
    [
        alert.event_en.as_deref(),
        alert.headline_en.as_deref(),
        alert.description_en.as_deref(),
        alert.event_de.as_deref(),
        alert.headline_de.as_deref(),
        alert.description_de.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" ")
}

/// Time span used for duplicate detection; alerts without expiry are treated
/// as lasting 7 days so they still overlap matching warnings.
fn window(alert: &Alert) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    let start = parse_ts(&alert.onset)?.with_timezone(&Utc);
    let end = alert
        .expires
        .as_deref()
        .and_then(parse_ts)
        .map(|t| t.with_timezone(&Utc))
        .unwrap_or(start + Duration::days(7));
    Some((start, end))
}

fn alerts_overlap(a: &Alert, b: &Alert) -> bool {
    let (Some((a0, a1)), Some((b0, b1))) = (window(a), window(b)) else {
        return false;
    };
    a0 < b1 && b0 < a1
}

fn parse_hoiatus_alerts(
    xml: &str,
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> Vec<Alert> {
    let county = nearest_county(lat, lon);
    let mut alerts = Vec::new();
    for (timestamp, area_est, area_eng, content_est, content_eng) in parse_hoiatus(xml) {
        if !area_matches(&area_est, &area_eng, county) {
            continue;
        }
        let content = if content_eng.trim().is_empty() {
            content_est.as_str()
        } else {
            content_eng.as_str()
        };
        let (phenomenon, onset, expires) = parse_content(content, lat, lon);
        let Some(onset) = onset else { continue };
        if expires.is_some_and(|end| end.with_timezone(&Utc) <= now) {
            continue;
        }
        let area = if area_eng.trim().is_empty() {
            area_est.trim().to_string()
        } else {
            area_eng.trim().to_string()
        };
        let event = if phenomenon.is_empty() {
            "Weather warning".to_string()
        } else {
            phenomenon.clone()
        };
        let headline = format!(
            "{} warning for {}",
            event,
            if area.is_empty() { "Estonia" } else { area.as_str() }
        );
        let external_id = format!(
            "ilmateenistus-{}-{}-{}",
            area_est.trim(),
            timestamp,
            phenomenon
        );
        alerts.push(Alert {
            id: crate::provider::fnv1a_id(&external_id),
            severity: Some(severity_for(&event).to_string()),
            onset: onset.to_rfc3339(),
            expires: expires.map(|e| e.to_rfc3339()),
            event_de: None,
            event_en: Some(event),
            headline_de: None,
            headline_en: Some(headline),
            description_de: None,
            description_en: Some(content.trim().to_string()),
            instruction_de: None,
            instruction_en: None,
            source: AlertSource::Dwd,
            is_civil: Some(false),
            alert_source_label: Some("Ilmateenistus".to_string()),
            external_id: Some(external_id),
            area_desc: (!area.is_empty()).then_some(area),
            sender_name: Some("Estonian Environment Agency".to_string()),
            url: None,
            is_cancel: false,
            scope: crate::api::WarningScope::Commune,
        });
    }
    alerts
}

/// Append county alerts that are not already covered by a MeteoAlarm alert
/// (same overlapping window plus matching hazard category, or event-name
/// containment when categories are unknown).
fn merge_hoiatus(
    alerts: &mut Vec<Alert>,
    meteoalarm_count: usize,
    xml: &str,
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) {
    let existing_count = meteoalarm_count.min(alerts.len());
    for alert in parse_hoiatus_alerts(xml, lat, lon, now) {
        let categories = hazard_categories(&alert_text(&alert));
        let duplicate = alerts[..existing_count].iter().any(|existing| {
            if !alerts_overlap(existing, &alert) {
                return false;
            }
            let existing_categories = hazard_categories(&alert_text(existing));
            if !categories.is_empty() && !existing_categories.is_empty() {
                categories.iter().any(|c| existing_categories.contains(c))
            } else {
                let event = alert.event_en.as_deref().unwrap_or("").to_ascii_lowercase();
                !event.is_empty() && alert_text(existing).to_ascii_lowercase().contains(&event)
            }
        });
        if !duplicate {
            alerts.push(alert);
        }
    }
}

/// Combine MeteoAlarm polygons with county alerts. Either source alone is
/// enough to answer; only when both fail is an error returned.
fn combine_alerts(
    meteoalarm: ApiResult<AlertsResponse>,
    hoiatus: ApiResult<Vec<u8>>,
    lat: f64,
    lon: f64,
) -> ApiResult<AlertsResponse> {
    let mut meteo_err = None;
    let mut resp = match meteoalarm {
        Ok(resp) => resp,
        Err(error) => {
            meteo_err = Some(error);
            AlertsResponse {
                alerts: Vec::new(),
                location: None,
                civil_failed: true,
                civil_fetched_at: None,
            }
        }
    };
    let meteoalarm_count = resp.alerts.len();
    match hoiatus {
        Ok(bytes) => {
            let xml = String::from_utf8_lossy(&bytes);
            merge_hoiatus(&mut resp.alerts, meteoalarm_count, &xml, lat, lon, Utc::now());
            if let Some(meteo) = meteo_err
                && resp.alerts.is_empty() {
                    return Err(format!("{meteo}; hoiatus had no warnings"));
                }
        }
        Err(error) => {
            if let Some(meteo) = meteo_err {
                return Err(format!("{meteo}; hoiatus: {error}"));
            }
            // MeteoAlarm answered but the national feed failed: keep the
            // partial answer marked incomplete for notification cleanup.
            resp.civil_failed = true;
        }
    }
    Ok(resp)
}

pub fn alerts(lat: f64, lon: f64) -> ApiResult<AlertsResponse> {
    let meteoalarm = super::meteoalarm::alerts(lat, lon);
    let hoiatus = cached_get_bytes(
        WARN_URL,
        &[("lang", "eng".to_string())],
        BODY_LIMIT,
        StdDuration::from_secs(300),
    );
    combine_alerts(meteoalarm, hoiatus, lat, lon)
}

// ---- radar: GeoServer WMS composites + nowcasting ----

const WMS_URL: &str = "https://ilmgs.envir.ee/geoserver/ilm/wms";
const PAST_LAYER: &str = "ilm:cmp_cap";
const FORECAST_LAYER: &str = "ilm:nowcasting";
const RADAR_TILE_LIMIT: u64 = 2 * 1024 * 1024;
const RADAR_TTL: StdDuration = StdDuration::from_secs(120);
const PAST_FRAMES: i64 = 24;
const FORECAST_FRAMES: i64 = 18;

/// Estonia's `opera_radar` style stops (mm/h): `(r, g, b, value)` where the
/// value lands in the matching `color_rgba_for` band. `#C0C0C0` is nodata.
const RADAR_STOPS: [((u8, u8, u8), i16); 9] = [
    ((0, 153, 204), 10),
    ((0, 85, 136), 10),
    ((125, 207, 70), 25),
    ((27, 168, 36), 25),
    ((245, 245, 63), 60),
    ((240, 189, 49), 60),
    ((255, 125, 37), 100),
    ((242, 0, 0), 200),
    ((255, 69, 255), 200),
];

fn floor_five(now: DateTime<Utc>) -> DateTime<Utc> {
    now - Duration::minutes((now.minute() % 5) as i64) - Duration::seconds(now.second() as i64)
}

/// Latest available `cmp_cap` slot: the capabilities `time` dimension default
/// for the layer, falling back to the previous 5-minute slot.
fn latest_past_slot(now: DateTime<Utc>) -> DateTime<Utc> {
    let params = [
        ("service", "WMS".to_string()),
        ("request", "GetCapabilities".to_string()),
        ("version", "1.3.0".to_string()),
    ];
    cached_get_bytes(WMS_URL, &params, 256 * 1024, RADAR_TTL)
        .ok()
        .and_then(|bytes| {
            let xml = String::from_utf8_lossy(&bytes);
            crate::provider::wms_layer_default_time(&xml, "cmp_cap")
        })
        .map(floor_five)
        .filter(|t| *t <= floor_five(now))
        .unwrap_or_else(|| floor_five(now) - Duration::minutes(5))
}

/// Map one `opera_radar` pixel to the shared palette; transparent (dry or
/// nodata `#C0C0C0`) pixels stay transparent.
fn ee_value(r: u8, g: u8, b: u8, alpha: u8) -> Option<i16> {
    if alpha == 0 || (r, g, b) == (192, 192, 192) {
        return None;
    }
    if let Some((_, value)) = RADAR_STOPS.iter().find(|(rgb, _)| *rgb == (r, g, b)) {
        return Some(*value);
    }
    // Anti-aliased edge pixels between two stops: nearest stop within a
    // small colour distance still counts as rain.
    crate::provider::nearest_palette_value((r, g, b), &RADAR_STOPS, 3 * 40 * 40)
}

fn recolor_ee_png(
    bytes: &[u8],
    north: f64,
    south: f64,
    west: f64,
    east: f64,
) -> Option<RadarOverlayImage> {
    let (width, height, rgba) = decode_png_rgba(bytes).ok()?;
    let mut out = vec![0u8; rgba.len()];
    for (src, dst) in rgba.as_chunks::<4>().0.iter().zip(out.as_chunks_mut::<4>().0) {
        if let Some(value) = ee_value(src[0], src[1], src[2], src[3]) {
            dst.copy_from_slice(&color_rgba_for(value));
        }
    }
    Some(RadarOverlayImage { width, height, north, south, west, east, rgba: out })
}

fn wms_url(layer: &str, time: DateTime<Utc>, bbox: (f64, f64, f64, f64)) -> String {
    format!(
        "{WMS_URL}?service=WMS&version=1.3.0&request=GetMap&layers={layer}&styles=opera_radar&format=image/png&transparent=true&crs=EPSG:3857&bbox={:.1},{:.1},{:.1},{:.1}&width=512&height=512&time={}",
        bbox.0, bbox.1, bbox.2, bbox.3,
        time.format("%Y-%m-%dT%H:%M:%SZ")
    )
}

fn fetch_frames(
    lat: f64,
    lon: f64,
    jobs: &[(DateTime<Utc>, &'static str)],
    radius_m: f64,
) -> Vec<(DateTime<Utc>, RadarOverlayImage)> {
    let (min_x, min_y, max_x, max_y, north, south, west, east) =
        crate::provider::wms_mercator_box(lat, lon, radius_m);
    let bbox = (min_x, min_y, max_x, max_y);
    map_ordered(jobs, 6, |(time, layer)| {
        let url = wms_url(layer, *time, bbox);
        let bytes = cached_get_bytes(&url, &[], RADAR_TILE_LIMIT, RADAR_TTL).ok()?;
        recolor_ee_png(&bytes, north, south, west, east).map(|img| (*time, img))
    })
    .into_iter()
    .flatten()
    .collect()
}

/// Frame jobs anchored at the newest composite slot: `PAST_FRAMES` past slots
/// (5-minute steps) plus `FORECAST_FRAMES` nowcast slots (+5..+90 min).
fn frame_jobs(latest: DateTime<Utc>) -> Vec<(DateTime<Utc>, &'static str)> {
    let mut jobs: Vec<(DateTime<Utc>, &'static str)> = (0..PAST_FRAMES)
        .rev()
        .map(|i| (latest - Duration::minutes(i * 5), PAST_LAYER))
        .collect();
    jobs.extend((1..=FORECAST_FRAMES).map(|i| (latest + Duration::minutes(i * 5), FORECAST_LAYER)));
    jobs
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
    let latest = latest_past_slot(now);
    let mut jobs = frame_jobs(latest);
    if widget.is_some() {
        let timestamps: Vec<String> = jobs.iter()
            .map(|(t, _)| crate::provider::to_local_rfc3339(
                &t.to_rfc3339(), ProviderId::Ilmateenistus, lat, lon,
            ))
            .collect();
        jobs = limit_radar_frames(jobs, &timestamps, now, widget, WIDGET_FALLBACK_5MIN);
    }
    let radius = crate::settings::radar_radius_m(coverage) as f64;
    let fetched = fetch_frames(lat, lon, &jobs, radius);
    let has_forecast = fetched.iter().any(|(t, _)| *t > latest);
    let frames: Vec<(String, RadarFrameData)> = fetched
        .into_iter()
        .map(|(time, img)| {
            (
                crate::provider::to_local_rfc3339(&time.to_rfc3339(), ProviderId::Ilmateenistus, lat, lon),
                RadarFrameData::Overlay(img),
            )
        })
        .collect();
    if frames.is_empty() {
        return Err("Ilmateenistus radar frames unavailable".to_string());
    }
    Ok(RadarFrames { frames, has_forecast, quota: None })
}

/// Rain nowcast from the newest composite plus the nowcast frames. The
/// forecast horizon (+90 min) is shorter than the shared two-hour wording,
/// so a dry outlook stays hidden (`None`) instead of claiming two dry hours.
pub fn rain_nowcast(
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
    coverage: &str,
) -> ApiResult<Option<Nowcast>> {
    let latest = latest_past_slot(now);
    let mut jobs: Vec<(DateTime<Utc>, &'static str)> = (0..3)
        .rev()
        .map(|i| (latest - Duration::minutes(i * 5), PAST_LAYER))
        .collect();
    jobs.extend((1..=FORECAST_FRAMES).map(|i| (latest + Duration::minutes(i * 5), FORECAST_LAYER)));
    let radius = crate::settings::radar_radius_m(coverage) as f64;
    let fetched = fetch_frames(lat, lon, &jobs, radius);
    if fetched.is_empty() {
        return Err("Ilmateenistus radar frames unavailable".to_string());
    }
    Ok(nowcast_from_frames(&fetched, lat, lon, now))
}

fn nowcast_from_frames(
    fetched: &[(DateTime<Utc>, RadarOverlayImage)],
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> Option<Nowcast> {
    let mut samples: Vec<(DateTime<FixedOffset>, i16)> = fetched
        .iter()
        .filter_map(|(time, img)| {
            let wet = crate::radar::overlay_is_wet(img, lat, lon)?;
            let ts = crate::provider::to_local_dt(*time, ProviderId::Ilmateenistus, lat, lon);
            Some((ts, if wet { 10 } else { 0 }))
        })
        .collect();
    if samples.is_empty() {
        return None;
    }
    samples.sort_by_key(|(ts, _)| *ts);
    match crate::radar::nowcast_from_samples(samples, now) {
        Some(Nowcast::Raining { ends_at }) => Some(Nowcast::Raining { ends_at }),
        Some(Nowcast::Starting { starts_in_min, ends_at }) => {
            Some(Nowcast::Starting { starts_in_min, ends_at })
        }
        Some(Nowcast::Dry) | None => None,
    }
}

/// Estonian observation stations as map markers.
pub fn station_markers_in_bbox(_north: f64, _south: f64, _west: f64, _east: f64) -> ApiResult<Vec<crate::stations::StationMarker>> {
    let (_, stations) = fetch_observations()?;
    Ok(stations
        .into_iter()
        .map(|s| crate::stations::StationMarker {
            id: format!("ilmateenistus:{}", s.name),
            name: s.name,
            lat: s.lat,
            lon: s.lon,
            elevation_m: None,
        })
        .collect())
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["EE"],
    tz: TzRule::EuDst(120),
    base_credits: &[(
        "Estonian Environment Agency (CC BY 4.0)",
        "https://www.ilmateenistus.ee",
    )],
    forecast_days: 10,
    current: CurrentHandler::Native(super::ilmateenistus::current_weather),
    weather: WeatherHandler::OpenMeteoHourlyByDesign(super::ilmateenistus::weather),
    alerts: AlertsHandler::NativePlusMeteoAlarm(super::ilmateenistus::alerts),
    official_uv: Some(super::ilmateenistus::official_uv),
    report: ReportHandler::Simple(super::ilmateenistus::report),
    rain_nowcast: RainNowcastHandler::WithCoverage(super::ilmateenistus::rain_nowcast),
    radar: RadarHandler::Coverage {
        frames: super::ilmateenistus::radar_frames,
        widget: super::ilmateenistus::widget_radar_frames,
    },
    station_markers: StationMarkersHandler::Bbox(super::ilmateenistus::station_markers_in_bbox),
    ..ProviderSpec::new(
        super::ProviderId::Ilmateenistus,
        "ilmateenistus",
        "Estonian Environment Agency (Ilmateenistus)",
    )
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_observations_and_filters_missing_temperature() {
        let xml = include_str!("../../../../tests/fixtures/ilmateenistus_obs.xml");
        let (stamp, stations) = parse_observations(xml);
        assert!(stamp.is_some());
        assert_eq!(stations.len(), 11);
        let tallinn = stations.iter().find(|s| s.name == "Tallinn-Harku").unwrap();
        assert_eq!(tallinn.temperature, Some(3.1));
        assert_eq!(tallinn.humidity, Some(90.9));
        assert_eq!(tallinn.pressure, Some(1014.8));
        assert_eq!(tallinn.wind_speed, Some(3.0 * 3.6));
        assert_eq!(tallinn.wind_gust, Some(4.0 * 3.6));
        assert_eq!(tallinn.wind_direction, Some(243.0));
        assert_eq!(tallinn.visibility_m, Some(35_000.0));
        assert_eq!(tallinn.phenomenon, "Overcast");
        let old = stations.iter().find(|s| s.name == "Naissaare").unwrap();
        assert_eq!(old.temperature, None);
    }

    #[test]
    fn current_prefers_complete_stations_and_falls_back_to_condition_icon() {
        let xml = include_str!("../../../../tests/fixtures/ilmateenistus_obs.xml");
        let (stamp, stations) = parse_observations(xml);
        // Tallinn center is closest to Tallinn-Harku (not the temperature-less Naissaare).
        let (dist, station) = nearest_where(&stations, 59.437, 24.754, complete_station).unwrap();
        assert!(dist < 20.0, "{dist}");
        assert_eq!(station.name, "Tallinn-Harku");
        // Kuressaare linn only measures temperature; the synoptic station
        // Roomassaare is chosen instead.
        let (dist, station) = nearest_where(&stations, 58.248, 22.504, complete_station).unwrap();
        assert!(dist < 10.0, "{dist}");
        assert_eq!(station.name, "Roomassaare");
        let temp_only = stations.iter().find(|s| s.name == "Kuressaare linn").unwrap();
        assert!(!complete_station(temp_only));
        let (condition, icon) = current_condition(temp_only, true, 22.49);
        assert_eq!(condition.as_deref(), Some("dry"));
        assert_eq!(icon.as_deref(), Some("partly-cloudy-day"));
        let (condition, icon) = current_condition(temp_only, false, 22.49);
        assert_eq!(condition.as_deref(), Some("dry"));
        assert_eq!(icon.as_deref(), Some("partly-cloudy-night"));
        let mut rainy = temp_only.clone();
        rainy.precipitation = Some(2.0);
        let (condition, icon) = current_condition(&rainy, true, 22.49);
        assert_eq!(condition.as_deref(), Some("rain"));
        assert_eq!(icon.as_deref(), Some("rain"));
        let timestamp = local_timestamp(stamp.unwrap(), 59.437, 24.754);
        assert!(timestamp.ends_with("+02:00"), "{timestamp}");
        assert_eq!(condition_icon("Moderate rain", true), ("rain", "rain"));
        assert_eq!(condition_icon("Cloudy with some clear spells", true), ("dry", "partly-cloudy-day"));
        assert_eq!(condition_icon("Fog", false), ("fog", "fog"));
        assert_eq!(condition_icon("Light sleet", true), ("sleet", "sleet"));
    }

    #[test]
    fn official_uv_ignores_zero_live_values() {
        let xml = include_str!("../../../../tests/fixtures/ilmateenistus_obs.xml");
        let (stamp, stations) = parse_observations(xml);
        let parnu = stations.iter().find(|s| s.name == "Pärnu").unwrap();
        assert_eq!(parnu.uvindex, Some(0.0));
        let timestamp = local_timestamp(stamp.unwrap(), 59.437, 24.754);
        let utc = stamp.unwrap();
        assert!(uv_report(parnu, timestamp.clone(), 59.437, 24.754, utc).is_none());
        let mut low = parnu.clone();
        low.uvindex = Some(0.3);
        assert!(uv_report(&low, timestamp.clone(), 59.437, 24.754, utc).is_none());
        let mut sunny = parnu.clone();
        sunny.uvindex = Some(5.4);
        let report = uv_report(&sunny, timestamp, 59.437, 24.754, utc).expect("positive UV report");
        assert_eq!(report.today, 5);
        assert_eq!(report.station, "Pärnu");
        assert!(report.forecast_day.starts_with("2026-12-18"));
    }

    #[test]
    fn folds_uppercase_estonian_letters_and_matches_words() {
        assert_eq!(ascii_fold("Äike"), "aike");
        assert_eq!(ascii_fold("Üleujutus"), "uleujutus");
        assert_eq!(county_key("Jõgeva maakond"), "jogeva");
        assert!(hazard_categories("Äike. 2026-12-18 04:00").contains(&"thunder"));
        assert!(hazard_categories("Üleujutus").contains(&"flood"));
        assert!(!hazard_categories("road surface is wet").contains(&"snow_ice"));
        assert!(hazard_categories("Road is icy").contains(&"snow_ice"));
    }

    #[test]
    fn parses_forecast_daily_from_xml() {
        let xml = r#"<forecasts><forecast date="2026-12-22"><night><tempmin>-4</tempmin></night><day><phenomenon>Light snow</phenomenon><tempmax>1</tempmax></day></forecast></forecasts>"#;
        let daily = parse_forecast_daily(xml);
        assert_eq!(daily.len(), 1);
        assert_eq!(daily[0].tmin, Some(-4.0));
        assert_eq!(daily[0].tmax, Some(1.0));
        assert_eq!(daily[0].icon.as_deref(), Some("snow"));
    }

    #[test]
    fn parses_forecast_report_days_and_parts() {
        let xml = include_str!("../../../../tests/fixtures/ilmateenistus_forecast.xml");
        let report = parse_forecast_report(xml).unwrap();
        assert_eq!(report.office, "Estonian Environment Agency");
        assert_eq!(report.area_name, "Estonia");
        assert_eq!(report.forecasts.len(), 8);
        assert_eq!(report.forecasts[0].title, "2026-12-18 – Night");
        assert!(report.forecasts[0].text.contains("Moderate rain"));
        assert!(!report.headline.is_empty());
    }

    #[test]
    fn partial_feed_failure_marks_the_answer_incomplete() {
        let xml = br#"<warnings><warning>
            <timestamp>1</timestamp>
            <area_est>Harju maakond</area_est>
            <area_eng>Harju County</area_eng>
            <content_est>Udu. 2099-01-01 04:00 - 2099-01-01 16:00</content_est>
            <content_eng>Fog 2099-01-01 04:00 - 2099-01-01 16:00</content_eng>
        </warning></warnings>"#.to_vec();
        let empty = || Ok(AlertsResponse {
            alerts: Vec::new(),
            location: None,
            civil_failed: false,
            civil_fetched_at: None,
        });
        let meteo_err = || Err("meteoalarm offline".to_string());
        let hoiatus_err = || Err("hoiatus offline".to_string());
        // MeteoAlarm down, national feed answers: partial but usable.
        let partial = combine_alerts(meteo_err(), Ok(xml.clone()), 59.437, 24.754).unwrap();
        assert!(partial.civil_failed);
        assert!(!partial.alerts.is_empty());
        // National feed down, MeteoAlarm answers: also partial.
        assert!(combine_alerts(empty(), hoiatus_err(), 59.437, 24.754).unwrap().civil_failed);
        // Both down is still an error; both up is complete.
        assert!(combine_alerts(meteo_err(), hoiatus_err(), 59.437, 24.754).is_err());
        assert!(!combine_alerts(empty(), Ok(xml), 59.437, 24.754).unwrap().civil_failed);
    }

    #[test]
    fn parses_and_dedupes_hoiatus_warnings() {
        let xml = include_str!("../../../../tests/fixtures/ilmateenistus_warnings.xml");
        let now = parse_ts("2026-12-18T02:00:00Z").unwrap().with_timezone(&Utc);
        let harju = parse_hoiatus_alerts(xml, 59.437, 24.754, now);
        assert_eq!(harju.len(), 1);
        assert!(harju[0].event_en.as_deref().unwrap_or("").contains("Fog"));
        assert!(harju[0].area_desc.as_deref().unwrap_or("").contains("Harju"));
        assert!(harju[0].onset.ends_with("+02:00"), "{}", harju[0].onset);
        assert!(harju[0].expires.is_some());
        // Ida-Viru warning is not shown in Tallinn/Harju.
        let narva = parse_hoiatus_alerts(xml, 59.377, 28.190, now);
        assert_eq!(narva.len(), 1);
        assert!(narva[0].area_desc.as_deref().unwrap_or("").contains("Ida-Viru"));
        // Expired amendments are dropped.
        let later = parse_ts("2026-12-18T20:00:00Z").unwrap().with_timezone(&Utc);
        assert!(parse_hoiatus_alerts(xml, 59.437, 24.754, later).is_empty());

        // A matching MeteoAlarm fog warning suppresses the duplicate hoiatus row.
        let mut alerts = vec![Alert {
            id: 1,
            severity: Some("moderate".into()),
            onset: "2026-12-18T04:00:00+02:00".into(),
            expires: Some("2026-12-18T16:00:00+02:00".into()),
            event_de: None,
            event_en: Some("Fog Level 1".into()),
            headline_de: None,
            headline_en: Some("Yellow Fog Warning issued for Estonia - Harju".into()),
            description_de: None,
            description_en: None,
            instruction_de: None,
            instruction_en: None,
            source: AlertSource::Dwd,
            is_civil: Some(false),
            alert_source_label: Some("MeteoAlarm".into()),
            external_id: Some("meteoalarm-test".into()),
            area_desc: Some("Harju".into()),
            sender_name: None,
            url: None,
            is_cancel: false,
            scope: crate::api::WarningScope::Commune,
        }];
        merge_hoiatus(&mut alerts, 1, xml, 59.437, 24.754, now);
        assert_eq!(alerts.len(), 1, "duplicate fog warning must be merged");
        // A wind warning is distinct and stays.
        let mut wind = alerts.clone();
        wind[0].event_en = Some("Wind Level 1".into());
        wind[0].headline_en = Some("Yellow Wind Warning issued for Estonia - Harju".into());
        merge_hoiatus(&mut wind, 1, xml, 59.437, 24.754, now);
        assert_eq!(wind.len(), 2);
    }

    #[test]
    fn capabilities_default_time_gives_latest_cmp_slot() {
        let xml = include_str!("../../../../tests/fixtures/ee_wms_capabilities.xml");
        let latest = crate::provider::wms_layer_default_time(xml, "cmp_cap").expect("cmp default");
        assert_eq!(latest.to_rfc3339(), "2026-12-21T09:25:00+00:00");
        let forecast_end = crate::provider::wms_layer_default_time(xml, "nowcasting").expect("nowcasting default");
        assert_eq!(forecast_end.to_rfc3339(), "2026-12-21T10:55:00+00:00");
        // Forecast jobs run +5..+90 min after the newest composite slot.
        let jobs = frame_jobs(latest);
        assert_eq!(jobs.len() as i64, PAST_FRAMES + FORECAST_FRAMES);
        assert_eq!(jobs.first().unwrap().0, latest - Duration::minutes((PAST_FRAMES - 1) * 5));
        assert_eq!(jobs.last().unwrap(), &(latest + Duration::minutes(90), FORECAST_LAYER));
        assert!(crate::provider::wms_layer_default_time("<WMS_Capabilities/>", "cmp_cap").is_none());
    }

    #[test]
    fn opera_radar_palette_maps_exactly_and_skips_nodata() {
        assert_eq!(ee_value(0, 153, 204, 255), Some(10));
        assert_eq!(ee_value(0, 85, 136, 255), Some(10));
        assert_eq!(ee_value(125, 207, 70, 255), Some(25));
        assert_eq!(ee_value(27, 168, 36, 255), Some(25));
        assert_eq!(ee_value(245, 245, 63, 255), Some(60));
        assert_eq!(ee_value(240, 189, 49, 255), Some(60));
        assert_eq!(ee_value(255, 125, 37, 255), Some(100));
        assert_eq!(ee_value(242, 0, 0, 255), Some(200));
        assert_eq!(ee_value(255, 69, 255, 255), Some(200));
        // Dry (<0.1 mm/h, alpha 0) and nodata (#C0C0C0) stay transparent.
        assert_eq!(ee_value(0, 153, 204, 0), None);
        assert_eq!(ee_value(192, 192, 192, 76), None);
        assert_eq!(ee_value(192, 192, 192, 255), None);
        // Anti-aliased edge pixel near the green stop still counts.
        assert_eq!(ee_value(113, 195, 77, 255), Some(25));
    }

    #[test]
    fn radar_frame_fixture_recolors_to_shared_palette() {
        let bytes = include_bytes!("../../../../tests/fixtures/ee_radar_frame.png");
        let img = recolor_ee_png(bytes, 59.9, 59.0, 24.0, 25.5).expect("frame");
        assert_eq!((img.width, img.height), (512, 512));
        assert!(img.rgba.as_chunks::<4>().0.iter().any(|p| *p == color_rgba_for(10)));
        assert!(img.rgba.as_chunks::<4>().0.iter().any(|p| *p == color_rgba_for(25)));
        assert!(img.rgba.as_chunks::<4>().0.iter().all(|p| *p != [192, 192, 192, 76]), "no nodata grey");
        assert_eq!(img.north, 59.9);
    }

    #[test]
    fn radar_nowcast_samples_only_report_rain() {
        let make = |wet: bool| RadarOverlayImage {
            width: 4, height: 4, north: 60.0, south: 59.0, west: 24.0, east: 25.0,
            rgba: if wet {
                (0..64).map(|i| if i % 4 == 3 { 255 } else { 0 }).collect()
            } else {
                vec![0u8; 64]
            },
        };
        let now = parse_ts("2026-12-21T09:25:00Z").unwrap().with_timezone(&Utc);
        let frame = |min: i64, wet: bool| (now + Duration::minutes(min), make(wet));
        let rainy = nowcast_from_frames(
            &[frame(-10, true), frame(-5, true), frame(0, true), frame(30, true)],
            59.5, 24.5, now,
        );
        assert!(matches!(rainy, Some(Nowcast::Raining { .. })), "{rainy:?}");
        let starting = nowcast_from_frames(
            &[frame(-10, false), frame(-5, false), frame(0, false), frame(30, true)],
            59.5, 24.5, now,
        );
        assert!(matches!(starting, Some(Nowcast::Starting { starts_in_min: 30, .. })), "{starting:?}");
        // Dry throughout the +90 min horizon: hidden (no 2-hour dry claim).
        let dry = nowcast_from_frames(
            &[frame(-10, false), frame(0, false), frame(90, false)],
            59.5, 24.5, now,
        );
        assert_eq!(dry, None);
    }

    #[test]
    #[ignore = "network: live Ilmateenistus, Open-Meteo and MeteoAlarm endpoints"]
    fn live_observations_forecast_report_uv_and_alerts() {
        let current = current_weather(59.437, 24.754).expect("live current");
        assert!(current.weather.temperature.is_some());
        let forecast = weather(59.437, 24.754).expect("live forecast");
        assert!(forecast.hourly_open_meteo && !forecast.weather.is_empty());
        let rep = report(59.437, 24.754).expect("live report");
        assert!(rep.is_some_and(|r| !r.forecasts.is_empty()));
        let _ = official_uv(59.437, 24.754).expect("live uv");
        let _ = crate::provider::alerts(59.437, 24.754, "Europe/Tallinn").expect("live alerts");
        let _ = crate::provider::warning_map(59.437, 24.754, Utc::now()).expect("live map");
        let frames = radar_frames(59.437, 24.754, "150km").expect("live radar");
        assert!(!frames.is_empty() && frames.has_forecast);
        let _ = rain_nowcast(59.437, 24.754, Utc::now(), "100km").expect("live nowcast");
    }
}