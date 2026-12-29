//! KNMI (Royal Netherlands Meteorological Institute) radar via the shared
//! anonymous WMS. Forecasts/history/current come from Open-Meteo; warnings
//! via MeteoAlarm.
//!
//! The anonymous endpoint shares one quota across all users and is limited
//! to 1 request/second per IP, so this module is deliberately stingy:
//! capabilities are read once (then cached), frames are fetched strictly
//! sequentially with >=1.1 s spacing, a pre-flight quota check skips the
//! download when the remaining shared budget cannot cover the frames, and
//! a quota refusal (HTTP 429, or HTTP 403 "Quota exceeded") pauses radar
//! with an empty frame set instead of disturbing weather/warnings.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, HistoryHandler, RadarHandler, WeatherHandler};
use crate::api::{ApiResult, WeatherResponse};
use crate::provider::{ProviderId, limit_radar_frames, wms_mercator_box};
use crate::radar::{
    RadarFrameData, RadarFrames, RadarOverlayImage, RadarQuota, WIDGET_FALLBACK_6_10MIN,
    WIDGET_RADAR_FRAMES, color_rgba_for, decode_png_rgba,
};
use chrono::{DateTime, Duration, Timelike, Utc};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration as StdDuration, Instant};

const WMS: &str = "https://anonymous.api.dataplatform.knmi.nl/wms/adaguc-server";
const DATASET: &str = "radar_reflectivity_composites_2.0";
const BODY_LIMIT: usize = 4 * 1024 * 1024;
const CACHE_TTL: StdDuration = StdDuration::from_secs(600);
/// Hard lower bound between two live requests (1 req/s/IP limit + margin).
const MIN_SPACING: StdDuration = StdDuration::from_millis(1100);
/// Frames per refresh: the newest slot and five older ones at 10-minute steps.
const FRAMES: i64 = 6;

static LAST_REQUEST: Mutex<Option<Instant>> = Mutex::new(None);
static QUOTA: Mutex<Option<RadarQuota>> = Mutex::new(None);
static CACHE: Mutex<Option<HashMap<String, (Instant, Vec<u8>)>>> = Mutex::new(None);

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<crate::api::CurrentResponse> {
    crate::provider::open_meteo::current_weather(lat, lon)
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let mut resp = crate::provider::open_meteo::weather(lat, lon)?;
    resp.hourly_open_meteo = true;
    Ok(resp)
}

pub fn history_day(lat: f64, lon: f64, date: &str) -> ApiResult<Option<WeatherResponse>> {
    crate::provider::open_meteo::history_day(lat, lon, date)
}

/// Last quota KNMI reported to this process, if any.
pub fn known_quota() -> Option<RadarQuota> {
    QUOTA.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn set_quota(quota: Option<RadarQuota>) {
    if let Some(q) = quota {
        *QUOTA.lock().unwrap_or_else(|e| e.into_inner()) = Some(q);
    }
}

/// True when KNMI refused us for quota: HTTP 429, or the gateway's
/// HTTP 403 with a "Quota exceeded" JSON body (no rate-limit headers then).
fn quota_refused(status: u16, body: &[u8]) -> bool {
    status == 429
        || (status == 403
            && String::from_utf8_lossy(body).to_ascii_lowercase().contains("quota exceeded"))
}

/// Whether `remaining` covers `needed` fresh requests.
fn quota_allows(remaining: i64, needed: i64) -> bool {
    remaining >= needed
}

fn quota_after_refusal(
    prev: Option<RadarQuota>,
    header: Option<RadarQuota>,
    now_epoch: i64,
) -> RadarQuota {
    // Remaining drops to zero; keep limit/reset from the headers (or the
    // last known values). Headerless 403 refusals fall back to a 10-minute
    // cooldown so pre-flight stops hitting the gateway on every refresh.
    let mut q = prev.unwrap_or(RadarQuota { remaining: 0, limit: 0, reset_epoch: 0 });
    if let Some(parsed) = header {
        q.limit = parsed.limit;
        q.reset_epoch = parsed.reset_epoch;
    }
    if q.reset_epoch <= now_epoch {
        q.reset_epoch = now_epoch + CACHE_TTL.as_secs() as i64;
    }
    q.remaining = 0;
    q
}

fn parse_quota_header(
    remaining: Option<i64>,
    limit: Option<i64>,
    reset: Option<i64>,
) -> Option<RadarQuota> {
    Some(RadarQuota {
        remaining: remaining?,
        limit: limit.unwrap_or(0),
        reset_epoch: reset.unwrap_or(0),
    })
}

/// Wait until 1.1 s have passed since the last live KNMI request, then stamp.
fn throttle() {
    let mut last = LAST_REQUEST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(at) = *last {
        let elapsed = at.elapsed();
        if elapsed < MIN_SPACING {
            std::thread::sleep(MIN_SPACING - elapsed);
        }
    }
    *last = Some(Instant::now());
}

fn cache_get(url: &str) -> Option<Vec<u8>> {
    let map = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let map = map.as_ref()?;
    map.get(url).filter(|(at, _)| at.elapsed() < CACHE_TTL).map(|(_, b)| b.clone())
}

fn cache_put(url: &str, bytes: &[u8]) {
    let mut slot = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let map = slot.get_or_insert_with(HashMap::new);
    if map.len() >= 64 {
        map.retain(|_, (at, _)| at.elapsed() < CACHE_TTL);
        if map.len() >= 64 {
            // Still full of fresh entries: drop the oldest few.
            let mut keys: Vec<String> = map.keys().cloned().collect();
            keys.sort_by_key(|k| map[k.as_str()].0);
            for k in keys.into_iter().take(8) {
                map.remove(&k);
            }
        }
    }
    map.insert(url.to_string(), (Instant::now(), bytes.to_vec()));
}

enum FetchOutcome {
    Ok(Vec<u8>),
    /// Quota exhausted: caller keeps whatever frames it already has.
    Quota,
    Failed,
}

/// One spaced KNMI GET (cached copies never touch the network or quota).
fn fetch(url: &str) -> FetchOutcome {
    if let Some(bytes) = cache_get(url) {
        return FetchOutcome::Ok(bytes);
    }
    throttle();
    let mut req = crate::api::http_agent().get(url);
    req = req.config().http_status_as_error(false).build();
    let mut resp = match req.call() {
        Ok(resp) => resp,
        Err(_e) => return FetchOutcome::Failed,
    };
    let status = resp.status().as_u16();
    let header = |name: &str| {
        resp.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<i64>().ok())
    };
    let quota = parse_quota_header(
        header("x-ratelimit-remaining"),
        header("x-ratelimit-limit"),
        header("x-ratelimit-reset"),
    );
    set_quota(quota);
    let body = match resp.body_mut().with_config().limit(BODY_LIMIT as u64).read_to_vec() {
        Ok(bytes) => bytes,
        Err(_e) => return FetchOutcome::Failed,
    };
    if quota_refused(status, &body) {
        let q = quota_after_refusal(known_quota(), quota, Utc::now().timestamp());
        set_quota(Some(q));
        return FetchOutcome::Quota;
    }
    if status != 200 {
        return FetchOutcome::Failed;
    }
    cache_put(url, &body);
    FetchOutcome::Ok(body)
}

/// Newest `precipitation` slot from the capabilities `time` default.
fn latest_slot(xml: &str, now: DateTime<Utc>) -> DateTime<Utc> {
    let fallback = floor_to(now, 5) - Duration::minutes(5);
    crate::provider::wms_layer_default_time(xml, "precipitation")
        .map(|t| floor_to(t, 5))
        .filter(|t| *t <= floor_to(now, 5))
        .unwrap_or(fallback)
}

fn floor_to(now: DateTime<Utc>, minutes: i64) -> DateTime<Utc> {
    let rem = (i64::from(now.minute()) % minutes) * 60 + i64::from(now.second());
    now - Duration::seconds(rem)
}

/// KNMI `radar/nearest` legend stops (mm/h): `(r, g, b, shared value)`.
/// The lightest band is the legend's white "below 0.1 mm/h" step; opaque
/// black is the >=20 mm/h step (transparent black is filtered by alpha).
const STOPS: [((u8, u8, u8), i16); 6] = [
    ((255, 255, 255), 2),
    ((170, 170, 170), 6),
    ((85, 85, 85), 14),
    ((255, 128, 128), 70),
    ((255, 0, 0), 120),
    ((0, 0, 0), 200),
];

fn knmi_value(r: u8, g: u8, b: u8, alpha: u8) -> Option<i16> {
    if alpha == 0 {
        return None;
    }
    if let Some((_, v)) = STOPS.iter().find(|(rgb, _)| *rgb == (r, g, b)) {
        return Some(*v);
    }
    crate::provider::nearest_palette_value((r, g, b), &STOPS, 3 * 40 * 40)
}

fn recolor(bytes: &[u8], north: f64, south: f64, west: f64, east: f64) -> Option<RadarOverlayImage> {
    let (width, height, rgba) = decode_png_rgba(bytes).ok()?;
    let mut out = vec![0u8; rgba.len()];
    for (src, dst) in rgba.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        if let Some(v) = knmi_value(src[0], src[1], src[2], src[3]) {
            dst.copy_from_slice(&color_rgba_for(v));
        }
    }
    Some(RadarOverlayImage { width, height, north, south, west, east, rgba: out })
}

fn caps_url() -> String {
    format!("{WMS}?DATASET={DATASET}&SERVICE=WMS&REQUEST=GetCapabilities&VERSION=1.3.0")
}

fn getmap_url(time: DateTime<Utc>, bbox: (f64, f64, f64, f64)) -> String {
    format!(
        "{WMS}?DATASET={DATASET}&SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=precipitation&STYLES=radar/nearest&CRS=EPSG:3857&BBOX={:.1},{:.1},{:.1},{:.1}&WIDTH=512&HEIGHT=512&FORMAT=image/png&TRANSPARENT=true&TIME={}",
        bbox.0, bbox.1, bbox.2, bbox.3,
        time.format("%Y-%m-%dT%H:%M:%SZ")
    )
}

fn candidate_times(latest: DateTime<Utc>) -> Vec<DateTime<Utc>> {
    (0..FRAMES)
        .rev()
        .map(|step| latest - Duration::minutes(step * 10))
        .collect()
}

fn select_times(
    latest: DateTime<Utc>,
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
    max_frames: Option<usize>,
) -> Vec<DateTime<Utc>> {
    let times = candidate_times(latest);
    if max_frames.is_none() {
        return times;
    }
    let timestamps: Vec<String> = times
        .iter()
        .map(|time| crate::provider::to_local_rfc3339(
            &time.to_rfc3339(), ProviderId::Knmi, lat, lon,
        ))
        .collect();
    limit_radar_frames(times, &timestamps, now, max_frames, WIDGET_FALLBACK_6_10MIN)
}

/// True when the remaining quota covers the frame requests that are not
/// already served from the in-process cache. `needed` is 0 when every frame
/// is fresh, so cached frames stay visible even with an empty quota.
fn quota_covers_frames(
    quota: RadarQuota,
    times: &[DateTime<Utc>],
    bbox: (f64, f64, f64, f64),
    now_epoch: i64,
) -> bool {
    if quota.reset_epoch <= now_epoch {
        return true;
    }
    let needed = times
        .iter()
        .filter(|time| cache_get(&getmap_url(**time, bbox)).is_none())
        .count() as i64;
    quota_allows(quota.remaining, needed)
}

/// Empty frames (never an error) when KNMI quota is exhausted, so weather
/// and warnings keep working; the quota rides along for the footer note.
fn quota_frames(quota: Option<RadarQuota>) -> RadarFrames {
    RadarFrames { frames: Vec::new(), has_forecast: false, quota }
}

fn radar_frames_limited(
    lat: f64,
    lon: f64,
    coverage: &str,
    now: DateTime<Utc>,
    max_frames: Option<usize>,
) -> ApiResult<RadarFrames> {
    let radius = crate::settings::radar_radius_m(coverage) as f64;
    let (min_x, min_y, max_x, max_y, north, south, west, east) =
        wms_mercator_box(lat, lon, radius);
    let bbox = (min_x, min_y, max_x, max_y);
    // Widget mode selects the current slot plus fallback past slots before
    // fetching; without capabilities we know all slots are in the past.
    let requested_frames = if max_frames.is_some() {
        FRAMES.min(1 + WIDGET_FALLBACK_6_10MIN as i64)
    } else {
        FRAMES
    };
    // Pre-flight: cached capabilities can reveal that every frame is still
    // cached (0 network requests), so only skip when the missing frames
    // actually exceed the remaining shared quota.
    let cached_caps = cache_get(&caps_url());
    if let Some(q) = known_quota().filter(|q| q.reset_epoch > now.timestamp()) {
        match &cached_caps {
            Some(xml) => {
                let xml = String::from_utf8_lossy(xml);
                let latest = latest_slot(&xml, now);
                let times = select_times(latest, lat, lon, now, max_frames);
                if !quota_covers_frames(q, &times, bbox, now.timestamp()) {
                    return Ok(quota_frames(Some(q)));
                }
            }
            None if !quota_allows(q.remaining, 1 + requested_frames) => {
                return Ok(quota_frames(Some(q)));
            }
            None => {}
        }
    }
    let xml = match fetch(&caps_url()) {
        FetchOutcome::Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        FetchOutcome::Quota => return Ok(quota_frames(known_quota())),
        FetchOutcome::Failed => return Err("KNMI radar capabilities unavailable".to_string()),
    };
    let latest = latest_slot(&xml, now);
    let times = select_times(latest, lat, lon, now, max_frames);
    // Post-capabilities check with the freshest reported numbers.
    let checked_at = Utc::now();
    if let Some(q) = known_quota().filter(|q| q.reset_epoch > checked_at.timestamp())
        && !quota_covers_frames(q, &times, bbox, checked_at.timestamp())
    {
        return Ok(quota_frames(Some(q)));
    }
    let mut frames: Vec<(String, RadarFrameData)> = Vec::new();
    for time in times {
        match fetch(&getmap_url(time, bbox)) {
            FetchOutcome::Ok(bytes) => {
                if let Some(img) = recolor(&bytes, north, south, west, east) {
                    frames.push((
                        crate::provider::to_local_rfc3339(
                            &time.to_rfc3339(),
                            ProviderId::Knmi,
                            lat,
                            lon,
                        ),
                        RadarFrameData::Overlay(img),
                    ));
                }
            }
            // Quota died mid-sequence or a frame failed: keep what we have.
            FetchOutcome::Quota => break,
            FetchOutcome::Failed => {}
        }
    }
    Ok(RadarFrames { frames, has_forecast: false, quota: known_quota() })
}

pub fn radar_frames(lat: f64, lon: f64, coverage: &str) -> ApiResult<RadarFrames> {
    radar_frames_limited(lat, lon, coverage, Utc::now(), None)
}

pub(crate) fn widget_radar_frames(
    lat: f64,
    lon: f64,
    coverage: &str,
    now: DateTime<Utc>,
) -> ApiResult<RadarFrames> {
    radar_frames_limited(lat, lon, coverage, now, Some(WIDGET_RADAR_FRAMES))
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["NL"],
    tz: TzRule::EuDst(60),
    base_credits: &[("KNMI (CC BY 4.0)", "https://www.knmi.nl")],
    forecast_days: 10,
    current: CurrentHandler::OpenMeteoByDesign,
    weather: WeatherHandler::OpenMeteoHourlyByDesign(super::knmi::weather),
    history: HistoryHandler::OpenMeteoByDesign(super::knmi::history_day),
    alerts: AlertsHandler::MeteoAlarm,
    radar: RadarHandler::Coverage {
        frames: super::knmi::radar_frames,
        widget: super::knmi::widget_radar_frames,
    },
    ..ProviderSpec::new(super::ProviderId::Knmi, "knmi", "KNMI")
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::radar::format_quota_note;

    #[test]
    fn quota_headers_parse_and_gate() {
        let q = parse_quota_header(Some(2258), Some(5000), Some(1_797_854_342)).unwrap();
        assert_eq!(q.remaining, 2258);
        assert_eq!(q.limit, 5000);
        assert_eq!(q.reset_epoch, 1_797_854_342);
        assert!(parse_quota_header(None, Some(5000), Some(1)).is_none());
        assert!(quota_allows(6, FRAMES));
        assert!(!quota_allows(5, FRAMES));
        assert!(!quota_allows(0, FRAMES));
        // With expired capabilities, one extra request is needed before the frames.
        assert!(quota_allows(7, 1 + FRAMES));
        assert!(!quota_allows(6, 1 + FRAMES));
        let note = format_quota_note(q);
        assert!(note.contains("2258") && note.contains("5000"), "{note}");
    }

    #[test]
    fn quota_refusals_cover_429_and_403_body() {
        assert!(quota_refused(429, b""));
        assert!(quota_refused(403, br#"{"error": "Quota exceeded"}"#));
        assert!(!quota_refused(403, b"Access to this API has been disallowed"));
        assert!(!quota_refused(200, b"Quota exceeded"));
        assert!(!quota_refused(500, b"server error"));
        // Headerless 403 sets a 10-minute cooldown reset in the future.
        let q = quota_after_refusal(None, None, 1_000);
        assert_eq!(q.remaining, 0);
        assert_eq!(q.reset_epoch, 1_000 + CACHE_TTL.as_secs() as i64);
        assert!(!format_quota_note(q).contains("of 0"), "{}", format_quota_note(q));
        // A future header reset is preserved.
        let hdr = RadarQuota { remaining: 1, limit: 5000, reset_epoch: 5_000 };
        let q2 = quota_after_refusal(None, Some(hdr), 1_000);
        assert_eq!((q2.remaining, q2.limit, q2.reset_epoch), (0, 5000, 5_000));
    }

    #[test]
    fn capabilities_default_gives_latest_slot() {
        let xml = include_str!("../../../../tests/fixtures/knmi_capabilities.xml");
        let now = crate::api::parse_ts("2026-12-21T11:20:00Z").unwrap().with_timezone(&Utc);
        assert_eq!(latest_slot(xml, now).format("%H:%M").to_string(), "11:15");
        // Garbage capabilities fall back to the previous 5-minute slot.
        assert_eq!(
            latest_slot("", now).format("%H:%M").to_string(),
            "11:15"
        );
    }

    #[test]
    fn palette_maps_legend_bands() {
        assert_eq!(knmi_value(255, 255, 255, 255), Some(2));
        assert_eq!(knmi_value(170, 170, 170, 255), Some(6));
        assert_eq!(knmi_value(85, 85, 85, 255), Some(14));
        assert_eq!(knmi_value(255, 128, 128, 255), Some(70));
        assert_eq!(knmi_value(255, 0, 0, 255), Some(120));
        assert_eq!(knmi_value(0, 0, 0, 255), Some(200));
        assert_eq!(knmi_value(0, 0, 0, 0), None, "transparent dry");
    }

    #[test]
    fn cached_frames_need_no_quota() {
        let latest = crate::api::parse_ts("2030-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let bbox = (-10.0, -20.0, 10.0, 20.0);
        let times = candidate_times(latest);
        let urls: Vec<String> = times
            .iter()
            .map(|time| getmap_url(*time, bbox))
            .collect();
        let clear = || {
            let mut slot = CACHE.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(map) = slot.as_mut() {
                for url in &urls {
                    map.remove(url);
                }
            }
        };
        clear();
        let quota = RadarQuota {
            remaining: 0,
            limit: 5000,
            reset_epoch: latest.timestamp() + 300,
        };
        assert!(!quota_covers_frames(quota, &times, bbox, latest.timestamp()));
        for url in &urls {
            cache_put(url, b"cached");
        }
        assert!(quota_covers_frames(quota, &times, bbox, latest.timestamp()));
        {
            let mut slot = CACHE.lock().unwrap_or_else(|e| e.into_inner());
            slot.as_mut().unwrap().remove(&urls[0]);
        }
        assert!(!quota_covers_frames(quota, &times, bbox, latest.timestamp()));
        assert!(quota_covers_frames(
            RadarQuota { reset_epoch: latest.timestamp(), ..quota },
            &times,
            bbox,
            latest.timestamp(),
        ));
        clear();
    }

    #[test]
    fn widget_selection_keeps_current_and_fallback_slot() {
        let latest = crate::api::parse_ts("2031-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let now = latest + Duration::minutes(5);
        let all = select_times(latest, 52.37, 4.9, now, None);
        assert_eq!(all.len(), FRAMES as usize);
        assert_eq!(all.last(), Some(&latest));
        let widget = select_times(latest, 52.37, 4.9, now, Some(WIDGET_RADAR_FRAMES));
        assert_eq!(
            widget,
            vec![
                latest - Duration::minutes(20),
                latest - Duration::minutes(10),
                latest,
            ],
            "widget fetches only the current slot and bounded fallback past slots",
        );
        // Quota is checked for the selected slots, not for all six.
        let bbox = (-10.0, -20.0, 10.0, 20.0);
        let quota = RadarQuota {
            remaining: 3,
            limit: 5000,
            reset_epoch: latest.timestamp() + 300,
        };
        assert!(quota_covers_frames(quota, &widget, bbox, latest.timestamp()));
        let tight = RadarQuota { remaining: 2, ..quota };
        assert!(!quota_covers_frames(tight, &widget, bbox, latest.timestamp()));
    }

    #[test]
    fn live_frame_fixture_recolors() {
        let bytes = include_bytes!("../../../../tests/fixtures/knmi_radar_frame.png");
        let img = recolor(bytes, 53.5, 50.5, 3.0, 7.0).expect("frame");
        assert_eq!((img.width, img.height), (512, 512));
        assert!(img.rgba.chunks_exact(4).any(|p| p[3] == 191), "some recoloured rain");
        assert_eq!(img.north, 53.5);
    }

    #[test]
    #[ignore = "network: live KNMI anonymous WMS (shared quota), Open-Meteo and MeteoAlarm"]
    fn live_knmi_radar_and_open_meteo() {
        let _ = current_weather(52.370, 4.900).expect("live current");
        let forecast = weather(52.370, 4.900).expect("live forecast");
        assert!(forecast.hourly_open_meteo && !forecast.weather.is_empty());
        let frames = radar_frames(52.370, 4.900, "150km").expect("live radar");
        // An exhausted shared quota yields empty frames + note, not an error.
        assert!(frames.quota.is_some(), "KNMI reports quota headers");
        let _ = crate::provider::alerts(52.370, 4.900, "Europe/Amsterdam").expect("live alerts");
    }
}