//! Croatian Meteorological and Hydrological Service (DHMZ).
//!
//! Supplies XML SYNOP station observations (`hrvatska_n.xml`), a 7-day
//! graphical city forecast (`7d_graf_i_simboli.xml`), official UV index
//! (`uvi.xml`), forest fire danger index (`indeks.xml`) and biometeorological
//! forecast (`bio_novo.xml`). Warnings use the shared MeteoAlarm Croatia
//! feed; the 7-day forecast falls back to Open-Meteo when the nearest
//! observation station is over 30 km away or has no matching forecast entry.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, FireDangerHandler, StationMarkersHandler, WeatherHandler};
use crate::api::{
    ApiResult, CurrentResponse, CurrentWeather, WeatherRecord, WeatherResponse, WeatherSource,
};
use crate::biowetter::{BioEffect, BioLevel, BioPeriod, BiowetterReport, DayHalf};
use crate::fire_danger::{FireDangerDay, FireDangerReport};
use crate::provider::{ProviderId, cached_get_bytes, local_offset};
use crate::uv::OfficialUvReport;
use chrono::{Duration, NaiveDate, TimeZone, Utc};
use std::time::Duration as StdDuration;

const OBS_URL: &str = "https://vrijeme.hr/hrvatska_n.xml";
const FORECAST_URL: &str = "https://meteo.hr/7d_graf_i_simboli.xml";
const UV_URL: &str = "https://vrijeme.hr/uvi.xml";
const FIRE_URL: &str = "https://vrijeme.hr/indeks.xml";
const BIO_URL: &str = "https://prognoza.hr/bio_novo.xml";
const BODY_LIMIT: u64 = 1024 * 1024;
const FORECAST_BODY_LIMIT: u64 = 12 * 1024 * 1024;

#[derive(Clone)]
struct Station {
    name: String,
    lat: f64,
    lon: f64,
    temp: Option<f64>,
    humidity: Option<f64>,
    pressure: Option<f64>,
    wind_dir: Option<String>,
    wind_ms: Option<f64>,
    weather: String,
    symbol: String,
}

fn parse_f64(text: Option<String>) -> Option<f64> {
    text?.trim().replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Parse Symfony-style `<Grad ...>` observation blocks; numbers may use a
/// comma decimal separator.
fn parse_obs(xml: &str) -> Vec<Station> {
    let mut out = Vec::new();
    for block in crate::provider::xml::blocks(xml, "<Grad ", "</Grad>") {
        let Some(name) = crate::provider::xml::text(block, "GradIme") else { continue };
        let (Some(lat), Some(lon)) = (
            parse_f64(crate::provider::xml::text(block, "Lat")),
            parse_f64(crate::provider::xml::text(block, "Lon")),
        ) else {
            continue;
        };
        out.push(Station {
            name,
            lat,
            lon,
            temp: parse_f64(crate::provider::xml::text(block, "Temp")),
            humidity: parse_f64(crate::provider::xml::text(block, "Vlaga")),
            pressure: parse_f64(crate::provider::xml::text(block, "Tlak")),
            wind_dir: crate::provider::xml::text(block, "VjetarSmjer"),
            wind_ms: parse_f64(crate::provider::xml::text(block, "VjetarBrzina")),
            weather: crate::provider::xml::text(block, "Vrijeme").unwrap_or_default(),
            symbol: crate::provider::xml::text(block, "VrijemeZnak").unwrap_or_default(),
        });
    }
    out
}

fn fetch_obs_xml() -> ApiResult<String> {
    let bytes = cached_get_bytes(OBS_URL, &[], BODY_LIMIT, StdDuration::from_secs(300))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn fetch_obs() -> ApiResult<Vec<Station>> {
    let xml = fetch_obs_xml()?;
    let stations = parse_obs(&xml);
    if stations.is_empty() {
        return Err("DHMZ observation list is empty".to_string());
    }
    Ok(stations)
}

fn nearest_station(stations: &[Station], lat: f64, lon: f64) -> Option<(f64, &Station)> {
    stations
        .iter()
        .map(|s| (crate::pollen::distance_km(lat, lon, s.lat, s.lon), s))
        .min_by(|a, b| a.0.total_cmp(&b.0))
}

/// `Datum` is `dd.mm.yyyy` and `Termin` is the local hour; DHMZ encodes
/// midnight at the end of a day as hour 24 of that day, so roll it forward.
fn parse_timestamp(xml: &str) -> String {
    let date = crate::provider::xml::text(xml, "Datum").unwrap_or_default();
    let hour: u32 = crate::provider::xml::text(xml, "Termin")
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    let Ok(day) = NaiveDate::parse_from_str(date.trim(), "%d.%m.%Y") else {
        return Utc::now().to_rfc3339();
    };
    let (day, hour) = if hour >= 24 {
        (day + Duration::days(1), hour - 24)
    } else {
        (day, hour)
    };
    let Some(naive) = day.and_hms_opt(hour, 0, 0) else {
        return Utc::now().to_rfc3339();
    };
    let offset = local_offset(ProviderId::Dhmz, 45.0, 16.0, naive.and_utc());
    offset
        .from_local_datetime(&naive)
        .single()
        .map(|d| d.to_rfc3339())
        .unwrap_or_else(|| naive.and_utc().to_rfc3339())
}

/// DHMZ symbol numbers 1..42 (trailing `n`/`N` forces a night icon) mapped to
/// conditions; `-` and empty slots mean no data.
fn symbol_condition(symbol: &str, is_day: bool) -> Option<(&'static str, &'static str)> {
    let raw = symbol.trim();
    if raw.is_empty() || raw == "-" {
        return None;
    }
    let night = raw.ends_with('n') || raw.ends_with('N');
    let day = !night && is_day;
    let num: u32 = raw.trim_end_matches(['n', 'N']).parse().ok()?;
    let clear = if day { "clear-day" } else { "clear-night" };
    let partly = if day { "partly-cloudy-day" } else { "partly-cloudy-night" };
    Some(match num {
        1 => ("dry", clear),
        2 | 3 => ("dry", partly),
        4..=6 => ("dry", "cloudy"),
        7..=11 => ("fog", "fog"),
        12..=14 | 26..=28 | 39 | 42 => ("rain", "rain"),
        15..=18 | 29..=32 => ("thunderstorm", "thunderstorm"),
        19..=21 | 33..=35 => ("sleet", "sleet"),
        22..=25 | 36..=38 | 40 | 41 => ("snow", "snow"),
        _ => ("dry", partly),
    })
}

/// Croatian weather-text fallback when `VrijemeZnak` (symbol) is missing.
fn text_condition(weather: &str, temp: Option<f64>) -> Option<(&'static str, &'static str)> {
    let lower = weather.to_lowercase();
    if lower.contains("kiš") || lower.contains("pljus") || lower.contains("rosulj") {
        return Some(("rain", "rain"));
    }
    if lower.contains("snijeg") || lower.contains("susnjež") || lower.contains("led") {
        return Some((if temp.unwrap_or(0.0) <= 1.0 { "snow" } else { "sleet" }, "snow"));
    }
    if lower.contains("magl") { return Some(("fog", "fog")); }
    if lower.contains("grmlj") || lower.contains("munj") { return Some(("thunderstorm", "thunderstorm")); }
    if lower.contains("vedro") || lower.contains("sunč") { return Some(("dry", "clear-day")); }
    if lower.contains("oblač") { return Some(("dry", "cloudy")); }
    None
}

fn current_from_obs(station: &Station, xml: &str, dist_km: f64, _lat: f64, lon: f64) -> CurrentResponse {
    let timestamp = parse_timestamp(xml);
    let is_day = crate::provider::is_solar_day_ts(&timestamp, lon);
    let (condition, icon) = match symbol_condition(&station.symbol, is_day)
        .or_else(|| text_condition(&station.weather, station.temp))
    {
        Some((c, i)) => (Some(c.to_string()), Some(i.to_string())),
        None => crate::provider::current_icon(station.temp, None, None, None, lon),
    };
    CurrentResponse {
        weather: CurrentWeather {
            timestamp,
            source_id: Some(1),
            icon,
            condition,
            temperature: station.temp,
            dew_point: super::dew_point_c(station.temp, station.humidity),
            // 0 % is a missing-sensor sentinel in the DHMZ feed.
            relative_humidity: station.humidity.filter(|v| *v > 0.0),
            pressure_msl: station.pressure,
            visibility: None,
            cloud_cover: None,
            precipitation_60: None,
            sunshine_60: None,
            solar_60: None,
            wind_speed_10: station.wind_ms.map(|v| v * 3.6),
            wind_direction_10: station.wind_dir.as_deref().and_then(crate::provider::nws::compass_deg_pub),
            wind_gust_speed_10: None,
        },
        sources: vec![WeatherSource {
            id: 1,
            station_name: Some(station.name.clone()),
            height: None,
            distance: Some(dist_km * 1000.0),
        }],
        fallback: false,
    }
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let xml = fetch_obs_xml()?;
    let stations = parse_obs(&xml);
    let (dist, station) = nearest_station(&stations, lat, lon)
        .ok_or_else(|| "no DHMZ station nearby".to_string())?;
    if dist > 150.0 {
        return Err("DHMZ station is too far away".to_string());
    }
    Ok(current_from_obs(station, &xml, dist, lat, lon))
}

// ---- 7-day forecast ----

/// Fold Croatian diacritics and drop administrative/noise tokens (`rc`, `np`,
/// `sv`, `aerodrom`, `zracna luka`) so observation and forecast names match.
fn normalize_name(input: &str) -> String {
    let mut tokens = Vec::new();
    for raw in input.to_lowercase().split(|c: char| !c.is_alphanumeric()) {
        let mut token = String::new();
        for ch in raw.chars() {
            let mapped = match ch {
                'č' | 'ć' => 'c',
                'đ' => 'd',
                'š' => 's',
                'ž' => 'z',
                'ä' | 'á' | 'à' => 'a',
                'ö' | 'ó' => 'o',
                'ü' | 'ú' => 'u',
                _ => ch,
            };
            if mapped.is_ascii_alphanumeric() {
                token.push(mapped);
            }
        }
        if !token.is_empty() {
            tokens.push(token);
        }
    }
    let mut out = String::new();
    let mut i = 0;
    while i < tokens.len() {
        let token = tokens[i].as_str();
        if matches!(token, "rc" | "np" | "sv" | "aerodrom") {
            i += 1;
            continue;
        }
        if token == "zracna" && tokens.get(i + 1).is_some_and(|t| t == "luka") {
            i += 2;
            continue;
        }
        out.push_str(token);
        i += 1;
    }
    out
}

/// Pre-scan `<grad ime="...">` names and byte offsets once: the 7-day XML is
/// up to 12 MB and we only slice out the one station block we need.
fn forecast_station_entries(xml: &str) -> Vec<(String, usize)> {
    let mut names = Vec::new();
    let mut rest = xml;
    let mut base = 0usize;
    while let Some(start) = rest.find("<grad ime=\"") {
        let after = &rest[start + 11..];
        let Some(end) = after.find('"') else { break };
        names.push((after[..end].to_string(), base + start));
        let consumed = start + 11 + end + 1;
        rest = &rest[consumed..];
        base += consumed;
    }
    names
}

/// Match an observation station name to a forecast block: exact normalized
/// match, then explicit aliases for reordered/renamed stations, then shortest
/// containing candidate.
fn match_forecast_station(obs_name: &str, entries: &[(String, usize)]) -> Option<(String, usize)> {
    let want = normalize_name(obs_name);
    if want.is_empty() {
        return None;
    }
    let normalized: Vec<(String, String, usize)> = entries
        .iter()
        .map(|(name, offset)| (normalize_name(name), name.clone(), *offset))
        .collect();
    if let Some((_, name, offset)) = normalized.iter().find(|(norm, _, _)| norm == &want) {
        return Some((name.clone(), *offset));
    }
    // Explicit aliases for observation stations whose names differ from
    // the forecast XML (reordered words or omitted stations).
    let alias = if want.contains("crnilug") || want.contains("risnjak") {
        Some("crnilug")
    } else if want.contains("plitvic") {
        Some("plitvic")
    } else if want.contains("osijek") {
        Some("osijek")
    } else if want.contains("gradiste") {
        Some("gradiste")
    } else if want.contains("split") {
        Some("split")
    } else {
        None
    };
    if let Some(fragment) = alias {
        let candidates: Vec<&(String, String, usize)> = normalized
            .iter()
            .filter(|(norm, _, _)| norm.contains(fragment))
            .collect();
        if let Some((_, name, offset)) = candidates.iter().min_by_key(|(norm, _, _)| norm.len()) {
            return Some((name.clone(), *offset));
        }
    }
    let mut candidates: Vec<&(String, String, usize)> = normalized
        .iter()
        .filter(|(norm, _, _)| {
            norm.len() >= 4 && (norm.contains(&want) || want.contains(norm.as_str()))
        })
        .collect();
    candidates.sort_by_key(|(norm, _, _)| norm.len());
    candidates.first().map(|(_, name, offset)| (name.clone(), *offset))
}

fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let pat = format!("{name}=\"");
    let start = tag.find(&pat)? + pat.len();
    let rest = &tag[start..];
    let end = rest.find('"')?;
    Some(&rest[..end])
}

fn wind_code(code: &str) -> (Option<f64>, Option<f64>) {
    let s = code.trim();
    if s.is_empty() {
        return (None, None);
    }
    let split = s.find(|c: char| c.is_ascii_digit()).unwrap_or(s.len());
    let dir_part = &s[..split];
    let level: usize = s[split..].parse().unwrap_or(0);
    let dir = crate::provider::nws::compass_deg_pub(dir_part);
    // DHMZ levels 1..4 are mean wind in m/s: 1.6-5.4, 5.5-10.7, 10.8-17.1, >=17.2.
    let ms = [0.0, 3.5, 8.1, 14.0, 20.0][level.min(4)];
    (dir, Some(ms * 3.6))
}

fn parse_forecast_block(block: &str, lat: f64, lon: f64) -> ApiResult<Vec<WeatherRecord>> {
    let block_end = block
        .find("</grad>")
        .ok_or_else(|| "DHMZ forecast block is truncated".to_string())?;
    let block = &block[..block_end];
    let mut records = Vec::new();
    let mut rest = block;
    while let Some(open) = rest.find("<dan ") {
        let segment = &rest[open..];
        let Some(gt) = segment.find('>') else { break };
        let tag = &segment[..gt + 1];
        let Some(close) = segment.find("</dan>") else { break };
        // A malformed tag can put `</dan>` before the first `>`; never slice backwards.
        let Some(content) = segment.get(gt + 1..close) else { break };
        rest = &segment[close + 6..];
        let (Some(date_raw), Some(hour_raw)) = (attr(tag, "datum"), attr(tag, "sat")) else {
            continue;
        };
        let Ok(mut date) = NaiveDate::parse_from_str(date_raw.trim(), "%d.%m.%Y.")
            .or_else(|_| NaiveDate::parse_from_str(date_raw.trim(), "%d.%m.%Y"))
        else {
            continue;
        };
        let Ok(mut hour) = hour_raw.trim().parse::<u32>() else { continue };
        // Same hour-24 midnight convention as the observation `Termin`.
        if hour >= 24 {
            date += Duration::days(1);
            hour -= 24;
        }
        let Some(naive) = date.and_hms_opt(hour, 0, 0) else { continue };
        let offset = local_offset(ProviderId::Dhmz, lat, lon, naive.and_utc());
        let timestamp = offset
            .from_local_datetime(&naive)
            .single()
            .map(|d| d.to_rfc3339())
            .unwrap_or_else(|| naive.and_utc().to_rfc3339());
        let temperature = parse_f64(crate::provider::xml::text(content, "t_2m"));
        let symbol = crate::provider::xml::text(content, "simbol").unwrap_or_default();
        let is_day = crate::provider::is_solar_day_ts(&timestamp, lon);
        let (condition, icon) = symbol_condition(&symbol, is_day)
            .unwrap_or(("dry", "cloudy"));
        let (wind_direction, wind_speed) =
            wind_code(&crate::provider::xml::text(content, "vjetar").unwrap_or_default());
        records.push(WeatherRecord {
            timestamp,
            temperature,
            precipitation: parse_f64(crate::provider::xml::text(content, "oborina")),
            precipitation_probability: parse_f64(crate::provider::xml::text(content, "vjerojatnost")),
            relative_humidity: None,
            condition: Some(condition.to_string()),
            icon: Some(icon.to_string()),
            solar: None,
            sunshine: None,
            wind_speed,
            wind_direction,
            wind_gust_speed: None,
        });
    }
    if records.is_empty() {
        return Err("DHMZ forecast had no entries for the station".to_string());
    }
    records.sort_by_cached_key(|r| crate::api::parse_ts(&r.timestamp).map(|t| t.timestamp()));
    Ok(records)
}

/// DHMZ observation stations as map markers.
pub fn station_markers_in_bbox(_north: f64, _south: f64, _west: f64, _east: f64) -> ApiResult<Vec<crate::stations::StationMarker>> {
    Ok(fetch_obs()?
        .into_iter()
        .map(|s| crate::stations::StationMarker {
            id: format!("dhmz:{}", s.name),
            name: s.name,
            lat: s.lat,
            lon: s.lon,
            elevation_m: None,
        })
        .collect())
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["HR"],
    tz: TzRule::EuDst(60),
    base_credits: &[("DHMZ (Open Licence Croatia)", "https://meteo.hr")],
    forecast_days: 7,
    current: CurrentHandler::Native(super::dhmz::current_weather),
    weather: WeatherHandler::Native(super::dhmz::weather),
    alerts: AlertsHandler::MeteoAlarm,
    official_uv: Some(super::dhmz::official_uv),
    biowetter: Some(super::dhmz::biowetter),
    fire_danger: FireDangerHandler::WithCache(super::dhmz::fire_danger),
    station_markers: StationMarkersHandler::Bbox(super::dhmz::station_markers_in_bbox),
    ..ProviderSpec::new(
        super::ProviderId::Dhmz,
        "dhmz",
        "Croatian Meteorological and Hydrological Service (DHMZ)",
    )
};

#[cfg(test)]
fn parse_forecast(xml: &str, station_name: &str, lat: f64, lon: f64) -> ApiResult<Vec<WeatherRecord>> {
    let entries = forecast_station_entries(xml);
    let start = entries
        .iter()
        .find(|(name, _)| name == station_name)
        .map(|(_, start)| *start)
        .or_else(|| {
            let needle = format!("<grad ime=\"{station_name}\"");
            xml.find(&needle)
        })
        .ok_or_else(|| format!("DHMZ forecast station {station_name} not found"))?;
    parse_forecast_block(&xml[start..], lat, lon)
}

fn open_meteo_weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let mut resp = crate::provider::open_meteo::weather(lat, lon)?;
    resp.hourly_open_meteo = true;
    Ok(resp)
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let obs_xml = fetch_obs_xml()?;
    let obs = parse_obs(&obs_xml);
    let Some((dist, station)) = nearest_station(&obs, lat, lon) else {
        return open_meteo_weather(lat, lon);
    };
    if dist > 30.0 {
        return open_meteo_weather(lat, lon);
    }
    let bytes = cached_get_bytes(FORECAST_URL, &[], FORECAST_BODY_LIMIT, StdDuration::from_secs(600))?;
    let xml = std::str::from_utf8(&bytes)
        .map_err(|e| format!("DHMZ forecast encoding: {e}"))?;
    let entries = forecast_station_entries(xml);
    let Some((_, start)) = match_forecast_station(&station.name, &entries) else {
        return open_meteo_weather(lat, lon);
    };
    let records = parse_forecast_block(&xml[start..], lat, lon)?;
    Ok(WeatherResponse {
        weather: records,
        fallback: false,
        days4_10_open_meteo: false,
        daily: Vec::new(),
        hourly_open_meteo: false,
        confidence: Vec::new(),
        confidence_open_meteo: false,
    })
}

// ---- official UV index ----

#[rustfmt::skip]
const UV_FALLBACK_COORDS: [(&str, f64, f64); 3] = [
    ("opatija", 45.337, 14.307),
    ("malinska", 45.124, 14.528),
    ("crikvenica", 45.171, 14.690),
];

/// UV feed: one `<Podatci>` block per station with hourly `<Termin>` values;
/// take the station's daily maximum, ignoring `-` and empty slots.
fn parse_uv_xml(xml: &str) -> Option<(String, Vec<(String, u8)>)> {
    let datum = crate::provider::xml::text(xml, "Datum")?;
    let date = NaiveDate::parse_from_str(datum.trim(), "%d.%m.%Y").ok()?;
    let mut reports = Vec::new();
    for block in crate::provider::xml::blocks(xml, "<Podatci>", "</Podatci>") {
        let Some(name) = crate::provider::xml::text(block, "Postaja") else { continue };
        if name.contains("Postaja") || name.contains('\\') {
            continue;
        }
        // Every Termin element is an hourly UV value; '-' and empty slots are
        // missing measurements, not zero.
        let mut max: Option<f64> = None;
        let mut rest = block;
        while let Some(start) = rest.find("<Termin") {
            let segment = &rest[start..];
            let Some(gt) = segment.find('>') else { break };
            if segment[..gt].ends_with('/') {
                rest = &segment[gt + 1..];
                continue;
            }
            let after = &segment[gt + 1..];
            let Some(end) = after.find("<") else { break };
            let raw = after[..end].trim();
            if let Ok(v) = raw.replace(',', ".").parse::<f64>()
                && v.is_finite() && v >= 0.0 {
                    max = Some(max.map_or(v, |m: f64| m.max(v)));
                }
            rest = &after[end..];
        }
        if let Some(value) = max {
            reports.push((name, value.round().clamp(0.0, 255.0) as u8));
        }
    }
    if reports.is_empty() {
        return None;
    }
    Some((date.to_string(), reports))
}

/// Resolve a station name from a feed that has no coordinates (UV, fire) to
/// lat/lon: normalized exact match in observations, then curated `extra`
/// coordinates, then a containing-name match.
fn station_coords(
    name: &str,
    obs: &[Station],
    extra: &[(&str, f64, f64)],
) -> Option<(f64, f64)> {
    let norm = normalize_name(name);
    if let Some(station) = obs.iter().find(|s| normalize_name(&s.name) == norm) {
        return Some((station.lat, station.lon));
    }
    if let Some((_, lat, lon)) = extra.iter().find(|(n, _, _)| *n == norm) {
        return Some((*lat, *lon));
    }
    obs.iter()
        .filter(|s| {
            let sn = normalize_name(&s.name);
            sn.len() >= 3 && norm.len() >= 3 && (sn.contains(&norm) || norm.contains(&sn))
        })
        .min_by_key(|s| normalize_name(&s.name).len())
        .map(|s| (s.lat, s.lon))
}

pub fn official_uv(lat: f64, lon: f64) -> ApiResult<Option<OfficialUvReport>> {
    let xml = String::from_utf8_lossy(&cached_get_bytes(
        UV_URL, &[], BODY_LIMIT, StdDuration::from_secs(600),
    )?)
    .into_owned();
    let Some((forecast_day, reports)) = parse_uv_xml(&xml) else { return Ok(None) };
    let obs = fetch_obs().unwrap_or_default();
    let mut best: Option<(f64, String, u8)> = None;
    for (name, value) in reports {
        let Some((s_lat, s_lon)) = station_coords(&name, &obs, &UV_FALLBACK_COORDS) else { continue };
        let dist = crate::pollen::distance_km(lat, lon, s_lat, s_lon);
        if best.as_ref().is_none_or(|(d, _, _)| dist < *d) {
            best = Some((dist, name, value));
        }
    }
    let Some((dist, station, today)) = best else { return Ok(None) };
    // uvi.xml only covers three stations on the Kvarner coast; do not serve
    // their readings for places in Slavonia or Dalmatia far away.
    if dist > 150.0 {
        return Ok(None);
    }
    Ok(Some(OfficialUvReport {
        last_update: crate::provider::xml::text(&xml, "Datum").unwrap_or_default(),
        forecast_day,
        station,
        today,
        tomorrow: None,
        dayafter: None,
    }))
}

// ---- forest fire danger index ----

#[rustfmt::skip]
const FIRE_EXTRA_COORDS: [(&str, f64, f64); 9] = [
    ("imotski", 43.45, 17.21),
    ("komiza", 43.045, 16.09),
    ("govedarimljet", 42.78, 17.36),
    ("zavizan", 44.795, 14.975),
    ("gospic", 44.546, 15.375),
    ("zagrebgric", 45.814, 15.977),
    ("zagrebmaksimir", 45.826, 16.033),
    ("krapina", 46.161, 15.874),
    ("gorice", 45.16, 17.25),
];

/// Prefer the localized `indeks` text (Croatian or English); fall back to the
/// Canadian FWI class thresholds when the text is absent or unknown.
fn fire_level(indeks: &str, fwi: f64) -> Option<u8> {
    let text = indeks.to_lowercase();
    if text.contains("vrlo mala") || text.contains("very low") { return Some(1); }
    if text.contains("vrlo velika") || text.contains("ekstrem") || text.contains("extreme") { return Some(5); }
    if text.contains("mala") || text.contains("low") { return Some(2); }
    if text.contains("umjerena") || text.contains("moderate") { return Some(3); }
    if text.contains("velika") || text.contains("high") { return Some(4); }
    if !fwi.is_finite() || fwi < 0.0 {
        return None;
    }
    Some(match fwi {
        v if v < 5.2 => 1,
        v if v < 11.2 => 2,
        v if v < 21.3 => 3,
        v if v < 38.0 => 4,
        _ => 5,
    })
}

fn parse_fire_xml(xml: &str, lat: f64, lon: f64, obs: &[Station]) -> Option<FireDangerReport> {
    let datum = crate::provider::xml::text(xml, "datum")?;
    let day = NaiveDate::parse_from_str(datum.trim().trim_end_matches('.'), "%d.%m.%Y").ok()?;
    let issued = day.to_string();
    let mut best: Option<(f64, String, u8)> = None;
    for block in crate::provider::xml::blocks(xml, "<postaja>", "</postaja>") {
        let Some(name) = crate::provider::xml::text(block, "ime") else { continue };
        let Some((s_lat, s_lon)) = station_coords(&name, obs, &FIRE_EXTRA_COORDS) else { continue };
        let dist = crate::pollen::distance_km(lat, lon, s_lat, s_lon);
        if best.as_ref().is_some_and(|(d, _, _)| dist >= *d) {
            continue;
        }
        let fwi = parse_f64(crate::provider::xml::text(block, "fwi")).unwrap_or(-1.0);
        let indeks = crate::provider::xml::text(block, "indeks").unwrap_or_default();
        let Some(level) = fire_level(&indeks, fwi) else { continue };
        best = Some((dist, name, level));
    }
    let (distance, station_name, level) = best?;
    if distance > 150.0 {
        return None;
    }
    Some(FireDangerReport {
        station_name,
        distance_km: distance,
        issued_date: issued.clone(),
        days: vec![FireDangerDay { date: issued, level }],
        grassland: None,
        nearby_fires: None,
    })
}

pub fn fire_danger(_cache: &crate::cache::Cache, lat: f64, lon: f64) -> ApiResult<Option<FireDangerReport>> {
    let xml = String::from_utf8_lossy(&cached_get_bytes(
        FIRE_URL, &[], BODY_LIMIT, StdDuration::from_secs(600),
    )?)
    .into_owned();
    if xml.trim().is_empty() {
        return Ok(None);
    }
    let obs = fetch_obs().unwrap_or_default();
    Ok(parse_fire_xml(&xml, lat, lon, &obs))
}

// ---- biometeorological forecast ----

const BIO_REGIONS: [(&str, &str); 5] = [
    ("istocna", "Istočna Hrvatska"),
    ("sredisnja", "Središnja Hrvatska"),
    ("gorska", "Gorska Hrvatska"),
    ("sjevernijadran", "Sjeverni Jadran"),
    ("juznijadran", "Južni Jadran"),
];

/// Map a point to DHMZ's five hand-drawn biometeorological regions; points
/// outside Croatia default to central Croatia.
fn bio_region(lat: f64, lon: f64) -> &'static str {
    if !(42.0..=46.8).contains(&lat) || !(13.0..=19.7).contains(&lon) {
        return "sredisnja";
    }
    // Dalmatia south of the Karlobag line.
    if lat < 44.50 {
        return "juznijadran";
    }
    // Northern Adriatic: Istria, Kvarner and its islands, plus the coast down to Senj.
    if lon < 14.65
        || (lat < 45.05 && lon < 15.0)
        || ((45.05..45.30).contains(&lat) && lon < 14.82)
    {
        return "sjevernijadran";
    }
    // Gorski Kotar and Lika (inland mountains), excluding Karlovac.
    if (44.50..=45.55).contains(&lat)
        && (14.65..=15.75).contains(&lon)
        && !(lat > 45.38 && lon > 15.25)
    {
        return "gorska";
    }
    // Slavonia, Baranja and Syrmia.
    if lat > 45.0 && lon > 17.2 {
        return "istocna";
    }
    "sredisnja"
}

fn parse_bio_station(block: &str, key: &str) -> Option<i64> {
    let pattern = format!("<station name=\"{key}\">");
    let start = block.find(&pattern)? + pattern.len();
    let rest = &block[start..];
    let end = rest.find('<')?;
    rest[..end].trim().parse().ok()
}

/// DHMZ biometeorological scale: 1 = high load, 2 = low, everything else
/// (3) = positive/neutral conditions.
fn bio_level(value: i64) -> BioLevel {
    match value {
        1 => BioLevel::High,
        2 => BioLevel::Low,
        _ => BioLevel::Positive,
    }
}

fn parse_bio_xml(xml: &str, lat: f64, lon: f64) -> Option<BiowetterReport> {
    let region = bio_region(lat, lon);
    let zone_name = BIO_REGIONS
        .iter()
        .find(|(key, _)| *key == region)
        .map(|(_, name)| *name)
        .unwrap_or("Hrvatska");
    let last_update = crate::provider::xml::text(xml, "Prognozirano").unwrap_or_default();
    let mut periods = Vec::new();
    // Daily bulletin only: each block is one date, reported as an afternoon
    // period, with the zone's free-text recommendation attached.
    for block in crate::provider::xml::blocks(xml, "<Podaci>", "</Podaci>") {
        let Some(datum) = crate::provider::xml::text(block, "Datum") else { continue };
        let Ok(day) = NaiveDate::parse_from_str(datum.trim(), "%d.%m.%Y") else { continue };
        let Some(value) = parse_bio_station(block, region) else { continue };
        let level = bio_level(value);
        let text = crate::provider::xml::text(block, "Tekst").unwrap_or_default();
        let recomms = if text.trim().is_empty() {
            Vec::new()
        } else {
            vec![(zone_name.to_string(), text.trim().to_string())]
        };
        periods.push(BioPeriod {
            date: day.to_string(),
            half: DayHalf::Afternoon,
            effects: vec![BioEffect {
                name: "Biometeorološke prilike".to_string(),
                level,
                raw_value: String::new(),
                subeffects: Vec::new(),
            }],
            recomms,
        });
    }
    if periods.is_empty() {
        return None;
    }
    Some(BiowetterReport {
        last_update,
        zone_id: region.to_string(),
        zone_name: zone_name.to_string(),
        periods,
    })
}

pub fn biowetter(lat: f64, lon: f64) -> ApiResult<Option<BiowetterReport>> {
    let xml = String::from_utf8_lossy(&cached_get_bytes(
        BIO_URL, &[], BODY_LIMIT, StdDuration::from_secs(3600),
    )?)
    .into_owned();
    Ok(parse_bio_xml(&xml, lat, lon))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_observations_and_timestamp() {
        let xml = include_str!("../../../../tests/fixtures/dhmz_hrvatska.xml");
        let stations = parse_obs(xml);
        assert_eq!(stations.len(), 2);
        let bjelovar = stations.iter().find(|s| s.name == "Bjelovar").unwrap();
        assert_eq!(bjelovar.temp, Some(9.0));
        assert_eq!(bjelovar.humidity, Some(79.0));
        assert_eq!(bjelovar.wind_ms, Some(1.1));
        let current = current_from_obs(bjelovar, xml, 5.0, 45.9, 16.87);
        assert!(current.weather.timestamp.ends_with("+01:00"), "{}", current.weather.timestamp);
        assert!((current.weather.wind_speed_10.unwrap() - 3.96).abs() < 0.01);
    }

    #[test]
    fn matches_forecast_station_names() {
        let names = ["BJELOVAR", "SPLIT", "ZRAČNA LUKA SPLIT", "ZAGREB-GRIČ", "NP RISNJAK - CRNI LUG"];
        let entries: Vec<(String, usize)> = names
            .iter()
            .enumerate()
            .map(|(index, name)| (name.to_string(), index))
            .collect();
        assert_eq!(
            match_forecast_station("Bjelovar", &entries).map(|(name, _)| name),
            Some("BJELOVAR".to_string())
        );
        assert_eq!(
            match_forecast_station("Split-Marjan-Marjan", &entries).map(|(name, _)| name),
            Some("SPLIT".to_string())
        );
        assert_eq!(
            match_forecast_station("Crni Lug - NP Risnjak", &entries).map(|(name, _)| name),
            Some("NP RISNJAK - CRNI LUG".to_string())
        );
        assert_eq!(match_forecast_station("Unknown Place", &entries), None);
        assert_eq!(normalize_name("Korčula"), "korcula");
        assert_eq!(normalize_name("Sesvete"), "sesvete");
        assert_eq!(normalize_name("Mali Lošinj - Ćunski"), "malilosinjcunski");

        let xml = "<grad ime=\"A\">x</grad><grad ime=\"B\">y</grad>";
        let xml_entries = forecast_station_entries(xml);
        assert_eq!(xml_entries.len(), 2);
        assert_eq!(xml_entries[1].0, "B");
        assert!(xml[xml_entries[1].1..].starts_with("<grad ime=\"B\">"));
    }

    #[test]
    fn parses_forecast_fixture() {
        let xml = include_str!("../../../../tests/fixtures/dhmz_7d.xml");
        let records = parse_forecast(xml, "BJELOVAR", 45.91, 16.87).unwrap();
        assert_eq!(records.len(), 12);
        assert!(records[0].temperature.is_some());
        assert!(records[0].timestamp.ends_with("+01:00"), "{}", records[0].timestamp);
        // C0 is calm; S1..S4 are m/s ranges reported by meteo.hr.
        assert_eq!(wind_code("C0"), (None, Some(0.0)));
        assert_eq!(wind_code("S1"), (Some(180.0), Some(12.6)));
        assert_eq!(wind_code("SE3"), (Some(135.0), Some(50.4)));
        assert_eq!(wind_code("S4"), (Some(180.0), Some(72.0)));
        assert_eq!(symbol_condition("2n", true), Some(("dry", "partly-cloudy-night")));
        assert_eq!(symbol_condition("26", true), Some(("rain", "rain")));
        assert_eq!(symbol_condition("6", false), Some(("dry", "cloudy")));
        assert_eq!(symbol_condition("10", true), Some(("fog", "fog")));
        assert_eq!(symbol_condition("16", true), Some(("thunderstorm", "thunderstorm")));
        assert_eq!(symbol_condition("20", true), Some(("sleet", "sleet")));
        assert_eq!(symbol_condition("23", true), Some(("snow", "snow")));
        assert_eq!(symbol_condition("40", true), Some(("snow", "snow")));
    }

    #[test]
    fn parses_uv_fixture() {
        let xml = include_str!("../../../../tests/fixtures/dhmz_uvi.xml");
        let (day, reports) = parse_uv_xml(xml).unwrap();
        assert_eq!(day, "2026-12-17");
        assert!(!reports.is_empty());
        assert!(reports.iter().any(|(name, _)| name == "Opatija"));
    }

    #[test]
    fn parses_fire_and_bio_fixtures() {
        let obs = parse_obs(include_str!("../../../../tests/fixtures/dhmz_hrvatska.xml"));
        let fire_xml = include_str!("../../../../tests/fixtures/dhmz_indeks.xml");
        let report = parse_fire_xml(fire_xml, 45.337, 14.443, &obs).unwrap();
        assert!(report.days[0].level >= 1);
        assert_eq!(report.issued_date, "2026-12-17");
        assert_eq!(fire_level("vrlo mala", 3.0), Some(1));
        assert_eq!(fire_level("mala", 6.0), Some(2));
        assert_eq!(fire_level("umjerena", 15.0), Some(3));
        assert_eq!(fire_level("velika", 25.0), Some(4));
        assert_eq!(fire_level("", 40.0), Some(5));

        let bio_xml = include_str!("../../../../tests/fixtures/dhmz_bio.xml");
        let bio = parse_bio_xml(bio_xml, 45.8, 15.98).unwrap();
        assert_eq!(bio.zone_id, "sredisnja");
        assert_eq!(bio.periods.len(), 2);
        assert!(!bio.periods[0].recomms.is_empty());
        assert_eq!(bio.periods[0].effects[0].level, BioLevel::High);
        assert!(bio.periods[0].effects[0].raw_value.is_empty());
        assert_eq!(bio_level(3), BioLevel::Positive);
        assert_eq!(bio_level(2), BioLevel::Low);
        assert_eq!(bio_level(1), BioLevel::High);
        assert_eq!(bio_region(43.5, 16.44), "juznijadran");
        assert_eq!(bio_region(45.5, 18.7), "istocna");
        assert_eq!(bio_region(45.815, 15.98), "sredisnja"); // Zagreb
        assert_eq!(bio_region(45.493, 15.555), "sredisnja"); // Karlovac
        assert_eq!(bio_region(45.899, 16.842), "sredisnja"); // Bjelovar
        assert_eq!(bio_region(46.163, 16.827), "sredisnja"); // Koprivnica
        assert_eq!(bio_region(45.555, 18.696), "istocna"); // Osijek
        assert_eq!(bio_region(45.327, 14.442), "sjevernijadran"); // Rijeka
        assert_eq!(bio_region(45.431, 13.524), "sjevernijadran"); // Umag
        assert_eq!(bio_region(45.17, 14.69), "sjevernijadran"); // Crikvenica
        assert_eq!(bio_region(45.128, 14.789), "sjevernijadran"); // Novi Vinodolski
        assert_eq!(bio_region(43.508, 16.44), "juznijadran"); // Split
        assert_eq!(bio_region(42.651, 18.094), "juznijadran"); // Dubrovnik
        assert_eq!(bio_region(44.546, 15.375), "gorska"); // Gospić
        assert_eq!(bio_region(45.398, 14.801), "gorska"); // Delnice
        assert_eq!(bio_region(45.266, 15.229), "gorska"); // Ogulin
    }

    #[test]
    #[ignore = "network: live DHMZ endpoints"]
    fn live_current_forecast_uv_fire_bio() {
        let current = current_weather(45.815, 15.9819).expect("live current");
        assert!(current.weather.temperature.is_some());
        let forecast = weather(45.815, 15.9819).expect("live forecast");
        assert!(forecast.weather.len() > 24);
        assert!(!forecast.hourly_open_meteo);
        // Open Adriatic, more than 30 km from DHMZ stations -> Open-Meteo.
        let far = weather(43.0, 15.0).expect("live far forecast");
        assert!(far.hourly_open_meteo && !far.weather.is_empty());
        let _ = official_uv(45.815, 15.9819).expect("live uv");
        let cache = crate::cache::Cache::new(std::env::temp_dir().join("regenschirm-dhmz-live"));
        let _ = fire_danger(&cache, 45.815, 15.9819).expect("live fire");
        let _ = biowetter(45.815, 15.9819).expect("live bio");
        let _ = std::fs::remove_dir_all(cache.base_dir());
    }
}