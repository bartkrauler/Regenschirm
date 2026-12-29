//! Provider routing architecture: resolve -> Capabilities -> fetch.
//!
//! `resolve` maps a coordinate to a national weather service (or the
//! global `OpenMeteo` fallback) using the offline country rings in `geo`.
//! `capabilities` states which Regenschirm features that provider can
//! honestly serve (with `capabilities_for` adding place-dependent overrides);
//! frontends gate fetches and UI on those flags instead of guessing from
//! missing data. `fetch` is the facade that
//! dispatches each request to the provider module and applies the shared
//! Open-Meteo fallback and horizon-extension rules.
//!
//! Invariants when adding or changing a provider:
//! - update `ProviderId`, `geo::provider_for`, `capabilities`, `fetch`
//!   routing and `attribution` together;
//! - provider modules are fetch/parse adapters returning canonical units;
//!   fallback answers are marked through `fetch::MarkFallback`;
//! - URLs or path ids taken from remote payloads must pass
//!   `trusted_provider_url` / `valid_path_id` before being requested.
//!
//! This module also holds small helpers shared across provider parsers.

pub mod anm;
pub mod arso;
pub mod bmkg;
pub(crate) mod cap_feed;
pub mod chmi;
pub mod dhmz;
pub mod dmi;
pub mod dpc;
pub mod dwd;
pub mod eccc;
pub mod ilmateenistus;
pub mod imo;
pub mod ims;
pub mod ipma;
pub mod lvgmc;
pub mod rmi;
pub(crate) mod emma;
pub mod fmi;
pub mod meteoswiss;
pub mod met_eireann;
pub mod imgw;
pub mod geo;
pub mod geo_regions;
pub mod geosphere;
pub mod hko;
pub mod hungaromet;
pub(crate) mod http_cache;
pub mod jma;
pub mod knmi;
pub mod lhmt;
pub mod metno;
pub(crate) mod meteoalarm;
pub mod meteolux;
pub mod nea;
pub mod nws;
pub mod open_meteo;
pub(crate) mod projection;
pub(crate) mod xml;
pub mod smhi;

// Re-exported so frontends can clear the Bright Sky breaker on manual refresh.
pub use crate::api::reset_brightsky_backoff;

mod attribution;
mod capabilities;
mod fetch;
pub(crate) mod registry;
mod time;

#[cfg(test)]
mod tests;

pub use attribution::{active_attribution, alert_attribution_for, attribution, UsedSources};
pub use capabilities::{capabilities, capabilities_for, Capabilities};
pub use fetch::{
    air_quality, alerts, alerts_cached, biowetter, cached_alerts,
    cached_alerts_refilters_at_point, current_weather, fire_danger, flood, history_day,
    official_uv, pollen, radar_frames, rain_nowcast, report, storms, storms_local,
    supports_official_uv, warning_map, warning_map_cached, warning_region_changed,
    warning_region_key, warning_regions_comparable, weather, widget_radar_frames,
};
pub use geo::resolve;
pub use registry::{history_source_label, ProviderId};
pub use time::{local_date, place_offset};
pub(crate) use fetch::{current_icon, current_icon_at, wms_mercator_box};
pub(crate) use http_cache::cached_get_bytes;
pub(crate) use time::{
    is_eu_dst, is_israel_dst, is_solar_day_ts, local_date_offset, local_offset, local_stamp,
    to_local_dt, to_local_rfc3339, DWD_TZ,
};

use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// A station-list success is cached for a day, a failure for a minute.
pub(crate) const STATION_SUCCESS_TTL: Duration = Duration::from_secs(24 * 3600);
pub(crate) const STATION_FAILURE_BACKOFF: Duration = Duration::from_secs(60);

pub(crate) fn station_cache_fresh(ok: bool, age: Duration) -> bool {
    age < if ok { STATION_SUCCESS_TTL } else { STATION_FAILURE_BACKOFF }
}

/// A failed fetch must not replace a success stored at or after it started.
pub(crate) fn station_cache_store_ok(
    fetched_ok: bool,
    fetch_started: Instant,
    existing: Option<(Instant, bool)>,
) -> bool {
    if fetched_ok {
        return true;
    }
    !existing.is_some_and(|(at, ok)| ok && at >= fetch_started)
}

/// Run `work` over `items` on at most `workers` threads and keep input order.
/// Radar providers otherwise spawn 12–30 simultaneous downloads at once.
pub fn map_ordered<T: Sync, R: Send>(
    items: &[T],
    workers: usize,
    work: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    if items.is_empty() {
        return Vec::new();
    }
    let workers = workers.max(1).min(items.len());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: Vec<std::sync::Mutex<Option<R>>> =
        (0..items.len()).map(|_| std::sync::Mutex::new(None)).collect();
    let deadline = crate::api::http_deadline();
    let lang = crate::i18n::lang();
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if i >= items.len() {
                    break;
                }
                let value = crate::i18n::with_lang(lang, || {
                    crate::api::with_http_deadline_at(deadline, || work(&items[i]))
                });
                if let Ok(mut slot) = results[i].lock() {
                    *slot = Some(value);
                }
            });
        }
    });
    results.into_iter().filter_map(|slot| slot.into_inner().ok().flatten()).collect()
}

/// Keep only the frames an animated radar widget fetches when `max_frames` is
/// set: up to `fallback_past` earlier past frames, the current frame and future
/// frames roughly 15 minutes apart. `items` and `timestamps` share the same
/// oldest-first order.
pub(crate) fn limit_radar_frames<T>(
    items: Vec<T>,
    timestamps: &[String],
    now: DateTime<Utc>,
    max_frames: Option<usize>,
    fallback_past: usize,
) -> Vec<T> {
    let Some(max_frames) = max_frames else { return items };
    let mut keep = vec![false; items.len()];
    for index in crate::radar::widget_fetch_indices(timestamps, now, max_frames, fallback_past) {
        if let Some(slot) = keep.get_mut(index) {
            *slot = true;
        }
    }
    items
        .into_iter()
        .zip(keep)
        .filter_map(|(item, keep)| keep.then_some(item))
        .collect()
}

/// Trim fetched widget frames to what the widget shows: the latest delivered
/// frame at/before `now` plus future frames roughly 15 minutes apart. If no
/// past/current frame survived, no forecast frame is shown as "now".
pub(crate) fn finalize_widget_frames(
    frames: crate::radar::RadarFrames,
    now: DateTime<Utc>,
    max_frames: usize,
) -> crate::radar::RadarFrames {
    let timestamps = frames.timestamps();
    let has_current = timestamps.iter().any(|ts| {
        crate::api::parse_ts(ts).is_some_and(|t| t.with_timezone(&Utc) <= now)
    });
    if !has_current {
        return crate::radar::RadarFrames {
            frames: Vec::new(),
            has_forecast: false,
            quota: frames.quota,
        };
    }
    let mut keep = vec![false; frames.frames.len()];
    for index in crate::radar::select_widget_radar_indices(&timestamps, now, max_frames) {
        if let Some(slot) = keep.get_mut(index) {
            *slot = true;
        }
    }
    let frames_kept: Vec<_> = frames
        .frames
        .into_iter()
        .zip(keep)
        .filter_map(|(frame, keep)| keep.then_some(frame))
        .collect();
    let has_forecast = frames_kept.iter().any(|(ts, _)| {
        crate::api::parse_ts(ts).is_some_and(|t| t.with_timezone(&Utc) > now)
    });
    crate::radar::RadarFrames {
        frames: frames_kept,
        has_forecast,
        quota: frames.quota,
    }
}

/// Parse a number that a provider sends as text. `str::parse` also accepts
/// "NaN" and "inf"; those must not reach the forecast, where charts cannot
/// place them.
pub(crate) fn finite_f64(text: &str) -> Option<f64> {
    text.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Validate a provider-supplied URL against a fixed base prefix. Rejects
/// other hosts, path traversal and backslashes so remote JSON cannot steer
/// requests to internal addresses or different paths.
pub(crate) fn trusted_provider_url(base: &str, url: &str) -> bool {
    let Some(rest) = url.strip_prefix(base) else { return false };
    rest.starts_with('/')
        && !rest.contains("..")
        && !rest.contains('\\')
        && !rest.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
}

/// Provider-supplied path identifiers (NWS grid/station ids, IMGW gauge ids)
/// must be plain ASCII alphanumerics before they are interpolated into a URL.
pub(crate) fn valid_path_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Station pressure at `elevation` m reduced to mean sea level using the
/// barometric formula with the observed (or standard) temperature.
pub(crate) fn sea_level_pressure(pressure: f64, elevation: f64, temp_c: Option<f64>) -> f64 {
    let t_k = temp_c.unwrap_or(15.0) + 273.15;
    (pressure * (9.80665 * elevation / (287.05 * t_k)).exp()).clamp(850.0, 1100.0)
}

/// Magnus dew point (°C) from temperature and relative humidity in percent.
/// `None` unless humidity is above zero and the result is finite.
pub(crate) fn dew_point_c(temp: Option<f64>, humidity: Option<f64>) -> Option<f64> {
    let (t, r) = (temp?, humidity?);
    if r.partial_cmp(&0.0) != Some(Ordering::Greater) {
        return None;
    }
    let a = (r / 100.0).ln() + 17.27 * t / (237.7 + t);
    let d = 237.7 * a / (17.27 - a);
    d.is_finite().then_some(d)
}

/// Stable positive 63-bit FNV-1a hash of a provider identifier, used as the
/// alert `id` so list identity survives restarts, caching and refiltering.
pub(crate) fn fnv1a_id(s: &str) -> i64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (h & 0x7fff_ffff_ffff_ffff) as i64
}

/// Map an icon name (e.g. `rain`, `partly-cloudy-night`) back to its
/// canonical condition key for provider daily rows. Checked most severe
/// first so a thunderstorm icon that also contains `rain` stays thunderstorm.
pub(crate) fn condition_from_icon(icon: Option<&str>) -> Option<String> {
    let icon = icon?;
    let condition = if icon.contains("thunder") {
        "thunderstorm"
    } else if icon.contains("rain") {
        "rain"
    } else if icon.contains("snow") {
        "snow"
    } else if icon.contains("sleet") {
        "sleet"
    } else if icon.contains("hail") {
        "hail"
    } else if icon == "fog" {
        "fog"
    } else {
        "dry"
    };
    Some(condition.to_string())
}

/// Prepend today's row from the hourly records when a provider's daily
/// forecast starts tomorrow (e.g. after the afternoon issuance update).
/// "Today" is the place's local calendar date via `local_date`.
pub(crate) fn ensure_today_daily(
    mut daily: Vec<crate::api::DailyForecast>,
    records: &[crate::api::WeatherRecord],
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> Vec<crate::api::DailyForecast> {
    let today = local_date(lat, lon, now);
    let today_str = today.to_string();
    if daily.iter().any(|d| d.date == today_str) {
        return daily;
    }
    if let Some(day) = crate::daily::aggregate(records)
        .into_iter()
        .find(|d| d.date == today)
    {
        let icon = day.icon.clone();
        daily.insert(
            0,
            crate::api::DailyForecast {
                date: today_str,
                tmin: day.tmin,
                tmax: day.tmax,
                precipitation: day.precip_known.then_some(day.precip_sum),
                precipitation_q10: None,
                precipitation_q90: None,
                sunshine_min: day.sunshine_min,
                condition: condition_from_icon(icon.as_deref()),
                icon,
            },
        );
    }
    daily
}

/// Append hourly-aggregated days after the provider's national daily rows up
/// to `max_days`. Returns the combined rows and whether any tail day was
/// added (so callers can mark the Open-Meteo horizon extension).
pub(crate) fn append_aggregated_daily_tail(
    mut daily: Vec<crate::api::DailyForecast>,
    records: &[crate::api::WeatherRecord],
    max_days: usize,
) -> (Vec<crate::api::DailyForecast>, bool) {
    if daily.len() >= max_days {
        return (daily, false);
    }
    let last = daily
        .iter()
        .filter_map(|d| d.date.get(..10))
        .max()
        .map(str::to_string);
    let mut added = false;
    for day in crate::daily::aggregate(records) {
        if daily.len() >= max_days {
            break;
        }
        let date = day.date.format("%Y-%m-%d").to_string();
        if daily.iter().any(|d| d.date == date)
            || last.as_deref().is_some_and(|last| date.as_str() <= last)
        {
            continue;
        }
        if day.tmin.is_none() && day.tmax.is_none() && day.icon.is_none() {
            continue;
        }
        daily.push(crate::api::DailyForecast {
            date,
            tmin: day.tmin,
            tmax: day.tmax,
            precipitation: day.precip_known.then_some(day.precip_sum),
            precipitation_q10: None,
            precipitation_q90: None,
            sunshine_min: day.sunshine_min,
            condition: condition_from_icon(day.icon.as_deref()),
            icon: day.icon,
        });
        added = true;
    }
    if added {
        daily.sort_by(|a, b| a.date.cmp(&b.date));
    }
    (daily, added)
}

/// Shared precipitation/cloud icon for the OGC-EDR providers (DMI, FMI).
/// Missing temperature assumes 10 °C and missing cloud cover 50 %. Returns
/// `(condition, icon)`; precipitation above 0.05 mm is shown as snow below 1 °C.
pub(crate) fn forecast_icon_from_metrics(
    temp_c: Option<f64>,
    precip: Option<f64>,
    cloud_pct: Option<f64>,
    ts: &str,
    lon: f64,
) -> (String, String) {
    let day = is_solar_day_ts(ts, lon);
    if precip.unwrap_or(0.0) > 0.05 {
        return if temp_c.unwrap_or(10.0) < 1.0 {
            ("snow".into(), "snow".into())
        } else {
            ("rain".into(), "rain".into())
        };
    }
    match cloud_pct.unwrap_or(50.0) {
        c if c >= 90.0 => ("dry".into(), "cloudy".into()),
        c if c >= 40.0 => (
            "dry".into(),
            if day { "partly-cloudy-day" } else { "partly-cloudy-night" }.into(),
        ),
        _ => (
            "dry".into(),
            if day { "clear-day" } else { "clear-night" }.into(),
        ),
    }
}

// ---- shared OGC EDR CoverageJSON shape (DMI + FMI) ----
//
// CoverageJSON pairs `domain.axes.t.values` (timestamps) with one positional
// value array per range. All fields default so a changed upstream shape
// parses as an empty response, which `MarkFallback::is_empty_answer` treats
// like an error and lets the facade fall back.

/// CoverageJSON response envelope for OGC EDR queries.
#[derive(Debug, Deserialize)]
pub(crate) struct CovResp {
    #[serde(default)]
    pub(crate) domain: CovDomain,
    #[serde(default)]
    pub(crate) ranges: HashMap<String, CovRange>,
}

/// `domain` carries the axes; only the time axis `t` is used here.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct CovDomain {
    #[serde(default)]
    pub(crate) axes: CovAxes,
}

/// Axes of a coverage; only time is needed for hourly point series.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct CovAxes {
    #[serde(default)]
    pub(crate) t: CovAxis,
}

/// Timestamp axis parallel to each range's `values` array.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct CovAxis {
    #[serde(default)]
    pub(crate) values: Vec<String>,
}

/// One variable's positional values; `None` marks a missing entry.
#[derive(Debug, Deserialize)]
pub(crate) struct CovRange {
    #[serde(default)]
    pub(crate) values: Vec<Option<f64>>,
}

/// Values of range `name`, or an empty slice when the variable is absent.
pub(crate) fn cov_series<'a>(resp: &'a CovResp, name: &str) -> &'a [Option<f64>] {
    resp.ranges.get(name).map(|r| r.values.as_slice()).unwrap_or(&[])
}

/// Read index `i` of a range, mapping missing and out-of-range entries to `None`.
pub(crate) fn cov_at(data: &[Option<f64>], i: usize) -> Option<f64> {
    data.get(i).copied().flatten()
}

/// Closest palette stop for an anti-aliased RGB pixel, within squared colour
/// distance `max_dist2`. Shared by the radar providers that map a published
/// palette onto the app's mm/h bands.
pub(crate) fn nearest_palette_value(
    (r, g, b): (u8, u8, u8),
    stops: &[((u8, u8, u8), i16)],
    max_dist2: i32,
) -> Option<i16> {
    let mut best: Option<(i32, i16)> = None;
    for &((sr, sg, sb), value) in stops {
        let d = (i32::from(r) - i32::from(sr)).pow(2)
            + (i32::from(g) - i32::from(sg)).pow(2)
            + (i32::from(b) - i32::from(sb)).pow(2);
        if best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, value));
        }
    }
    best.filter(|(d, _)| *d <= max_dist2).map(|(_, value)| value)
}

/// Newest available slot from a WMS layer's `time` dimension: the
/// `default="..."` attribute following the layer's closing `</Name>` tag.
pub(crate) fn wms_layer_default_time(xml: &str, layer: &str) -> Option<DateTime<Utc>> {
    let marker = format!(">{layer}</Name>");
    let rest = &xml[xml.find(&marker)?..];
    let value = &rest[rest.find("default=\"")? + "default=\"".len()..];
    let end = value.find('"')?;
    crate::api::parse_ts(value[..end].trim()).map(|t| t.with_timezone(&Utc))
}
