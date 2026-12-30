//! Singapore NEA / MSS open data (data.gov.sg).
//!
//! Supplies station observations (`air-temperature`, `relative-humidity`,
//! `rainfall`, `wind-speed`, `wind-direction`), the two-hour area forecast
//! nowcast, the four-day outlook (v2 API) plus Open-Meteo hourly/days 5-10,
//! and the official UV index. Both v1 (`/v1/environment`) and v2
//! (`/v2/real-time/api`) data.gov.sg bases are in use.

use super::registry::{ProviderSpec, TzRule, CurrentHandler, HistoryHandler, RadarHandler, RainNowcastHandler, StationMarkersHandler, WeatherHandler};
use crate::api::{
    ApiResult, CurrentResponse, CurrentWeather, DailyForecast, WeatherResponse, WeatherSource,
    get_json_url_limited,
};
use crate::provider::{
    ProviderId, cached_get_bytes, limit_radar_frames, map_ordered, trusted_provider_url,
};
use crate::radar::{
    Nowcast, RadarFrameData, RadarFrames, RadarOverlayImage, WIDGET_FALLBACK_5MIN,
    WidgetRadarRequest, color_rgba_for, decode_png_rgba,
};
use crate::uv::OfficialUvReport;
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::time::Duration as StdDuration;

type ManifestBounds = (f64, f64, f64, f64);
type ManifestRecords = Vec<(String, String)>;

const BASE: &str = "https://api.data.gov.sg/v1/environment";
const V2_BASE: &str = "https://api-open.data.gov.sg/v2/real-time/api";
const BODY_LIMIT: u64 = 2 * 1024 * 1024;
/// Order matters: `current_weather` requires index 0 (temperature) and treats
/// the remaining four as optional.
const CURRENT_ENDPOINTS: [&str; 5] = [
    "air-temperature",
    "relative-humidity",
    "rainfall",
    "wind-speed",
    "wind-direction",
];

#[derive(Clone, Default, Deserialize)]
struct Coords {
    #[serde(default)]
    latitude: f64,
    #[serde(default)]
    longitude: f64,
}

#[derive(Default, Deserialize)]
struct StationMeta {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    location: Option<Coords>,
}

#[derive(Default, Deserialize)]
struct Metadata {
    #[serde(default)]
    stations: Vec<StationMeta>,
}

#[derive(Default, Deserialize)]
struct Reading {
    #[serde(default)]
    station_id: String,
    #[serde(default)]
    value: Option<f64>,
}

#[derive(Default, Deserialize)]
struct ReadingsItem {
    #[serde(default)]
    timestamp: String,
    #[serde(default)]
    readings: Vec<Reading>,
}

#[derive(Default, Deserialize)]
struct StationResponse {
    #[serde(default)]
    metadata: Metadata,
    #[serde(default)]
    items: Vec<ReadingsItem>,
}

struct NearestReading {
    station: String,
    value: f64,
    timestamp: String,
    distance_km: f64,
}

/// Each NEA endpoint returns station metadata plus timestamped reading lists;
/// pick the newest item, then the nearest station with a finite value and
/// known coordinates.
fn parse_nearest_reading(
    resp: &StationResponse,
    endpoint: &str,
    lat: f64,
    lon: f64,
) -> ApiResult<NearestReading> {
    let item = resp
        .items
        .iter()
        .max_by_key(|i| crate::api::parse_ts(&i.timestamp).map(|t| t.timestamp()))
        .ok_or_else(|| format!("NEA {endpoint} had no items"))?;
    let mut best: Option<(f64, String, f64)> = None;
    for reading in &item.readings {
        let Some(value) = reading.value.filter(|v| v.is_finite()) else { continue };
        let Some(meta) = resp.metadata.stations.iter().find(|s| s.id == reading.station_id) else {
            continue;
        };
        let Some(coords) = meta.location.as_ref() else { continue };
        let distance = crate::pollen::distance_km(lat, lon, coords.latitude, coords.longitude);
        if best.as_ref().is_none_or(|(d, _, _)| distance < *d) {
            best = Some((distance, meta.name.clone(), value));
        }
    }
    let (distance, station, value) =
        best.ok_or_else(|| format!("NEA {endpoint} had no valid station reading"))?;
    Ok(NearestReading {
        station,
        value,
        timestamp: item.timestamp.clone(),
        distance_km: distance,
    })
}

fn fetch_station(endpoint: &str, lat: f64, lon: f64) -> ApiResult<NearestReading> {
    let resp: StationResponse =
        get_json_url_limited(&format!("{BASE}/{endpoint}"), &[], BODY_LIMIT)?;
    parse_nearest_reading(&resp, endpoint, lat, lon)
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    // All five metric endpoints are independent; fetch concurrently and keep
    // their order (temperature first). A failure of an optional endpoint just
    // leaves that field empty.
    let mut readings = crate::provider::map_ordered(&CURRENT_ENDPOINTS, 5, |ep| {
        fetch_station(ep, lat, lon)
    })
    .into_iter();
    let temperature = readings
        .next()
        .ok_or_else(|| "NEA temperature request missing".to_string())??;
    let humidity = readings.next().and_then(Result::ok);
    let rainfall = readings.next().and_then(Result::ok);
    let wind_speed = readings.next().and_then(Result::ok);
    let wind_direction = readings.next().and_then(Result::ok);
    // shortcut: NEA publishes 5-minute rainfall totals; shown as hourly rate
    // (×12). upgrade if an hourly accumulation endpoint becomes available.
    let precip_60 = rainfall.as_ref().map(|r| r.value * 12.0);
    let (condition, icon) = crate::provider::current_icon(
        Some(temperature.value), precip_60, None, None, lon,
    );
    let humidity_value = humidity.as_ref().map(|h| h.value);
    // Even though each metric picks its own nearest station, response source
    // metadata reports the temperature station's name/distance.
    Ok(CurrentResponse {
        weather: CurrentWeather {
            timestamp: temperature.timestamp.clone(),
            source_id: Some(1),
            icon,
            condition,
            temperature: Some(temperature.value),
            dew_point: super::dew_point_c(Some(temperature.value), humidity_value),
            relative_humidity: humidity_value,
            pressure_msl: None,
            visibility: None,
            cloud_cover: None,
            precipitation_60: precip_60,
            sunshine_60: None,
            solar_60: None,
            wind_speed_10: wind_speed.as_ref().map(|w| w.value * 1.852),
            wind_direction_10: wind_direction.as_ref().map(|w| w.value),
            wind_gust_speed_10: None,
        },
        sources: vec![WeatherSource {
            id: 1,
            station_name: Some(temperature.station.clone()),
            height: None,
            distance: Some(temperature.distance_km * 1000.0),
        }],
        fallback: false,
    })
}

// ---- four-day outlook + Open-Meteo extension ----

#[derive(Default, Deserialize)]
struct FourDayEnvelope {
    #[serde(default)]
    data: FourDayData,
}

#[derive(Default, Deserialize)]
struct FourDayData {
    #[serde(default)]
    records: Vec<FourDayRecord>,
}

#[derive(Default, Deserialize)]
struct FourDayRecord {
    #[serde(default)]
    forecasts: Vec<FourDayItem>,
}

#[derive(Default, Deserialize)]
struct ForecastCode {
    #[serde(default)]
    code: String,
    #[serde(default)]
    summary: String,
}

#[derive(Default, Deserialize)]
struct HighLow {
    #[serde(default)]
    high: Option<f64>,
    #[serde(default)]
    low: Option<f64>,
}

#[derive(Default, Deserialize)]
struct FourDayItem {
    #[serde(default)]
    timestamp: String,
    #[serde(default)]
    forecast: ForecastCode,
    #[serde(default)]
    temperature: HighLow,
}

/// NEA four-day outlook gives short codes (`SU`, `PC`, `TL`, ...) with a
/// summary; older/partial rows omit the code, so derive one from the summary
/// keywords before mapping.
fn code_condition(code: &str, summary: &str, is_day: bool) -> (&'static str, &'static str) {
    let clear = if is_day { "clear-day" } else { "clear-night" };
    let partly = if is_day { "partly-cloudy-day" } else { "partly-cloudy-night" };
    let text = summary.to_ascii_lowercase();
    let code = if code.trim().is_empty() {
        if text.contains("thunder") {
            "TL"
        } else if text.contains("heavy rain") {
            "HR"
        } else if text.contains("rain") {
            "RA"
        } else if text.contains("shower") {
            "SH"
        } else if text.contains("snow") {
            "SN"
        } else if text.contains("fog") {
            "FG"
        } else if text.contains("partly") {
            "PC"
        } else if text.contains("cloud") || text.contains("overcast") {
            "CL"
        } else if text.contains("sun") || text.contains("fair") {
            "SU"
        } else {
            ""
        }
    } else {
        code.trim()
    };
    match code.to_ascii_uppercase().as_str() {
        "SU" | "FA" | "FW" => ("dry", clear),
        "FN" => ("dry", "clear-night"),
        "PC" => ("dry", partly),
        "PN" => ("dry", "partly-cloudy-night"),
        "CL" | "OC" => ("dry", "cloudy"),
        "FG" => ("fog", "fog"),
        "HZ" | "LH" => ("dry", partly),
        "SN" | "SS" => ("snow", "snow"),
        "TL" | "HT" | "HG" => ("thunderstorm", "thunderstorm"),
        "SH" | "LS" | "HS" | "PS" | "RA" | "LR" | "HR" | "DR" | "SK" | "SR" | "WR" | "WS" => {
            ("rain", "rain")
        }
        "SW" | "WD" | "WC" | "WF" => ("dry", partly),
        _ => ("dry", partly),
    }
}

/// Flatten the four-day records into daily rows; sort and deduplicate by date
/// (the records may overlap).
fn parse_four_day(env: FourDayEnvelope) -> Vec<DailyForecast> {
    let mut days = Vec::new();
    for record in env.data.records {
        for item in record.forecasts {
            let Some(date) = item.timestamp.get(..10) else { continue };
            if chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_err() {
                continue;
            }
            let (condition, icon) = code_condition(&item.forecast.code, &item.forecast.summary, true);
            days.push(DailyForecast {
                date: date.to_string(),
                tmin: item.temperature.low,
                tmax: item.temperature.high,
                precipitation: None,
                precipitation_q10: None,
                precipitation_q90: None,
                sunshine_min: None,
                icon: Some(icon.to_string()),
                condition: Some(condition.to_string()),
            });
        }
    }
    days.sort_by(|a, b| a.date.cmp(&b.date));
    days.dedup_by(|a, b| a.date == b.date);
    days
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let env: FourDayEnvelope =
        get_json_url_limited(&format!("{V2_BASE}/four-day-outlook"), &[], BODY_LIMIT)?;
    let native = parse_four_day(env);
    if native.is_empty() {
        return Err("NEA four-day outlook had no data".to_string());
    }
    // A failed Open-Meteo hourly call must not throw away the national 4-day outlook.
    let mut resp = crate::provider::open_meteo::weather(lat, lon).unwrap_or(WeatherResponse {
        weather: Vec::new(),
        fallback: false,
        days4_10_open_meteo: false,
        daily: Vec::new(),
        hourly_open_meteo: false,
        confidence: Vec::new(),
        confidence_open_meteo: false,
    });
    resp.hourly_open_meteo = !resp.weather.is_empty();
    // Start with days rebuilt from Open-Meteo hourly records, then overwrite
    // matching dates with NEA's native 4-day rows; Open-Meteo fills day 5+.
    let mut by_date: BTreeMap<String, DailyForecast> = BTreeMap::new();
    for day in crate::daily::aggregate(&resp.weather) {
        let date = day.date.to_string();
        by_date.insert(
            date.clone(),
            DailyForecast {
                date,
                tmin: day.tmin,
                tmax: day.tmax,
                precipitation: day.precip_known.then_some(day.precip_sum),
                precipitation_q10: None,
                precipitation_q90: None,
                sunshine_min: day.sunshine_min,
                icon: day.icon.clone(),
                condition: super::condition_from_icon(day.icon.as_deref()),
            },
        );
    }
    for day in native {
        by_date.insert(day.date.clone(), day);
    }
    resp.daily = by_date.into_values().collect();
    resp.days4_10_open_meteo = false;
    Ok(resp)
}


// ---- two-hour forecast nowcast ----

#[derive(Default, Deserialize)]
struct AreaMeta {
    #[serde(default)]
    name: String,
    #[serde(default)]
    label_location: Option<Coords>,
}

#[derive(Default, Deserialize)]
struct ValidPeriod {
    #[serde(default)]
    start: String,
    #[serde(default)]
    end: String,
}

#[derive(Default, Deserialize)]
struct AreaForecast {
    #[serde(default)]
    area: String,
    #[serde(default)]
    forecast: String,
}

#[derive(Default, Deserialize)]
struct TwoHourItem {
    #[serde(default)]
    valid_period: ValidPeriod,
    #[serde(default)]
    forecasts: Vec<AreaForecast>,
}

#[derive(Default, Deserialize)]
struct TwoHourResponse {
    #[serde(default)]
    area_metadata: Vec<AreaMeta>,
    #[serde(default)]
    items: Vec<TwoHourItem>,
}

/// NEA's two-hour forecast is a text phrase per area; treat rain/shower/
/// drizzle/thunder as rain.
fn forecast_is_rain(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    t.contains("rain") || t.contains("shower") || t.contains("drizzle") || t.contains("thunder")
}

/// Two-hour forecast: match the nearest NEA area, read the latest valid
/// period, and express it as Starting/Raining/Dry relative to `now`. Once the
/// period has ended there is no nowcast.
fn nowcast_from_two_hour(
    resp: &TwoHourResponse,
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> Option<Nowcast> {
    let area = resp
        .area_metadata
        .iter()
        .filter_map(|a| {
            let coords = a.label_location.as_ref()?;
            let distance = crate::pollen::distance_km(lat, lon, coords.latitude, coords.longitude);
            Some((distance, a))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, a)| a)?;
    let item = resp.items.last()?;
    let forecast = item.forecasts.iter().find(|f| f.area == area.name)?;
    let start = crate::api::parse_ts(&item.valid_period.start)?;
    let end = crate::api::parse_ts(&item.valid_period.end)?;
    let start_utc = start.with_timezone(&Utc);
    let end_utc = end.with_timezone(&Utc);
    if now >= end_utc {
        return None;
    }
    let raining = forecast_is_rain(&forecast.forecast);
    if now < start_utc {
        return Some(if raining {
            Nowcast::Starting {
                starts_in_min: (start_utc - now).num_minutes().max(0),
                ends_at: Some(end),
            }
        } else {
            Nowcast::Dry
        });
    }
    Some(if raining {
        Nowcast::Raining { ends_at: Some(end) }
    } else {
        Nowcast::Dry
    })
}

pub fn rain_nowcast(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<Option<Nowcast>> {
    let resp: TwoHourResponse =
        get_json_url_limited(&format!("{BASE}/2-hour-weather-forecast"), &[], BODY_LIMIT)?;
    Ok(nowcast_from_two_hour(&resp, lat, lon, now))
}

// ---- weather radar images (v2 presigned PNG manifest) ----

const RADAR_S3_BASE: &str = "https://dgs-backend-app-assets-production.s3.ap-southeast-1.amazonaws.com";
/// Manifest URLs are presigned for 1200 s (`X-Amz-Expires`); caching the
/// manifest for at most 5 minutes keeps every image URL well inside its window.
const MANIFEST_TTL: StdDuration = StdDuration::from_secs(240);
const RADAR_FRAME_LIMIT: usize = 24;

/// NEA's 31 rain colours mapped onto the shared mm/h palette bands:
/// cyan (light) -> green -> yellow -> orange -> red -> magenta (heaviest).
const RADAR_PALETTE: [((u8, u8, u8), i16); 31] = [
    ((0, 255, 255), 1),
    ((0, 239, 239), 4),
    ((0, 209, 213), 8),
    ((0, 186, 191), 12),
    ((0, 151, 154), 16),
    ((0, 131, 125), 20),
    ((0, 128, 69), 18),
    ((0, 137, 56), 20),
    ((0, 162, 53), 22),
    ((0, 183, 41), 24),
    ((0, 202, 17), 26),
    ((0, 218, 13), 28),
    ((0, 245, 7), 30),
    ((0, 255, 0), 32),
    ((67, 255, 65), 34),
    ((72, 255, 70), 36),
    ((255, 255, 59), 45),
    ((255, 255, 0), 55),
    ((255, 240, 0), 65),
    ((255, 220, 0), 72),
    ((255, 198, 0), 79),
    ((255, 178, 0), 86),
    ((255, 165, 0), 95),
    ((255, 138, 0), 115),
    ((255, 114, 0), 135),
    ((255, 73, 0), 155),
    ((255, 31, 0), 175),
    ((229, 0, 0), 210),
    ((193, 0, 0), 260),
    ((182, 0, 106), 320),
    ((210, 0, 165), 380),
];

/// Map one NEA palette pixel to the shared palette value. Transparent
/// (dry) and padding-white pixels stay transparent; unknown opaque colours
/// fall back to a hue classification so future palette tweaks still paint.
fn nea_value(r: u8, g: u8, b: u8, alpha: u8) -> Option<i16> {
    if alpha == 0 || (r, g, b) == (255, 255, 255) {
        return None;
    }
    if let Some((_, value)) = RADAR_PALETTE.iter().find(|(rgb, _)| *rgb == (r, g, b)) {
        return Some(*value);
    }
    let (r, g, b) = (r as i32, g as i32, b as i32);
    if r > 150 && b > 100 && g < 120 { return Some(320); } // magenta
    if r > 180 && g < 80 && b < 80 { return Some(210); } // red
    if r > 200 && g > 80 && b < 100 { return Some(115); } // orange
    if r > 180 && g > 180 && b < 120 { return Some(60); } // yellow
    if g > 150 && b > 150 && r < 80 { return Some(4); } // cyan
    if g >= r && g >= b { return Some(if b > 150 { 4 } else { 25 }); } // cyan / green
    if b >= r && b >= g { return Some(10); } // blue / cyan
    Some(4)
}

fn recolor_nea_png(
    bytes: &[u8],
    north: f64,
    south: f64,
    west: f64,
    east: f64,
) -> Option<RadarOverlayImage> {
    let (width, height, rgba) = decode_png_rgba(bytes).ok()?;
    let mut out = vec![0u8; rgba.len()];
    for (src, dst) in rgba.as_chunks::<4>().0.iter().zip(out.as_chunks_mut::<4>().0) {
        if let Some(value) = nea_value(src[0], src[1], src[2], src[3]) {
            dst.copy_from_slice(&color_rgba_for(value));
        }
    }
    Some(RadarOverlayImage { width, height, north, south, west, east, rgba: out })
}

/// Coverage setting -> NEA range name: 100 km uses the detailed 70 km
/// product, 150/200 km the 240 km product, 500 km the 480 km product.
fn radar_area(coverage: &str) -> &'static str {
    match coverage {
        "100km" => "70km",
        "500km" | "germany" => "480km",
        _ => "240km",
    }
}

/// Singapore time is fixed UTC+8 (no DST); the manifest is indexed by the
/// SGT calendar date, so the date rolls over at 16:00 UTC.
fn sgt_date(now: DateTime<Utc>) -> String {
    (now + Duration::hours(8)).format("%Y-%m-%d").to_string()
}

#[derive(Default, Deserialize)]
struct RadarManifest {
    #[serde(default)]
    code: i32,
    #[serde(default)]
    data: RadarManifestData,
}

#[derive(Default, Deserialize)]
struct RadarManifestData {
    #[serde(default, rename = "boundaryBox")]
    boundary_box: RadarBoundaryBox,
    #[serde(default)]
    records: Vec<RadarRecord>,
}

#[derive(Default, Deserialize)]
struct RadarBoundaryBox {
    #[serde(default, rename = "upperLeft")]
    upper_left: RadarLatLon,
    #[serde(default, rename = "lowerRight")]
    lower_right: RadarLatLon,
}

#[derive(Default, Deserialize)]
struct RadarLatLon {
    #[serde(default)]
    latitude: f64,
    #[serde(default)]
    longitude: f64,
}

#[derive(Default, Deserialize)]
struct RadarRecord {
    #[serde(default)]
    timestamp: String,
    #[serde(default)]
    image: RadarImage,
}

#[derive(Default, Deserialize)]
struct RadarImage {
    #[serde(default)]
    url: String,
}

/// Image links must be presigned S3 objects under NEA's radar prefix on the
/// data.gov.sg DGS host; anything else (other hosts, http, look-alike paths)
/// is rejected before the app downloads it.
fn valid_radar_image_url(url: &str) -> bool {
    trusted_provider_url(RADAR_S3_BASE, url)
        && url[RADAR_S3_BASE.len()..].split(['?', '#']).next().is_some_and(|path| {
            path.starts_with("/nea-rain-radar-images/png/")
        })
}

/// Parse + validate the manifest: newest `RADAR_FRAME_LIMIT` records with a
/// trusted image URL, oldest first, plus the EPSG:4326 boundary box as
/// `(north, south, west, east)`.
fn parse_radar_manifest(
    manifest: &RadarManifest,
) -> ApiResult<(ManifestBounds, ManifestRecords)> {
    if manifest.code != 0 {
        return Err(format!("NEA radar manifest code {}", manifest.code));
    }
    let bb = &manifest.data.boundary_box;
    let bounds = (bb.upper_left.latitude, bb.lower_right.latitude, bb.upper_left.longitude, bb.lower_right.longitude);
    let valid_lat = |value: f64| value.is_finite() && (-90.0..=90.0).contains(&value);
    let valid_lon = |value: f64| value.is_finite() && (-180.0..=180.0).contains(&value);
    if !valid_lat(bounds.0) || !valid_lat(bounds.1) || !valid_lon(bounds.2) || !valid_lon(bounds.3)
        || bounds.1.partial_cmp(&bounds.0) != Some(Ordering::Less)
        || bounds.2.partial_cmp(&bounds.3) != Some(Ordering::Less)
    {
        return Err("NEA radar manifest boundary box invalid".to_string());
    }
    let mut records: Vec<(String, String)> = manifest
        .data
        .records
        .iter()
        .filter(|r| valid_radar_image_url(&r.image.url) && crate::api::parse_ts(&r.timestamp).is_some())
        .map(|r| (r.timestamp.clone(), r.image.url.clone()))
        .collect();
    records.sort_by(|a, b| a.0.cmp(&b.0));
    // Records arrive within one SGT day newest-first; keep the newest day's
    // frames and present them oldest-first for the animation.
    let skip = records.len().saturating_sub(RADAR_FRAME_LIMIT);
    Ok((bounds, records.into_iter().skip(skip).collect()))
}

fn fetch_radar_manifest(
    area: &str,
    date: &str,
) -> ApiResult<(ManifestBounds, ManifestRecords)> {
    let url = format!("{V2_BASE}/weather-radar-images/{area}");
    let bytes = cached_get_bytes(&url, &[("date", date.to_string())], BODY_LIMIT, MANIFEST_TTL)?;
    let manifest: RadarManifest =
        serde_json::from_slice(&bytes).map_err(|e| format!("NEA radar manifest parse: {e}"))?;
    parse_radar_manifest(&manifest)
}

/// The SGT calendar day before `date` (`YYYY-MM-DD`).
fn previous_date(date: &str) -> Option<String> {
    let day = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
    Some((day - chrono::Duration::days(1)).format("%Y-%m-%d").to_string())
}

/// Merge records from two SGT days into the newest `RADAR_FRAME_LIMIT`
/// frames, oldest first (timestamps share the +08:00 offset).
fn join_frame_records(
    mut records: Vec<(String, String)>,
) -> Vec<(String, String)> {
    records.sort_by(|a, b| a.0.cmp(&b.0));
    let skip = records.len().saturating_sub(RADAR_FRAME_LIMIT);
    records.into_iter().skip(skip).collect()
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
    let area = radar_area(coverage);
    let date = sgt_date(now);
    let ((north, south, west, east), mut records) = fetch_radar_manifest(area, &date)?;
    // Shortly after SGT midnight the new day has only a few frames (or none
    // yet); prepend the previous evening's last frames so the animation
    // stays populated instead of failing on an empty manifest.
    if records.len() < 6
        && let Some(prev_date) = previous_date(&date)
        && let Ok((_, prev_records)) = fetch_radar_manifest(area, &prev_date)
    {
        let mut all = prev_records;
        all.append(&mut records);
        records = join_frame_records(all);
    }
    if records.is_empty() {
        return Err("NEA radar manifest had no usable images".to_string());
    }
    if widget.is_some() {
        let timestamps: Vec<String> = records.iter().map(|(ts, _)| ts.clone()).collect();
        records = limit_radar_frames(records, &timestamps, now, widget, WIDGET_FALLBACK_5MIN);
    }
    let frames: Vec<(String, RadarFrameData)> = map_ordered(&records, 6, |(ts, image_url)| {
        let bytes = cached_get_bytes(image_url, &[], 4 * 1024 * 1024, MANIFEST_TTL).ok()?;
        let img = recolor_nea_png(&bytes, north, south, west, east)?;
        let local = crate::provider::to_local_rfc3339(ts, ProviderId::Nea, lat, lon);
        Some((local, RadarFrameData::Overlay(img)))
    })
    .into_iter()
    .flatten()
    .collect();
    if frames.is_empty() {
        return Err("NEA radar frames unavailable".to_string());
    }
    Ok(RadarFrames { frames, has_forecast: false, quota: None })
}

// ---- official UV ----

#[derive(Default, Deserialize)]
struct UvEntry {
    #[serde(default)]
    value: Option<f64>,
    #[serde(default)]
    timestamp: String,
}

#[derive(Default, Deserialize)]
struct UvItem {
    #[serde(default)]
    timestamp: String,
    #[serde(default)]
    update_timestamp: String,
    #[serde(default)]
    index: Vec<UvEntry>,
}

#[derive(Default, Deserialize)]
struct UvResponse {
    #[serde(default)]
    items: Vec<UvItem>,
}

/// UV endpoint returns timestamped index values; take the latest item and the
/// maximum value among entries dated to that forecast day.
fn parse_uv(resp: &UvResponse) -> Option<OfficialUvReport> {
    let item = resp.items.last()?;
    let forecast_day = crate::api::parse_ts(&item.timestamp)
        .map(|ts| ts.date_naive().to_string())
        .or_else(|| {
            item.index
                .iter()
                .filter_map(|e| crate::api::parse_ts(&e.timestamp))
                .map(|ts| ts.date_naive().to_string())
                .max()
        })?;
    let today = item
        .index
        .iter()
        .filter(|e| e.timestamp.starts_with(&forecast_day))
        .filter_map(|e| e.value.filter(|v| v.is_finite()))
        .fold(None, |acc: Option<f64>, v| Some(acc.map_or(v, |a| a.max(v))))?;
    Some(OfficialUvReport {
        last_update: item.update_timestamp.clone(),
        forecast_day,
        station: "Singapore".to_string(),
        today: today.round().clamp(0.0, 255.0) as u8,
        tomorrow: None,
        dayafter: None,
    })
}

pub fn official_uv(_lat: f64, _lon: f64) -> ApiResult<Option<OfficialUvReport>> {
    let resp: UvResponse = get_json_url_limited(&format!("{BASE}/uv-index"), &[], BODY_LIMIT)?;
    Ok(parse_uv(&resp))
}

/// Singapore NEA station network markers.
pub fn station_markers_in_bbox(_north: f64, _south: f64, _west: f64, _east: f64) -> ApiResult<Vec<crate::stations::StationMarker>> {
    let bytes = crate::provider::cached_get_bytes(
        &format!("{BASE}/air-temperature"),
        &[],
        BODY_LIMIT,
        StdDuration::from_secs(300),
    )?;
    let resp: StationResponse =
        serde_json::from_slice(&bytes).map_err(|e| format!("NEA stations: {e}"))?;
    Ok(resp
        .metadata
        .stations
        .into_iter()
        .filter_map(|s| {
            let loc = s.location?;
            if s.id.trim().is_empty()
                || !loc.latitude.is_finite()
                || !loc.longitude.is_finite()
                || loc.latitude == 0.0 && loc.longitude == 0.0
            {
                return None;
            }
            Some(crate::stations::StationMarker {
                id: format!("nea:{}", s.id),
                name: s.name,
                lat: loc.latitude,
                lon: loc.longitude,
                elevation_m: None,
            })
        })
        .collect())
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["SG"],
    tz: TzRule::Fixed(480),
    base_credits: &[(
        "NEA / MSS (Singapore Open Data Licence)",
        "https://data.gov.sg",
    )],
    forecast_days: 10,
    current: CurrentHandler::Native(super::nea::current_weather),
    weather: WeatherHandler::Native(super::nea::weather),
    history: HistoryHandler::OpenMeteoByDesign,
    official_uv: Some(super::nea::official_uv),
    rain_nowcast: RainNowcastHandler::Simple(super::nea::rain_nowcast),
    radar: RadarHandler::Coverage {
        frames: super::nea::radar_frames,
        widget: super::nea::widget_radar_frames,
    },
    station_markers: StationMarkersHandler::Bbox(super::nea::station_markers_in_bbox),
    ..ProviderSpec::new(
        super::ProviderId::Nea,
        "nea",
        "National Environment Agency / MSS (Singapore)",
    )
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_station_uses_value_and_metadata() {
        let raw = include_str!("../../../../tests/fixtures/nea_temperature.json");
        let resp: StationResponse = serde_json::from_str(raw).unwrap();
        assert_eq!(resp.items[0].timestamp, "2026-12-18T04:55:00+08:00");
        let reading = parse_nearest_reading(&resp, "air-temperature", 1.2542, 103.6741).unwrap();
        assert_eq!(reading.station, "Banyan Road (Jurong Island)");
        assert_eq!(reading.value, 27.2);
        assert!(reading.distance_km < 1.0);
        // Wind speed is published in knots.
        let wind: StationResponse =
            serde_json::from_str(include_str!("../../../../tests/fixtures/nea_wind_speed.json")).unwrap();
        assert_eq!(wind.metadata.stations.len(), 13);
        assert!((0.6_f64 * 1.852 - 1.1112).abs() < 1e-6);
    }

    #[test]
    fn four_day_outlook_maps_codes_and_dates() {
        let env: FourDayEnvelope =
            serde_json::from_str(include_str!("../../../../tests/fixtures/nea_four_day.json")).unwrap();
        let days = parse_four_day(env);
        assert_eq!(days.len(), 4);
        assert_eq!(days[0].date, "2026-12-18");
        assert_eq!(days[0].tmin, Some(24.0));
        assert_eq!(days[0].tmax, Some(32.0));
        assert_eq!(days[0].condition.as_deref(), Some("thunderstorm"));
        assert_eq!(days[0].icon.as_deref(), Some("thunderstorm"));
        assert_eq!(code_condition("PC", "", true), ("dry", "partly-cloudy-day"));
        assert_eq!(code_condition("CL", "", true), ("dry", "cloudy"));
        assert_eq!(code_condition("SH", "", true), ("rain", "rain"));
        assert_eq!(code_condition("SU", "", true), ("dry", "clear-day"));
        assert_eq!(code_condition("", "Afternoon thundery showers", true), ("thunderstorm", "thunderstorm"));
    }

    #[test]
    fn two_hour_forecast_maps_dry_and_rain_states() {
        let dry: TwoHourResponse =
            serde_json::from_str(include_str!("../../../../tests/fixtures/nea_two_hour.json")).unwrap();
        let now = crate::api::parse_ts("2026-12-18T05:00:00+08:00").unwrap().with_timezone(&Utc);
        assert!(matches!(
            nowcast_from_two_hour(&dry, 1.292, 103.844, now),
            Some(Nowcast::Dry)
        ));
        let rain: TwoHourResponse = serde_json::from_str(
            r#"{
              "area_metadata":[{"name":"City","label_location":{"latitude":1.292,"longitude":103.844}}],
              "items":[{
                "valid_period":{"start":"2026-12-18T04:30:00+08:00","end":"2026-12-18T06:30:00+08:00"},
                "forecasts":[{"area":"City","forecast":"Heavy Thundery Showers with Gusty Winds"}]
              }]
            }"#,
        )
        .unwrap();
        match nowcast_from_two_hour(&rain, 1.292, 103.844, now) {
            Some(Nowcast::Raining { ends_at: Some(end) }) => {
                assert_eq!(end.to_rfc3339(), "2026-12-18T06:30:00+08:00");
            }
            other => panic!("expected rain nowcast, got {other:?}"),
        }
        let before = crate::api::parse_ts("2026-12-18T03:30:00+08:00").unwrap().with_timezone(&Utc);
        match nowcast_from_two_hour(&rain, 1.292, 103.844, before) {
            Some(Nowcast::Starting { starts_in_min, .. }) => assert_eq!(starts_in_min, 60),
            other => panic!("expected starting nowcast, got {other:?}"),
        }
        let after = crate::api::parse_ts("2026-12-18T07:00:00+08:00").unwrap().with_timezone(&Utc);
        assert!(nowcast_from_two_hour(&rain, 1.292, 103.844, after).is_none());
    }

    #[test]
    fn radar_manifest_parses_bounds_records_and_rejects_untrusted_images() {
        let mut manifest: RadarManifest =
            serde_json::from_str(include_str!("../../../../tests/fixtures/nea_radar_70km.json")).unwrap();
        let ((north, south, west, east), records) = parse_radar_manifest(&manifest).unwrap();
        assert_eq!((north, south, west, east), (1.97854, 0.719515, 103.342685, 104.602315));
        assert_eq!(records.len(), 3);
        // Oldest first for the animation (the manifest is newest-first).
        assert!(records[0].0 < records[2].0, "{records:?}");
        assert!(valid_radar_image_url(&records[0].1));
        assert!(!valid_radar_image_url("https://evil.example/nea-rain-radar-images/png/70km/x.png"));
        assert!(!valid_radar_image_url("http://dgs-backend-app-assets-production.s3.ap-southeast-1.amazonaws.com/nea-rain-radar-images/png/70km/x.png"));
        assert!(!valid_radar_image_url("https://dgs-backend-app-assets-production.s3.ap-southeast-1.amazonaws.com/other/x.png"));
        assert!(!valid_radar_image_url("https://dgs-backend-app-assets-production.s3.ap-southeast-1.amazonaws.com/nea-rain-radar-images/png/../x.png"));
        // Presigned URLs expire after 1200 s; the manifest cache stays ≤ 5 min.
        assert!(MANIFEST_TTL.as_secs() <= 300 && MANIFEST_TTL.as_secs() < 1200);
        manifest.data.boundary_box.upper_left.latitude = 90.5;
        assert!(parse_radar_manifest(&manifest).is_err());
        manifest.data.boundary_box.upper_left.latitude = 1.97854;
        // Keep west < east so only the longitude range check can reject these.
        manifest.data.boundary_box.upper_left.longitude = -180.5;
        assert!(parse_radar_manifest(&manifest).is_err());
        manifest.data.boundary_box.upper_left.longitude = 103.342685;
        manifest.data.boundary_box.lower_right.longitude = 180.5;
        assert!(parse_radar_manifest(&manifest).is_err());
        manifest.data.boundary_box.lower_right.longitude = 104.602315;
        manifest.data.boundary_box.upper_left.latitude = f64::NAN;
        assert!(parse_radar_manifest(&manifest).is_err());
        manifest.data.boundary_box.upper_left.latitude = 1.97854;
        let mut bad = manifest;
        bad.code = 429;
        assert!(parse_radar_manifest(&bad).is_err());
    }

    #[test]
    fn radar_area_and_sgt_date_rollover() {
        assert_eq!(radar_area("100km"), "70km");
        assert_eq!(radar_area("150km"), "240km");
        assert_eq!(radar_area("200km"), "240km");
        assert_eq!(radar_area("500km"), "480km");
        assert_eq!(radar_area("germany"), "480km");
        assert_eq!(radar_area("bogus"), "240km");
        // 16:30 UTC is already the next SGT calendar day.
        let before = crate::api::parse_ts("2026-12-21T15:59:00Z").unwrap().with_timezone(&Utc);
        let after = crate::api::parse_ts("2026-12-21T16:01:00Z").unwrap().with_timezone(&Utc);
        assert_eq!(sgt_date(before), "2026-12-21");
        assert_eq!(sgt_date(after), "2026-12-22");
        assert_eq!(previous_date("2026-12-22").as_deref(), Some("2026-12-21"));
        assert_eq!(previous_date("2026-03-01").as_deref(), Some("2026-02-28"));
        assert_eq!(previous_date("bogus"), None);
        // Midnight merge: previous evening frames lead, newest 24 kept overall.
        let prev: Vec<(String, String)> = (0..30)
            .map(|i| (format!("2026-12-21T23:{i:02}:00+08:00"), format!("prev{i}")))
            .collect();
        let curr = vec![
            ("2026-12-22T00:00:00+08:00".to_string(), "curr0".to_string()),
            ("2026-12-22T00:05:00+08:00".to_string(), "curr1".to_string()),
        ];
        let joined = join_frame_records([prev, curr].concat());
        assert_eq!(joined.len(), RADAR_FRAME_LIMIT);
        assert_eq!(joined.first().unwrap().1, "prev8");
        assert_eq!(joined.last().unwrap().1, "curr1");
    }

    #[test]
    fn nea_palette_maps_families_and_skips_transparent() {
        assert_eq!(RADAR_PALETTE.len(), 31);
        assert_eq!(nea_value(0, 255, 255, 255), Some(1));
        assert_eq!(nea_value(0, 255, 0, 255), Some(32));
        assert_eq!(nea_value(255, 255, 0, 255), Some(55));
        assert_eq!(nea_value(255, 165, 0, 255), Some(95));
        assert_eq!(nea_value(229, 0, 0, 255), Some(210));
        assert_eq!(nea_value(210, 0, 165, 255), Some(380));
        assert_eq!(nea_value(255, 255, 255, 0), None, "transparent white is dry");
        assert_eq!(nea_value(0, 255, 255, 0), None, "alpha 0 is dry");
        assert_eq!(nea_value(255, 255, 255, 255), None, "opaque padding white");
        // Hue fallback for colours not in the known palette.
        assert_eq!(nea_value(0, 200, 210, 255), Some(4), "cyan");
        assert_eq!(nea_value(220, 10, 180, 255), Some(320), "magenta");
    }

    #[test]
    fn radar_frame_fixture_recolors_to_shared_palette() {
        let manifest: RadarManifest =
            serde_json::from_str(include_str!("../../../../tests/fixtures/nea_radar_70km.json")).unwrap();
        let ((north, south, west, east), _) = parse_radar_manifest(&manifest).unwrap();
        let bytes = include_bytes!("../../../../tests/fixtures/nea_radar_70km.png");
        let img = recolor_nea_png(bytes, north, south, west, east).expect("frame");
        assert_eq!((img.width, img.height), (480, 480));
        assert_eq!((img.north, img.south, img.west, img.east), (north, south, west, east));
        assert!(img.rgba.as_chunks::<4>().0.iter().any(|p| p[3] == 191), "rain recoloured");
        assert!(img.rgba.as_chunks::<4>().0.iter().filter(|p| p[3] == 191).count() > 1000);
    }

    #[test]
    #[ignore = "network: live data.gov.sg endpoints"]
    fn live_forecast_current_nowcast_and_uv() {
        let weather = weather(1.3521, 103.8198).expect("live forecast");
        assert!(!weather.daily.is_empty());
        assert!(weather.hourly_open_meteo);
        assert!(!weather.days4_10_open_meteo);
        let current = current_weather(1.3521, 103.8198).expect("live current");
        assert!(current.weather.temperature.is_some());
        let _ = rain_nowcast(1.3521, 103.8198, Utc::now()).expect("live nowcast");
        let _ = official_uv(1.3521, 103.8198).expect("live uv");
        let frames = radar_frames(1.3521, 103.8198, "100km").expect("live radar");
        assert!(!frames.is_empty() && !frames.has_forecast);
        let history = crate::provider::open_meteo::history_day(1.3521, 103.8198, "2026-12-16").expect("live history");
        assert!(history.is_some_and(|w| !w.weather.is_empty()));
    }

    #[test]
    fn uv_index_takes_daily_maximum() {
        let resp: UvResponse =
            serde_json::from_str(include_str!("../../../../tests/fixtures/nea_uv.json")).unwrap();
        let report = parse_uv(&resp).expect("uv");
        assert_eq!(report.today, 3);
        assert_eq!(report.forecast_day, "2026-12-17");
        assert_eq!(report.station, "Singapore");
        assert!(report.last_update.ends_with("+08:00"));
    }
}