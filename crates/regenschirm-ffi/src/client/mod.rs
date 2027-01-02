//! The FFI client object and its internal state.
//!
//! `RegenschirmClient` is the single exported stateful UniFFI object. Its
//! `Mutex<ClientState>` is never held across HTTP or disk-cache I/O: fetch
//! methods read what they need under `with_state`, run the blocking request
//! unlocked, then re-acquire the lock and apply the result only if the location
//! generation (and for forecasts the settings generation) still matches.
//! Language selection is per client and applied to the current thread through
//! core's scoped `with_lang`, so concurrent workers cannot change each other's
//! output.

use crate::helpers::{
    CachedBundle, alerts_for_notification_check, check_saved_places,
    check_saved_places_with, combine_active_alert_ids, effective_units, epoch_of, err, floor5,
    load_bundle, next48_records, now_epoch, resolved_lang, tone_hex,
};
use crate::settings::FfiAppSettings;
use crate::types::*;
use chrono::{DateTime, Datelike, FixedOffset, Timelike, Utc};
use regenschirm_core::air::{AqiLevel, AirResponse};
use regenschirm_core::avalanche::{self, AvalancheReport};
use regenschirm_core::alerts::{self, visible_alerts};
use regenschirm_core::api::{self, AlertsResponse, CurrentResponse, RadarResponse, WeatherResponse};
use regenschirm_core::cache::Cache;
use regenschirm_core::daily;
use regenschirm_core::fire_danger::{self, FireDangerReport};
use regenschirm_core::flood::FloodReport;
use regenschirm_core::history::{self, YearChoice};
use regenschirm_core::i18n::{Lang, tr, tr_lang, tr_fmt};
use regenschirm_core::location::{self, Place, SavedLocation};
use regenschirm_core::notifications;
use regenschirm_core::pollen::{PollenKind, PollenReport};
use regenschirm_core::pressure::{self, Analysis, Influence};
use regenschirm_core::radar::{self, Nowcast, RadarFrameData, RadarFrames};
use regenschirm_core::report::{self, DwdReport};
use regenschirm_core::settings::{AppSettings, radar_request_for};
use regenschirm_core::storms::{self, StormData};
use regenschirm_core::sun::{self, SunResponse};
use regenschirm_core::tone::{self, Tone};
use regenschirm_core::ttl;
use regenschirm_core::units::{self, Units};
use regenschirm_core::uv::DwdUvReport;
use regenschirm_core::viewmodel::{self, MetricKind};
use regenschirm_core::warning_map::{self, WarningMap};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

/// Per-client state protected by `RegenschirmClient::state`. Location-scoped
/// responses are replaced on `set_location`; `fetched` holds fetch/backoff stamps
/// for `stale_sources`, while `generation`/`settings_generation` stop slow
/// in-flight requests from applying to a newer location or forecast mode.
pub(crate) struct ClientState {
    pub(crate) cache: Cache,
    pub(crate) lang: Lang,
    pub(crate) settings: AppSettings,
    pub(crate) units: Units,
    pub(crate) lat: Option<f64>,
    pub(crate) lon: Option<f64>,
    pub(crate) place: String,
    pub(crate) place_state: Option<String>,
    pub(crate) place_country: Option<String>,
    /// The place name was resolved (manual city or reverse geocode), so alerts
    /// must not overwrite it.
    pub(crate) place_resolved: bool,
    /// Reverse geocoding (Nominatim) contributed to the place name.
    pub(crate) used_nominatim: bool,
    pub(crate) automatic: bool,
    pub(crate) tz: String,
    pub(crate) current: Option<CurrentResponse>,
    /// When the served current data was really fetched/loaded (unlike
    /// `fetched["current"]`, a failed fetch's retry backoff never touches it).
    pub(crate) current_saved: Option<i64>,
    pub(crate) weather: Option<WeatherResponse>,
    pub(crate) alerts: Option<AlertsResponse>,
    /// When the shown alerts were last fetched successfully (not touched by a
    /// failed refresh's retry backoff).
    pub(crate) alerts_saved: Option<i64>,
    /// The last alert refresh failed; `alerts` may still hold the previous answer.
    pub(crate) alerts_failed: bool,
    pub(crate) radar: Option<RadarResponse>,
    pub(crate) storms: Option<StormData>,
    /// When the shown storm data was last fetched successfully; a failed
    /// refresh drops it once it is older than 20 minutes.
    pub(crate) storms_saved: Option<i64>,
    pub(crate) warning_map: Option<WarningMap>,
    pub(crate) air: Option<AirResponse>,
    pub(crate) uv: Option<Option<DwdUvReport>>,
    pub(crate) sun: Option<SunResponse>,
    pub(crate) pressure: Option<Analysis>,
    pub(crate) pollen: Option<Option<PollenReport>>,
    pub(crate) biowetter: Option<Option<regenschirm_core::biowetter::BiowetterReport>>,
    pub(crate) fire_danger: Option<Option<FireDangerReport>>,
    pub(crate) flood: Option<Option<FloodReport>>,
    pub(crate) avalanche: Option<Option<AvalancheReport>>,
    pub(crate) report: Option<Option<DwdReport>>,
    pub(crate) aurora: Option<regenschirm_core::aurora::AuroraReport>,
    pub(crate) climate: Option<regenschirm_core::climate::Normals>,
    pub(crate) report_state: Option<String>,
    pub(crate) rain_samples: Option<Vec<(DateTime<FixedOffset>, i16)>>,
    pub(crate) radar_frames_state: Option<RadarFrames>,
    pub(crate) rain_nowcast_value: Option<Nowcast>,
    pub(crate) last_ip: Option<(f64, f64)>,
    pub(crate) used_ip: bool,
    pub(crate) fetched: HashMap<&'static str, i64>,
    /// Bumped on every location change. A result only applies if it is unchanged.
    pub(crate) generation: u64,
    /// Bumped by settings switches that alter what the forecast returns
    /// (horizon, confidence); radar checks its coverage directly.
    pub(crate) settings_generation: u64,
}

/// True when a cached report region still matches the active warning state.
/// Only DWD reports use the German state-region table; other providers have
/// their own region codes (e.g. LU, CZ) and are accepted as-is.
fn report_region_matches(state: Option<&str>, lat: f64, lon: f64, region: &str) -> bool {
    if regenschirm_core::provider::resolve(lat, lon)
        != regenschirm_core::provider::ProviderId::Dwd
    {
        return true;
    }
    report::region_for(state, lat, lon).is_none_or(|expected| expected == region)
}

impl ClientState {
    fn report_region_refetch(&self, lat: f64, lon: f64, next_state: Option<&str>) -> bool {
        if regenschirm_core::provider::resolve(lat, lon)
            != regenschirm_core::provider::ProviderId::Dwd
        {
            return false;
        }
        let prev_region = report::region_for(self.report_state.as_deref(), lat, lon);
        let next_region = report::region_for(next_state, lat, lon);
        let loaded_region = self.report.as_ref().and_then(|o| o.as_ref()).map(|r| r.region.as_str());
        next_region.is_some()
            && (next_region != prev_region || loaded_region.is_some_and(|r| Some(r) != next_region))
    }

    fn loc(&self) -> Result<(f64, f64, String), FfiError> {
        let (Some(lat), Some(lon)) = (self.lat, self.lon) else {
            return Err(err("no location set".into()));
        };
        let tz = if self.tz.is_empty() { "Etc/UTC".to_string() } else { self.tz.clone() };
        Ok((lat, lon, tz))
    }

    fn still_at(&self, lat: f64, lon: f64) -> bool {
        self.lat == Some(lat) && self.lon == Some(lon)
    }

    /// Guard for applying async results: coordinates and location generation
    /// must match what the fetch captured. Forecast-affecting settings are
    /// checked separately via `settings_generation`.
    pub(crate) fn still_at_gen(&self, lat: f64, lon: f64, generation: u64) -> bool {
        self.still_at(lat, lon) && self.generation == generation
    }

    fn mark_at(&mut self, key: &'static str, epoch: i64) {
        self.fetched.insert(key, epoch);
    }

    pub(crate) fn mark(&mut self, key: &'static str) {
        self.mark_at(key, now_epoch());
    }

    /// A failed storm refresh may keep older data for 20 minutes like desktop.
    fn expire_stale_storms(&mut self, now: i64) {
        let stale = self
            .storms_saved
            .is_none_or(|saved| now.saturating_sub(saved) > 20 * 60);
        if stale {
            self.storms = None;
            self.storms_saved = None;
        }
    }

    /// Push a failed fetch just inside its TTL so it retries after the short
    /// backoff instead of hammering an unavailable provider on every resume.
    pub(crate) fn mark_retry(&mut self, key: &'static str, ttl_secs: u64) {
        let epoch = ttl::retry_after(ttl_secs).map(epoch_of).unwrap_or_else(now_epoch);
        self.fetched.insert(key, epoch);
    }

    fn lang_code(&self) -> &'static str {
        self.lang.code()
    }

    /// Fill slots not yet populated in memory from the disk bundle and stamp them
    /// with their original save time so staleness survives restarts. Existing
    /// in-memory data always wins over disk entries.
    fn apply_cached(&mut self, bundle: CachedBundle) {
        macro_rules! apply {
            ($name:literal, $field:ident, $value:expr, $saved:expr) => {
                if self.$field.is_none() {
                    self.$field = Some($value);
                    self.mark_at($name, $saved);
                }
            };
        }
        if let Some((value, saved)) = bundle.current {
            apply!("current", current, value, saved);
            self.current_saved = Some(saved);
        }
        if let Some((value, saved)) = bundle.weather {
            apply!("weather", weather, value, saved);
        }
        if let Some((value, saved)) = bundle.alerts {
            // Offline fallback: the cached DWD area name can stand in until the
            // reverse geocoder resolves the main place name.
            if self.automatic && self.place.is_empty()
                && let Some(place) = ttl::place_from_alerts(true, &value) {
                    self.place = location::clean_area_name(&place);
                }
            self.report_state = value.location.as_ref().and_then(|l| l.state.clone());
            if self.alerts.is_none() {
                self.alerts = Some(value);
                self.alerts_saved = Some(saved);
                self.alerts_failed = false;
                self.mark_at("alerts", saved);
            }
        }
        if let Some((value, saved)) = bundle.air {
            apply!("air", air, value, saved);
        }
        if let Some((value, saved)) = bundle.sun {
            apply!("sun", sun, value, saved);
        }
        if let Some((value, saved)) = bundle.pressure {
            apply!("pressure", pressure, value, saved);
        }
        if let Some((value, saved)) = bundle.uv {
            apply!("uv", uv, value, saved);
        }
        if let Some((value, saved)) = bundle.pollen {
            apply!("pollen", pollen, value, saved);
        }
        if let Some((value, saved)) = bundle.biowetter {
            apply!("biowetter", biowetter, value, saved);
        }
        if let Some((value, saved)) = bundle.fire_danger {
            apply!("fire_danger", fire_danger, value, saved);
        }
        if let Some((value, saved)) = bundle.flood {
            apply!("flood", flood, value, saved);
        }
        if let Some((value, saved)) = bundle.avalanche {
            apply!("avalanche", avalanche, value, saved);
        }
        if let Some((value, saved)) = bundle.report {
            let loadable = match (value.as_ref(), self.lat.zip(self.lon)) {
                (Some(cached), Some((lat, lon))) => {
                    report_region_matches(self.report_state.as_deref(), lat, lon, &cached.region)
                }
                _ => true,
            };
            if loadable {
                apply!("report", report, value, saved);
            }
        }
        if let Some((value, saved)) = bundle.aurora {
            apply!("aurora", aurora, value, saved);
        }
        if let Some(place) = bundle.place
            && self.automatic {
                self.place = place.city;
                self.place_state = place.state;
                self.place_country = place.country;
                self.place_resolved = true;
                self.used_nominatim = true;
            }
    }
}

/// Exported UniFFI object holding one client's state. All methods are
/// synchronous/blocking; I/O happens unlocked and state is read/written via
/// `with_state`. `clock_12h` is atomic so `format_clock` never blocks on the
/// mutex during rendering.
#[derive(uniffi::Object)]
pub struct RegenschirmClient {
    pub(crate) state: Mutex<ClientState>,
    clock_12h: AtomicBool,
    lang: std::sync::atomic::AtomicU8,
}

impl RegenschirmClient {
    pub(crate) fn with_state<R>(&self, f: impl FnOnce(&mut ClientState) -> R) -> R {
        // Recover from a poisoned mutex: one panic must not brick the client.
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let lang = guard.lang;
        regenschirm_core::i18n::with_lang(lang, || f(&mut guard))
    }
    pub(crate) fn current_lang(&self) -> Lang {
        Lang::from_u8(self.lang.load(Ordering::Relaxed))
    }
    pub(crate) fn with_client_lang<R>(&self, f: impl FnOnce() -> R) -> R {
        regenschirm_core::i18n::with_lang(self.current_lang(), f)
    }
    pub(crate) fn loc(&self) -> Result<(f64, f64, String), FfiError> {
        self.with_state(|s| s.loc())
    }
    pub(crate) fn loc_gen(&self) -> Result<(f64, f64, String, u64), FfiError> {
        self.with_state(|s| {
            let (lat, lon, tz) = s.loc()?;
            Ok((lat, lon, tz, s.generation))
        })
    }

    fn mark_failed(&self, lat: f64, lon: f64, generation: u64, key: &'static str, ttl_secs: u64) {
        self.with_state(|s| {
            if s.still_at_gen(lat, lon, generation) {
                s.mark_retry(key, ttl_secs);
            }
        });
    }

    fn mark_storms_failed(&self, lat: f64, lon: f64, generation: u64) {
        self.with_state(|s| {
            if s.still_at_gen(lat, lon, generation) {
                s.mark_retry("storms", ttl::STORMS_TTL_SECS);
                s.expire_stale_storms(now_epoch());
            }
        });
    }

    /// Store a fetched value under the lock and save it to disk outside it.
    /// `valid` re-checks generation-sensitive preconditions under the lock; on
    /// failure the retry backoff stamp is recorded only if the request still
    /// belongs to the current location/generation.
    #[allow(clippy::too_many_arguments)]
    fn finish_cached<T>(
        &self,
        lat: f64,
        lon: f64,
        generation: u64,
        valid: impl FnOnce(&ClientState) -> bool,
        key: &'static str,
        ttl_secs: u64,
        result: Result<T, String>,
        apply: impl FnOnce(&mut ClientState, &T),
        save: impl FnOnce(&T),
    ) -> Result<(), FfiError> {
        let value = match result {
            Ok(value) => value,
            Err(e) => {
                self.mark_failed(lat, lon, generation, key, ttl_secs);
                return Err(err(e));
            }
        };
        let keep = self.with_state(|s| {
            if s.still_at_gen(lat, lon, generation) && valid(s) {
                apply(s, &value);
                s.mark(key);
                true
            } else {
                false
            }
        });
        if keep {
            save(&value);
        }
        Ok(())
    }

    fn finish_report(
        &self,
        lat: f64,
        lon: f64,
        generation: u64,
        state_name: Option<&str>,
        result: Result<Option<DwdReport>, String>,
    ) -> Result<(), FfiError> {
        let is_dwd = regenschirm_core::provider::resolve(lat, lon)
            == regenschirm_core::provider::ProviderId::Dwd;
        let requested_region = is_dwd
            .then(|| report::region_for(state_name, lat, lon))
            .flatten()
            .map(str::to_string);
        let cache = self.with_state(|s| s.cache.clone());
        self.finish_cached(
            lat, lon, generation,
            |s| !is_dwd
                || report::region_for(s.report_state.as_deref(), lat, lon)
                    == requested_region.as_deref(),
            "report", ttl::REPORT_TTL_SECS, result,
            |s, resp| s.report = Some(resp.clone()),
            |resp| cache.save("report", lat, lon, resp),
        )
    }
}

#[uniffi::export]
impl RegenschirmClient {
    /// Create a client rooted at `cache_dir`. In-memory state starts empty; the
    /// disk cache is shared with other clients/workers using the same directory.
    #[uniffi::constructor]
    pub fn new(cache_dir: String) -> Arc<Self> {
        let cache = Cache::new(PathBuf::from(cache_dir));
        // Prune once per process: background workers and every widget build a
        // client, and a full cache scan on each of them is wasted work.
        static CACHE_PRUNED: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        if !CACHE_PRUNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            let prune_cache = cache.clone();
            std::thread::spawn(move || prune_cache.prune());
        }
        Arc::new(Self {
            state: Mutex::new(ClientState {
                cache,
                lang: Lang::En,
                settings: AppSettings::default(),
                units: effective_units(&AppSettings::default(), "en", false),
                lat: None, lon: None, place: String::new(),
                place_state: None, place_country: None,
                place_resolved: true, used_nominatim: false,
                automatic: true, tz: String::new(),
                current: None, current_saved: None, weather: None, alerts: None, radar: None, storms: None,
                storms_saved: None,
                alerts_saved: None, alerts_failed: false,
                warning_map: None, air: None, uv: None, sun: None, pressure: None,
                pollen: None, biowetter: None, fire_danger: None, flood: None,
                avalanche: None, report: None,
                aurora: None, climate: None,
                report_state: None, rain_samples: None,
                radar_frames_state: None, rain_nowcast_value: None,
                last_ip: None, used_ip: false,
                fetched: HashMap::new(),
                generation: 0,
                settings_generation: 0,
            }),
            clock_12h: AtomicBool::new(false),
            lang: std::sync::atomic::AtomicU8::new(Lang::En as u8),
        })
    }

    /// Replace in-memory settings and derived units (Android DataStore owns
    /// persistence). Also updates this client's language. A language or
    /// decimal-separator change invalidates an automatic place name;
    /// horizon/confidence changes bump `settings_generation` and clear the
    /// `weather` fetch stamp (marking it stale while keeping `s.weather` visible
    /// until refreshed).
    pub fn update_settings(&self, settings: FfiAppSettings, system_language: String, clock_12h: bool) {
        let settings: AppSettings = settings.into();
        self.clock_12h.store(clock_12h, Ordering::Relaxed);
        let new_units = effective_units(&settings, &system_language, clock_12h);
        let new_lang = resolved_lang(&settings, &system_language);
        self.with_state(|s| {
            let lang_changed = s.lang != new_lang;
            s.lang = new_lang;
            self.lang.store(new_lang as u8, Ordering::Relaxed);
            let horizon_changed = s.settings.horizon_extend != settings.horizon_extend;
            let confidence_changed = s.settings.confidence_band != settings.confidence_band;
            // A language switch changes the localized place name (e.g. München/Munich).
            if s.automatic && (lang_changed || s.units.comma != new_units.comma) {
                s.place_resolved = false;
                s.fetched.remove("place");
            }
            s.units = new_units;
            s.settings = settings;
            // In-flight forecast fetches captured the old settings: drop their
            // results. Location-scoped fetches stay valid; radar checks its
            // coverage itself.
            if horizon_changed || confidence_changed {
                s.settings_generation += 1;
            }
            // The next refresh must follow the switch instead of serving the
            // cached forecast for up to a full weather TTL.
            if horizon_changed || confidence_changed {
                s.fetched.remove("weather");
            }
        });
    }

    /// Set the active coordinates and return a snapshot immediately, warmed from
    /// the disk cache for this place (no network). Bumps the generation before
    /// loading the disk cache unlocked; once loaded (if the generation still
    /// matches), clears previous location-scoped responses and applies the
    /// bundle. Invalid coordinates clear the active location instead.
    pub fn set_location(&self, lat: f64, lon: f64, place: String, automatic: bool, tz: String) -> FfiDashboardSnapshot {
        if regenschirm_core::location::validate(lat, lon).is_err() {
            return self.with_state(|s| {
                s.generation += 1;
                s.lat = None; s.lon = None; s.place = String::new();
                s.place_state = None; s.place_country = None;
                s.current = None; s.current_saved = None; s.weather = None; s.alerts = None; s.radar = None;
                s.alerts_saved = None; s.alerts_failed = false;
                s.storms = None; s.storms_saved = None; s.warning_map = None; s.air = None; s.uv = None;
                s.sun = None; s.pressure = None; s.pollen = None; s.biowetter = None;
                s.fire_danger = None; s.flood = None; s.avalanche = None;
                s.report = None; s.report_state = None;
                s.aurora = None; s.climate = None;
                s.rain_samples = None;
                s.radar_frames_state = None; s.rain_nowcast_value = None;
                s.fetched.clear();
                s.snapshot_inner()
            });
        }
        // Bump the generation before loading the cache: a call that starts later
        // always wins over an earlier one still loading its bundle.
        let (cache, lang, generation, extend, confidence) = self.with_state(|s| {
            s.generation += 1;
            (
                s.cache.clone(),
                s.lang_code(),
                s.generation,
                s.settings.horizon_extend,
                s.settings.confidence_band,
            )
        });
        // Load disk cache outside the mutex so slow storage never blocks other clients.
        let bundle = self.with_client_lang(|| {
            load_bundle(&cache, lat, lon, lang, automatic, extend, confidence)
        });
        self.with_state(|s| {
            // A newer set_location started while this bundle loaded: never apply
            // the superseded place over it.
            if s.generation != generation {
                return s.snapshot_inner();
            }
            s.lat = Some(lat); s.lon = Some(lon); s.place = place; s.automatic = automatic; s.tz = tz;
            s.place_state = None;
            s.place_country = None;
            // A manual city already carries its own name; automatic places are
            // resolved by reverse geocoding without touching weather providers.
            s.place_resolved = !automatic;
            s.used_nominatim = !automatic;
            // ipwho.is is only a source of the coordinate when this exact fix
            // came from the IP fallback, not from a later GPS update.
            s.used_ip = automatic && s.last_ip.is_some_and(|(la, lo)| {
                (la - lat).abs() < 1e-6 && (lo - lon).abs() < 1e-6
            });
            // Everything below belongs to the previous coordinates: drop it so
            // the new place never shows the old city's radar, warnings or pollen.
            s.current = None; s.current_saved = None; s.weather = None; s.alerts = None; s.radar = None;
            s.alerts_saved = None; s.alerts_failed = false;
            s.storms = None; s.storms_saved = None; s.warning_map = None; s.air = None; s.uv = None;
            s.sun = None; s.pressure = None; s.pollen = None; s.biowetter = None;
            s.fire_danger = None; s.flood = None; s.avalanche = None;
            s.report = None; s.report_state = None;
            s.aurora = None; s.climate = None;
            s.rain_samples = None;
            s.radar_frames_state = None; s.rain_nowcast_value = None;
            s.fetched.clear();
            s.apply_cached(bundle);
            s.snapshot_inner()
        })
    }

    /// Resolve the main place name (and region/country) for the current
    /// automatic location via Nominatim, independent of Bright Sky. No-op for
    /// manual cities, already resolved names, or during failure backoff.
    pub fn resolve_place(&self) -> Result<(), FfiError> {
        let (lat, lon, automatic, resolved, backoff, cache, lang, generation) = self.with_state(|s| {
            let fetched = s.fetched.get("place").and_then(|e| {
                UNIX_EPOCH.checked_add(std::time::Duration::from_secs(*e as u64))
            });
            let backoff = !ttl::is_stale(fetched, ttl::ALERTS_TTL_SECS);
            (
                s.lat, s.lon, s.automatic, s.place_resolved, backoff,
                s.cache.clone(), s.lang_code(), s.generation,
            )
        });
        let (Some(lat), Some(lon)) = (lat, lon) else { return Ok(()) };
        if !automatic || resolved || backoff {
            return Ok(());
        }
        let place = match location::reverse_geocode_cached(&cache, lat, lon, lang) {
            Ok(place) => place,
            Err(e) => {
                self.with_state(|s| {
                    if s.still_at_gen(lat, lon, generation) {
                        s.mark_retry("place", ttl::ALERTS_TTL_SECS);
                    }
                });
                return Err(err(e));
            }
        };
        self.with_state(|s| {
            if s.still_at_gen(lat, lon, generation) && s.automatic {
                s.place = place.city;
                s.place_state = place.state;
                s.place_country = place.country;
                s.place_resolved = true;
                s.used_nominatim = true;
                s.fetched.remove("place");
            }
        });
        Ok(())
    }

    /// Clear provider outage cooldowns (manual refresh).
    pub fn reset_provider_backoff(&self) {
        regenschirm_core::provider::reset_brightsky_backoff();
        regenschirm_core::wind_field::reset_backoff();
    }

    /// Which sources need refetching, judged from fetch/backoff stamps and
    /// per-source TTLs. Fallback (Open-Meteo) current/weather expire sooner;
    /// failed fetches carry a retry stamp so they back off instead of staying
    /// stale forever.
    pub fn stale_sources(&self) -> FfiStaleFlags {
        self.with_state(|s| {
            let stale = |key: &'static str, ttl_secs: u64| {
                let fetched = s.fetched.get(key).and_then(|e| {
                    UNIX_EPOCH.checked_add(std::time::Duration::from_secs(*e as u64))
                });
                ttl::is_stale(fetched, ttl_secs)
            };
            let current_ttl = if s.current.as_ref().is_some_and(|c| c.fallback) {
                ttl::FALLBACK_TTL_SECS
            } else {
                ttl::CURRENT_TTL_SECS
            };
            let weather_ttl = if s.weather.as_ref().is_some_and(|w| w.fallback) {
                ttl::FALLBACK_TTL_SECS
            } else {
                ttl::WEATHER_TTL_SECS
            };
            let sun_fetched = s.fetched.get("sun").and_then(|e| {
                UNIX_EPOCH.checked_add(std::time::Duration::from_secs(*e as u64))
            });
            FfiStaleFlags {
                current: stale("current", current_ttl),
                weather: stale("weather", weather_ttl),
                alerts: stale("alerts", ttl::ALERTS_TTL_SECS),
                radar: stale("radar", ttl::RADAR_TTL_SECS),
                storms: stale("storms", ttl::STORMS_TTL_SECS),
                warning_map: stale("warning_map", ttl::WARNING_MAP_TTL_SECS),
                air: stale("air", ttl::AIR_TTL_SECS),
                uv: stale("uv", ttl::UV_TTL_SECS),
                sun: ttl::is_stale(sun_fetched, ttl::SUN_TTL_SECS) || ttl::sun_stale(sun_fetched, chrono::Local::now()),
                pressure: stale("pressure", ttl::PRESSURE_TTL_SECS),
                pollen: stale("pollen", ttl::POLLEN_TTL_SECS),
                biowetter: stale("biowetter", ttl::BIOWETTER_TTL_SECS),
                fire_danger: stale("fire_danger", ttl::FIRE_DANGER_TTL_SECS),
                flood: stale("flood", ttl::FLOOD_TTL_SECS),
                report: stale("report", ttl::REPORT_TTL_SECS),
                aurora: stale("aurora", ttl::AURORA_TTL_SECS),
                climate: stale("climate", ttl::CLIMATE_TTL_SECS),
                avalanche: stale("avalanche", ttl::AVALANCHE_TTL_SECS),
            }
        })
    }
}

mod fetch;
mod map;
mod snapshot;
#[cfg(test)]
pub(crate) use snapshot::check_notifications_inner;

#[cfg(test)]
mod tests;
