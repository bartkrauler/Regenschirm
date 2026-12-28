//! Internal helpers shared by the FFI client and its modules.
//!
//! None of these take the client state mutex. `load_bundle` reads the disk
//! cache before the caller locks `ClientState`; `apply_lang` writes the
//! process-global core language, so callers accept that a concurrent snapshot or
//! notification check can briefly observe the new language.

use crate::client::ClientState;
use crate::types::FfiError;
use chrono::{DateTime, FixedOffset, Timelike, Utc};
use regenschirm_core::air::AirResponse;
use regenschirm_core::api::{AlertsResponse, CurrentResponse, WeatherResponse};
use regenschirm_core::biowetter::BiowetterReport;
use regenschirm_core::cache::{Cache, MAX_AGE_SECS};
use regenschirm_core::fire_danger::FireDangerReport;
use regenschirm_core::flood::FloodReport;
use regenschirm_core::i18n::{Lang, set_lang};
use regenschirm_core::location::{self, SavedLocation};
use regenschirm_core::notifications::{self, NotificationEvent};
use regenschirm_core::pollen::PollenReport;
use regenschirm_core::pressure::Analysis;
use regenschirm_core::report::DwdReport;
use regenschirm_core::settings::AppSettings;
use regenschirm_core::sun::SunResponse;
use regenschirm_core::tone::Tone;
use regenschirm_core::units::Units;
use regenschirm_core::uv::DwdUvReport;
use regenschirm_core::viewmodel;
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn err(e: String) -> FfiError { FfiError::Message { msg: e } }

pub(crate) fn now_epoch() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub(crate) fn epoch_of(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Disk-cache contents for one place, loaded outside the state mutex so slow
/// storage never blocks other clients or the UI thread. Each response is paired
/// with its saved-at epoch seconds so staleness reflects the original write time.
#[derive(Default)]
pub(crate) struct CachedBundle {
    pub(crate) current: Option<(CurrentResponse, i64)>,
    pub(crate) weather: Option<(WeatherResponse, i64)>,
    pub(crate) alerts: Option<(AlertsResponse, i64)>,
    pub(crate) air: Option<(AirResponse, i64)>,
    pub(crate) sun: Option<(SunResponse, i64)>,
    pub(crate) pressure: Option<(Analysis, i64)>,
    pub(crate) uv: Option<(Option<DwdUvReport>, i64)>,
    pub(crate) pollen: Option<(Option<PollenReport>, i64)>,
    pub(crate) biowetter: Option<(Option<BiowetterReport>, i64)>,
    pub(crate) fire_danger: Option<(Option<FireDangerReport>, i64)>,
    pub(crate) flood: Option<(Option<FloodReport>, i64)>,
    pub(crate) report: Option<(Option<DwdReport>, i64)>,
    pub(crate) aurora: Option<(regenschirm_core::aurora::AuroraReport, i64)>,
    pub(crate) place: Option<location::ResolvedPlace>,
}

/// Load every cached source for one place. `extend` and `confidence` select the
/// matching weather cache key; `automatic` only enables reverse-geocoded place
/// names (manual cities already carry their own name).
pub(crate) fn load_bundle(
    cache: &Cache,
    lat: f64,
    lon: f64,
    lang: &str,
    automatic: bool,
    extend: bool,
    confidence: bool,
) -> CachedBundle {
    let max_age = MAX_AGE_SECS;
    let stamp = |saved: SystemTime| epoch_of(saved);
    CachedBundle {
        current: cache.load::<CurrentResponse>("current", lat, lon, max_age)
            .map(|(v, t)| (v, stamp(t))),
        weather: cache.load::<WeatherResponse>(&regenschirm_core::cache::weather_key(extend, confidence), lat, lon, max_age)
            .map(|(v, t)| (v, stamp(t))),
        alerts: regenschirm_core::provider::cached_alerts(cache, lat, lon, max_age)
            .map(|(v, t)| (v, stamp(t))),
        air: cache.load::<AirResponse>("air", lat, lon, max_age)
            .map(|(v, t)| (v, stamp(t))),
        sun: cache.load::<SunResponse>("sun", lat, lon, max_age)
            .map(|(v, t)| (v, stamp(t))),
        pressure: cache.load::<Analysis>("pressure", lat, lon, max_age)
            .map(|(v, t)| (v, stamp(t))),
        uv: cache.load::<Option<DwdUvReport>>("uv", lat, lon, max_age)
            .map(|(v, t)| (v, stamp(t))),
        pollen: cache.load::<Option<PollenReport>>("pollen", lat, lon, max_age)
            .map(|(v, t)| (v, stamp(t))),
        biowetter: cache.load::<Option<BiowetterReport>>("biowetter", lat, lon, max_age)
            .map(|(v, t)| (v, stamp(t))),
        fire_danger: cache.load::<Option<FireDangerReport>>("fire_danger", lat, lon, max_age)
            .map(|(v, t)| (v, stamp(t))),
        flood: cache.load::<Option<FloodReport>>("flood", lat, lon, max_age)
            .map(|(v, t)| (v, stamp(t))),
        report: cache.load::<Option<DwdReport>>("report", lat, lon, max_age)
            .map(|(v, t)| (v, stamp(t))),
        aurora: cache.load::<regenschirm_core::aurora::AuroraReport>("aurora", lat, lon, max_age)
            .map(|(v, t)| (v, stamp(t))),
        place: if automatic {
            location::load_cached_place(cache, lat, lon, lang)
        } else {
            None
        },
    }
}

/// Resolve the `system`/empty language choice against the platform locale.
pub(crate) fn resolved_lang(s: &AppSettings, system_language: &str) -> Lang {
    if s.language == "system" || s.language.is_empty() {
        Lang::from_code(system_language)
    } else {
        Lang::from_code(&s.language)
    }
}

/// Combine unit keys, the resolved language's decimal separator and the clock
/// format into core `Units`.
pub(crate) fn effective_units(s: &AppSettings, system_language: &str, clock_12h: bool) -> Units {
    let comma = resolved_lang(s, system_language).uses_decimal_comma();
    Units::from_keys(&s.unit_temperature, &s.unit_wind, &s.unit_pressure,
        &s.unit_precipitation, &s.unit_visibility, comma, clock_12h)
}

pub(crate) fn apply_lang(s: &AppSettings, system_language: &str) -> Lang {
    // shortcut: the language is process-global, so a worker check can flip it
    // while a snapshot renders; upgrade to passing Lang through core if mixed
    // output during a language switch ever shows up.
    let lang = resolved_lang(s, system_language);
    set_lang(lang);
    lang
}

/// Round a local timestamp down to the 5-minute DWD radar grid.
pub(crate) fn floor5(dt: DateTime<chrono::Local>) -> DateTime<chrono::Local> {
    let naive = dt.naive_local().with_second(0).unwrap().with_nanosecond(0).unwrap();
    let floored_min = (naive.minute() / 5) * 5;
    let naive = naive.with_minute(floored_min).unwrap();
    naive.and_local_timezone(dt.timezone()).single().unwrap_or(dt)
}

pub(crate) fn next48_records(s: &ClientState, now: DateTime<FixedOffset>) -> Vec<regenschirm_core::api::WeatherRecord> {
    s.weather.as_ref().map(|w| viewmodel::next_48(&w.weather, now)).unwrap_or_default()
}

pub(crate) fn tone_hex(class: Option<&str>) -> Option<String> {
    class.and_then(Tone::from_class).map(|t| t.hex_color().to_string())
}

/// Combine the active-place and saved-place warning tags for a notification
/// check. Any failed or partial warning request makes the whole list unknown,
/// so the worker must not cancel notifications from an incomplete list.
pub(crate) fn combine_active_alert_ids(
    active_ids: Option<Vec<String>>,
    active_failed: bool,
    saved_ids: Vec<String>,
    saved_failed: bool,
) -> Option<Vec<String>> {
    if active_failed || saved_failed {
        return None;
    }
    let mut ids = active_ids?;
    ids.extend(saved_ids);
    Some(ids)
}

/// Cached warning answer safe to reuse for notification checks: only feeds
/// that are re-filtered at the exact point from a stored raw feed. Responses
/// keyed under a rounded coordinate cell are never reused for another point.
pub(crate) fn cached_notification_alerts(
    cache: &Cache,
    lat: f64,
    lon: f64,
) -> Option<(AlertsResponse, std::time::SystemTime)> {
    if !regenschirm_core::provider::cached_alerts_refilters_at_point(lat, lon) {
        return None;
    }
    regenschirm_core::provider::cached_alerts(
        cache, lat, lon, regenschirm_core::ttl::ALERTS_TTL_SECS as i64,
    )
}

/// Shared cache-first warning read for background notification checks: reuse a
/// fresh complete stored answer for point-refiltered feeds. A partial cached
/// answer is refetched so the retry loop can recover a failed feed, with the
/// cached partial answer kept as a fallback if the live call fails.
pub(crate) fn alerts_for_notification_check(
    cache: &Cache,
    lat: f64,
    lon: f64,
    tz: &str,
) -> regenschirm_core::api::ApiResult<AlertsResponse> {
    let cached = cached_notification_alerts(cache, lat, lon);
    choose_notification_alerts(cached, || {
        regenschirm_core::provider::alerts_cached(cache, lat, lon, tz)
    })
}

/// Use a fresh complete cached answer; refetch a partial one and fall back to
/// the cached partial answer if the live request fails.
pub(crate) fn choose_notification_alerts(
    cached: Option<(AlertsResponse, std::time::SystemTime)>,
    live: impl FnOnce() -> regenschirm_core::api::ApiResult<AlertsResponse>,
) -> regenschirm_core::api::ApiResult<AlertsResponse> {
    if let Some((resp, _)) = &cached {
        if !resp.civil_failed {
            return Ok(resp.clone());
        }
    }
    match live() {
        Ok(resp) => Ok(resp),
        Err(error) => match cached {
            Some((resp, _)) => Ok(resp),
            None => Err(error),
        },
    }
}

/// Checks the warnings of the saved places. `seen` is the current list of
/// seen keys; the result holds the new events, the updated list to persist and
/// whether a feed failed. Fetches nothing unless both switches are on.
pub(crate) fn check_saved_places(
    cache: &Cache,
    saved: &[SavedLocation],
    settings: &AppSettings,
    units: &Units,
    tz: &str,
    seen: Vec<String>,
) -> (Vec<NotificationEvent>, Vec<String>, bool, Vec<String>) {
    check_saved_places_with(
        cache, saved, settings, units, tz, seen, alerts_for_notification_check,
    )
}

pub(crate) fn check_saved_places_with<F>(
    cache: &Cache,
    saved: &[SavedLocation],
    settings: &AppSettings,
    units: &Units,
    tz: &str,
    mut seen: Vec<String>,
    fetch: F,
) -> (Vec<NotificationEvent>, Vec<String>, bool, Vec<String>)
where
    F: Fn(&Cache, f64, f64, &str) -> regenschirm_core::api::ApiResult<AlertsResponse> + Copy + Sync,
{
    let mut events = Vec::new();
    let mut active_ids = Vec::new();
    let mut failed = false;
    if !(settings.notify_warnings && settings.notify_saved_places) {
        return (events, seen, failed, active_ids);
    }
    let fetched = regenschirm_core::provider::map_ordered(saved, 4, |place| {
        if !regenschirm_core::provider::capabilities_for(place.lat, place.lon).warnings {
            return (place.clone(), Ok(None));
        }
        let resp = fetch(cache, place.lat, place.lon, tz);
        (place.clone(), resp.map(Some))
    });
    let now = Utc::now();
    for (place, resp) in fetched {
        let key = notifications::place_id(place.lat, place.lon);
        let Ok(resp) = resp else {
            failed = true;
            continue;
        };
        let Some(resp) = resp else { continue };
        failed |= resp.civil_failed;
        let scope = notifications::seen_scope(place.lat, place.lon);
        let (new, updated) = notifications::check_saved_place_alerts_filtered(
            &resp, settings, place.alert_filter.as_ref(), units, now, &key, &scope, &place.name, &seen,
        );
        events.extend(new);
        seen = updated;
        if !resp.civil_failed {
            active_ids.extend(notifications::active_alert_ids_filtered(
                &resp, settings, place.alert_filter.as_ref(), now, Some(&key),
            ));
            // An unscoped active-place tag may exist from when this place was
            // the active location; keep it while its warning is still active.
            active_ids.extend(notifications::active_alert_ids_filtered(
                &resp, settings, place.alert_filter.as_ref(), now, None,
            ));
        }
    }
    (events, seen, failed, active_ids)
}
