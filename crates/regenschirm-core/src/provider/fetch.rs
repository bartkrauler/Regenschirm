//! Fetch facades: route a request by coordinate to the national provider
//! and apply shared fallback / extension rules around the provider modules.
//!
//! Routing is always `resolve(lat, lon)` -> provider module. Provider
//! modules fetch and parse into canonical API types; cross-cutting policy
//! lives here:
//! - `with_open_meteo_fallback` retries failed or empty national answers
//!   through Open-Meteo, marks the response as `fallback` so attribution
//!   and the UI credit the real source, and keeps both errors when both
//!   providers fail so offline caches still work;
//! - providers that already use Open-Meteo for a dataset by design (hourly
//!   forecast for IMGW/CHMI/IMO/RMI/Ilmateenistus/ANM/DPC, history for
//!   NWS/HKO/NEA/DPC, current conditions for DPC) skip the second fallback;
//! - the optional 10-day horizon extension only applies to providers with
//!   `Capabilities::horizon_extend` (GeoSphere, DMI, ARSO);
//! - MeteoAlarm-routed providers share per-country raw feed caching and
//!   point refiltering (`alerts_cached` / `cached_alerts`).
//!
//! Frontends gate calls on `Capabilities`; unsupported providers return
//! an empty/default value or `Ok(None)` rather than an error.

use super::registry::{
    AlertsHandler, AvalancheHandler, CurrentHandler, FireDangerHandler, FloodHandler,
    HistoryHandler, HorizonExtend, RadarHandler, RainNowcastHandler, ReportHandler,
    WarningMapHandler, WeatherHandler,
};
use super::time::{dwd_day_window, is_solar_day, DWD_TZ};
use super::{
    cap_feed, dwd, emma, finalize_widget_frames, geo, geosphere, meteoalarm, meteoswiss,
    open_meteo, resolve, ProviderId,
};
use crate::api::{AlertsResponse, ApiResult, CurrentResponse, WeatherResponse};
use crate::avalanche::AvalancheReport;
use crate::biowetter::BiowetterReport;
use crate::cache::Cache;
use crate::fire_danger::FireDangerReport;
use crate::pollen::PollenReport;
use crate::radar::{Nowcast, RadarFrames, WidgetRadarRequest};
use crate::report::DwdReport;
use crate::storms::StormData;
use crate::uv::OfficialUvReport;
use crate::warning_map::WarningMap;
use chrono::{DateTime, Duration, Timelike, Utc};

// ---- fetch facades (used by api.rs, FFI and the Linux frontend) ----

/// Current-condition icon from station values, so a provider does not have
/// to download its whole forecast just for one icon.
pub(crate) fn current_icon(
    temp_c: Option<f64>,
    precip_mm: Option<f64>,
    visibility_m: Option<f64>,
    sunny: Option<bool>,
    lon: f64,
) -> (Option<String>, Option<String>) {
    current_icon_at(temp_c, precip_mm, visibility_m, sunny, lon, None)
}

/// Like [`current_icon`], but a caller that already knows the observation's
/// day/night state can pass it instead of relying on the wall clock.
pub(crate) fn current_icon_at(
    temp_c: Option<f64>,
    precip_mm: Option<f64>,
    visibility_m: Option<f64>,
    sunny: Option<bool>,
    lon: f64,
    is_day: Option<bool>,
) -> (Option<String>, Option<String>) {
    let day = is_day.unwrap_or_else(|| is_solar_day(Utc::now().hour() as i64, lon));
    let (condition, icon) = if precip_mm.unwrap_or(0.0) > 0.05 {
        if temp_c.unwrap_or(10.0) < 1.0 {
            ("snow", "snow")
        } else {
            ("rain", "rain")
        }
    } else if visibility_m.is_some_and(|v| v < 1000.0) {
        ("fog", "fog")
    } else if sunny == Some(true) {
        ("dry", if day { "clear-day" } else { "clear-night" })
    } else {
        ("dry", if day { "partly-cloudy-day" } else { "partly-cloudy-night" })
    };
    (Some(condition.to_string()), Some(icon.to_string()))
}

/// Mark a response as delivered by the Open-Meteo fallback so the sources
/// footer credits it (the flag survives in the offline cache).
pub(crate) trait MarkFallback {
    fn mark_fallback(&mut self);
    /// A 200 answer with a changed shape parses (all fields default) to an
    /// empty value; that must trigger the fallback like an error does.
    fn is_empty_answer(&self) -> bool { false }
}

impl MarkFallback for CurrentResponse {
    fn mark_fallback(&mut self) { self.fallback = true; }
    fn is_empty_answer(&self) -> bool {
        let w = &self.weather;
        w.temperature.is_none()
            && w.dew_point.is_none()
            && w.relative_humidity.is_none()
            && w.pressure_msl.is_none()
            && w.visibility.is_none()
            && w.cloud_cover.is_none()
            && w.precipitation_60.is_none()
            && w.wind_speed_10.is_none()
            && w.wind_gust_speed_10.is_none()
    }
}

impl MarkFallback for WeatherResponse {
    fn mark_fallback(&mut self) { self.fallback = true; }
    fn is_empty_answer(&self) -> bool {
        self.weather.is_empty() && self.daily.is_empty()
    }
}

/// Keep serving weather when a national service is down: retry the request at
/// Open-Meteo. A failed fallback returns both errors, so offline handling and
/// cached data still work as before.
pub(crate) fn with_open_meteo_fallback<T: MarkFallback>(
    primary: ApiResult<T>,
    fallback: impl FnOnce() -> ApiResult<T>,
) -> ApiResult<T> {
    let primary = match primary {
        Ok(value) if !value.is_empty_answer() => Ok(value),
        Ok(_) => Err("empty provider answer".to_string()),
        Err(error) => Err(error),
    };
    match primary {
        Ok(value) => Ok(value),
        Err(primary_error) => match fallback() {
            Ok(mut value) => {
                value.mark_fallback();
                Ok(value)
            }
            Err(fallback_error) => Err(format!("{primary_error}; fallback: {fallback_error}")),
        },
    }
}

/// Current conditions for a place. Falls back to Open-Meteo on failure or
/// an empty answer, except for providers that use Open-Meteo by design.
pub fn current_weather(lat: f64, lon: f64, _tz: &str) -> ApiResult<CurrentResponse> {
    let id = resolve(lat, lon);
    match id.spec().current {
        CurrentHandler::OpenMeteoByDesign => open_meteo::current_weather(lat, lon),
        CurrentHandler::Dwd => with_open_meteo_fallback(
            dwd::current_weather(lat, lon, DWD_TZ),
            || open_meteo::current_weather(lat, lon),
        ),
        CurrentHandler::Native(handler) => with_open_meteo_fallback(
            handler(lat, lon),
            || open_meteo::current_weather(lat, lon),
        ),
    }
}

/// Hourly forecast plus optional daily rows, with the shared Open-Meteo
/// fallback and horizon-extension policy. `extend` is the user's 10-day
/// opt-in; GeoSphere/DMI merge extra days, ARSO extends its national list,
/// and an Open-Meteo fallback answer (already 10 days) is returned as-is.
/// `confidence` keeps native provider confidence points when present, falls
/// back to the Open-Meteo ensemble band otherwise, and strips both when
/// disabled; it never fails the forecast when that optional band fetch fails.
#[allow(clippy::too_many_arguments)]
pub fn weather(
    cache: &Cache,
    lat: f64,
    lon: f64,
    _date: &str,
    _last_date: &str,
    tz: &str,
    extend: bool,
    confidence: bool,
) -> ApiResult<WeatherResponse> {
    let id = resolve(lat, lon);
    let spec = id.spec();
    let primary = match spec.weather {
        WeatherHandler::OpenMeteoByDesign => {
            let resp = open_meteo::weather(lat, lon)
                .map(|r| mark_open_meteo_hourly(id, r));
            return with_confidence(resp, lat, lon, confidence);
        }
        WeatherHandler::OpenMeteoHourlyByDesign(handler) => return with_confidence(handler(lat, lon), lat, lon, confidence),
        WeatherHandler::Dwd => {
            let (date, last_date) = dwd_day_window(Utc::now());
            with_open_meteo_fallback(
                dwd::weather(lat, lon, &date, &last_date, DWD_TZ),
                || open_meteo::weather(lat, lon),
            )
        }
        WeatherHandler::MeteoSwiss => with_open_meteo_fallback(
            meteoswiss::weather(cache, lat, lon, tz),
            || open_meteo::weather(lat, lon),
        ),
        WeatherHandler::Native(handler) => {
            with_open_meteo_fallback(handler(lat, lon), || open_meteo::weather(lat, lon))
        }
    };
    let result = match (extend, spec.horizon_extend) {
        (true, HorizonExtend::MergeOpenMeteo) => match primary {
            // A fallback answer already covers ten days.
            Ok(response) if response.fallback => Ok(response),
            Ok(response) => Ok(merge_horizon_extension(response, open_meteo::weather(lat, lon))),
            Err(error) => Err(error),
        },
        (true, HorizonExtend::Custom(extend_fn)) => match primary {
            Ok(response) if !response.fallback => Ok(extend_fn(response, lat, lon)),
            other => other,
        },
        _ => primary,
    };
    with_confidence(result, lat, lon, confidence)
}

/// National providers that use Open-Meteo hourly data credit it separately;
/// the global Open-Meteo provider itself is already the default credit.
pub(super) fn mark_open_meteo_hourly(id: ProviderId, mut response: WeatherResponse) -> WeatherResponse {
    response.hourly_open_meteo = id != ProviderId::OpenMeteo;
    response
}

fn with_confidence(
    result: ApiResult<WeatherResponse>,
    lat: f64,
    lon: f64,
    confidence: bool,
) -> ApiResult<WeatherResponse> {
    match result {
        Ok(mut response) if confidence => {
            // The opt-in ensemble band is optional: a failed band request keeps
            // the normal forecast without a band instead of failing the weather.
            if response.confidence.is_empty()
                && !response.fallback
                && resolve(lat, lon) == ProviderId::GeoSphere
                && let Ok(points) = geosphere::confidence(lat, lon)
                && !points.is_empty()
            {
                response.confidence = points;
                response.confidence_open_meteo = false;
            }
            if response.confidence.is_empty()
                && let Ok(points) = crate::confidence::fetch(lat, lon)
                && !points.is_empty()
            {
                response.confidence = points;
                response.confidence_open_meteo = true;
            }
            Ok(response)
        }
        Ok(mut response) => {
            response.confidence.clear();
            response.confidence_open_meteo = false;
            Ok(response)
        }
        Err(e) => Err(e),
    }
}

/// Append Open-Meteo's days after the national horizon. The last national day
/// stays national (it may be partial); extension records for that date or
/// earlier are dropped so no day is duplicated. A failed extension fetch
/// returns the national forecast unchanged.
pub(super) fn merge_horizon_extension(
    mut primary: WeatherResponse,
    extension: ApiResult<WeatherResponse>,
) -> WeatherResponse {
    let Some(last_national) = primary
        .weather
        .iter()
        .filter_map(|record| crate::api::parse_ts(&record.timestamp))
        .map(|ts| ts.date_naive())
        .max()
    else {
        return primary;
    };
    let Ok(extension) = extension else { return primary };
    let mut added = false;
    for record in extension.weather {
        let Some(date) = crate::api::parse_ts(&record.timestamp).map(|ts| ts.date_naive()) else {
            continue;
        };
        if date > last_national {
            primary.weather.push(record);
            added = true;
        }
    }
    if added {
        primary.weather.sort_by_cached_key(|record| {
            crate::api::parse_ts(&record.timestamp)
                .map(|ts| (false, ts.timestamp()))
                .unwrap_or((true, 0))
        });
        primary.days4_10_open_meteo = true;
    }
    primary
}

/// One past day. `Ok(None)` from a provider means history is intentionally
/// not offered there and is returned without fallback; an error triggers
/// the Open-Meteo archive fallback and marks the answer as fallback. Most
/// providers receive the `YYYY-MM-DD` prefix of `date`; DWD keeps the full
/// date-window strings.
pub fn history_day(
    cache: &Cache,
    lat: f64,
    lon: f64,
    date: &str,
    last_date: &str,
    _tz: &str,
) -> ApiResult<Option<WeatherResponse>> {
    let day = date.get(..10).unwrap_or(date);
    let id = resolve(lat, lon);
    let primary = match id.spec().history {
        HistoryHandler::None => return Ok(None),
        HistoryHandler::OpenMeteoByDesign => return open_meteo::history_day(lat, lon, day),
        HistoryHandler::Dwd => dwd::history_day(lat, lon, date, last_date, DWD_TZ),
        HistoryHandler::MeteoSwiss => meteoswiss::history_day(cache, lat, lon, day),
        HistoryHandler::Native(handler) => handler(lat, lon, day),
    };
    match primary {
        Ok(value) => Ok(value),
        Err(primary_error) => match open_meteo::history_day(lat, lon, day) {
            Ok(mut value) => {
                if let Some(response) = &mut value {
                    response.mark_fallback();
                }
                Ok(value)
            }
            Err(fallback_error) => Err(format!("{primary_error}; fallback: {fallback_error}")),
        },
    }
}

/// Official alerts for the place. National providers with their own feeds
/// are dispatched first; DMI, providers without a national alert feed and
/// the Open-Meteo fallback go through MeteoAlarm by country. Keep the
/// MeteoAlarm-routed handlers in `alerts`, `warning_map`, `alerts_cached`,
/// `cached_alerts` and `warning_region_changed` aligned with
/// `capabilities_for`; MeteoLux and Ilmateenistus merge their own feeds with
/// MeteoAlarm inside their provider modules.
pub fn alerts(lat: f64, lon: f64, _tz: &str) -> ApiResult<AlertsResponse> {
    match resolve(lat, lon).spec().alerts {
        AlertsHandler::Dwd => dwd::alerts(lat, lon, DWD_TZ),
        AlertsHandler::MeteoAlarm | AlertsHandler::MeteoAlarmDynamic => {
            meteoalarm::alerts(lat, lon)
        }
        AlertsHandler::NativePlusMeteoAlarm(handler) | AlertsHandler::Native(handler) => {
            handler(lat, lon)
        }
        AlertsHandler::CapFeed => cap_feed::alerts(lat, lon),
        AlertsHandler::GlobalFallback => {
            if cap_feed::has_feed_for_point(lat, lon) {
                cap_feed::alerts(lat, lon)
            } else {
                meteoalarm::alerts(lat, lon)
            }
        }
        AlertsHandler::None => Ok(AlertsResponse {
            alerts: Vec::new(),
            location: None,
            civil_failed: false,
            civil_fetched_at: None,
        }),
    }
}

fn uses_emma_warning_regions(provider: ProviderId) -> bool {
    matches!(
        provider.spec().alerts,
        AlertsHandler::MeteoAlarm
            | AlertsHandler::MeteoAlarmDynamic
            | AlertsHandler::NativePlusMeteoAlarm(_)
            | AlertsHandler::GlobalFallback
    )
}

/// True when `cached_alerts` re-filters a coordinate-independent country feed
/// at the requested point instead of reading a point-filtered response saved
/// under a rounded coordinate cell. Only these cached answers are safe to
/// reuse for another nearby point.
pub fn cached_alerts_refilters_at_point(lat: f64, lon: f64) -> bool {
    matches!(
        resolve(lat, lon).spec().alerts,
        AlertsHandler::MeteoAlarm
            | AlertsHandler::MeteoAlarmDynamic
            | AlertsHandler::CapFeed
            | AlertsHandler::GlobalFallback
    )
}

/// Key identifying the warning region of a point for seen-key scoping, if
/// EMMA region codes are available. Adjacent points on opposite sides of a
/// region border get different keys even when they share a rounded place id.
pub fn warning_region_key(lat: f64, lon: f64) -> Option<String> {
    let id = resolve(lat, lon);
    if !uses_emma_warning_regions(id) {
        return None;
    }
    let iso = geo::country_code(lat, lon)?;
    let mut codes = emma::codes_for_point(iso, lat, lon);
    if codes.is_empty() {
        return None;
    }
    codes.sort_unstable();
    codes.dedup();
    Some(format!("{iso}:{}", codes.join("+")))
}

/// True when warning regions at this point are compared by EMMA/MeteoAlarm
/// region codes, so `warning_region_changed` can detect a short move across a
/// warning-area border. Requires real EMMA outlines for the country and a
/// cached country feed without inline CAP polygons; providers with polygon or
/// warncell feeds (DWD, SMHI, NWS, CAP feeds, ...) return false and need their
/// own point check.
pub fn warning_regions_comparable(cache: Option<&Cache>, lat: f64, lon: f64) -> bool {
    let id = resolve(lat, lon);
    if matches!(id.spec().alerts, AlertsHandler::GlobalFallback)
        && cap_feed::has_feed_for_point(lat, lon)
    {
        return false;
    }
    if !uses_emma_warning_regions(id) {
        return false;
    }
    let Some(iso) = geo::country_code(lat, lon) else { return false; };
    if emma::codes_for_point(iso, lat, lon).is_empty() {
        return false;
    }
    let Some(cache) = cache else { return false; };
    matches!(
        meteoalarm::cached_feed_has_inline_polygons(cache, iso, crate::cache::MAX_AGE_SECS),
        Some(false),
    )
}

/// True when moving between the two points crosses a provider, country or
/// MeteoAlarm warning-region border, even when the move is shorter than the
/// general GPS drift threshold. Includes providers whose alerts merge
/// MeteoAlarm filtering (MeteoLux, Ilmateenistus) alongside the pure
/// MeteoAlarm routes.
pub fn warning_region_changed(from_lat: f64, from_lon: f64, to_lat: f64, to_lon: f64) -> bool {
    let from_provider = resolve(from_lat, from_lon);
    if from_provider != resolve(to_lat, to_lon) {
        return true;
    }
    let from_iso = geo::country_code(from_lat, from_lon);
    let to_iso = geo::country_code(to_lat, to_lon);
    if from_iso != to_iso {
        return true;
    }
    if matches!(from_provider.spec().alerts, AlertsHandler::GlobalFallback)
        && from_iso.is_some_and(cap_feed::has_feed)
    {
        return false;
    }
    if uses_emma_warning_regions(from_provider) {
        let Some(iso) = to_iso else { return false; };
        return emma::codes_for_point(iso, from_lat, from_lon)
            != emma::codes_for_point(iso, to_lat, to_lon);
    }
    false
}

/// Fetch alerts and persist them in the provider's offline cache. MeteoAlarm
/// keeps the raw feed per country so the next start can re-filter it at the
/// exact current point; other providers keep their legacy `alerts` entry.
pub fn alerts_cached(cache: &Cache, lat: f64, lon: f64, tz: &str) -> ApiResult<AlertsResponse> {
    match resolve(lat, lon).spec().alerts {
        AlertsHandler::GlobalFallback if cap_feed::has_feed_for_point(lat, lon) => {
            cap_feed::alerts_cached(cache, lat, lon)
        }
        AlertsHandler::CapFeed => cap_feed::alerts_cached(cache, lat, lon),
        AlertsHandler::GlobalFallback
        | AlertsHandler::MeteoAlarm
        | AlertsHandler::MeteoAlarmDynamic => meteoalarm::alerts_cached(cache, lat, lon),
        _ => {
            let mut resp = alerts(lat, lon, tz)?;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let previous = if resp.civil_failed {
                cache
                    .load::<AlertsResponse>("alerts", lat, lon, crate::cache::MAX_AGE_SECS)
                    .map(|(value, saved)| {
                        let saved_at = saved
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs() as i64)
                            .unwrap_or(0);
                        (value, saved_at)
                    })
            } else {
                None
            };
            match previous.as_ref() {
                Some((prev, saved_at)) => {
                    crate::alerts::carry_civil_alerts(&mut resp, Some((prev, *saved_at)), now);
                }
                None => crate::alerts::carry_civil_alerts(&mut resp, None, now),
            }
            cache.save("alerts", lat, lon, &resp);
            Ok(resp)
        }
    }
}

/// Load alerts from the offline cache for `(lat, lon)`. MeteoAlarm feeds are
/// re-filtered at the requested point so small GPS changes keep their warnings.
pub fn cached_alerts(
    cache: &Cache, lat: f64, lon: f64, max_age_secs: i64,
) -> Option<(AlertsResponse, std::time::SystemTime)> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let result = match resolve(lat, lon).spec().alerts {
        AlertsHandler::GlobalFallback if cap_feed::has_feed_for_point(lat, lon) => {
            cap_feed::cached_alerts(cache, lat, lon, max_age_secs)
        }
        AlertsHandler::CapFeed => cap_feed::cached_alerts(cache, lat, lon, max_age_secs),
        AlertsHandler::GlobalFallback
        | AlertsHandler::MeteoAlarm
        | AlertsHandler::MeteoAlarmDynamic => {
            meteoalarm::cached_alerts(cache, lat, lon, max_age_secs)
        }
        _ => cache.load("alerts", lat, lon, max_age_secs),
    };
    result.map(|(mut resp, saved)| {
        crate::alerts::expire_carried_civil(&mut resp, now);
        (resp, saved)
    })
}

/// Storm cell and lightning forecast for the map; unsupported providers
/// return an empty `StormData`.
pub fn storms(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<StormData> {
    match resolve(lat, lon).spec().storms {
        Some((handler, _)) => handler(lat, lon, now),
        None => Ok(StormData::default()),
    }
}

/// Lightweight local storm fetch for the watch and notification path; same
/// providers as `storms`.
pub fn storms_local(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<StormData> {
    match resolve(lat, lon).spec().storms {
        Some((_, handler)) => handler(lat, lon, now),
        None => Ok(StormData::default()),
    }
}

/// Warning polygons/areas for the map; unsupported providers return an
/// empty `WarningMap`. MeteoAlarm routes use the same country feeds as
/// `alerts` but emit map areas instead of point-filtered list rows.
pub fn warning_map(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<WarningMap> {
    let spec = resolve(lat, lon).spec();
    match spec.alerts {
        AlertsHandler::Dwd => dwd::warning_map(lat, lon, now),
        AlertsHandler::MeteoAlarm
        | AlertsHandler::MeteoAlarmDynamic
        | AlertsHandler::NativePlusMeteoAlarm(_) => meteoalarm::warning_map(lat, lon, now),
        AlertsHandler::CapFeed => cap_feed::warning_map(lat, lon, now),
        AlertsHandler::GlobalFallback => {
            if cap_feed::has_feed_for_point(lat, lon) {
                cap_feed::warning_map(lat, lon, now)
            } else {
                meteoalarm::warning_map(lat, lon, now)
            }
        }
        AlertsHandler::Native(_) => match spec.warning_map {
            Some(WarningMapHandler::Coords(handler)) => handler(lat, lon),
            Some(WarningMapHandler::WithNow(handler)) => handler(lat, lon, now),
            None => Ok(WarningMap::default()),
        },
        AlertsHandler::None => Ok(WarningMap::default()),
    }
}

/// Like [`warning_map`], but lets the CAP feed route persist and reuse the
/// parsed country feed cache across launches.
pub fn warning_map_cached(
    cache: &Cache,
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> ApiResult<WarningMap> {
    if matches!(
        resolve(lat, lon).spec().alerts,
        AlertsHandler::GlobalFallback | AlertsHandler::CapFeed
    ) && cap_feed::has_feed_for_point(lat, lon)
    {
        cap_feed::warning_map_cached(cache, lat, lon, now)
    } else {
        warning_map(lat, lon, now)
    }
}

/// Whether the routed provider serves an official UV report. Callers use
/// this to label the UV source as official; keep it aligned with
/// `official_uv`.
pub fn supports_official_uv(lat: f64, lon: f64) -> bool {
    resolve(lat, lon).spec().official_uv.is_some()
}

/// Official UV report if the routed provider has one; unsupported
/// providers return `Ok(None)`.
pub fn official_uv(lat: f64, lon: f64) -> ApiResult<Option<OfficialUvReport>> {
    match resolve(lat, lon).spec().official_uv {
        Some(handler) => handler(lat, lon),
        None => Ok(None),
    }
}

/// Air quality with national providers preferred over Open-Meteo/CAMS.
/// FMI (SILAM) and MET Norway (`airqualityforecast/0.1`) supply the pollutant
/// concentrations; the UV index and today's UV peak still come from Open-Meteo
/// / CAMS, so they are merged in and credited separately. A national failure
/// falls back to the full Open-Meteo/CAMS response.
pub fn air_quality(lat: f64, lon: f64) -> ApiResult<crate::air::AirResponse> {
    let primary = resolve(lat, lon).spec().air_quality;
    let Some(fetch_primary) = primary else {
        return crate::air::fetch(lat, lon);
    };
    let (national, om) = std::thread::scope(|scope| {
        let handle = scope.spawn(move || fetch_primary(lat, lon));
        let om = crate::air::fetch(lat, lon);
        (
            handle
                .join()
                .unwrap_or_else(|_| Err("national air quality fetch panicked".to_string())),
            om,
        )
    });
    match national {
        Ok(mut resp) => {
            if let Ok(om) = om {
                resp.current.uv_index = om.current.uv_index;
                resp.hourly = om.hourly;
            }
            Ok(resp)
        }
        Err(_) => om,
    }
}

/// Official pollen report where the provider offers one (DWD, MeteoSwiss,
/// Sweden Pollenrapporten); falls back to Open-Meteo / CAMS inside Europe.
pub fn pollen(lat: f64, lon: f64) -> ApiResult<Option<PollenReport>> {
    let spec = resolve(lat, lon).spec();
    let Some(handler) = spec.pollen else {
        return crate::pollen::fetch_open_meteo(lat, lon);
    };
    match handler(lat, lon) {
        Ok(report) => Ok(report),
        Err(_) if spec.pollen_fallback_on_err => crate::pollen::fetch_open_meteo(lat, lon),
        Err(error) => Err(error),
    }
}

/// Official bioweather report where the provider offers one (DWD, DHMZ);
/// otherwise `Ok(None)`.
pub fn biowetter(lat: f64, lon: f64) -> ApiResult<Option<BiowetterReport>> {
    match resolve(lat, lon).spec().biowetter {
        Some(handler) => handler(lat, lon),
        None => Ok(None),
    }
}

/// Forest-fire danger index where the provider offers one (DWD, SMHI,
/// DHMZ); otherwise `Ok(None)`.
pub fn fire_danger(cache: &Cache, lat: f64, lon: f64) -> ApiResult<Option<FireDangerReport>> {
    match resolve(lat, lon).spec().fire_danger {
        FireDangerHandler::None => Ok(None),
        FireDangerHandler::Simple(handler) => handler(lat, lon),
        FireDangerHandler::WithCache(handler) => handler(cache, lat, lon),
    }
}

/// Avalanche or landslide bulletin where the provider offers one (Avalanche
/// Canada, NVE Varsom, Alpine CAAML v6); Alpine regions fall back to an
/// offline link-only tile when no structured bulletin is active.
pub fn avalanche(cache: &Cache, lat: f64, lon: f64) -> ApiResult<Option<AvalancheReport>> {
    let report = match resolve(lat, lon).spec().avalanche {
        AvalancheHandler::None => crate::avalanche::fetch_alpine(cache, lat, lon)?,
        AvalancheHandler::Simple(handler) => handler(lat, lon)?,
        AvalancheHandler::WithCache(handler) => handler(cache, lat, lon)?,
    };
    Ok(report.or_else(|| crate::avalanche::alpine_link(lat, lon, Utc::now())))
}

/// Regional/national text forecast report; `state` is the optional German
/// federal state for DWD region selection. Other providers ignore it, and
/// unsupported providers return `Ok(None)`.
pub fn report(lat: f64, lon: f64, state: Option<&str>) -> ApiResult<Option<DwdReport>> {
    match resolve(lat, lon).spec().report {
        ReportHandler::None => Ok(None),
        ReportHandler::Simple(handler) => handler(lat, lon),
        ReportHandler::WithState(handler) => handler(lat, lon, state),
    }
}

/// Contextual river-level tile: PEGELONLINE in Germany (DWD), IMGW hydro
/// gauges in Poland, NOAA NWPS for NWS, and the Environment Agency /
/// Vigicrues services for the Open-Meteo fallback in GB and FR. Only
/// elevated water levels are reported; unsupported places return `Ok(None)`.
pub fn flood(lat: f64, lon: f64) -> ApiResult<Option<crate::flood::FloodReport>> {
    match resolve(lat, lon).spec().flood {
        FloodHandler::None => Ok(None),
        FloodHandler::SharedFlood | FloodHandler::SharedFloodDynamic => {
            crate::flood::report(lat, lon)
        }
        FloodHandler::Custom(handler) => handler(lat, lon),
    }
}

/// Short-term precipitation nowcast; the DWD path samples Bright Sky's
/// radar over the recent 15 minutes and next 2 hours at 20 km distance.
/// Unsupported providers return `Ok(None)`.
pub fn rain_nowcast(
    lat: f64,
    lon: f64,
    _tz: &str,
    now: DateTime<Utc>,
    coverage: &str,
) -> ApiResult<Option<Nowcast>> {
    match resolve(lat, lon).spec().rain_nowcast {
        RainNowcastHandler::None => Ok(None),
        RainNowcastHandler::Dwd => {
            let date = (now - Duration::minutes(15)).to_rfc3339();
            let last = (now + Duration::hours(2)).to_rfc3339();
            dwd::rain_nowcast(lat, lon, 20_000, &date, &last, now)
        }
        RainNowcastHandler::Simple(handler) => handler(lat, lon, now),
        RainNowcastHandler::WithCoverage(handler) => handler(lat, lon, now, coverage),
    }
}

/// EPSG:3857 bbox `(min_x, min_y, max_x, max_y)` and its
/// `(north, south, west, east)` lat/lon bounds for a ground radius around a
/// point. Mercator metres stretch by 1/cos(lat), so a fixed ±radius in
/// projected metres would shrink the real area far north; the half-size is
/// divided by cos(lat), clamped at 0.15 to stay finite near the poles.
pub(crate) fn wms_mercator_box(
    lat: f64,
    lon: f64,
    radius_m: f64,
) -> (f64, f64, f64, f64, f64, f64, f64, f64) {
    const R: f64 = 6378137.0;
    let x = lon.to_radians() * R;
    let y = R * (lat.to_radians().tan() + 1.0 / lat.to_radians().cos()).ln();
    let half = radius_m / lat.to_radians().cos().abs().max(0.15);
    let (min_x, min_y, max_x, max_y) = (x - half, y - half, x + half, y + half);
    let (north, south, west, east) =
        crate::radar::mercator_m_bbox_to_latlon(min_x, min_y, max_x, max_y);
    (min_x, min_y, max_x, max_y, north, south, west, east)
}

/// Radar animation frames for the map. DWD keeps its compressed Bright Sky
/// response in the frontends and decodes one frame on demand, so this
/// facade only serves providers that deliver finished Mercator images.
/// `coverage` is a `radar-coverage` setting; SMHI always returns its national
/// composite, NWS and ECCC honour the radius, and Chmi/ARSO/DPC serve their
/// native grids. Unsupported providers return an empty `RadarFrames`.
pub fn radar_frames(lat: f64, lon: f64, coverage: &str) -> ApiResult<RadarFrames> {
    match resolve(lat, lon).spec().radar {
        RadarHandler::None | RadarHandler::DwdBrightSky => Ok(RadarFrames::default()),
        RadarHandler::National { frames, .. } => frames(lat, lon),
        RadarHandler::Coverage { frames, .. } => frames(lat, lon, coverage),
    }
}

/// Radar frames for the home-screen widget: providers fetch only the frames
/// needed for `request` instead of the whole loop. DWD is served by the FFI
/// client's Bright Sky response and returns an error here.
pub fn widget_radar_frames(
    lat: f64,
    lon: f64,
    coverage: &str,
    request: WidgetRadarRequest,
) -> ApiResult<RadarFrames> {
    let now = Utc::now();
    let frames = match resolve(lat, lon).spec().radar {
        RadarHandler::DwdBrightSky => {
            return Err("DWD widget radar is fetched by the client".into());
        }
        RadarHandler::None => Ok(RadarFrames::default()),
        RadarHandler::National { frames, widget } => match widget {
            Some(widget) => widget(lat, lon, now, request),
            None => frames(lat, lon),
        },
        RadarHandler::Coverage { widget, .. } => widget(lat, lon, coverage, now, request),
    }?;
    Ok(finalize_widget_frames(frames, now, request))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_confidence_keeps_native_confidence() {
        let native = vec![crate::confidence::ConfidencePoint {
            timestamp: "2026-12-13T14:00:00+01:00".to_string(),
            p10: -6.1,
            p90: -4.2,
        }];
        let response = WeatherResponse {
            weather: Vec::new(),
            fallback: false,
            days4_10_open_meteo: false,
            daily: Vec::new(),
            hourly_open_meteo: false,
            confidence: native.clone(),
            confidence_open_meteo: false,
        };
        let out = with_confidence(Ok(response), 59.91, 10.75, true).unwrap();
        assert_eq!(out.confidence, native);
        assert!(!out.confidence_open_meteo);
    }

    #[test]
    fn with_confidence_keeps_austria_native_band_without_open_meteo_credit() {
        let native = vec![crate::confidence::ConfidencePoint {
            timestamp: "2026-12-13T14:00:00+01:00".to_string(),
            p10: -6.1,
            p90: -4.2,
        }];
        let response = WeatherResponse {
            weather: Vec::new(),
            fallback: false,
            days4_10_open_meteo: false,
            daily: Vec::new(),
            hourly_open_meteo: false,
            confidence: native.clone(),
            confidence_open_meteo: false,
        };
        let out = with_confidence(Ok(response), 48.21, 16.37, true).unwrap();
        assert_eq!(out.confidence, native);
        assert!(!out.confidence_open_meteo);
    }

    #[test]
    fn with_confidence_disabled_strips_native_band() {
        let response = WeatherResponse {
            weather: Vec::new(),
            fallback: false,
            days4_10_open_meteo: false,
            daily: Vec::new(),
            hourly_open_meteo: false,
            confidence: vec![crate::confidence::ConfidencePoint {
                timestamp: "2026-12-13T14:00:00+01:00".to_string(),
                p10: -6.1,
                p90: -4.2,
            }],
            confidence_open_meteo: true,
        };
        let out = with_confidence(Ok(response), 59.91, 10.75, false).unwrap();
        assert!(out.confidence.is_empty());
        assert!(!out.confidence_open_meteo);
        // Disabling confidence also strips an Austria-native band and never fetches.
        let austria = WeatherResponse {
            weather: Vec::new(),
            fallback: false,
            days4_10_open_meteo: false,
            daily: Vec::new(),
            hourly_open_meteo: false,
            confidence: vec![crate::confidence::ConfidencePoint {
                timestamp: "2026-12-13T14:00:00+01:00".to_string(),
                p10: -6.1,
                p90: -4.2,
            }],
            confidence_open_meteo: false,
        };
        let out = with_confidence(Ok(austria), 48.21, 16.37, false).unwrap();
        assert!(out.confidence.is_empty());
        assert!(!out.confidence_open_meteo);
    }
}
