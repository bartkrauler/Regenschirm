//! Italian Civil Protection Department (DPC) Radar-DPC + Servizio Meteo AM.
//!
//! Supplies the SRI precipitation radar through DPC's GeoWebCache WMS
//! endpoint (WMS 1.1.1, EPSG:3857, fixed zoom-6 2x2 tile window, 5-minute
//! frames). Current station observations and 5-day hourly forecasts come from
//! Servizio Meteo AM (`api.meteoam.it`, attribution required; note that
//! commercial value-added services require an agreement with Difesa Servizi
//! SpA), falling back to Open-Meteo on error. ERA5 history comes from
//! Open-Meteo and warnings from the shared MeteoAlarm Italy feed.

use crate::api::{ApiResult, CurrentResponse, CurrentWeather, WeatherRecord, WeatherResponse, WeatherSource};
use crate::provider::{
    ProviderId, cached_get_bytes, limit_radar_frames, map_ordered, to_local_rfc3339,
};
use crate::radar::{
    RadarFrameData, RadarFrames, RadarOverlayImage, WIDGET_FALLBACK_5MIN, WIDGET_RADAR_FRAMES,
    color_rgba_for, decode_png_rgba,
};
use chrono::{DateTime, Duration, Timelike, Utc};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration as StdDuration;

const API_URL: &str = "https://radar-api.protezionecivile.it/findLastProductByType";
const WMS_URL: &str = "https://radar-geowebcache.protezionecivile.it/service/wms";
const ORIGIN: &str = "https://radar.protezionecivile.it";
const METEOAM_BASE: &str = "https://api.meteoam.it";
const LAYER: &str = "radar:sri";
const TILE_LIMIT: u64 = 256 * 1024;
const TILE_TTL: StdDuration = StdDuration::from_secs(180);
const ZOOM: u32 = 6;
// EPSG:900913 tile limits of the radar:sri layer at zoom 6.
const X_MIN: i32 = 32;
const X_MAX: i32 = 35;
const Y_MIN: i32 = 22;
const Y_MAX: i32 = 25;
const FRAME_COUNT: usize = 12;
const TILE_SIZE: usize = 256;
const WIDTH: usize = TILE_SIZE * 2;
const HEIGHT: usize = TILE_SIZE * 2;
const EARTH_RADIUS: f64 = 6_378_137.0;
const CIRCUMFERENCE: f64 = 2.0 * std::f64::consts::PI * EARTH_RADIUS;

#[derive(Deserialize)]
struct MeteoAmResp {
    #[serde(default)]
    timeseries: Value,
    #[serde(default)]
    paramlist: Vec<String>,
    #[serde(default)]
    extrainfo: Option<MeteoAmExtra>,
    #[serde(default)]
    datasets: HashMap<String, HashMap<String, HashMap<String, Value>>>,
}

#[derive(Default, Deserialize)]
struct MeteoAmExtra {
    #[serde(default)]
    station_name: Vec<String>,
}

fn meteoam_val(
    ds: &HashMap<String, HashMap<String, Value>>,
    param_idx: Option<usize>,
    time_idx: usize,
) -> Option<f64> {
    let pi = param_idx?.to_string();
    let ti = time_idx.to_string();
    ds.get(&pi)?.get(&ti)?.as_f64().filter(|v| v.is_finite())
}

fn meteoam_str(
    ds: &HashMap<String, HashMap<String, Value>>,
    param_idx: Option<usize>,
    time_idx: usize,
) -> Option<String> {
    let pi = param_idx?.to_string();
    let ti = time_idx.to_string();
    ds.get(&pi)?.get(&ti)?.as_str().map(str::to_string)
}

/// Servizio Meteo AM weather pictograms (day 01–19, night 31–36; source:
/// <https://www.meteoam.it/it/legenda-simboli>). Icons 06 and 07 are duplicates.
fn meteoam_icon(code: Option<&str>) -> (&'static str, &'static str) {
    match code.unwrap_or("") {
        "01" => ("dry", "clear-day"),
        "31" => ("dry", "clear-night"),
        "02" | "03" | "04" => ("dry", "partly-cloudy-day"),
        "32" | "33" | "34" => ("dry", "partly-cloudy-night"),
        "05" | "06" | "07" | "35" => ("dry", "cloudy"),
        "08" | "09" => ("rain", "rain"),
        "10" => ("thunderstorm", "thunderstorm"),
        "11" | "12" => ("sleet", "sleet"),
        "13" | "14" | "18" | "36" => ("fog", "fog"),
        "15" => ("hail", "hail"),
        "16" => ("snow", "snow"),
        "17" | "19" => ("dry", "wind"),
        _ => ("dry", "cloudy"),
    }
}

fn parse_meteoam_current(bytes: &[u8], lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let resp: MeteoAmResp =
        serde_json::from_slice(bytes).map_err(|e| format!("MeteoAM obs parse: {e}"))?;
    let idx = |name: &str| resp.paramlist.iter().position(|p| p == name);
    let i_temp = idx("2t");
    for i in 0..resp.datasets.len() {
        let Some(ds) = resp.datasets.get(&i.to_string()) else { continue };
        let Some(temp) = meteoam_val(ds, i_temp, 0) else { continue };
        let Some(ts) = resp
            .timeseries
            .get(i)
            .and_then(|v| v.get(0).or(Some(v)))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let (condition, icon) = meteoam_icon(meteoam_str(ds, idx("icon"), 0).as_deref());
        let station_name = resp
            .extrainfo
            .as_ref()
            .and_then(|e| e.station_name.get(i))
            .filter(|s| !s.is_empty())
            .cloned();
        return Ok(CurrentResponse {
            weather: CurrentWeather {
                timestamp: to_local_rfc3339(ts, ProviderId::Dpc, lat, lon),
                source_id: None,
                temperature: Some(temp),
                dew_point: None,
                relative_humidity: meteoam_val(ds, idx("r"), 0),
                pressure_msl: meteoam_val(ds, idx("pmsl"), 0),
                visibility: None,
                cloud_cover: None,
                precipitation_60: None,
                wind_speed_10: meteoam_val(ds, idx("wkmh"), 0),
                wind_direction_10: meteoam_val(ds, idx("wdir"), 0),
                wind_gust_speed_10: None,
                condition: Some(condition.to_string()),
                icon: Some(icon.to_string()),
                sunshine_60: None,
                solar_60: None,
            },
            sources: vec![WeatherSource {
                id: 0,
                station_name,
                height: None,
                distance: None,
            }],
            fallback: false,
        });
    }
    Err("MeteoAM obs missing temperature".to_string())
}

fn parse_meteoam_weather(bytes: &[u8], lat: f64, lon: f64) -> ApiResult<Vec<WeatherRecord>> {
    let resp: MeteoAmResp =
        serde_json::from_slice(bytes).map_err(|e| format!("MeteoAM forecast parse: {e}"))?;
    let ds = resp.datasets.get("0").ok_or("MeteoAM forecast missing dataset 0")?;
    let times = resp
        .timeseries
        .as_array()
        .ok_or("MeteoAM forecast missing timeseries")?;
    let idx = |name: &str| resp.paramlist.iter().position(|p| p == name);
    let (i_t, i_r, i_tpp, i_wd, i_wk, i_ic) = (
        idx("2t"), idx("r"), idx("tpp"), idx("wdir"), idx("wkmh"), idx("icon"),
    );
    let mut out = Vec::with_capacity(times.len());
    for (ti, tv) in times.iter().enumerate() {
        let Some(ts) = tv.as_str() else { continue };
        let (condition, icon) = meteoam_icon(meteoam_str(ds, i_ic, ti).as_deref());
        out.push(WeatherRecord {
            timestamp: to_local_rfc3339(ts, ProviderId::Dpc, lat, lon),
            temperature: meteoam_val(ds, i_t, ti),
            precipitation: None,
            precipitation_probability: meteoam_val(ds, i_tpp, ti),
            relative_humidity: meteoam_val(ds, i_r, ti),
            condition: Some(condition.to_string()),
            icon: Some(icon.to_string()),
            solar: None,
            sunshine: None,
            wind_speed: meteoam_val(ds, i_wk, ti),
            wind_direction: meteoam_val(ds, i_wd, ti),
            wind_gust_speed: None,
        });
    }
    if out.is_empty() {
        return Err("MeteoAM forecast empty".to_string());
    }
    Ok(out)
}

/// Nearest Meteo AM station observation; Open-Meteo fallback and its
/// `fallback` marker are applied by the shared fetch facade.
pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let url = format!("{METEOAM_BASE}/deda-ows/api/GetStationRadius/{lat:.4}/{lon:.4}");
    let bytes = cached_get_bytes(&url, &[], 512 * 1024, StdDuration::from_secs(600))?;
    parse_meteoam_current(&bytes, lat, lon)
}

/// 5-day Meteo AM hourly forecast; Open-Meteo fallback is applied by the
/// shared fetch facade.
pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let url = format!("{METEOAM_BASE}/deda-meteograms/api/GetMeteogram/preset1/{lat:.4},{lon:.4}");
    let bytes = cached_get_bytes(&url, &[], 1024 * 1024, StdDuration::from_secs(1800))?;
    let records = parse_meteoam_weather(&bytes, lat, lon)?;
    Ok(WeatherResponse {
        weather: records,
        daily: Vec::new(),
        fallback: false,
        days4_10_open_meteo: false,
        hourly_open_meteo: false,
        confidence: Vec::new(),
        confidence_open_meteo: false,
    })
}

pub fn history_day(lat: f64, lon: f64, date: &str) -> ApiResult<Option<WeatherResponse>> {
    crate::provider::open_meteo::history_day(lat, lon, date)
}

// ---- Radar-DPC WMS ----

/// Radar-DPC's product API is called with an `Origin` header from the public
/// radar site; response bodies are tiny JSON, so cap at 256 KB.
fn get_json_origin<T: DeserializeOwned>(url: &str, params: &[(&str, String)]) -> ApiResult<T> {
    let mut req = crate::api::http_agent().get(url).header("Origin", ORIGIN);
    for (key, value) in params {
        req = req.query(key, value);
    }
    let mut resp = req.call().map_err(|e| format!("request failed: {e}"))?;
    let body = resp
        .body_mut()
        .with_config()
        .limit(256 * 1024)
        .lossy_utf8(true)
        .read_to_string()
        .map_err(|e| format!("request failed: {e}"))?;
    serde_json::from_str(&body).map_err(|e| format!("parse failed: {e}"))
}

#[derive(Default, Deserialize)]
struct LastProductResponse {
    #[serde(default, rename = "lastProducts")]
    last_products: Vec<LastProduct>,
}

#[derive(Default, Deserialize)]
struct LastProduct {
    #[serde(default)]
    time: i64,
    #[serde(default, rename = "productType")]
    product_type: String,
}

/// Newest SRI product timestamp (milliseconds in the API) used as the
/// starting point for frame probing; falls back to `None` on API failure.
fn latest_product_time() -> Option<DateTime<Utc>> {
    let resp: LastProductResponse = get_json_origin(
        API_URL,
        &[("type", "SRI".to_string())],
    )
    .ok()?;
    let ms = resp
        .last_products
        .into_iter()
        .filter(|p| p.time > 0 && (p.product_type.is_empty() || p.product_type.eq_ignore_ascii_case("SRI")))
        .map(|p| p.time)
        .max()?;
    DateTime::<Utc>::from_timestamp(ms / 1000, 0)
}

/// Round down to the latest 5-minute radar slot.
fn floor_five(now: DateTime<Utc>) -> DateTime<Utc> {
    let minute = (now.minute() / 5) * 5;
    now.date_naive()
        .and_hms_opt(now.hour(), minute, 0)
        .expect("valid time")
        .and_utc()
}

/// Web Mercator (EPSG:3857) bounds of an XYZ tile as (min_x, min_y, max_x,
/// max_y) in metres; WMS 1.1.1 expects this axis order with srs=EPSG:3857.
fn tile_bbox_3857(z: u32, x: u32, y: u32) -> (f64, f64, f64, f64) {
    let count = (1u64 << z) as f64;
    let size = CIRCUMFERENCE / count;
    let min_x = -CIRCUMFERENCE / 2.0 + x as f64 * size;
    let max_x = min_x + size;
    let max_y = CIRCUMFERENCE / 2.0 - y as f64 * size;
    let min_y = max_y - size;
    (min_x, min_y, max_x, max_y)
}

fn bbox_string(bbox: (f64, f64, f64, f64)) -> String {
    format!("{:.6},{:.6},{:.6},{:.6}", bbox.0, bbox.1, bbox.2, bbox.3)
}

/// Returns the origin of the 2x2 tile block to fetch (anchored so the point
/// falls inside it) and the single "probe" tile containing the point (or its
/// clamped neighbour when the point sits outside the layer extent).
fn tile_window(lat: f64, lon: f64) -> ((u32, u32), (u32, u32)) {
    let count = (1u32 << ZOOM) as f64;
    let clamped_lat = lat.clamp(-85.0511287798, 85.0511287798).to_radians();
    let xf = (lon + 180.0) / 360.0 * count;
    let yf = (1.0 - (clamped_lat.tan() + 1.0 / clamped_lat.cos()).ln() / std::f64::consts::PI)
        / 2.0
        * count;
    let x0 = ((xf - 1.0).round() as i32).clamp(X_MIN, X_MAX - 1) as u32;
    let y0 = ((yf - 1.0).round() as i32).clamp(Y_MIN, Y_MAX - 1) as u32;
    let probe_x = (xf.floor() as i32).clamp(x0 as i32, x0 as i32 + 1) as u32;
    let probe_y = (yf.floor() as i32).clamp(y0 as i32, y0 as i32 + 1) as u32;
    ((x0, y0), (probe_x, probe_y))
}

/// Request one transparent PNG tile from the Radar-DPC GeoWebCache; tiles
/// are cached for 3 minutes (covers polling during one frame lifetime).
fn fetch_tile(t: DateTime<Utc>, x: u32, y: u32) -> ApiResult<Vec<u8>> {
    let params = [
        ("service", "WMS".to_string()),
        ("version", "1.1.1".to_string()),
        ("request", "GetMap".to_string()),
        ("layers", LAYER.to_string()),
        ("styles", String::new()),
        ("format", "image/png".to_string()),
        ("transparent", "true".to_string()),
        ("srs", "EPSG:3857".to_string()),
        ("bbox", bbox_string(tile_bbox_3857(ZOOM, x, y))),
        ("width", TILE_SIZE.to_string()),
        ("height", TILE_SIZE.to_string()),
        ("time", t.format("%Y-%m-%dT%H:%M:%SZ").to_string()),
    ];
    cached_get_bytes(WMS_URL, &params, TILE_LIMIT, TILE_TTL)
}

/// A blank (fully transparent) PNG means the slot has no product yet; decode
/// failures are treated as blank too.
fn has_any_pixel(bytes: &[u8]) -> bool {
    decode_png_rgba(bytes)
        .map(|(_, _, rgba)| rgba.chunks_exact(4).any(|pixel| pixel[3] > 0))
        .unwrap_or(false)
}

/// Probe backwards from the API's latest product (or now) up to 18 slots
/// (90 minutes) until a tile has actual pixels; blank tiles indicate missing
/// products. This avoids guessing which slot is newest.
fn find_latest_frame(
    now: DateTime<Utc>,
    probe: (u32, u32),
) -> ApiResult<Option<DateTime<Utc>>> {
    let now_slot = floor_five(now);
    let start = latest_product_time()
        .map(floor_five)
        .filter(|t| *t <= now_slot)
        .unwrap_or(now_slot);
    let mut consecutive_errors = 0;
    for step in 0..=18 {
        let t = start - Duration::minutes(step * 5);
        if t.timestamp() < 0 {
            break;
        }
        let bytes = match fetch_tile(t, probe.0, probe.1) {
            Ok(bytes) => {
                consecutive_errors = 0;
                bytes
            }
            // One transient WMS error must not hide older frames, but a dead
            // server should not cost 19 request timeouts either.
            Err(_) => {
                consecutive_errors += 1;
                if consecutive_errors >= 3 {
                    break;
                }
                continue;
            }
        };
        if has_any_pixel(&bytes) {
            return Ok(Some(t));
        }
    }
    Ok(None)
}

/// Live WMS tiles encode rain intensity in opacity; map opacity bands to the
/// shared intensity palette (weak drizzle up to heavy rain).
fn alpha_value(alpha: u8) -> i16 {
    match alpha {
        0..=7 => 1,
        8..=24 => 10,
        25..=69 => 30,
        70..=115 => 60,
        116..=160 => 120,
        _ => 200,
    }
}

/// Map a DPC SRI palette pixel to the shared Regenschirm mm/h palette value.
/// The live WMS keeps the cyan -> green -> yellow hue and encodes intensity in
/// opacity; opaque legend swatches use fixed hue classes. The dark
/// `(0, 0, 0, 51)` mask must stay transparent.
fn dpc_value(r: u8, g: u8, b: u8, alpha: u8) -> Option<i16> {
    let (r, g, b) = (r as i32, g as i32, b as i32);
    let max = r.max(g).max(b);
    if alpha == 0 || max < 20 {
        return None;
    }
    let min = r.min(g).min(b);
    if max - min < 30 {
        return Some(1);
    }
    if alpha < 220 {
        // Anti-aliased cyan edges over the dark radar mask lose brightness;
        // keep them weak instead of trusting their unchanged alpha.
        if max < 200 {
            return Some(if alpha >= 8 { 4 } else { 1 });
        }
        return Some(alpha_value(alpha));
    }
    if r > 120 && b > 120 && g + 40 < r.max(b) {
        return Some(200); // magenta
    }
    if r >= g.max(b) + 40 {
        return Some(if g > 110 { 120 } else { 200 }); // orange / red
    }
    if r > 150 && g > 150 && b < 120 {
        return Some(60); // yellow
    }
    if g >= r && g >= b {
        return Some(if b > 180 { 4 } else { 25 }); // cyan / green
    }
    if b >= r && b >= g {
        return Some(10); // blue / cyan
    }
    Some(4)
}

/// Stitch four 256 px tiles (TL, TR, BL, BR) into one 512 px overlay,
/// repainting DPC colours in the shared palette. Returns the image plus
/// whether any pixel had data; returns None if a tile is malformed.
fn stitch_overlay(bytes: [&[u8]; 4], bbox: (f64, f64, f64, f64)) -> Option<(RadarOverlayImage, bool)> {
    let mut decoded = Vec::with_capacity(4);
    for tile in bytes {
        let (width, height, rgba) = decode_png_rgba(tile).ok()?;
        if width as usize != TILE_SIZE || height as usize != TILE_SIZE {
            return None;
        }
        decoded.push(rgba);
    }
    let mut out = vec![0u8; WIDTH * HEIGHT * 4];
    let mut any_data = false;
    for (index, rgba) in decoded.iter().enumerate() {
        let ox = (index % 2) * TILE_SIZE;
        let oy = (index / 2) * TILE_SIZE;
        for sy in 0..TILE_SIZE {
            for sx in 0..TILE_SIZE {
                let off = (sy * TILE_SIZE + sx) * 4;
                let pixel = &rgba[off..off + 4];
                if pixel[3] == 0 {
                    continue;
                }
                any_data = true;
                let Some(value) = dpc_value(pixel[0], pixel[1], pixel[2], pixel[3]) else {
                    continue;
                };
                let dest = ((oy + sy) * WIDTH + (ox + sx)) * 4;
                out[dest..dest + 4].copy_from_slice(&color_rgba_for(value));
            }
        }
    }
    let (north, south, west, east) =
        crate::radar::mercator_m_bbox_to_latlon(bbox.0, bbox.1, bbox.2, bbox.3);
    Some((
        RadarOverlayImage {
            width: WIDTH as u32,
            height: HEIGHT as u32,
            north,
            south,
            west,
            east,
            rgba: out,
        },
        any_data,
    ))
}

pub fn radar_frames(lat: f64, lon: f64) -> ApiResult<RadarFrames> {
    radar_frames_limited(lat, lon, Utc::now(), None)
}

pub(crate) fn widget_radar_frames(
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> ApiResult<RadarFrames> {
    radar_frames_limited(lat, lon, now, Some(WIDGET_RADAR_FRAMES))
}

fn radar_frames_limited(
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
    max_frames: Option<usize>,
) -> ApiResult<RadarFrames> {
    let ((x0, y0), probe) = tile_window(lat, lon);
    let latest = find_latest_frame(now, probe)?
        .ok_or_else(|| "DPC radar frames unavailable".to_string())?;
    // 12 frames at 5-minute steps = one hour of animation ending at `latest`.
    let mut times: Vec<DateTime<Utc>> = (0..FRAME_COUNT)
        .rev()
        .map(|i| latest - Duration::minutes(i as i64 * 5))
        .collect();
    if max_frames.is_some() {
        let timestamps: Vec<String> = times.iter()
            .map(|t| to_local_rfc3339(&t.to_rfc3339(), ProviderId::Dpc, lat, lon))
            .collect();
        times = limit_radar_frames(times, &timestamps, now, max_frames, WIDGET_FALLBACK_5MIN);
    }
    let tiles = [(x0, y0), (x0 + 1, y0), (x0, y0 + 1), (x0 + 1, y0 + 1)];
    let mut tasks = Vec::with_capacity(times.len() * tiles.len());
    for (frame, time) in times.iter().enumerate() {
        for (index, (tx, ty)) in tiles.iter().enumerate() {
            tasks.push((frame, index, *time, *tx, *ty));
        }
    }
    let fetched = map_ordered(&tasks, 8, |(_, _, time, tx, ty)| {
        fetch_tile(*time, *tx, *ty).ok()
    });
    let mut frames_tiles: Vec<[Option<Vec<u8>>; 4]> = vec![[None, None, None, None]; times.len()];
    for ((frame, index, _, _, _), bytes) in tasks.iter().zip(fetched) {
        frames_tiles[*frame][*index] = bytes;
    }
    let min_x = tile_bbox_3857(ZOOM, x0, y0).0;
    let max_x = tile_bbox_3857(ZOOM, x0 + 1, y0).2;
    let max_y = tile_bbox_3857(ZOOM, x0, y0).3;
    let min_y = tile_bbox_3857(ZOOM, x0, y0 + 1).1;
    let bbox = (min_x, min_y, max_x, max_y);
    let mut frames = Vec::new();
    for (index, time) in times.iter().enumerate() {
        // A frame is all-or-nothing: a missing tile would leave a hole in the
        // 512 px overlay, so drop the whole frame instead.
        let [a, b, c, d] = &frames_tiles[index];
        let (Some(a), Some(b), Some(c), Some(d)) =
            (a.as_deref(), b.as_deref(), c.as_deref(), d.as_deref())
        else {
            continue;
        };
        let Some((overlay, has_data)) = stitch_overlay([a, b, c, d], bbox) else {
            continue;
        };
        if !has_data {
            continue;
        }
        let timestamp = crate::provider::to_local_rfc3339(
            &time.to_rfc3339(),
            ProviderId::Dpc,
            lat,
            lon,
        );
        frames.push((timestamp, RadarFrameData::Overlay(overlay)));
    }
    if frames.is_empty() {
        return Err("DPC radar frames unavailable".to_string());
    }
    Ok(RadarFrames { frames, has_forecast: false, quota: None })
}

fn parse_meteoam_station_markers(
    v: &Value,
    out: &mut HashMap<String, crate::stations::StationMarker>,
) {
    let Some(points) = v.get("pointlist").and_then(|p| p.as_array()) else {
        return;
    };
    let names = v
        .get("extrainfo")
        .and_then(|e| e.get("station_name"))
        .and_then(|n| n.as_array());
    let icaos = v
        .get("extrainfo")
        .and_then(|e| e.get("station_icao"))
        .and_then(|n| n.as_array());
    for (i, point) in points.iter().enumerate() {
        let Some(arr) = point.as_array() else { continue };
        let (Some(lat), Some(lon)) = (
            arr.first().and_then(|v| v.as_f64()),
            arr.get(1).and_then(|v| v.as_f64()),
        ) else {
            continue;
        };
        if !lat.is_finite() || !lon.is_finite() {
            continue;
        }
        let name = names
            .and_then(|n| n.get(i))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if name.is_empty() {
            continue;
        }
        let id = icaos
            .and_then(|a| a.get(i))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("{lat:.4},{lon:.4}"));
        let key = format!("dpc:{id}");
        out.entry(key.clone()).or_insert(crate::stations::StationMarker {
            id: key,
            name,
            lat,
            lon,
            elevation_m: None,
        });
    }
}

const STATION_SAMPLE_STEP_DEG: f64 = 0.25;
const STATION_SAMPLE_LIMIT: usize = 16;
const STATION_FALLBACK_GRID: usize = 4;

/// Fixed 0.25° grid-cell centres covering the Italian part of the viewport, so
/// panning reuses the URL cache. A viewport needing more than 16 cells falls
/// back to the viewport-fitted 4×4 grid, keeping country views sampled.
fn station_sample_points(north: f64, south: f64, west: f64, east: f64) -> Vec<(f64, f64)> {
    let lat_lo = south.min(north).clamp(30.0, 48.0);
    let lat_hi = south.max(north).clamp(30.0, 48.0);
    let lon_lo = west.min(east).clamp(6.0, 19.0);
    let lon_hi = west.max(east).clamp(6.0, 19.0);
    if lat_lo >= lat_hi || lon_lo >= lon_hi {
        return Vec::new();
    }
    let step = STATION_SAMPLE_STEP_DEG;
    let row0 = (lat_lo / step).floor() as i64;
    let row1 = ((lat_hi - 1e-9) / step).floor() as i64;
    let col0 = (lon_lo / step).floor() as i64;
    let col1 = ((lon_hi - 1e-9) / step).floor() as i64;
    let rows = (row1 - row0 + 1).max(1) as usize;
    let cols = (col1 - col0 + 1).max(1) as usize;
    if rows * cols <= STATION_SAMPLE_LIMIT {
        let mut points = Vec::with_capacity(rows * cols);
        for row in row0..=row1 {
            for col in col0..=col1 {
                points.push(((row as f64 + 0.5) * step, (col as f64 + 0.5) * step));
            }
        }
        return points;
    }
    let mut points = Vec::with_capacity(STATION_FALLBACK_GRID * STATION_FALLBACK_GRID);
    for row in 0..STATION_FALLBACK_GRID {
        for col in 0..STATION_FALLBACK_GRID {
            let lat = lat_lo
                + (lat_hi - lat_lo) * ((row as f64 + 0.5) / STATION_FALLBACK_GRID as f64);
            let lon = lon_lo
                + (lon_hi - lon_lo) * ((col as f64 + 0.5) / STATION_FALLBACK_GRID as f64);
            points.push((lat, lon));
        }
    }
    points
}

fn merge_station_samples(
    fetched: Vec<Option<Vec<u8>>>,
) -> ApiResult<Vec<crate::stations::StationMarker>> {
    let requested = fetched.len();
    let mut out = HashMap::new();
    let mut any_ok = false;
    for bytes in fetched.into_iter().flatten() {
        any_ok = true;
        if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
            parse_meteoam_station_markers(&v, &mut out);
        }
    }
    if requested > 0 && !any_ok {
        return Err("MeteoAM station samples failed".to_string());
    }
    Ok(out.into_values().collect())
}

/// MeteoAM station markers sampled on a fixed grid (the API is radius-based).
pub fn station_markers_in_bbox(
    north: f64,
    south: f64,
    west: f64,
    east: f64,
) -> ApiResult<Vec<crate::stations::StationMarker>> {
    let points = station_sample_points(north, south, west, east);
    let fetched = map_ordered(&points, 4, |&(lat, lon)| {
        let url = format!("{METEOAM_BASE}/deda-ows/api/GetStationRadius/{lat:.4}/{lon:.4}");
        cached_get_bytes(&url, &[], 512 * 1024, StdDuration::from_secs(600)).ok()
    });
    merge_station_samples(fetched)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn station_grid_reuses_fixed_centres_and_limits_requests() {
        // A tiny city viewport needs a single query at a fixed cell centre.
        let tiny = station_sample_points(41.95, 41.9, 12.51, 12.54);
        assert_eq!(tiny.len(), 1);
        // Nearby pans inside the same cells reuse the same URL coordinates.
        let a = station_sample_points(43.4, 43.0, 11.0, 11.4);
        let b = station_sample_points(43.45, 43.05, 11.05, 11.45);
        assert_eq!(a, b);
        // A pan crossing a cell boundary keeps the shared cell centre.
        let c = station_sample_points(43.6, 43.2, 11.2, 11.6);
        assert!(c.iter().any(|point| a.contains(point)));
        // Whole-Italy viewports stay capped.
        let all = station_sample_points(48.0, 30.0, 6.0, 19.0);
        assert!(!all.is_empty() && all.len() <= STATION_SAMPLE_LIMIT);
        // Country views fall back to the 4×4 grid and still sample near the
        // big northern-Italian station clusters.
        let north_italy = station_sample_points(46.7, 44.5, 6.5, 13.5);
        assert_eq!(north_italy.len(), STATION_SAMPLE_LIMIT);
        for (name, lat, lon) in [
            ("Milan", 45.46, 9.19),
            ("Turin", 45.07, 7.69),
            ("Venice", 45.44, 12.33),
        ] {
            assert!(
                north_italy
                    .iter()
                    .any(|&(a, b)| (a - lat).abs() <= 0.5 && (b - lon).abs() <= 0.5),
                "{name} uncovered: {north_italy:?}"
            );
        }
    }

    #[test]
    fn station_samples_fail_only_when_every_request_failed() {
        assert!(merge_station_samples(Vec::new()).unwrap().is_empty());
        assert!(merge_station_samples(vec![None, None]).is_err());
        assert!(merge_station_samples(vec![Some(Vec::new())]).unwrap().is_empty());
    }

    #[test]
    fn parses_last_product_and_tile_limits() {
        let raw = include_str!("../../../../tests/fixtures/dpc_last_product.json");
        let resp: LastProductResponse = serde_json::from_str(raw).unwrap();
        assert_eq!(resp.last_products.len(), 1);
        assert!(resp.last_products[0].time > 0);
        let (min_x, min_y, max_x, max_y) = tile_bbox_3857(6, 34, 23);
        assert!((min_x - 1_252_344.0).abs() < 5.0, "{min_x}");
        assert!((max_x - 1_878_516.0).abs() < 5.0, "{max_x}");
        assert!((min_y - 5_009_377.0).abs() < 5.0, "{min_y}");
        assert!((max_y - 5_635_549.0).abs() < 5.0, "{max_y}");
        let (north, south, west, east) =
            crate::radar::mercator_m_bbox_to_latlon(min_x, min_y, max_x, max_y);
        assert!(north > 45.0 && south < 41.0, "{south}..{north}");
        assert!(west < 12.0 && east > 16.0, "{west}..{east}");
    }

    #[test]
    fn window_keeps_a_two_by_two_tile_window_around_places() {
        let ((x, y), probe) = tile_window(41.9028, 12.4964); // Rome
        assert!((X_MIN..=X_MAX - 1).contains(&(x as i32)));
        assert!((Y_MIN..=Y_MAX - 1).contains(&(y as i32)));
        assert!(probe.0 == x || probe.0 == x + 1);
        assert!(probe.1 == y || probe.1 == y + 1);
        let (min_x, min_y, max_x, max_y) = tile_bbox_3857(ZOOM, x, y);
        let (min_x2, min_y2, max_x2, max_y2) = tile_bbox_3857(ZOOM, x + 1, y + 1);
        assert!((max_x - min_x - (max_y - min_y)).abs() < 1e-3);
        assert!(max_x2 > max_x && min_y2 < min_y && min_x2 > min_x && max_y2 < max_y);
        assert!((max_x2 - (max_x + (max_x - min_x))).abs() < 1e-3);
        assert!((min_y2 - (min_y - (max_y - min_y))).abs() < 1e-3);
    }

    #[test]
    fn parses_meteoam_weather_and_current() {
        let fc = br#"{"timeseries":["2026-12-21T00:00:00Z"],"paramlist":["2t","r","pmsl","tpp","wdir","wcar","wspd","wkmh","2tf","icon"],"datasets":{"0":{"0":{"0":13},"1":{"0":80},"2":{"0":1012},"3":{"0":40},"4":{"0":180},"7":{"0":12},"9":{"0":"06"}}}}"#;
        let recs = parse_meteoam_weather(fc, 41.9, 12.5).expect("meteoam fc");
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].temperature, Some(13.0));
        assert_eq!(recs[0].precipitation_probability, Some(40.0));
        assert_eq!(recs[0].wind_speed, Some(12.0));
        let obs = br#"{"timeseries":[["2026-12-21T11:00:00Z"]],"paramlist":["2t","r","pmsl","wdir","wcar","wspd","wkmh","2tf","icon"],"extrainfo":{"station_name":["Roma - Urbe"]},"datasets":{"0":{"0":{"0":14},"1":{"0":81},"2":{"0":1007},"3":{"0":200},"6":{"0":11},"8":{"0":"03"}}}}"#;
        let cur = parse_meteoam_current(obs, 41.9, 12.5).expect("meteoam obs");
        assert_eq!(cur.weather.temperature, Some(14.0));
        assert_eq!(cur.sources[0].station_name.as_deref(), Some("Roma - Urbe"));
    }

    #[test]
    fn meteoam_current_falls_through_to_the_next_station() {
        let obs = br#"{"timeseries":[["2026-12-21T11:00:00Z"],["2026-12-21T12:00:00Z"]],"paramlist":["2t","r","pmsl","wdir","wcar","wspd","wkmh","2tf","icon"],"extrainfo":{"station_name":["Broken","Roma - Ciampino"]},"datasets":{"0":{"1":{"0":81}},"1":{"0":{"0":12},"8":{"0":"01"}}}}"#;
        let cur = parse_meteoam_current(obs, 41.9, 12.5).expect("second station");
        assert_eq!(cur.weather.temperature, Some(12.0));
        assert_eq!(cur.sources[0].station_name.as_deref(), Some("Roma - Ciampino"));
        assert_eq!(cur.weather.icon.as_deref(), Some("clear-day"));
        assert!(cur.weather.timestamp.contains("13:00:00+01:00"), "{}", cur.weather.timestamp);
        assert!(parse_meteoam_current(br#"{"datasets":{"0":{}}}"#, 41.9, 12.5).is_err());
    }

    #[test]
    fn maps_dpc_colors_to_regenschirm_palette() {
        assert_eq!(dpc_value(102, 252, 252, 255), Some(4));
        assert_eq!(dpc_value(76, 251, 76, 255), Some(25));
        assert_eq!(dpc_value(251, 251, 76, 255), Some(60));
        assert_eq!(dpc_value(251, 131, 51, 255), Some(120));
        assert_eq!(dpc_value(251, 76, 76, 255), Some(200));
        assert_eq!(dpc_value(213, 76, 255, 255), Some(200));
        assert_eq!(dpc_value(204, 204, 204, 255), Some(1));
        assert_eq!(dpc_value(0, 0, 0, 51), None);
        assert_eq!(dpc_value(0, 5, 5, 50), None);
        // Live WMS: light rain is semi-transparent cyan, heavy rain brighter
        // and greener; dark cyan edge pixels over the mask stay weak.
        assert_eq!(dpc_value(0, 71, 69, 37), Some(4));
        assert_eq!(dpc_value(0, 254, 247, 21), Some(10));
        assert_eq!(dpc_value(0, 252, 248, 84), Some(60));
        assert_eq!(dpc_value(0, 250, 250, 153), Some(120));
        assert_eq!(dpc_value(0, 250, 8, 178), Some(200));
        // Strong green/yellow cores must stay red across the hue transition.
        assert_eq!(dpc_value(0, 250, 0, 179), Some(200));
        assert_eq!(dpc_value(73, 250, 0, 179), Some(200));
        assert_eq!(dpc_value(250, 250, 0, 180), Some(200));
    }

    #[test]
    fn stitches_four_tiles_and_detects_blank_frames() {
        let tile = include_bytes!("../../../../tests/fixtures/dpc_sri_tile.png");
        let blank = include_bytes!("../../../../tests/fixtures/dpc_blank.png");
        let bbox = {
            let (min_x, min_y, _, _) = tile_bbox_3857(ZOOM, 33, 22);
            let (_, _, max_x, max_y) = tile_bbox_3857(ZOOM, 34, 23);
            (min_x, min_y, max_x, max_y)
        };
        let (img, has_data) = stitch_overlay([tile, tile, tile, tile], bbox).unwrap();
        assert!(has_data);
        assert_eq!((img.width, img.height), (512, 512));
        assert!(img.rgba.chunks_exact(4).any(|p| p[3] == 191), "radar colours must be painted");
        let (_, blank_has_data) = stitch_overlay([blank, blank, blank, blank], bbox).unwrap();
        assert!(!blank_has_data);
        let tiny = include_bytes!("../../../../tests/fixtures/png_rgba.png");
        assert!(stitch_overlay([tiny, tiny, tiny, tiny], bbox).is_none());
        let (_, _, rgba) = decode_png_rgba(blank).unwrap();
        assert!(rgba.chunks_exact(4).all(|p| p[3] == 0));
    }

    #[test]
    #[ignore = "network: live Radar-DPC API, WMS and Open-Meteo endpoints"]
    fn live_radar_weather_history_and_alerts() {
        assert!(latest_product_time().is_some());
        let forecast = weather(41.9028, 12.4964).expect("live forecast");
        assert!(forecast.hourly_open_meteo && !forecast.weather.is_empty());
        let date = (Utc::now() - Duration::days(2)).format("%Y-%m-%d").to_string();
        let history = history_day(41.9028, 12.4964, &date).expect("live history");
        assert!(history.is_some_and(|w| !w.weather.is_empty()));
        let frames = radar_frames(41.9028, 12.4964).expect("live radar");
        assert!(!frames.is_empty());
        assert!(!frames.has_forecast);
        match &frames.frames[0].1 {
            RadarFrameData::Overlay(img) => {
                assert_eq!((img.width, img.height), (512, 512));
                assert!(img.north > 41.9028 && img.south < 41.9028);
                assert!(img.west < 12.4964 && img.east > 12.4964);
            }
            _ => panic!("DPC raw WMS tiles must be decoded into overlays"),
        }
        let _ = crate::provider::alerts(41.9028, 12.4964, "Europe/Rome").expect("live alerts");
        let _ = crate::provider::warning_map(41.9028, 12.4964, Utc::now()).expect("live map");
    }
}


#[cfg(test)]
mod station_marker_tests {
    use super::*;

    #[test]
    fn parses_meteoam_radius_stations() {
        let v: Value = serde_json::from_str(r#"{
            "pointlist": [[41.95, 12.50], [41.81, 12.58]],
            "extrainfo": {
                "station_name": ["Roma - Urbe", "Roma - Ciampino"],
                "station_icao": ["LIRU", "LIRA"]
            }
        }"#).unwrap();
        let mut out = HashMap::new();
        parse_meteoam_station_markers(&v, &mut out);
        assert_eq!(out.len(), 2);
        let urbe = out.get("dpc:LIRU").unwrap();
        assert_eq!(urbe.name, "Roma - Urbe");
        assert_eq!(urbe.lat, 41.95);
        assert_eq!(urbe.lon, 12.50);
    }
}
