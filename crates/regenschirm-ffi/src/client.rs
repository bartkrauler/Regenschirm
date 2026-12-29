//! The FFI client object and its internal state.
//!
//! `RegenschirmClient` is the single exported stateful UniFFI object. Its
//! `Mutex<ClientState>` is never held across HTTP or disk-cache I/O: fetch
//! methods read what they need under `with_state`, run the blocking request
//! unlocked, then re-acquire the lock and apply the result only if the location
//! generation (and for forecasts the settings generation) still matches.
//! Language selection is process-global in core; settings updates apply it via
//! `apply_lang`.

use crate::helpers::{
    CachedBundle, alerts_for_notification_check, apply_lang, check_saved_places,
    check_saved_places_with, combine_active_alert_ids, effective_units, epoch_of, err, floor5,
    load_bundle, next48_records, now_epoch, tone_hex,
};
use crate::settings::FfiAppSettings;
use crate::types::*;
use chrono::{DateTime, Datelike, FixedOffset, Timelike, Utc};
use regenschirm_core::air::{AqiLevel, AirResponse};
use regenschirm_core::alerts::{self, visible_alerts};
use regenschirm_core::api::{self, AlertsResponse, CurrentResponse, RadarResponse, WeatherResponse};
use regenschirm_core::cache::Cache;
use regenschirm_core::daily;
use regenschirm_core::fire_danger::{self, FireDangerReport};
use regenschirm_core::flood::FloodReport;
use regenschirm_core::history::{self, YearChoice};
use regenschirm_core::i18n::{tr, tr_fmt};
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

fn translated_legend_to_ffi(
    legend: &regenschirm_core::map_layers::MapLayerLegend,
    decimal_comma: bool,
) -> FfiMapLayerLegend {
    FfiMapLayerLegend {
        style: legend.style.into(),
        unit: legend.unit.to_string(),
        period: tr(legend.period_key),
        description: tr(legend.description_key),
        stops: legend
            .stops
            .iter()
            .map(|stop| FfiLegendStop {
                color_hex: stop.color_hex.to_string(),
                label: tr(&regenschirm_core::map_layers::legend_label(
                    stop.label,
                    decimal_comma,
                )),
            })
            .collect(),
    }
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
        regenschirm_core::i18n::lang().code()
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

    /// Calendar day at the forecast place: the date (in its own offset) of the
    /// newest forecast record at/before now, else of the oldest record (a
    /// provider whose first step lies in the future). Daily-only answers use
    /// their provider-supplied rows instead of requiring hourly records.
    fn place_today(&self) -> Option<chrono::NaiveDate> {
        let w = self.weather.as_ref()?;
        let now = Utc::now();
        let parsed = |r: &api::WeatherRecord| api::parse_ts(&r.timestamp);
        if let Some(ts) = w.weather.iter()
            .filter_map(parsed)
            .filter(|ts| ts.with_timezone(&Utc) <= now)
            .max_by_key(|ts| ts.with_timezone(&Utc))
            .or_else(|| w.weather.iter().filter_map(parsed).min_by_key(|ts| ts.with_timezone(&Utc)))
        {
            return Some(ts.date_naive());
        }
        let (lat, lon) = (self.lat?, self.lon?);
        let today = regenschirm_core::provider::local_date(lat, lon, now);
        let dates = || w.daily.iter()
            .filter_map(|d| chrono::NaiveDate::parse_from_str(&d.date, "%Y-%m-%d").ok());
        dates().filter(|d| *d <= today).max().or_else(|| dates().min())
    }

    pub(crate) fn today_range(&self) -> (Option<f64>, Option<f64>) {
        let Some(w) = &self.weather else { return (None, None) };
        let Some(today) = self.place_today() else { return (None, None) };
        match daily::days_for(w).into_iter().find(|d| d.date == today) {
            Some(d) => (d.tmin, d.tmax),
            None => (None, None),
        }
    }

    fn rain_nowcast(&self) -> Option<Nowcast> {
        if let Some(nc) = self.rain_nowcast_value {
            return Some(nc);
        }
        self.rain_samples
            .as_ref()
            .and_then(|samples| radar::nowcast_from_samples(samples.clone(), Utc::now()))
    }

    fn storm_nowcast(&self) -> Option<regenschirm_core::storms::StormNowcast> {
        let (lat, lon) = (self.lat?, self.lon?);
        let offset = *chrono::Local::now().offset();
        self.storms.as_ref().and_then(|d| d.nowcast(lat, lon, Utc::now(), offset))
    }

    /// (value, raw, tone class) for one tile kind; `None` value = tile absent.
    fn tile_value(&self, kind: MetricKind) -> (Option<String>, Option<f64>, Option<String>) {
        let u = &self.units;
        let cur = self.current.as_ref().map(|c| &c.weather);
        match kind {
            MetricKind::Wind => cur.and_then(|w| w.wind_speed_10).map(|v| {
                let text = match cur.and_then(|w| w.wind_direction_10) {
                    Some(d) => format!("{} {}", units::direction(d), u.wind(v)),
                    None => u.wind(v),
                };
                (text, Some(v), tone::wind(v).map(str::to_string))
            }),
            MetricKind::Humidity => cur.and_then(|w| w.relative_humidity).map(|v| (u.percent(v), Some(v), tone::humidity(v).map(str::to_string))),
            MetricKind::Pressure => cur.and_then(|w| w.pressure_msl).map(|v| {
                let t = match self.pressure.as_ref().map(|p| p.influence) {
                    Some(Influence::High) => Some(tone::BLUE),
                    Some(Influence::Low) => Some(tone::RED),
                    _ => None,
                };
                (u.pressure(v), Some(v), t.map(str::to_string))
            }),
            MetricKind::Visibility => cur.and_then(|w| w.visibility).map(|v| (u.visibility(v), Some(v), tone::visibility(v).map(str::to_string))),
            MetricKind::CloudCover => cur.and_then(|w| w.cloud_cover)
                .map(|v| (u.percent(v), Some(v), tone::cloud_cover(v))),
            MetricKind::Precipitation => cur.and_then(|w| w.precipitation_60).map(|v| (u.precip(v), Some(v), tone::precipitation(v).map(str::to_string))),
            MetricKind::Sunshine => cur.and_then(|w| w.sunshine_60).map(|v| (u.minutes(v), Some(v), tone::sunshine(v).map(str::to_string))),
            MetricKind::Sun => self.sun.as_ref()
                .filter(|s| s.sunrise.is_some() || s.sunset.is_some())
                .map(|s| {
                    let clock = |ts: &Option<String>| {
                        ts.as_deref().and_then(api::parse_ts).map(|t| u.clock(&t))
                    };
                    let sr = clock(&s.sunrise);
                    let ss = clock(&s.sunset);
                    let value = match (&sr, &ss) {
                        (Some(a), Some(b)) => format!("↑ {a} · ↓ {b}"),
                        (Some(a), None) => format!("↑ {a}"),
                        (None, Some(b)) => format!("↓ {b}"),
                        (None, None) => "–".into(),
                    };
                    (value, s.day_length.map(|d| d as f64), Some(tone::sun(sun::is_daytime(s, Utc::now())).to_string()))
                }),
            MetricKind::AirQuality => self.air.as_ref().and_then(|a| a.current.european_aqi).map(|v| {
                let level = AqiLevel::from_aqi(v);
                (format!("{} · {}", u.number(v, 0), tr(level.key())), Some(v), Some(tone::aqi(level).to_string()))
            }),
            MetricKind::UvIndex => {
                let today = self.place_today().unwrap_or_else(|| chrono::Local::now().date_naive());
                let dwd_peak = self.uv.as_ref().and_then(|o| o.as_ref())
                    .and_then(|r| r.for_date(today)).map(|(t, _, _)| t);
                let om_peak = self.air.as_ref().and_then(|a| a.today_uv_peak())
                    .map(|(v, _)| v.round().clamp(0.0, 20.0) as u8);
                let peak = dwd_peak.or(om_peak);
                if let Some(v) = self.air.as_ref().and_then(|a| a.current.uv_index).map(|v| v.round()) {
                    let lvl = regenschirm_core::air::UvLevel::from_index(v);
                    Some((format!("{} · {}", u.number(v, 0), tr(lvl.key())), Some(v), Some(tone::uv(lvl).to_string())))
                } else {
                    peak.map(|p| {
                        let v = p as f64;
                        let lvl = regenschirm_core::air::UvLevel::from_index(v);
                        (format!("{} {} · {}", tr("Max"), p, tr(lvl.key())), Some(v), Some(tone::uv(lvl).to_string()))
                    })
                }
            }
            MetricKind::Moon => self.sun.as_ref()
                .filter(|s| s.moon_phase.is_some() || s.moon_illumination.is_some())
                .map(|s| {
                    let phase = s.moon_phase.as_deref().unwrap_or("");
                    let label = match phase {
                        "Full Moon" => tr("Full moon"),
                        "New Moon" => tr("New moon"),
                        "Waxing Crescent" | "Waning Crescent" => tr("Crescent"),
                        "First Quarter" | "Last Quarter" => tr("Quarter"),
                        "Waxing Gibbous" | "Waning Gibbous" => tr("Gibbous"),
                        _ => tr("Unknown"),
                    };
                    (label, s.moon_illumination, None)
                }),
            MetricKind::Pollen => {
                let selected = PollenKind::from_keys(&self.settings.pollen_filter);
                self.pollen.as_ref().and_then(|o| o.as_ref()).map(|r| {
                    match r.highest_today_filtered(&selected) {
                        Some((kind, level)) => (
                            format!("{} · {}", kind.label(), level.label()),
                            Some(level as i32 as f64),
                            tone::pollen(level).map(str::to_string),
                        ),
                        None if r.has_today_data_filtered(&selected) => (tr("No load"), None, None),
                        None => (tr("No data"), None, None),
                    }
                })
            }
            MetricKind::Biowetter => {
                let now = chrono::Local::now();
                self.biowetter.as_ref().and_then(|o| o.as_ref())
                    .and_then(|r| r.highest_for(now.date_naive(), now.hour()))
                    .map(|(e, level)| (
                        format!(
                            "{} · {}",
                            regenschirm_core::biowetter::tile_effect_name(&e.name),
                            level.label(),
                        ),
                        Some(level as i32 as f64),
                        tone::biowetter(level).map(str::to_string),
                    ))
            }
            MetricKind::FireDanger => {
                let today = chrono::Local::now().date_naive();
                self.fire_danger.as_ref().and_then(|o| o.as_ref())
                    .and_then(|r| r.peak_today(today)).filter(|l| *l >= 3)
                    .map(|v| (format!("{} · {}", v, fire_danger::level_label(v)), Some(v as f64), tone::fire_danger(v).map(str::to_string)))
            }
            MetricKind::Flood => self.flood.as_ref().and_then(|o| o.as_ref())
                .map(|r| (r.format_level(u), Some(r.level), None)),
            MetricKind::Aurora => self.aurora.as_ref().filter(|r| r.relevant())
                .map(|r| (u.percent(r.score as f64), Some(r.score as f64),
                    tone::aurora(r.score).map(str::to_string))),
        }.map(|(v, r, t)| (Some(v), r, t)).unwrap_or((None, None, None))
    }

    /// Secondary line under a tile value, mirroring the Linux bento cards.
    fn tile_sub(&self, kind: MetricKind) -> Option<String> {
        let u = &self.units;
        let cur = self.current.as_ref().map(|c| &c.weather);
        match kind {
            MetricKind::Wind => cur.and_then(|w| w.wind_gust_speed_10)
                .map(|g| format!("{} {}", tr("Gusts"), u.wind(g))),
            MetricKind::Humidity => cur.and_then(|w| w.dew_point)
                .map(|d| format!("{} {}", tr("Dew point"), u.temperature(d))),
            MetricKind::Pressure => self.pressure.as_ref().and_then(|p| {
                let infl = match p.influence {
                    Influence::High => Some(tr("High pressure")),
                    Influence::Low => Some(tr("Low pressure")),
                    Influence::Neutral => None,
                };
                let trend = match p.trend {
                    pressure::Trend::Rising => Some("↗"),
                    pressure::Trend::Falling => Some("↘"),
                    pressure::Trend::Steady => Some("→"),
                    pressure::Trend::Unknown => None,
                };
                match (infl, trend) {
                    (Some(a), Some(arrow)) => Some(format!("{a} {arrow}")),
                    (Some(a), None) => Some(a),
                    (None, Some(arrow)) => {
                        let label = match p.trend {
                            pressure::Trend::Rising => tr("Rising"),
                            pressure::Trend::Falling => tr("Falling"),
                            pressure::Trend::Steady => tr("Steady"),
                            pressure::Trend::Unknown => String::new(),
                        };
                        Some(format!("{label} {arrow}"))
                    }
                    (None, None) => None,
                }
            }),
            MetricKind::UvIndex => {
                let today = self.place_today().unwrap_or_else(|| chrono::Local::now().date_naive());
                let om_peak = self.air.as_ref().and_then(|a| a.today_uv_peak());
                let peak_time = om_peak.as_ref().map(|(_, t)| units::format_hhmm(t, u.clock_12h));
                let peak_val = self.uv.as_ref().and_then(|o| o.as_ref())
                    .and_then(|r| r.for_date(today)).map(|(t, _, _)| t)
                    .or_else(|| om_peak.as_ref().map(|(v, _)| v.round().clamp(0.0, 20.0) as u8));
                let cur_uv = self.air.as_ref().and_then(|a| a.current.uv_index).map(|v| v.round());
                match (cur_uv, peak_val, peak_time) {
                    (Some(v), Some(p), Some(t)) if (p as f64) > v && p >= 1 =>
                        Some(format!("{} {} ({})", tr("Max"), p, t)),
                    (Some(v), Some(p), None) if (p as f64) > v && p >= 1 =>
                        Some(format!("{} {}", tr("Max"), p)),
                    (None, Some(p), Some(t)) if p >= 1 => Some(t),
                    _ => None,
                }
            }
            MetricKind::Precipitation => cur.and_then(|w| w.precipitation_60)
                .map(regenschirm_core::viewmodel::precipitation_label),
            MetricKind::Sunshine => cur.and_then(|w| w.sunshine_60)
                .map(regenschirm_core::viewmodel::sunshine_label),
            MetricKind::Visibility => cur.and_then(|w| w.visibility)
                .map(regenschirm_core::viewmodel::visibility_label),
            MetricKind::CloudCover => cur.and_then(|w| w.cloud_cover)
                .map(regenschirm_core::viewmodel::cloud_cover_label),
            MetricKind::Sun => self.sun.as_ref().and_then(|s| s.day_length).map(units::duration),
            MetricKind::Moon => self.sun.as_ref().map(|s| {
                let phase = s.moon_phase.as_deref().unwrap_or("");
                let arrow = if phase.is_empty() || phase == "Full Moon" || phase == "New Moon" {
                    ""
                } else if sun::is_waxing(phase) {
                    " ↑"
                } else {
                    " ↓"
                };
                match s.moon_illumination {
                    Some(v) => format!("{} %{}", u.number(v, 1), arrow),
                    None => "–".into(),
                }
            }),
            MetricKind::FireDanger => {
                let today = chrono::Local::now().date_naive();
                self.fire_danger.as_ref().and_then(|o| o.as_ref())
                    .filter(|r| r.grassland_leads_today(today))
                    .map(|_| tr("Grassland (GLFI)"))
            },
            MetricKind::Aurora => self.aurora.as_ref().filter(|r| r.relevant()).and_then(|r| {
                r.kp_now
                    .map(|k| format!("Kp {:.1}", k))
                    .or_else(|| r.probability.map(|p| u.percent(p)))
            }),
            _ => None,
        }
    }

    fn tiles(&self) -> Vec<FfiMetricTile> {
        MetricKind::ALL.iter().filter(|k| !self.settings.hidden_tiles.contains(&k.as_key().to_string()))
            .filter_map(|&kind| {
                let (value, raw, class) = self.tile_value(kind);
                value.map(|v| {
                    let (tone_hex, tone_alpha) = if kind == MetricKind::CloudCover {
                        (raw.map(tone::cloud_tint_hex), Some(0.18f32))
                    } else {
                        let tone = class.as_deref().and_then(Tone::from_class);
                        (tone.map(|t| t.hex_color().to_string()), tone.map(|t| t.tint_alpha()))
                    };
                    FfiMetricTile {
                        kind: kind.into(), title: kind.title(), value: v,
                        sub: self.tile_sub(kind), raw,
                        tone_hex, tone_alpha,
                    }
                })
            }).collect()
    }

    fn snapshot_inner(&self) -> FfiDashboardSnapshot {
        let u = &self.units;
        let cur = self.current.as_ref();
        let w = cur.map(|c| &c.weather);
        let (tmin, tmax) = self.today_range();
        let rain = self.rain_nowcast();
        let storm = self.storm_nowcast();
        let de = regenschirm_core::i18n::lang().is_german();
        let now_utc = Utc::now();
        let has_active_civil_alert = self
            .alerts
            .as_ref()
            .is_some_and(|resp| alerts::has_active_civil_alert(resp, now_utc));
        let alerts_note = alerts::status_note(
            self.alerts.as_ref(),
            self.alerts_saved.and_then(|epoch| {
                (epoch >= 0)
                    .then(|| {
                        UNIX_EPOCH.checked_add(std::time::Duration::from_secs(epoch as u64))
                    })
                    .flatten()
            }),
            self.alerts_failed,
            u,
        );
        let alerts = self.alerts.as_ref().map(|resp| {
            alerts::grouped_visible_alerts(resp, now_utc, u).into_iter().map(|a| {
                let (r, g, b) = regenschirm_core::alerts::severity_color(a.severity.as_deref());
                let share_text = alerts::format_share_text(&a, u, de);
                FfiAlert {
                    id: a.id, severity: a.severity.clone(), event: a.event(de),
                    headline: a.headline(de), description: a.description(de),
                    instruction: a.instruction(de), onset: a.onset.clone(), expires: a.expires.clone(),
                    color_hex: format!("#{:02x}{:02x}{:02x}", (r * 255.0).round() as u8, (g * 255.0).round() as u8, (b * 255.0).round() as u8),
                    validity: regenschirm_core::alerts::alert_validity_text_at(&a, u, now_utc),
                    source: a.source.into(),
                    source_label: alerts::alert_source_label(&a),
                    is_civil: alerts::is_civil(&a),
                    scope: a.scope.into(),
                    scope_label: alerts::scope_label(a.scope),
                    area_desc: a.area_desc.clone(),
                    sender_name: a.sender_name.clone(),
                    url: a.url.clone(),
                    is_cancel: a.is_cancel,
                    share_text,
                }
            }).collect()
        }).unwrap_or_default();
        let external_advisories = self
            .lat
            .zip(self.lon)
            .map(|(lat, lon)| {
                regenschirm_core::external_advisories::advisories_for(lat, lon, now_utc)
                    .into_iter()
                    .map(FfiExternalAdvisory::from)
                    .collect()
            })
            .unwrap_or_default();
        let now_fixed = chrono::Local::now().fixed_offset();
        let hourly = self.weather.as_ref().map(|resp| {
            let mut by_epoch: HashMap<i64, (f64, f64)> = HashMap::new();
            let mut by_text: HashMap<&str, (f64, f64)> = HashMap::new();
            if self.settings.confidence_band {
                for p in &resp.confidence {
                    by_text.insert(p.timestamp.as_str(), (p.p10, p.p90));
                    if let Some(ts) = api::parse_ts(&p.timestamp) {
                        by_epoch.insert(ts.timestamp(), (p.p10, p.p90));
                    }
                }
            }
            viewmodel::next_48(&resp.weather, now_fixed).iter().map(|r| {
                let band = api::parse_ts(&r.timestamp)
                    .and_then(|ts| by_epoch.get(&ts.timestamp()).copied())
                    .or_else(|| by_text.get(r.timestamp.as_str()).copied());
                FfiHourlyRecord {
                    timestamp: r.timestamp.clone(),
                    time_text: api::parse_ts(&r.timestamp).map(|ts| u.clock(&ts)).unwrap_or_else(|| r.timestamp.clone()),
                    temp_text: r.temperature.map(|t| u.temperature(t)),
                    summary: viewmodel::hour_summary(r, u),
                    temp_c: r.temperature,
                    precip_prob: r.precipitation_probability,
                    humidity: r.relative_humidity, wind_kmh: r.wind_speed, wind_dir: r.wind_direction,
                    gust_kmh: r.wind_gust_speed, icon: r.icon.clone(),
                    solar: r.solar, sunshine_min: r.sunshine,
                    temp_p10_c: band.map(|b| b.0), temp_p90_c: band.map(|b| b.1),
                    wind_text: r.wind_speed.map(|v| u.wind(v)),
                    wind_dir_text: r.wind_direction.map(units::direction),
                }
            }).collect()
        }).unwrap_or_default();
        let precip_chart = viewmodel::precip_chart(
            self.weather.as_ref().map(|resp| resp.weather.as_slice()).unwrap_or(&[]),
            self.rain_samples.as_deref(),
            now_fixed,
            u,
        ).into();
        let daily_rows = self.weather.as_ref().map(|resp| {
            daily::days_for(resp).iter().map(|d| FfiDailyRow {
                date: d.date.to_string(), weekday: viewmodel::weekday_short(d.date.weekday()),
                tmin: d.tmin, tmax: d.tmax, precip_sum: d.precip_sum, prob_max: d.prob_max,
                prob_text: if d.prob_known { u.percent(d.prob_max) } else { "–".into() },
                tmin_text: d.tmin.map(|v| u.temperature(v)),
                tmax_text: d.tmax.map(|v| u.temperature(v)),
                precip_text: if d.precip_known { u.precip(d.precip_sum) } else { "–".into() },
                wind_text: d.wind_max.map(|v| u.wind(v)),
                gust_text: d.gust_max.map(|v| u.wind(v)),
                sunshine_text: d.sunshine_min.map(|m| format!("{} h", u.number(m / 60.0, 1))),
                icon: d.icon.clone(), wind_max: d.wind_max, gust_max: d.gust_max,
                sunshine_min: d.sunshine_min,
                precip_q10: d.precip_q10, precip_q90: d.precip_q90,
                precip_range_text: d
                    .precip_q10
                    .zip(d.precip_q90)
                    .filter(|(_, hi)| *hi > 0.0)
                    .map(|(lo, hi)| format!("{} – {}", u.precip(lo), u.precip(hi))),
                periods: d.periods.iter().map(|p| match p {
                    Some(p) => FfiDayPeriod { temp_max: p.temp_max, precip_sum: p.precip_sum,
                        temp_text: p.temp_max.map(|v| u.temperature(v)),
                        precip_text: if p.precip_known { u.precip(p.precip_sum) } else { "–".into() },
                        kind: p.precip_kind.map(|k| match k {
                            daily::PrecipKind::Rain => "rain".into(), daily::PrecipKind::Sleet => "sleet".into(),
                            daily::PrecipKind::Snow => "snow".into(), daily::PrecipKind::Hail => "hail".into(),
                        }), icon: p.icon.clone() },
                    None => FfiDayPeriod { temp_max: None, precip_sum: 0.0,
                        temp_text: None, precip_text: u.precip(0.0), kind: None, icon: None },
                }).collect(),
            }).collect()
        }).unwrap_or_default();
        let tiles = self.tiles();
        let pinned_keys = &self.settings.pinned_tiles;
        let pinned: Vec<FfiMetricTile> = tiles.iter()
            .filter(|t| {
                let kind: MetricKind = t.kind.into();
                pinned_keys.iter().any(|k| k == kind.as_key())
            })
            .take(4)
            .cloned()
            .map(|mut t| {
                if t.kind == FfiMetricKind::Moon
                    && let Some(sub) = t.sub.clone() {
                        t.value = sub;
                    }
                t
            })
            .collect();
        let climate_line = self.climate.as_ref().and_then(|normals| {
            let resp = self.weather.as_ref()?;
            let days = daily::days_for(resp);
            let first = days.first()?;
            let mean = first.tmin.zip(first.tmax).map(|(lo, hi)| (lo + hi) / 2.0)?;
            regenschirm_core::climate::comparison_line(normals, first.date, mean, u)
        });
        let report_ref = self.report.as_ref().and_then(|o| o.as_ref());
        let today = self.place_today().unwrap_or_else(|| chrono::Local::now().date_naive());
        let uv_index = self.uv.as_ref().and_then(|o| o.as_ref())
            .and_then(|r| r.for_date(today))
            .map(|(t, _, _)| t as f64)
            .or_else(|| self.air.as_ref().and_then(|a| a.current.uv_index));
        let briefing = viewmodel::briefing(&viewmodel::BriefingInputs {
            alerts: self.alerts.as_ref(),
            storm: storm.as_ref(),
            rain: rain.as_ref(),
            gust_kmh: w.and_then(|w| w.wind_gust_speed_10),
            uv_index,
            pollen: self.pollen.as_ref().and_then(|o| o.as_ref()),
            pollen_filter: &self.settings.pollen_filter,
            aqi: self.air.as_ref().and_then(|a| a.current.european_aqi),
            report_headline: report_ref.map(|r| r.headline.as_str()),
            now: now_utc,
            units: u,
        }).map(FfiBriefing::from);
        let (pollen_label, _, _) = self.tile_value(MetricKind::Pollen);
        let state_hint = self.place_state.as_deref().or(self.report_state.as_deref());
        let place = location::format_place(
            &self.place,
            state_hint,
            self.place_country.as_deref(),
            self.settings.show_state,
            self.settings.show_country,
        );
        let mut capabilities: FfiCapabilities = self.lat.zip(self.lon)
            .map(|(la, lo)| regenschirm_core::provider::capabilities_for(la, lo).into())
            .unwrap_or_else(|| regenschirm_core::provider::capabilities(regenschirm_core::provider::ProviderId::Dwd).into());
        // A warning-polygons-only map appears once polygons exist; MeteoAlarm
        // members without polygon geometry stay list-only.
        if capabilities.warning_map
            && !capabilities.radar
            && !capabilities.lightning_map
            && !capabilities.station
        {
            capabilities.has_map = self.warning_map.as_ref().is_some_and(|map| !map.is_empty());
        }
        let map_visible = capabilities.has_map;
        FfiDashboardSnapshot {
            place,
            automatic: self.automatic,
            place_resolved: self.place_resolved,
            decimal_comma: u.comma,
            station: cur.and_then(|c| c.primary_source()).and_then(|s| s.station_name.clone()),
            station_text: cur.and_then(|c| {
                let src = c.primary_source()?;
                let name = src.station_name.as_deref().filter(|s| !s.is_empty())?;
                let mut parts = vec![tr_fmt("Station {name}", &[("name", name)])];
                if let Some(dist_m) = src.distance.filter(|d| d.is_finite() && *d >= 0.0) {
                    parts.push(format!("{} km", u.number(dist_m / 1000.0, 1)));
                }
                if let Some(h) = src.height.filter(|h| h.is_finite()) {
                    parts.push(format!("{} m", u.number(h, 0)));
                }
                Some(parts.join(" · "))
            }),
            condition: w.and_then(|w| w.condition.clone()),
            icon: w.and_then(|w| w.icon.clone()),
            timestamp: w.map(|w| w.timestamp.clone()),
            timestamp_text: w.and_then(|w| api::parse_ts(&w.timestamp)).map(|ts| u.clock(&ts)),
            temp_c: w.and_then(|w| w.temperature),
            feels_like_c: w.and_then(|w| w.temperature).map(|t| units::apparent_temperature(
                t, w.and_then(|w| w.relative_humidity), w.and_then(|w| w.wind_speed_10))),
            temp_text: w.and_then(|w| w.temperature).map(|v| u.temperature(v)),
            feels_like_text: w.and_then(|w| w.temperature).map(|t| u.temperature(units::apparent_temperature(
                t, w.and_then(|w| w.relative_humidity), w.and_then(|w| w.wind_speed_10)))),
            today_min_text: tmin.map(|v| u.temperature(v)),
            today_max_text: tmax.map(|v| u.temperature(v)),
            wind_text: w.and_then(|w| w.wind_speed_10).map(|v| u.wind(v)),
            sunrise: self.sun.as_ref().and_then(|s| s.sunrise.clone()),
            sunset: self.sun.as_ref().and_then(|s| s.sunset.clone()),
            moon_phase: self.sun.as_ref().and_then(|s| s.moon_phase.clone()),
            moon_illumination: self.sun.as_ref().and_then(|s| s.moon_illumination),
            gust_text: w.and_then(|w| w.wind_gust_speed_10).map(|v| u.wind(v)),
            dew_point_c: w.and_then(|w| w.dew_point),
            humidity: w.and_then(|w| w.relative_humidity),
            pressure_hpa: w.and_then(|w| w.pressure_msl),
            visibility_m: w.and_then(|w| w.visibility),
            cloud_cover: w.and_then(|w| w.cloud_cover),
            precip_60_mm: w.and_then(|w| w.precipitation_60),
            sunshine_60_min: w.and_then(|w| w.sunshine_60),
            solar_60: w.and_then(|w| w.solar_60),
            wind_kmh: w.and_then(|w| w.wind_speed_10),
            wind_dir: w.and_then(|w| w.wind_direction_10),
            gust_kmh: w.and_then(|w| w.wind_gust_speed_10),
            uv_index,
            aqi: self.air.as_ref().and_then(|a| a.current.european_aqi),
            pollen_label,
            today_min: tmin,
            today_max: tmax,
            rain_nowcast: viewmodel::nowcast_text(rain.as_ref(), u),
            storm_nowcast: viewmodel::storm_nowcast_text(storm.as_ref(), u),
            rain_kind: rain.map(|n| match n {
                Nowcast::Dry => "dry".into(), Nowcast::Raining { .. } => "raining".into(),
                Nowcast::Starting { .. } => "starting".into(),
            }),
            report_headline: report_ref.map(|r| r.headline.clone()),
            report_issued: report_ref.map(|r| r.issued.clone()),
            alerts, external_advisories, hourly, precip_chart, daily: daily_rows, tiles, pinned,
            has_active_civil_alert,
            alerts_note,
            capabilities,
            outlook_extended: self.weather.as_ref().is_some_and(|w| w.days4_10_open_meteo),
            climate_line: climate_line.clone(),
            radar_quota_note: self.radar_frames_state.as_ref()
                .and_then(|f| f.quota)
                .map(radar::format_quota_note),
            briefing,
            sources: {
                let id = self.lat.zip(self.lon)
                    .map(|(la, lo)| regenschirm_core::provider::resolve(la, lo));
                let used = regenschirm_core::provider::UsedSources {
                    air: self.air.is_some(),
                    pressure: self.pressure.is_some(),
                    sun: self.sun.is_some(),
                    alerts: self.alerts.is_some(),
                    civil_failed: self.alerts.as_ref().is_some_and(|a| a.civil_failed),
                    // A manually picked city comes from Nominatim; SMHI's VMA
                    // filter reverse-geocodes the county through it too.
                    nominatim: !self.automatic
                        || self.used_nominatim
                        || (id == Some(regenschirm_core::provider::ProviderId::Smhi)
                            && self.alerts.is_some()),
                    ip_location: self.used_ip,
                    fallback: self.current.as_ref().is_some_and(|c| c.fallback)
                        || self.weather.as_ref().is_some_and(|w| w.fallback),
                    map: map_visible,
                    horizon_extend: self.weather.as_ref().is_some_and(|w| w.days4_10_open_meteo),
                    flood: self.flood.as_ref().is_some_and(|o| o.is_some()),
                    flood_source: if self.flood.as_ref().is_some_and(|o| o.is_some()) {
                        self.lat.zip(self.lon).and_then(|(la, lo)| {
                            regenschirm_core::flood::attribution_for(la, lo)
                        })
                    } else {
                        None
                    },
                    alert_source: self.lat.zip(self.lon).and_then(|(la, lo)| {
                        regenschirm_core::provider::alert_attribution_for(la, lo)
                    }),
                    hourly_open_meteo: self.weather.as_ref().is_some_and(|w| w.hourly_open_meteo),
                    aurora: self.aurora.as_ref().is_some_and(|r| r.relevant()),
                    confidence: self.settings.confidence_band
                        && self.weather.as_ref().is_some_and(|w| w.confidence_open_meteo && !w.confidence.is_empty()),
                    climate: climate_line.is_some(),
                    pollen: self.pollen.as_ref().and_then(|o| o.as_ref()).is_some(),
                    pollen_open_meteo: self.pollen.as_ref()
                        .and_then(|o| o.as_ref())
                        .and_then(|r| r.source.as_deref())
                        == Some("open-meteo"),
                };
                regenschirm_core::provider::active_attribution(id, used)
                    .into_iter()
                    .map(|(name, url)| FfiSource {
                        name: name.to_string(), url: url.to_string(),
                    })
                    .collect()
            },
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn check_notifications_inner<F>(
    client: &RegenschirmClient,
    lat: f64,
    lon: f64,
    tz: String,
    settings: FfiAppSettings,
    system_language: String,
    clock_12h: bool,
    fetch: F,
) -> FfiNotificationCheckResult
where
    F: Fn(&Cache, f64, f64, &str) -> regenschirm_core::api::ApiResult<AlertsResponse> + Copy + Sync,
{
        let settings: AppSettings = settings.into();
        apply_lang(&settings, &system_language);
        let units = effective_units(&settings, &system_language, clock_12h);
        let now = chrono::Local::now();
        let today = now.date_naive().to_string();
        let caps = regenschirm_core::provider::capabilities_for(lat, lon);
        let mut should_retry = false;
        let now_utc = Utc::now();
        let mut active_alert_ids = if settings.notify_warnings { Some(Vec::new()) } else { None };
        let mut active_alerts_failed = false;
        let cache = client.with_state(|s| s.cache.clone());
        let all_saved = location::parse_saved(&settings.saved_locations);
        let place = notifications::place_id(lat, lon);
        let alerts = if settings.notify_warnings && caps.warnings {
            match fetch(&cache, lat, lon, &tz) {
                Ok(resp) => {
                    if resp.civil_failed {
                        should_retry = true;
                        active_alerts_failed = true;
                    }
                    Some(resp)
                }
                Err(_) => {
                    should_retry = true;
                    active_alerts_failed = true;
                    None
                }
            }
        } else { None };
        let active_filter = notifications::active_alert_filter(
            &all_saved,
            lat,
            lon,
            settings.notify_saved_places,
            Some(&cache),
        );
        if !active_alerts_failed
            && let (Some(resp), Some(ids)) = (alerts.as_ref(), active_alert_ids.as_mut()) {
                let scoped = notifications::active_alert_ids_filtered(
                    resp, &settings, active_filter, now_utc, Some(&place),
                );
                // Keep legacy unscoped notifications from older versions active.
                let legacy = notifications::active_alert_ids_filtered(
                    resp, &settings, active_filter, now_utc, None,
                );
                ids.extend(scoped);
                ids.extend(legacy);
            }
        // Saved places covered by the active check still have their own
        // notification tags; mirror the active tags so cleanup keeps them.
        // With saved-place notifications off, no tags are kept.
        let skipped_saved = if settings.notify_warnings && settings.notify_saved_places {
            notifications::skipped_saved_place_ids(&all_saved, lat, lon, Some(&cache))
        } else {
            Vec::new()
        };
        if !skipped_saved.is_empty() && !active_alerts_failed
            && let (Some(resp), Some(ids)) = (alerts.as_ref(), active_alert_ids.as_mut()) {
                for key in &skipped_saved {
                    let filter = notifications::skipped_saved_place_filter(
                        &all_saved, lat, lon, key,
                    );
                    ids.extend(notifications::active_alert_ids_filtered(
                        resp, &settings, filter, now_utc, Some(key),
                    ));
                }
            }
        let rain_due = settings.notify_rain
            && caps.rain_nowcast
            && notifications::rain_notify_allowed(
                now.hour(), settings.last_rain_notify, now.timestamp(),
            );
        let rain = if rain_due {
            match regenschirm_core::provider::rain_nowcast(
                lat, lon, &tz, Utc::now(), &settings.radar_coverage,
            ) {
                Ok(value) => value,
                Err(_) => {
                    should_retry = true;
                    None
                }
            }
        } else { None };
        let storm = if settings.notify_storms
            && caps.storms
            && notifications::storm_notify_allowed(settings.last_storm_notify, now.timestamp())
        {
            let offset = *now.offset();
            match regenschirm_core::provider::storms_local(lat, lon, Utc::now()) {
                Ok(data) => data.nowcast(lat, lon, Utc::now(), offset),
                Err(_) => {
                    should_retry = true;
                    None
                }
            }
        } else { None };
        // The pollen index updates once a day; do not fetch it before the
        // notification window or after today's alert was already sent.
        let pollen_due = settings.notify_pollen
            && notifications::pollen_notify_allowed(&today, now.hour(), &settings.last_pollen_notify_date);
        let pollen_rep = if pollen_due && caps.pollen {
            match regenschirm_core::provider::pollen(lat, lon) {
                Ok(value) => value,
                Err(_) => {
                    should_retry = true;
                    None
                }
            }
        } else { None };
        let aurora_report = if settings.notify_aurora
            && lat.abs() >= regenschirm_core::aurora::MIN_LAT
            && notifications::aurora_notify_allowed(
                settings.last_aurora_notify, now.timestamp(),
            )
        {
            let cloud = regenschirm_core::provider::current_weather(lat, lon, &tz)
                .ok()
                .and_then(|c| c.weather.cloud_cover);
            match regenschirm_core::aurora::fetch(lat, lon, cloud, Utc::now()) {
                Ok(report) => Some(report),
                Err(_) => {
                    should_retry = true;
                    None
                }
            }
        } else { None };
        let scope = notifications::seen_scope(lat, lon);
        let r = notifications::check_notifications_filtered(
            alerts.as_ref(), rain, storm, pollen_rep.as_ref(), aurora_report.as_ref(),
            &settings, active_filter, &units, now_utc, &today, now.hour(), &place, &scope,
        );
        let regenschirm_core::notifications::NotificationCheckResult {
            mut events, notified_alerts, last_rain_notify, last_storm_notify,
            last_pollen_notify_date, last_aurora_notify,
        } = r;
        let saved = if settings.notify_warnings && settings.notify_saved_places {
            // A failed active check cannot cover nearby saved places.
            let cache = if active_alerts_failed { None } else { Some(&cache) };
            notifications::saved_places_to_watch(&all_saved, lat, lon, cache)
        } else {
            Vec::new()
        };
        let (saved_events, notified_alerts, saved_failed, saved_active_ids) =
            check_saved_places_with(&cache, &saved, &settings, &units, &tz, notified_alerts, fetch);
        events.extend(saved_events);
        should_retry |= saved_failed;
        let active_alert_ids = combine_active_alert_ids(
            active_alert_ids, active_alerts_failed, saved_active_ids, saved_failed,
        );
        FfiNotificationCheckResult {
            events: events.into_iter().map(Into::into).collect(),
            notified_alerts,
            last_rain_notify,
            last_storm_notify,
            last_pollen_notify_date,
            last_aurora_notify,
            should_retry,
            active_alert_ids,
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
}

impl RegenschirmClient {
    pub(crate) fn with_state<R>(&self, f: impl FnOnce(&mut ClientState) -> R) -> R {
        // Recover from a poisoned mutex: one panic must not brick the client.
        f(&mut self.state.lock().unwrap_or_else(|e| e.into_inner()))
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
                pollen: None, biowetter: None, fire_danger: None, flood: None, report: None,
                aurora: None, climate: None,
                report_state: None, rain_samples: None,
                radar_frames_state: None, rain_nowcast_value: None,
                last_ip: None, used_ip: false,
                fetched: HashMap::new(),
                generation: 0,
                settings_generation: 0,
            }),
            clock_12h: AtomicBool::new(false),
        })
    }

    /// Replace in-memory settings and derived units (Android DataStore owns
    /// persistence). Also updates the process-global core language. A language
    /// or decimal-separator change invalidates an automatic place name;
    /// horizon/confidence changes bump `settings_generation` and clear the
    /// `weather` fetch stamp (marking it stale while keeping `s.weather` visible
    /// until refreshed).
    pub fn update_settings(&self, settings: FfiAppSettings, system_language: String, clock_12h: bool) {
        let settings: AppSettings = settings.into();
        self.clock_12h.store(clock_12h, Ordering::Relaxed);
        let new_units = effective_units(&settings, &system_language, clock_12h);
        self.with_state(|s| {
            let previous_lang = regenschirm_core::i18n::lang();
            let lang_changed = apply_lang(&settings, &system_language) != previous_lang;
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
                s.fire_danger = None; s.flood = None; s.report = None; s.report_state = None;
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
        let bundle = load_bundle(&cache, lat, lon, lang, automatic, extend, confidence);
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
            s.fire_danger = None; s.flood = None; s.report = None; s.report_state = None;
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

    /// Returns true when the national provider recovered from the Open-Meteo
    /// fallback, so dependent feeds should be refreshed immediately.
    pub fn fetch_current(&self) -> Result<bool, FfiError> {
        let (lat, lon, tz, generation) = self.loc_gen()?;
        let cache = self.with_state(|s| s.cache.clone());
        let resp = match api::current_weather(lat, lon, &tz) {
            Ok(resp) => resp,
            Err(e) => {
                self.mark_failed(lat, lon, generation, "current", ttl::CURRENT_TTL_SECS);
                return Err(err(e));
            }
        };
        let recovered = self.with_state(|s| {
            if !s.still_at_gen(lat, lon, generation) { return false; }
            let recovered = s.current.as_ref().is_some_and(|prev| prev.fallback) && !resp.fallback;
            if recovered {
                // The national service is back: invalidate feeds that failed or
                // ran on fallback so they refetch from it right away.
                s.fetched.remove("alerts");
                s.fetched.remove("radar");
                if s.weather.as_ref().is_some_and(|w| w.fallback) {
                    s.fetched.remove("weather");
                }
            }
            s.current = Some(resp.clone());
            s.current_saved = Some(now_epoch());
            s.mark("current");
            recovered
        });
        if self.with_state(|s| s.still_at_gen(lat, lon, generation)) {
            cache.save("current", lat, lon, &resp);
        }
        Ok(recovered)
    }

    /// Fetch the multi-day forecast using the current horizon/confidence
    /// settings. `settings_generation` is checked before applying so a toggle
    /// mid-flight discards the old-format response.
    pub fn fetch_weather(&self) -> Result<(), FfiError> {
        let (lat, lon, tz, generation) = self.loc_gen()?;
        let (extend, confidence, settings_generation) = self.with_state(|s| {
            (s.settings.horizon_extend, s.settings.confidence_band, s.settings_generation)
        });
        let start = ttl::day_start(chrono::Local::now());
        let cache = self.with_state(|s| s.cache.clone());
        let result = api::weather(
            &cache,
            lat,
            lon,
            &start.to_rfc3339(),
            &(start + chrono::Duration::days(10)).to_rfc3339(),
            &tz,
            extend,
            confidence,
        );
        let weather_key = regenschirm_core::cache::weather_key(extend, confidence);
        self.finish_cached(
            lat, lon, generation,
            |s| s.settings_generation == settings_generation,
            "weather", ttl::WEATHER_TTL_SECS, result,
            |s, resp| s.weather = Some(resp.clone()),
            |resp| cache.save(&weather_key, lat, lon, resp),
        )
    }

    /// Returns true when the DWD report region changed and `fetch_report` should rerun.
    pub fn fetch_alerts(&self) -> Result<bool, FfiError> {
        let (lat, lon, tz, generation) = self.loc_gen()?;
        if !regenschirm_core::provider::capabilities_for(lat, lon).warnings { return Ok(false); }
        let cache = self.with_state(|s| s.cache.clone());
        let resp = match regenschirm_core::provider::alerts_cached(&cache, lat, lon, &tz) {
            Ok(resp) => resp,
            Err(e) => {
                self.with_state(|s| {
                    if s.still_at_gen(lat, lon, generation) {
                        if let Some(alerts) = s.alerts.as_mut() {
                            alerts::expire_carried_civil(alerts, now_epoch());
                        }
                        s.alerts_failed = true;
                        s.mark_retry("alerts", ttl::ALERTS_TTL_SECS);
                    }
                });
                return Err(err(e));
            }
        };
        let keep = self.with_state(|s| {
            if !s.still_at_gen(lat, lon, generation) { return false; }
            let new_state = resp.location.as_ref().and_then(|l| l.state.clone());
            // Only an offline last resort when no resolved main place name exists;
            // never overwrite a reverse-geocoded city with a DWD warning cell.
            if s.automatic && !s.place_resolved && s.place.is_empty()
                && let Some(p) = ttl::place_from_alerts(true, &resp) {
                    s.place = location::clean_area_name(&p);
                }
            let refetch = s.report_region_refetch(lat, lon, new_state.as_deref());
            if new_state.is_some() { s.report_state = new_state; }
            s.alerts = Some(resp);
            s.alerts_saved = Some(now_epoch());
            s.alerts_failed = false;
            s.mark("alerts");
            refetch
        });
        Ok(keep)
    }

    /// List optional WMS raster layers available for the active location.
    pub fn list_map_layers(&self) -> Vec<FfiMapLayerInfo> {
        let Ok((lat, lon, _)) = self.loc() else { return Vec::new(); };
        let decimal_comma = self.with_state(|s| s.units.comma);
        regenschirm_core::map_layers::layers(lat, lon)
            .iter()
            .map(|l| FfiMapLayerInfo {
                id: l.id.to_string(),
                title: tr(l.title_key),
                attribution: l.attribution.to_string(),
                kind: l.kind.into(),
                supports_time: l.supports_time,
                step_hours: l.step_hours,
                max_hours: l.max_hours,
                legend: translated_legend_to_ffi(&l.legend, decimal_comma),
            })
            .collect()
    }

    /// Unified past (radar) -> future (WMS forecast model) timeline for one layer.
    pub fn map_layer_timeline(&self, id: String, radar_timestamps: Vec<String>) -> Vec<FfiTimelineSlot> {
        let Ok((lat, lon, _)) = self.loc() else { return Vec::new(); };
        let Some(layer) = regenschirm_core::map_layers::layers(lat, lon)
            .iter()
            .find(|l| l.id == id)
        else {
            return Vec::new();
        };
        regenschirm_core::map_layers::unified_timeline(&radar_timestamps, layer, lat, lon, Utc::now())
            .into_iter()
            .map(|s| FfiTimelineSlot { timestamp: s.timestamp, is_model: s.is_model })
            .collect()
    }

    pub fn road_weather_available(
        &self,
        north: f64,
        south: f64,
        west: f64,
        east: f64,
    ) -> bool {
        regenschirm_core::road_weather::available_in_bbox(north, south, west, east)
    }

    pub fn fetch_road_clusters(
        &self,
        north: f64,
        south: f64,
        west: f64,
        east: f64,
        zoom: f64,
    ) -> Result<FfiRoadClusterList, FfiError> {
        let clusters = regenschirm_core::road_weather::fetch_clusters_in_bbox(
            north, south, west, east, zoom, Utc::now(),
        ).map_err(err)?;
        let clusters = clusters
            .into_iter()
            .map(|cluster| FfiRoadCluster {
                lat: cluster.lat,
                lon: cluster.lon,
                count: cluster.count as u32,
                risk: cluster.risk.into(),
                id: cluster.station.map(|station| station.id),
            })
            .collect();
        Ok(FfiRoadClusterList {
            clusters,
            attribution: regenschirm_core::road_weather::ATTRIBUTION.to_string(),
        })
    }

    pub fn fetch_road_station_detail(
        &self,
        id: String,
    ) -> Result<Option<FfiRoadStationDetail>, FfiError> {
        let units = self.with_state(|s| s.units);
        let detail = regenschirm_core::road_weather::station_detail(&id, Utc::now())
            .map_err(err)?;
        Ok(detail.map(|detail| FfiRoadStationDetail {
            name: detail.station.name.clone(),
            road_type_label: detail.station.road_type.map(|t| t.label()),
            surface_label: detail.station.surface.map(|s| s.label()),
            elevation_m: detail.station.elevation_m,
            current_condition: detail.current_condition.label(),
            current_risk: detail.current_risk.into(),
            hours: detail
                .hours
                .iter()
                .map(|hour| {
                    let text = regenschirm_core::road_weather::format_hour(hour, &units);
                    FfiRoadHour {
                        time_text: text.time_text,
                        road_temp_text: text.road_temp_text,
                        air_temp_text: text.air_temp_text,
                        dew_point_text: text.dew_point_text,
                        condition_label: text.condition_label,
                        risk: text.risk.into(),
                        precip_text: text.precip_text,
                    }
                })
                .collect(),
            attribution: regenschirm_core::road_weather::ATTRIBUTION.to_string(),
        }))
    }
    /// Fetch and cluster weather-station markers inside a viewport bounding box.
    pub fn fetch_station_clusters(
        &self,
        north: f64,
        south: f64,
        west: f64,
        east: f64,
        zoom: f64,
    ) -> Result<FfiStationClusters, FfiError> {
        // Providers are sampled across the viewport in core, so panning
        // away from the active place still shows that region's stations.
        let (clusters, providers) = regenschirm_core::stations::fetch_clusters_with_providers(
            north, south, west, east, zoom,
        ).map_err(err)?;
        let clusters = clusters
            .into_iter()
            .map(|c| {
                let (id, name, elevation_m) = match c.station {
                    Some(s) => (Some(s.id), Some(s.name), s.elevation_m),
                    None => (None, None, None),
                };
                FfiStationCluster {
                    lat: c.lat,
                    lon: c.lon,
                    count: c.count as u32,
                    id,
                    name,
                    elevation_m,
                }
            })
            .collect();
        let attribution = regenschirm_core::stations::provider_credits(&providers)
            .into_iter()
            .map(|(name, url)| FfiSource {
                name: name.to_string(),
                url: url.to_string(),
            })
            .collect();
        Ok(FfiStationClusters { clusters, attribution })
    }

    /// Current observation and forecast at a station's coordinates without
    /// changing the active location (used by the map station detail view).
    pub fn fetch_station_detail(&self, lat: f64, lon: f64) -> Result<FfiStationDetail, FfiError> {
        let (cache, u, settings) = self.with_state(|s| {
            (s.cache.clone(), s.units, s.settings.clone())
        });
        let (date, last, tz, now_fixed) = station_detail_time(lat, lon, Utc::now());
        let cur = regenschirm_core::provider::current_weather(lat, lon, &tz).map_err(err)?;
        let weather = regenschirm_core::provider::weather(
            &cache,
            lat,
            lon,
            &date,
            &last,
            &tz,
            settings.horizon_extend,
            false,
        )
        .map_err(err)?;
        let w = &cur.weather;
        let hourly = viewmodel::next_48(&weather.weather, now_fixed)
            .iter()
            .map(|r| FfiHourlyRecord {
                timestamp: r.timestamp.clone(),
                time_text: api::parse_ts(&r.timestamp)
                    .map(|ts| u.clock(&ts))
                    .unwrap_or_else(|| r.timestamp.clone()),
                temp_text: r.temperature.map(|t| u.temperature(t)),
                summary: viewmodel::hour_summary(r, &u),
                temp_c: r.temperature,
                precip_prob: r.precipitation_probability,
                humidity: r.relative_humidity,
                wind_kmh: r.wind_speed,
                wind_dir: r.wind_direction,
                gust_kmh: r.wind_gust_speed,
                icon: r.icon.clone(),
                solar: r.solar,
                sunshine_min: r.sunshine,
                temp_p10_c: None,
                temp_p90_c: None,
                wind_text: r.wind_speed.map(|v| u.wind(v)),
                wind_dir_text: r.wind_direction.map(units::direction),
            })
            .collect();
        let daily = daily::days_for(&weather)
            .iter()
            .map(|d| FfiDailyRow {
                date: d.date.to_string(),
                weekday: viewmodel::weekday_short(d.date.weekday()),
                tmin: d.tmin,
                tmax: d.tmax,
                precip_sum: d.precip_sum,
                prob_max: d.prob_max,
                prob_text: if d.prob_known { u.percent(d.prob_max) } else { "–".into() },
                tmin_text: d.tmin.map(|v| u.temperature(v)),
                tmax_text: d.tmax.map(|v| u.temperature(v)),
                precip_text: if d.precip_known { u.precip(d.precip_sum) } else { "–".into() },
                wind_text: d.wind_max.map(|v| u.wind(v)),
                gust_text: d.gust_max.map(|v| u.wind(v)),
                sunshine_text: d.sunshine_min.map(|m| format!("{} h", u.number(m / 60.0, 1))),
                icon: d.icon.clone(),
                wind_max: d.wind_max,
                gust_max: d.gust_max,
                sunshine_min: d.sunshine_min,
                precip_q10: d.precip_q10,
                precip_q90: d.precip_q90,
                precip_range_text: d
                    .precip_q10
                    .zip(d.precip_q90)
                    .filter(|(_, hi)| *hi > 0.0)
                    .map(|(lo, hi)| format!("{} – {}", u.precip(lo), u.precip(hi))),
                periods: d
                    .periods
                    .iter()
                    .map(|p| match p {
                        Some(p) => FfiDayPeriod {
                            temp_max: p.temp_max,
                            precip_sum: p.precip_sum,
                            temp_text: p.temp_max.map(|v| u.temperature(v)),
                            precip_text: if p.precip_known { u.precip(p.precip_sum) } else { "–".into() },
                            kind: p.precip_kind.map(|k| match k {
                                daily::PrecipKind::Rain => "rain".into(),
                                daily::PrecipKind::Sleet => "sleet".into(),
                                daily::PrecipKind::Snow => "snow".into(),
                                daily::PrecipKind::Hail => "hail".into(),
                            }),
                            icon: p.icon.clone(),
                        },
                        None => FfiDayPeriod {
                            temp_max: None,
                            precip_sum: 0.0,
                            temp_text: None,
                            precip_text: u.precip(0.0),
                            kind: None,
                            icon: None,
                        },
                    })
                    .collect(),
            })
            .collect();
        Ok(FfiStationDetail {
            station: cur.primary_source().and_then(|s| s.station_name.clone()),
            condition: w
                .condition
                .as_deref()
                .map(|c| viewmodel::condition_text(Some(c))),
            icon: w.icon.clone(),
            timestamp_text: api::parse_ts(&w.timestamp).map(|ts| u.clock(&ts)),
            temp_text: w.temperature.map(|v| u.temperature(v)),
            feels_like_text: w.temperature.map(|t| {
                u.temperature(units::apparent_temperature(
                    t,
                    w.relative_humidity,
                    w.wind_speed_10,
                ))
            }),
            wind_text: w.wind_speed_10.map(|v| u.wind(v)),
            gust_text: w.wind_gust_speed_10.map(|v| u.wind(v)),
            humidity_text: w.relative_humidity.map(|v| u.percent(v)),
            pressure_text: w.pressure_msl.map(|v| u.pressure(v)),
            precipitation_text: w.precipitation_60.map(|v| u.precip(v)),
            visibility_text: w.visibility.map(|v| u.visibility(v)),
            dew_point_text: w.dew_point.map(|v| u.temperature(v)),
            cloud_cover_text: w.cloud_cover.map(|v| u.percent(v)),
            hourly,
            daily,
        })
    }

    /// Localized legend for the DWD HymecNG precipitation-type overlay.
    pub fn precip_type_legend(&self) -> FfiMapLayerLegend {
        let decimal_comma = self.with_state(|s| s.units.comma);
        translated_legend_to_ffi(&regenschirm_core::hymecng::legend(), decimal_comma)
    }

    /// Render the HymecNG precipitation-type overlay for a radar slot. Future
    /// timestamps and non-DWD places return `Ok(None)`.
    pub fn render_precip_type_frame(
        &self,
        time_iso: Option<String>,
        max_dim: u32,
    ) -> Result<Option<FfiPrecipTypeFrame>, FfiError> {
        let (lat, lon, _) = self.loc()?;
        if max_dim == 0 {
            return Ok(None);
        }
        if !regenschirm_core::provider::capabilities_for(lat, lon).precip_type_radar {
            return Ok(None);
        }
        let radius = self.with_state(|s| {
            regenschirm_core::settings::radar_radius_m(&s.settings.radar_coverage) as f64
        });
        let frame = regenschirm_core::hymecng::fetch_for_timestamp(
            lat,
            lon,
            radius,
            time_iso.as_deref(),
            max_dim.min(1024),
        )
        .map_err(err)?;
        Ok(frame.map(|frame| {
            let img = frame.image;
            FfiPrecipTypeFrame {
                image: FfiRadarOverlayImage {
                    width: img.width,
                    height: img.height,
                    north: img.north,
                    south: img.south,
                    west: img.west,
                    east: img.east,
                    rgba: img.rgba,
                },
                fallback: frame.fallback,
            }
        }))
    }

    /// Localized wind-speed color scale using the active wind unit.
    pub fn wind_particles_legend(&self) -> FfiMapLayerLegend {
        let (units, comma) = self.with_state(|s| (s.units, s.units.comma));
        let legend = regenschirm_core::wind_field::wind_flow_legend(&units);
        translated_legend_to_ffi(&legend, comma)
    }

    /// Wind particle speed bands (upper km/h limit and color), matching the legend.
    pub fn wind_particles_bands(&self) -> Vec<FfiWindSpeedBand> {
        regenschirm_core::wind_field::speed_bands()
            .iter()
            .map(|&(max_kmh, color_hex)| FfiWindSpeedBand {
                max_kmh: max_kmh.is_finite().then_some(max_kmh as f64),
                color_hex: color_hex.to_string(),
            })
            .collect()
    }

    /// Fetch the ICON 10 m wind grid around the active place for one timeline slot.
    pub fn fetch_wind_grid(&self, time_iso: Option<String>) -> Result<FfiWindGrid, FfiError> {
        let (lat, lon, _) = self.loc()?;
        if !regenschirm_core::provider::capabilities_for(lat, lon).wind_particles {
            return Err(err("wind flow is not available for this location".into()));
        }
        let radius = self.with_state(|s| {
            regenschirm_core::settings::radar_radius_m(&s.settings.radar_coverage) as f64
        });
        let grid = regenschirm_core::wind_field::fetch(
            lat,
            lon,
            radius,
            time_iso.as_deref(),
        )
        .map_err(err)?;
        Ok(FfiWindGrid {
            width: grid.width,
            height: grid.height,
            north: grid.north,
            south: grid.south,
            west: grid.west,
            east: grid.east,
            u: grid.u,
            v: grid.v,
            attribution: regenschirm_core::wind_field::ATTRIBUTION.to_string(),
        })
    }

    /// Fetch one raster layer as a PNG plus its geographic bounds. The
    /// frontends decode it exactly like a radar overlay image.
    pub fn fetch_map_layer(&self, id: String) -> Result<FfiMapLayerImage, FfiError> {
        self.fetch_map_layer_at(id, None)
    }

    /// Fetch one raster layer for an optional ISO-8601 UTC `TIME` slot.
    pub fn fetch_map_layer_at(
        &self,
        id: String,
        time_iso: Option<String>,
    ) -> Result<FfiMapLayerImage, FfiError> {
        let (lat, lon, _) = self.loc()?;
        let radius = self.with_state(|s| {
            regenschirm_core::settings::radar_radius_m(&s.settings.radar_coverage) as f64
        });
        let attribution = regenschirm_core::map_layers::layers(lat, lon)
            .iter()
            .find(|layer| layer.id == id)
            .map(|layer| layer.attribution.to_string())
            .unwrap_or_default();
        let image = regenschirm_core::map_layers::fetch_at(
            &id, lat, lon, radius, time_iso.as_deref(),
        ).map_err(err)?;
        Ok(FfiMapLayerImage {
            png: image.png, north: image.north, south: image.south,
            west: image.west, east: image.east, attribution,
        })
    }

    /// Fetch radar frames/nowcast for the configured coverage. DWD returns the
    /// raw pixel-grid response (decoded lazily per frame); other providers use
    /// the core facade's pre-rendered/derived frames.
    pub fn fetch_radar(&self) -> Result<(), FfiError> {
        let (lat, lon, tz, generation) = self.loc_gen()?;
        let caps = regenschirm_core::provider::capabilities_for(lat, lon);
        if !caps.radar && !caps.rain_nowcast { return Ok(()); }
        let coverage = self.with_state(|s| s.settings.radar_coverage.clone());
        if regenschirm_core::provider::resolve(lat, lon) != regenschirm_core::provider::ProviderId::Dwd {
            let frames = if caps.radar {
                match regenschirm_core::provider::radar_frames(lat, lon, &coverage) {
                    Ok(frames) => frames,
                    Err(e) => {
                        self.mark_failed(lat, lon, generation, "radar", ttl::RADAR_TTL_SECS);
                        return Err(err(e));
                    }
                }
            } else {
                RadarFrames::default()
            };
            let rain = if caps.rain_nowcast {
                regenschirm_core::provider::rain_nowcast(lat, lon, &tz, Utc::now(), &coverage)
                    .ok()
                    .flatten()
            } else {
                None
            };
            let mut frames = frames;
            frames.compress_overlays();
            self.with_state(|s| {
                // A slow answer for the old coverage must not overwrite a newer request.
                if s.still_at_gen(lat, lon, generation) && s.settings.radar_coverage == coverage {
                    s.radar = None;
                    s.radar_frames_state = (!frames.is_empty() || frames.quota.is_some()).then_some(frames);
                    s.rain_nowcast_value = rain;
                    s.mark("radar");
                }
            });
            return Ok(());
        }
        let (_bucket, req_lat, req_lon, distance) = radar_request_for(&coverage, lat, lon);
        let now = chrono::Local::now();
        let date = floor5(now - chrono::Duration::hours(2)).to_rfc3339();
        let last = floor5(now + chrono::Duration::hours(2)).to_rfc3339();
        let resp = match api::radar(req_lat, req_lon, distance, &date, &last) {
            Ok(resp) => resp,
            Err(e) => {
                self.mark_failed(lat, lon, generation, "radar", ttl::RADAR_TTL_SECS);
                return Err(err(e));
            }
        };
        // Extract only the point samples (a few dozen values) outside the lock;
        // snapshot() then re-evaluates them against the current time. Frames
        // stay compressed here and are decoded one at a time in
        // `render_radar_frame` (the 500 km crop is ~100 MB decoded).
        let samples = radar::samples_from_response(&resp, lat, lon, Utc::now());
        self.with_state(|s| {
            // A slow 500 km answer must not overwrite a newer, smaller
            // coverage request the user switched to while it was downloading.
            if s.still_at_gen(lat, lon, generation) && s.settings.radar_coverage == coverage {
                s.radar = Some(resp);
                s.rain_samples = samples;
                s.radar_frames_state = None;
                s.mark("radar");
            }
        });
        Ok(())
    }

    pub fn fetch_storms(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        if !regenschirm_core::provider::capabilities_for(lat, lon).storms { return Ok(()); }
        let result = regenschirm_core::provider::storms(lat, lon, Utc::now());
        let value = match result {
            Ok(v) => v,
            Err(e) => {
                self.mark_storms_failed(lat, lon, generation);
                return Err(err(e));
            }
        };
        self.with_state(|s| if s.still_at_gen(lat, lon, generation) {
            s.storms = Some(value);
            s.storms_saved = Some(now_epoch());
            s.mark("storms");
        });
        Ok(())
    }

    /// Lightweight storm fetch for the watch, which only needs the nowcast.
    pub fn fetch_storms_local(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        if !regenschirm_core::provider::capabilities_for(lat, lon).storms { return Ok(()); }
        let value = match regenschirm_core::provider::storms_local(lat, lon, Utc::now()) {
            Ok(v) => v,
            Err(e) => {
                self.mark_storms_failed(lat, lon, generation);
                return Err(err(e));
            }
        };
        self.with_state(|s| if s.still_at_gen(lat, lon, generation) {
            s.storms = Some(value);
            s.storms_saved = Some(now_epoch());
            s.mark("storms");
        });
        Ok(())
    }

    pub fn fetch_warning_map(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let caps = regenschirm_core::provider::capabilities_for(lat, lon);
        // Warning polygons live on the map even where there is no radar.
        if !caps.warning_map { return Ok(()); }
        let cache = self.with_state(|s| s.cache.clone());
        let value = match regenschirm_core::provider::warning_map_cached(&cache, lat, lon, Utc::now()) {
            Ok(v) => v,
            Err(e) => {
                self.mark_failed(lat, lon, generation, "warning_map", ttl::WARNING_MAP_TTL_SECS);
                return Err(err(e));
            }
        };
        self.with_state(|s| if s.still_at_gen(lat, lon, generation) { s.warning_map = Some(value); s.mark("warning_map"); });
        Ok(())
    }

    /// True when two fixes fall in different warning regions.
    pub fn warning_region_changed(
        &self, from_lat: f64, from_lon: f64, to_lat: f64, to_lon: f64,
    ) -> bool {
        regenschirm_core::provider::warning_region_changed(from_lat, from_lon, to_lat, to_lon)
    }

    pub fn fetch_air(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let result = regenschirm_core::provider::air_quality(lat, lon);
        let cache = self.with_state(|s| s.cache.clone());
        self.finish_cached(
            lat, lon, generation, |_| true, "air", ttl::AIR_TTL_SECS, result,
            |s, resp| s.air = Some(resp.clone()),
            |resp| cache.save("air", lat, lon, resp),
        )
    }

    pub fn fetch_uv(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let result = regenschirm_core::provider::official_uv(lat, lon);
        let cache = self.with_state(|s| s.cache.clone());
        self.finish_cached(
            lat, lon, generation, |_| true, "uv", ttl::UV_TTL_SECS, result,
            |s, resp| s.uv = Some(resp.clone()),
            |resp| cache.save("uv", lat, lon, resp),
        )
    }

    pub fn fetch_sun(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let result = sun::fetch(lat, lon);
        let cache = self.with_state(|s| s.cache.clone());
        self.finish_cached(
            lat, lon, generation, |_| true, "sun", ttl::SUN_TTL_SECS, result,
            |s, resp| s.sun = Some(resp.clone()),
            |resp| cache.save("sun", lat, lon, resp),
        )
    }

    pub fn fetch_pressure(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let result = pressure::fetch(lat, lon);
        let cache = self.with_state(|s| s.cache.clone());
        self.finish_cached(
            lat, lon, generation, |_| true, "pressure", ttl::PRESSURE_TTL_SECS, result,
            |s, resp| s.pressure = Some(resp.clone()),
            |resp| cache.save("pressure", lat, lon, resp),
        )
    }

    pub fn fetch_pollen(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let result = regenschirm_core::provider::pollen(lat, lon);
        let cache = self.with_state(|s| s.cache.clone());
        self.finish_cached(
            lat, lon, generation, |_| true, "pollen", ttl::POLLEN_TTL_SECS, result,
            |s, resp| s.pollen = Some(resp.clone()),
            |resp| cache.save("pollen", lat, lon, resp),
        )
    }

    pub fn fetch_biowetter(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let result = regenschirm_core::provider::biowetter(lat, lon);
        let cache = self.with_state(|s| s.cache.clone());
        self.finish_cached(
            lat, lon, generation, |_| true, "biowetter", ttl::BIOWETTER_TTL_SECS, result,
            |s, resp| s.biowetter = Some(resp.clone()),
            |resp| cache.save("biowetter", lat, lon, resp),
        )
    }

    pub fn fetch_fire_danger(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let cache = self.with_state(|s| s.cache.clone());
        let result = regenschirm_core::provider::fire_danger(&cache, lat, lon);
        self.finish_cached(
            lat, lon, generation, |_| true, "fire_danger", ttl::FIRE_DANGER_TTL_SECS, result,
            |s, resp| s.fire_danger = Some(resp.clone()),
            |resp| cache.save("fire_danger", lat, lon, resp),
        )
    }

    pub fn fetch_flood(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let result = regenschirm_core::provider::flood(lat, lon);
        let cache = self.with_state(|s| s.cache.clone());
        self.finish_cached(
            lat, lon, generation, |_| true, "flood", ttl::FLOOD_TTL_SECS, result,
            |s, resp| s.flood = Some(resp.clone()),
            |resp| cache.save("flood", lat, lon, resp),
        )
    }

    pub fn fetch_aurora(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let cloud_cover = self.with_state(|s| {
            s.current.as_ref().and_then(|c| c.weather.cloud_cover)
        });
        let report = match regenschirm_core::aurora::fetch(lat, lon, cloud_cover, Utc::now()) {
            Ok(v) => v,
            Err(e) => {
                self.mark_failed(lat, lon, generation, "aurora", ttl::AURORA_TTL_SECS);
                return Err(err(e));
            }
        };
        let cache = self.with_state(|s| s.cache.clone());
        let keep = self.with_state(|s| {
            if s.still_at_gen(lat, lon, generation) {
                s.aurora = Some(report.clone());
                s.mark("aurora");
                true
            } else {
                false
            }
        });
        if keep {
            cache.save("aurora", lat, lon, &report);
        }
        Ok(())
    }

    pub fn fetch_climate(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let cache = self.with_state(|s| s.cache.clone());
        let normals = match regenschirm_core::climate::load_or_fetch(&cache, lat, lon) {
            Ok(v) => v,
            Err(e) => {
                self.mark_failed(lat, lon, generation, "climate", ttl::CLIMATE_TTL_SECS);
                return Err(err(e));
            }
        };
        self.with_state(|s| if s.still_at_gen(lat, lon, generation) {
            s.climate = Some(normals);
            s.mark("climate");
        });
        Ok(())
    }

    pub fn fetch_report(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let state_name = self.with_state(|s| s.report_state.clone());
        let result = regenschirm_core::provider::report(lat, lon, state_name.as_deref());
        self.finish_report(lat, lon, generation, state_name.as_deref(), result)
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
            }
        })
    }

    pub fn snapshot(&self) -> FfiDashboardSnapshot {
        self.with_state(|s| s.snapshot_inner())
    }

    pub fn metric_detail(&self, kind: FfiMetricKind) -> Option<FfiMetricDetailModel> {
        let kind: MetricKind = kind.into();
        self.with_state(|s| {
            let (value, _, _) = s.tile_value(kind);
            let value = if kind == MetricKind::Moon {
                let phase_name = s.sun.as_ref()
                    .and_then(|sun| sun.moon_phase.as_deref())
                    .map(|p| tr(sun::moon_phase_key(p)))
                    .unwrap_or_else(|| value.clone().unwrap_or_default());
                match s.tile_sub(MetricKind::Moon) {
                    Some(sub) => format!("{phase_name} · {sub}"),
                    None => phase_name,
                }
            } else {
                value.unwrap_or_default()
            };
            let uv_peak = s.air.as_ref().and_then(|a| a.today_uv_peak()).map(|(_, t)| t);
            let input = viewmodel::MetricInputs {
                value,
                aurora: s.aurora.as_ref(),
                gusts: s.current.as_ref().and_then(|c| c.weather.wind_gust_speed_10),
                dew_point: s.current.as_ref().and_then(|c| c.weather.dew_point),
                sun: s.sun.as_ref(),
                air: s.air.as_ref().map(|a| &a.current),
                air_source: s.air.as_ref().and_then(|a| a.source.as_deref()),
                pressure: s.pressure.as_ref(),
                pollen: s.pollen.as_ref().and_then(|o| o.as_ref()),
                // Bright Sky reports solar_60 in kWh/m²; the detail shows W/m².
                solar_wm2: s.current.as_ref().and_then(|c| c.weather.solar_60)
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .map(|kwh| kwh * 1000.0),
                dwd_uv: s.uv.as_ref().and_then(|o| o.as_ref()),
                uv_peak_time: uv_peak.as_deref(),
                biowetter: s.biowetter.as_ref().and_then(|o| o.as_ref()),
                fire_danger: s.fire_danger.as_ref().and_then(|o| o.as_ref()),
                flood: s.flood.as_ref().and_then(|o| o.as_ref()),
                provider: s.lat.zip(s.lon).map(|(la, lo)| regenschirm_core::provider::resolve(la, lo)),
            };
            let now = chrono::Local::now();
            let m = viewmodel::metric_detail_model(kind, &input, &s.units, &s.settings, now.date_naive(), now.hour());
            let lv = |rows: &Vec<(String, String)>| rows.iter().map(|(l, v)| FfiLabelValue { label: l.clone(), value: v.clone() }).collect();
            Some(FfiMetricDetailModel {
                kind: m.kind.into(), title: m.title, value: m.value,
                current_rows: lv(&m.current_rows), pollutants: lv(&m.pollutants),
                dwd_uv_days: lv(&m.dwd_uv_days), pollen_rows: lv(&m.pollen_rows),
                pollen_kinds: m.pollen_kinds,
                biowetter_today: m.biowetter_today, biowetter_recomms: m.biowetter_recomms,
                biowetter_outlook: m.biowetter_outlook, fire_danger_days: lv(&m.fire_danger_days),
                description: m.description,
                scale_bands: m.scale_bands.into_iter().map(|b| FfiScaleBand {
                    range: b.range, meaning: b.meaning,
                    tone_hex: b.tone.map(|t| t.hex_color().to_string()),
                }).collect(),
                good_to_know: m.good_to_know, source: m.source,
            })
        })
    }

    /// Fritsch-Carlson tangents for the next-48h temperature curve (core viewmodel).
    pub fn hourly_tangents(&self) -> Vec<f64> {
        self.with_state(|s| {
            let now = chrono::Local::now().fixed_offset();
            let records = next48_records(s, now);
            let xs: Vec<f64> = records.iter().enumerate().map(|(i, _)| i as f64).collect();
            let ys: Vec<f64> = records.iter().map(|r| r.temperature.unwrap_or(0.0)).collect();
            viewmodel::monotone_tangents(&xs, &ys)
        })
    }

    pub fn hourly_overview(&self, wind_mode: bool) -> String {
        self.with_state(|s| {
            let now = chrono::Local::now().fixed_offset();
            let records = next48_records(s, now);
            viewmodel::hourly_overview(&records, wind_mode, &s.units)
        })
    }

    pub fn radar_frames(&self) -> Vec<String> {
        self.with_state(|s| {
            if let Some(frames) = &s.radar_frames_state {
                return frames.timestamps();
            }
            s.radar.as_ref().map(|r| r.radar.iter().map(|f| f.timestamp.clone()).collect()).unwrap_or_default()
        })
    }

    /// Render one radar frame to RGBA, capped at `max_dim` (and 1024 to bound
    /// the decoded bitmap and binder payload). Only the requested frame is
    /// cloned under the lock; decoding/rendering runs unlocked.
    pub fn render_radar_frame(&self, index: u32, max_dim: u32) -> Option<FfiRadarOverlayImage> {
        let max_dim = max_dim.min(1024);
        // Clone only the requested frame, never the whole animation; a
        // 500 km DWD set is ~100 MB decoded.
        let frame = self.with_state(|s| {
            s.radar_frames_state
                .as_ref()?
                .frames
                .get(index as usize)
                .map(|(_, frame)| frame.clone())
        });
        if let Some(frame) = frame {
            return match frame {
                RadarFrameData::Overlay(img) => {
                    let (w, h, rgba) = radar::downscale_rgba(&img.rgba, img.width, img.height, max_dim);
                    Some(FfiRadarOverlayImage {
                        width: w, height: h, north: img.north, south: img.south,
                        west: img.west, east: img.east, rgba,
                    })
                }
                RadarFrameData::Grid(grid) => {
                    let img = radar::render_mercator_rgba(&grid, max_dim)?;
                    Some(FfiRadarOverlayImage {
                        width: img.width, height: img.height, north: img.north, south: img.south,
                        west: img.west, east: img.east, rgba: img.rgba,
                    })
                }
                RadarFrameData::Png { bytes, north, south, west, east, dim } => {
                    let img = radar::overlay_from_png(&bytes, north, south, west, east, dim)?;
                    let (w, h, rgba) = radar::downscale_rgba(&img.rgba, img.width, img.height, max_dim);
                    Some(FfiRadarOverlayImage {
                        width: w, height: h, north, south, west, east, rgba,
                    })
                }
            };
        }
        // DWD: decode only the requested frame from the cached response.
        let (frame, bbox) = self.with_state(|s| {
            let resp = s.radar.as_ref()?;
            let frame = resp.radar.get(index as usize)?.clone();
            Some((frame, resp.bbox.clone()?))
        })?;
        let grid = radar::decode(&frame.precipitation_5, &bbox).ok()?;
        let img = radar::render_mercator_rgba(&grid, max_dim)?;
        Some(FfiRadarOverlayImage {
            width: img.width, height: img.height, north: img.north, south: img.south,
            west: img.west, east: img.east, rgba: img.rgba,
        })
    }

    pub fn warning_map_geojson(&self) -> String {
        self.with_state(|s| match &s.warning_map {
            Some(map) => warning_map::to_geojson_at(map, Utc::now()),
            None => r#"{"type":"FeatureCollection","features":[]}"#.to_string(),
        })
    }

    /// Hit-test warning polygons at a coordinate and format the validity range
    /// in the warning's own UTC offset rather than UTC or device local time.
    pub fn hit_test_warning(&self, lat: f64, lon: f64) -> Option<FfiWarningPopup> {
        self.with_state(|s| {
            let now = Utc::now();
            let area = s.warning_map.as_ref().and_then(|m| m.hit_test_at(lat, lon, now))?;
            let (r, g, b) = area.color;
            let validity = regenschirm_core::alerts::validity_text_at(
                area.onset.as_deref(),
                area.expires.as_deref(),
                &s.units,
                now,
            );
            Some(FfiWarningPopup {
                event: area.event.clone(), severity: area.severity.clone(),
                color_hex: format!("#{:02x}{:02x}{:02x}", (r * 255.0).round() as u8, (g * 255.0).round() as u8, (b * 255.0).round() as u8),
                headline: area.headline.clone(), description: area.description.clone(),
                instruction: area.instruction.clone(), expires: area.expires.clone(),
                validity,
                scope: area.scope.into(),
                scope_label: alerts::scope_label(area.scope),
                area_desc: area.area_desc.clone(),
            })
        })
    }

    /// `frame_index` indexes the radar frame timestamps; the matching 5-minute
    /// storm bucket is derived from that frame's timestamp. Without any radar
    /// timeline (DMI/FMI lightning map) all recent strikes are returned.
    pub fn storms_geojson(&self, frame_index: u32) -> FfiStormGeoJson {
        let radar_available = self
            .loc()
            .map(|(lat, lon, _)| regenschirm_core::provider::capabilities_for(lat, lon).radar)
            .unwrap_or(false);
        self.with_state(|s| {
            let bucket = s.radar.as_ref()
                .and_then(|r| r.radar.get(frame_index as usize))
                .and_then(|f| storms::bucket_ts(&f.timestamp))
                .or_else(|| {
                    s.radar_frames_state.as_ref()
                        .and_then(|frames| frames.timestamps().get(frame_index as usize).cloned())
                        .and_then(|ts| storms::bucket_ts(&ts))
                });
            let now_bucket = storms::bucket_epoch(Utc::now().timestamp()) + frame_index as i64;
            let bucket = storms::display_bucket(radar_available, bucket, now_bucket);
            match &s.storms {
                Some(data) => {
                    let (polygons, points) = storms::to_geojson(data, bucket);
                    let arrows = storms::motion_arrows_geojson(data, bucket);
                    let tracks = storms::cluster_tracks_geojson(data);
                    FfiStormGeoJson {
                        polygons, points, arrows, tracks, has_areas: data.has_areas(),
                    }
                }
                None => FfiStormGeoJson {
                    polygons: r#"{"type":"FeatureCollection","features":[]}"#.into(),
                    points: r#"{"type":"FeatureCollection","features":[]}"#.into(),
                    arrows: r#"{"type":"FeatureCollection","features":[]}"#.into(),
                    tracks: r#"{"type":"FeatureCollection","features":[]}"#.into(),
                    has_areas: false,
                },
            }
        })
    }

    /// Active storm cells and clusters around the current location, sorted by
    /// severity and distance with preformatted labels.
    pub fn storm_monitor(&self) -> Vec<FfiStormMonitorEntry> {
        self.with_state(|s| {
            let (Some(lat), Some(lon)) = (s.lat, s.lon) else { return Vec::new() };
            let Some(data) = s.storms.as_ref() else { return Vec::new() };
            data.monitor_entries(lat, lon, Utc::now(), &s.units)
                .into_iter()
                .map(|entry| FfiStormMonitorEntry {
                    lat: entry.lat,
                    lon: entry.lon,
                    distance_km: entry.distance_km,
                    direction_from_user: entry.direction_from_user,
                    category_label: entry.category_label,
                    color_hex: entry.color_hex.to_string(),
                    movement_text: entry.movement_text,
                    lightning_text: entry.lightning_text,
                    hail_text: entry.hail_text,
                    detail_line: entry.detail_line,
                })
                .collect()
        })
    }

    pub fn search_city(&self, query: String) -> Result<Vec<FfiPlace>, FfiError> {
        let query: String = query.chars().take(200).collect();
        let lang = regenschirm_core::i18n::lang().code();
        location::search_city(&query, lang).map(|places| {
            places.into_iter().map(|p: Place| FfiPlace { name: p.name, lat: p.lat, lon: p.lon }).collect()
        }).map_err(err)
    }

    pub fn ip_location(&self) -> Result<FfiLocation, FfiError> {
        let (lat, lon, city) = location::ip_location().map_err(err)?;
        self.with_state(|s| s.last_ip = Some((lat, lon)));
        Ok(FfiLocation { lat, lon, city, ip: true })
    }

    /// Cache-backed preview for the saved-places list; `fetch_stale` refreshes
    /// missing entries from the network. State is cloned out first, then each
    /// place loads/fetches in parallel scoped threads without holding the mutex.
    pub fn saved_places_preview(&self, fetch_stale: bool) -> Vec<FfiSavedPlacePreview> {
        let (saved_json, cache, units, tz) = self.with_state(|s| {
            (
                s.settings.saved_locations.clone(),
                s.cache.clone(),
                s.units,
                if s.tz.is_empty() { "Etc/UTC".to_string() } else { s.tz.clone() },
            )
        });
        let saved: Vec<SavedLocation> = location::parse_saved(&saved_json);
        std::thread::scope(|scope| {
            let handles: Vec<_> = saved.into_iter().map(|place| {
                let cache = &cache;
                let tz = &tz;
                scope.spawn(move || {
                    let mut cur = cache.load::<CurrentResponse>("current", place.lat, place.lon, ttl::CURRENT_TTL_SECS as i64).map(|(v, _)| v);
                    let mut al = regenschirm_core::provider::cached_alerts(
                        cache, place.lat, place.lon, ttl::ALERTS_TTL_SECS as i64,
                    ).map(|(v, _)| v);
                    if fetch_stale && (cur.is_none() || al.is_none()) {
                        if cur.is_none() {
                            cur = api::current_weather(place.lat, place.lon, tz).ok();
                            if let Some(c) = &cur { cache.save("current", place.lat, place.lon, c); }
                        }
                        if al.is_none() {
                            // Failed refresh: keep showing the stored answer while it is at most a day old.
                            al = regenschirm_core::provider::alerts_cached(cache, place.lat, place.lon, tz)
                                .ok()
                                .or_else(|| {
                                    regenschirm_core::provider::cached_alerts(
                                        cache, place.lat, place.lon, regenschirm_core::cache::MAX_AGE_SECS,
                                    ).map(|(value, _)| value)
                                });
                        }
                    }
                    FfiSavedPlacePreview {
                        name: place.name, lat: place.lat, lon: place.lon,
                        icon: cur.as_ref().and_then(|c| c.weather.icon.clone()),
                        temp_c: cur.as_ref().and_then(|c| c.weather.temperature),
                        temp_text: cur.as_ref().and_then(|c| c.weather.temperature).map(|t| units.temperature(t)),
                        has_warning: al.as_ref().is_some_and(|a| {
                            visible_alerts(a, Utc::now()).iter().any(|alert| !alert.is_cancel)
                        }),
                        alert_filter: place
                            .alert_filter
                            .unwrap_or_default()
                            .into_iter()
                            .collect(),
                    }
                })
            }).collect();
            handles.into_iter().map(|handle| {
                handle.join().unwrap_or_else(|_| FfiSavedPlacePreview {
                    name: String::new(), lat: 0.0, lon: 0.0, icon: None, temp_c: None,
                    temp_text: None, has_warning: false, alert_filter: HashMap::new(),
                })
            }).collect()
        })
    }

    /// Side-by-side 5-day comparison of the saved places from the preview cache.
    pub fn compare_places(&self, fetch_stale: bool) -> Vec<FfiPlaceComparison> {
        let (saved_json, cache, tz, units, extend, confidence) = self.with_state(|s| {
            (
                s.settings.saved_locations.clone(),
                s.cache.clone(),
                if s.tz.is_empty() { "Etc/UTC".to_string() } else { s.tz.clone() },
                s.units,
                s.settings.horizon_extend,
                s.settings.confidence_band,
            )
        });
        let places = location::parse_saved(&saved_json);
        regenschirm_core::compare::compare_places(
            &cache, &places, &tz, fetch_stale, extend, confidence, Utc::now(),
        )
            .into_iter()
            .map(|p| FfiPlaceComparison {
                name: p.name, lat: p.lat, lon: p.lon,
                temp_text: p.temperature.map(|t| units.temperature(t)),
                icon: p.icon,
                condition: p.condition.as_deref().map(|c| viewmodel::condition_text(Some(c))),
                alert_count: p.alert_count,
                max_alert_severity: p.max_alert_severity,
                has_civil_alert: p.has_civil_alert,
                days: p.days.into_iter().map(|d| FfiCompareDay {
                    date: d.date.to_string(),
                    weekday: viewmodel::weekday_short(d.date.weekday()),
                    icon: d.icon,
                    tmin_text: d.tmin.map(|t| units.temperature(t)),
                    tmax_text: d.tmax.map(|t| units.temperature(t)),
                    precip_text: d.precip_known.then(|| units.precip(d.precip_sum)),
                }).collect(),
            })
            .collect()
    }

    /// `year <= 0` means the last five occurrences; otherwise that single year.
    pub fn fetch_history(&self, month: u32, day: u32, year: i32) -> Result<FfiHistoryModel, FfiError> {
        let (lat, lon, tz) = self.loc()?;
        let cache = self.with_state(|s| s.cache.clone());
        let units = self.with_state(|s| s.units);
        let choice = if year <= 0 { YearChoice::LastFive } else { YearChoice::Year(year) };
        let today = chrono::Local::now().date_naive();
        let dates = history::target_dates(month, day, choice, today);
        let entries = history::fetch_dates(&cache, lat, lon, &tz, &dates).map_err(err)?;
        let model = viewmodel::HistoryModel::from_entries(&entries);
        let summary = history::Summary::from_entries(&entries);
        Ok(FfiHistoryModel {
            rows: model.rows.iter().map(|d| FfiDailyRow {
                date: d.date.to_string(), weekday: d.weekday.clone(), tmin: d.tmin, tmax: d.tmax,
                precip_sum: d.precip_sum, prob_max: d.prob_max, prob_text: "–".into(),
                tmin_text: d.tmin.map(|v| units.temperature(v)),
                tmax_text: d.tmax.map(|v| units.temperature(v)),
                precip_text: if d.precip_known { units.precip(d.precip_sum) } else { "–".into() },
                wind_text: d.wind_max.map(|v| units.wind(v)),
                gust_text: d.gust_max.map(|v| units.wind(v)),
                sunshine_text: d.sunshine_min.map(|m| format!("{} h", units.number(m / 60.0, 1))),
                icon: d.icon.clone(),
                wind_max: d.wind_max, gust_max: d.gust_max, sunshine_min: d.sunshine_min,
                precip_q10: None, precip_q90: None, precip_range_text: None,
                periods: d.periods.iter().map(|(t, p, known, k, i)| FfiDayPeriod {
                    temp_max: *t, precip_sum: *p,
                    temp_text: t.map(|v| units.temperature(v)),
                    precip_text: if *known { units.precip(*p) } else { "–".into() },
                    kind: k.clone(), icon: i.clone(),
                }).collect(),
            }).collect(),
            days_with_data: summary.as_ref().map(|s| s.days_with_data as u32).unwrap_or(0),
            avg_tmin: model.avg_tmin, avg_tmax: model.avg_tmax,
            avg_tmin_text: model.avg_tmin.map(|v| units.temperature(v)),
            avg_tmax_text: model.avg_tmax.map(|v| units.temperature(v)),
            min_temp: model.min_temp, max_temp: model.max_temp,
            rainy_days: model.rainy_days as u32, avg_precip_mm: model.avg_precip_mm.unwrap_or(0.0),
            avg_precip_text: model.avg_precip_mm.map(|v| units.precip(v)).unwrap_or_else(|| "–".into()),
            avg_sunshine_h: model.avg_sunshine_h,
            avg_sunshine_text: model.avg_sunshine_h.map(|h| format!("{} h", units.number(h, 1))),
        })
    }

    /// One-shot notification check for Android WorkManager (blocking).
    /// Coordinates, settings and bookkeeping are passed explicitly because the
    /// worker uses a fresh client; only enabled channels due by cooldown/window
    /// are fetched. Returns new events plus updated `notified_alerts`/cooldown
    /// fields to persist, and `should_retry` when any enabled feed failed. The
    /// state mutex is only used to clone the cache; language is applied globally.
    pub fn check_notifications(&self, lat: f64, lon: f64, tz: String, settings: FfiAppSettings, system_language: String, clock_12h: bool) -> FfiNotificationCheckResult {
        check_notifications_inner(
            self, lat, lon, tz, settings, system_language, clock_12h,
            alerts_for_notification_check,
        )
    }

    /// Warning check for the saved places only (blocking). The worker calls it
    /// when it has no usable position of its own: Android hides the location
    /// from a background app, but the saved places do not depend on it. All
    /// other channels keep their bookkeeping unchanged.
    pub fn check_saved_place_notifications(&self, tz: String, settings: FfiAppSettings, system_language: String, clock_12h: bool) -> FfiNotificationCheckResult {
        let settings: AppSettings = settings.into();
        apply_lang(&settings, &system_language);
        let units = effective_units(&settings, &system_language, clock_12h);
        let cache = self.with_state(|s| s.cache.clone());
        let saved = location::parse_saved(&settings.saved_locations);
        let (events, notified_alerts, should_retry, _) = check_saved_places(
            &cache, &saved, &settings, &units, &tz, settings.notified_alerts.clone(),
        );
        FfiNotificationCheckResult {
            events: events.into_iter().map(Into::into).collect(),
            notified_alerts,
            last_rain_notify: settings.last_rain_notify,
            last_storm_notify: settings.last_storm_notify,
            last_pollen_notify_date: settings.last_pollen_notify_date,
            last_aurora_notify: settings.last_aurora_notify,
            should_retry,
            // Only saved places were checked; the active place's warnings are unknown.
            active_alert_ids: None,
        }
    }

    pub fn report(&self) -> Option<FfiReport> {
        self.with_state(|s| {
            s.report.as_ref().and_then(|o| o.as_ref()).map(|r| FfiReport {
                region: r.region.clone(),
                area_name: r.area_name.clone(),
                office: r.office.clone(),
                issued: r.issued.clone(),
                headline: r.headline.clone(),
                synoptic: r.synoptic.clone(),
                warn_short: r.warn_short.clone(),
                warn_medium: r.warn_medium.clone(),
                forecasts: r.forecasts.iter().map(|f| FfiLabelValue {
                    label: f.title.clone(), value: f.text.clone(),
                }).collect(),
                share_text: regenschirm_core::report::format_share_text(r, &s.units),
            })
        })
    }

    /// Snapshot for Android home-screen widgets and Wear OS tiles/complications
    /// (blocking; callers run it on `Dispatchers.IO`). Refreshes settings and
    /// location, then fetches every stale source plus storm/radar nowcast in
    /// parallel scoped threads, reusing cache entries inside TTLs. The state
    /// mutex only guards short reads/writes; HTTP and PNG decode happen unlocked.
    /// `include_radar_image` adds up to six small frames for phone widgets; watch
    /// clients pass false to skip radar rendering and only take nowcast samples.
    #[allow(clippy::too_many_arguments)]
    pub fn widget_snapshot(&self, lat: f64, lon: f64, place: String, tz: String, settings: FfiAppSettings, system_language: String, clock_12h: bool, include_radar_image: bool) -> FfiWidgetSnapshot {
        self.update_settings(settings, system_language, clock_12h);
        let automatic = place.is_empty();
        self.set_location(lat, lon, place.clone(), automatic, tz.clone());
        // Widgets and watch faces refresh far more often than the sources
        // change: reuse cached answers still inside their TTL. Glance/Wear
        // timeouts are short, so fetch the rest in parallel and use a tiny
        // radar crop instead of the full configured coverage.
        let stale = self.stale_sources();
        let (units, generation) = self.with_state(|s| (s.units, s.generation));
        let need_place = automatic && !self.with_state(|s| s.place_resolved);
        let radar_frames_slot = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            if need_place {
                scope.spawn(|| { let _ = self.resolve_place(); });
            }
            if stale.current { scope.spawn(|| { let _ = self.fetch_current(); }); }
            if stale.weather { scope.spawn(|| { let _ = self.fetch_weather(); }); }
            if stale.alerts { scope.spawn(|| { let _ = self.fetch_alerts(); }); }
            if stale.sun { scope.spawn(|| { let _ = self.fetch_sun(); }); }
            if stale.air { scope.spawn(|| { let _ = self.fetch_air(); }); }
            if stale.uv { scope.spawn(|| { let _ = self.fetch_uv(); }); }
            if stale.pollen { scope.spawn(|| { let _ = self.fetch_pollen(); }); }
            scope.spawn(|| {
                let Ok((lat, lon, _)) = self.loc() else { return };
                if !regenschirm_core::provider::capabilities_for(lat, lon).storms { return; }
                match regenschirm_core::provider::storms_local(lat, lon, Utc::now()) {
                    Ok(resp) => self.with_state(|s| if s.still_at_gen(lat, lon, generation) {
                        s.storms = Some(resp);
                        s.storms_saved = Some(now_epoch());
                        s.mark("storms");
                    }),
                    Err(_) => self.with_state(|s| if s.still_at_gen(lat, lon, generation) {
                        s.expire_stale_storms(now_epoch());
                    }),
                }
            });
            scope.spawn(|| {
                let Ok((lat, lon, tz)) = self.loc() else { return };
                if regenschirm_core::provider::resolve(lat, lon) != regenschirm_core::provider::ProviderId::Dwd {
                    let caps = regenschirm_core::provider::capabilities_for(lat, lon);
                    // Watch/widget clients only need the nowcast unless they
                    // render the scope image; do not download 24-30 PNGs.
                    // A small crop keeps the 200 px widget scope detailed; the
                    // map setting would send a much coarser national image.
                    // Providers with a shared quota (KNMI) check the selected
                    // widget frames in their own pre-flight.
                    let frames = if caps.radar && include_radar_image {
                        regenschirm_core::provider::widget_radar_frames(lat, lon, "100km").unwrap_or_default()
                    } else {
                        RadarFrames::default()
                    };
                    let rain = if caps.rain_nowcast {
                        // Same crop as the widget frames above so the radar
                        // bodies are shared through the response cache.
                        regenschirm_core::provider::rain_nowcast(lat, lon, &tz, Utc::now(), "100km")
                            .ok()
                            .flatten()
                    } else {
                        None
                    };
                    let widget_frames = if include_radar_image {
                        frames.frames.iter().filter_map(|(ts, data)| {
                            // National composites are not centred on the user;
                            // crop 50 km around the place before downscaling.
                            let crop_or_scale = |img: &regenschirm_core::radar::RadarOverlayImage| {
                                radar::crop_overlay_around(img, lat, lon, 50_000.0, 200)
                                    .unwrap_or_else(|| {
                                        let (w, h, rgba) = radar::downscale_rgba(
                                            &img.rgba, img.width, img.height, 200,
                                        );
                                        regenschirm_core::radar::RadarOverlayImage {
                                            width: w, height: h, rgba,
                                            north: img.north, south: img.south,
                                            west: img.west, east: img.east,
                                        }
                                    })
                            };
                            let img = match data {
                                RadarFrameData::Overlay(img) => crop_or_scale(img),
                                RadarFrameData::Png { bytes, north, south, west, east, dim } => {
                                    let owned = radar::overlay_from_png(bytes, *north, *south, *west, *east, *dim)?;
                                    crop_or_scale(&owned)
                                }
                                _ => return None,
                            };
                            let label = api::parse_ts(ts)
                                .map(|t| units.clock(&t))
                                .unwrap_or_else(|| ts.clone());
                            Some(FfiRadarWidgetFrame {
                                label,
                                image: FfiRadarOverlayImage {
                                    width: img.width, height: img.height,
                                    north: img.north, south: img.south,
                                    west: img.west, east: img.east, rgba: img.rgba,
                                },
                            })
                        }).collect()
                    } else {
                        Vec::new()
                    };
                    *radar_frames_slot.lock().unwrap() = widget_frames;
                    let quota = frames.quota;
                    self.with_state(|s| if s.still_at_gen(lat, lon, generation) {
                        // Keep widget-trimmed frames out of the shared radar
                        // timeline; only quota metadata belongs in client state.
                        s.radar_frames_state = quota.map(|quota| RadarFrames {
                            quota: Some(quota), ..RadarFrames::default()
                        });
                        s.rain_nowcast_value = rain;
                        s.mark("radar");
                    });
                    return;
                }
                let now = chrono::Local::now();
                // Phone widgets need the 50 km scope image; Wear OS only needs
                // the cheap 20 km point samples for the rain nowcast.
                let (cache_name, distance) = if include_radar_image {
                    ("widget_radar_50km", 50_000)
                } else {
                    ("widget_radar_20km", 20_000)
                };
                let round2 = |v: f64| (v * 100.0).round() / 100.0;
                let (req_lat, req_lon) = (round2(lat), round2(lon));
                let date = floor5(now - chrono::Duration::minutes(15)).to_rfc3339();
                let last = floor5(now + chrono::Duration::hours(2)).to_rfc3339();
                let cache = self.with_state(|s| s.cache.clone());
                let resp = match cache.load::<RadarResponse>(
                    cache_name, req_lat, req_lon, ttl::RADAR_TTL_SECS as i64,
                ) {
                    Some((cached, _)) if !cached.radar.is_empty() => cached,
                    _ => match api::radar(req_lat, req_lon, distance, &date, &last) {
                        Ok(resp) => {
                            if !resp.radar.is_empty() {
                                cache.save(cache_name, req_lat, req_lon, &resp);
                            }
                            resp
                        }
                        Err(_) => return,
                    },
                };
                let samples = radar::samples_from_response(&resp, lat, lon, Utc::now());
                // Only phone widgets render the scope images; Wear OS skips the
                // Mercator decode/render entirely. Six PNG-sized 200 px frames
                // keep the Glance RemoteViews binder payload small.
                let frames = if include_radar_image {
                    let now = Utc::now();
                    let timestamps: Vec<String> = resp.radar.iter()
                        .map(|frame| frame.timestamp.clone()).collect();
                    let candidates = radar::widget_fetch_indices(
                        &timestamps, now, radar::WIDGET_RADAR_FRAMES, radar::WIDGET_FALLBACK_5MIN,
                    );
                    let decoded: Vec<(String, FfiRadarWidgetFrame)> = resp.bbox.as_ref().map(|bbox| {
                        candidates.iter().filter_map(|&index| {
                            let frame = resp.radar.get(index)?;
                            let grid = radar::decode(&frame.precipitation_5, bbox).ok()?;
                            let img = radar::render_mercator_rgba(&grid, 200)?;
                            let label = api::parse_ts(&frame.timestamp)
                                .map(|ts| units.clock(&ts))
                                .unwrap_or_else(|| frame.timestamp.clone());
                            Some((frame.timestamp.clone(), FfiRadarWidgetFrame {
                                label,
                                image: FfiRadarOverlayImage {
                                    width: img.width, height: img.height,
                                    north: img.north, south: img.south,
                                    west: img.west, east: img.east, rgba: img.rgba,
                                },
                            }))
                        }).collect()
                    }).unwrap_or_default();
                    let has_current = decoded.iter().any(|(ts, _)| {
                        api::parse_ts(ts).is_some_and(|t| t.with_timezone(&Utc) <= now)
                    });
                    if has_current {
                        let decoded_ts: Vec<String> =
                            decoded.iter().map(|(ts, _)| ts.clone()).collect();
                        let keep_indices = radar::select_widget_radar_indices(
                            &decoded_ts, now, radar::WIDGET_RADAR_FRAMES,
                        );
                        let mut keep = vec![false; decoded.len()];
                        for index in keep_indices {
                            if let Some(slot) = keep.get_mut(index) {
                                *slot = true;
                            }
                        }
                        decoded.into_iter()
                            .zip(keep)
                            .filter_map(|((_, frame), keep)| keep.then_some(frame))
                            .collect()
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                };
                *radar_frames_slot.lock().unwrap() = frames;
                self.with_state(|s| if s.still_at_gen(lat, lon, generation) {
                    s.rain_samples = samples;
                    s.mark("radar");
                });
            });
        });
        let snap = self.snapshot();
        let radar_frames = radar_frames_slot.into_inner().unwrap();
        let radar_now = radar_frames.first().map(|f| f.image.clone());
        let warning = snap.alerts.iter().find(|a| !a.is_cancel).map(|a| {
            if a.event.is_empty() { a.headline.clone() } else { a.event.clone() }
        });
        let sunrise_text = snap.sunrise.as_deref().and_then(api::parse_ts).map(|ts| units.clock(&ts));
        let sunset_text = snap.sunset.as_deref().and_then(api::parse_ts).map(|ts| units.clock(&ts));
        let (rain_nowcast_short, storm_nowcast_short, has_rain_nowcast) = self.with_state(|s| {
            let rain = s.rain_nowcast();
            (
                viewmodel::nowcast_short(rain.as_ref()),
                viewmodel::storm_nowcast_short(s.storm_nowcast().as_ref()),
                rain.is_some(),
            )
        });
        let hourly_summary = self.hourly_overview(false);
        let (aqi_label, aqi_primary, aqi_tone_hex) = self.with_state(|s| {
            let Some(air) = s.air.as_ref() else { return (None, None, None) };
            let Some(aqi) = air.current.european_aqi else { return (None, None, None) };
            let level = AqiLevel::from_aqi(aqi);
            let primary = air.current.pm2_5
                .map(|v| format!("{} · {}", tr("PM2.5"), s.units.concentration(v)))
                .or_else(|| air.current.pm10.map(|v| format!("{} · {}", tr("PM10"), s.units.concentration(v))))
                .or_else(|| air.current.ozone.map(|v| format!("{} · {}", tr("Ozone"), s.units.concentration(v))))
                .or_else(|| air.current.nitrogen_dioxide.map(|v| format!("{} · {}", tr("Nitrogen dioxide"), s.units.concentration(v))));
            (Some(tr(level.key())), primary, tone_hex(Some(tone::aqi(level))))
        });
        FfiWidgetSnapshot {
            place: snap.place.clone(),
            temp_c: snap.temp_c, temp_text: snap.temp_text.clone().unwrap_or_default(),
            icon: snap.icon.clone(),
            condition: viewmodel::condition_text(snap.condition.as_deref()),
            today_min_c: snap.today_min, today_max_c: snap.today_max,
            today_min_text: snap.today_min_text.clone(), today_max_text: snap.today_max_text.clone(),
            wind_kmh: snap.wind_kmh, gust_kmh: snap.gust_kmh,
            wind_text: snap.wind_text.clone(), gust_text: snap.gust_text.clone(),
            warning,
            rain_nowcast: snap.rain_nowcast.clone(), storm_nowcast: snap.storm_nowcast.clone(),
            rain_nowcast_short, storm_nowcast_short,
            has_rain_nowcast,
            next_hours: snap.hourly.iter().take(5).cloned().collect(),
            sunrise: snap.sunrise.clone(), sunset: snap.sunset.clone(),
            sunrise_text, sunset_text,
            uv_index: snap.uv_index, pollen_label: snap.pollen_label.clone(), aqi: snap.aqi,
            has_active_civil_alert: snap.has_active_civil_alert,
            civil_alert_headline: snap.alerts.iter()
                .find(|a| a.is_civil && !a.is_cancel)
                .map(|a| if a.headline.is_empty() { a.event.clone() } else { a.headline.clone() }),
            next_24h: snap.hourly.iter().take(24).cloned().collect(),
            hourly_summary,
            daily: snap.daily.iter().take(10).cloned().collect(),
            aqi_label, aqi_primary, aqi_tone_hex,
            radar_now,
            radar_frames,
            // Read after the fetch scope: reflects the data actually served
            // (fresh fetch or cached answer), untouched by retry backoff stamps.
            current_saved_at: self.with_state(|s| s.current_saved.unwrap_or(0)),
        }
    }

    /// Translate `msgid` using the process-global core language.
    pub fn tr(&self, msgid: String) -> String {
        tr(&msgid)
    }

    /// Format an RFC3339 timestamp in the selected 12/24-hour clock. Reads the
    /// flag without taking the state mutex so render-time calls never block.
    pub fn format_clock(&self, timestamp: String) -> String {
        let clock_12h = self.clock_12h.load(Ordering::Relaxed);
        api::parse_ts(&timestamp)
            .map(|ts| units::format_hhmm(&ts.format("%H:%M").to_string(), clock_12h))
            .unwrap_or(timestamp)
    }
}

/// Local date, ten-day range, timezone and local clock for a tapped station,
/// based on the station's own offset rather than the active place.
fn station_detail_time(
    lat: f64,
    lon: f64,
    now_utc: DateTime<Utc>,
) -> (String, String, String, DateTime<FixedOffset>) {
    let offset = regenschirm_core::provider::place_offset(lat, lon, now_utc);
    let today = now_utc.with_timezone(&offset).date_naive();
    let last_day = today + chrono::Duration::days(10);
    (
        format!("{}T00:00:00{}", today, offset),
        format!("{}T00:00:00{}", last_day, offset),
        offset.to_string(),
        now_utc.with_timezone(&offset),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use regenschirm_core::cache::MAX_AGE_SECS;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn scratch(name: &str) -> std::path::PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-ffi-client-{name}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed),
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn expired_storm_data_is_dropped_after_failed_refresh() {
        let dir = scratch("storms");
        let (lat, lon) = (52.52, 13.405);
        let client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        client.set_location(lat, lon, "Berlin".into(), false, "Europe/Berlin".into());
        let generation = client.with_state(|s| s.generation);
        client.with_state(|s| {
            s.storms = Some(StormData::default());
            s.storms_saved = Some(now_epoch() - 21 * 60);
        });
        client.mark_storms_failed(lat, lon, generation);
        assert!(client.with_state(|s| s.storms.is_none()));

        client.with_state(|s| {
            s.storms = Some(StormData::default());
            s.storms_saved = Some(now_epoch() - 5 * 60);
        });
        client.mark_storms_failed(lat, lon, generation);
        assert!(client.with_state(|s| s.storms.is_some()));
        assert!(client.with_state(|s| s.fetched.contains_key("storms")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_cached_saves_and_reloads_negative_result() {
        let dir = scratch("negative");
        let (lat, lon) = (52.52, 13.405);
        let client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        client.set_location(lat, lon, "Berlin".into(), false, "Europe/Berlin".into());
        let generation = client.with_state(|s| s.generation);
        let cache = client.with_state(|s| s.cache.clone());
        client.finish_cached(
            lat, lon, generation, |_| true, "flood", ttl::FLOOD_TTL_SECS,
            Ok(None::<FloodReport>),
            |s, resp| s.flood = Some(resp.clone()),
            |resp| cache.save("flood", lat, lon, resp),
        ).unwrap();
        assert!(client.with_state(|s| matches!(s.flood, Some(None))));
        assert!(!client.stale_sources().flood);

        let reloaded = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        reloaded.set_location(lat, lon, "Berlin".into(), false, "Europe/Berlin".into());
        assert!(reloaded.with_state(|s| matches!(s.flood, Some(None))));
        assert!(!reloaded.stale_sources().flood);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_region_refetch_only_uses_dwd_region_table() {
        let dir = scratch("non-dwd-alerts");
        let (lat, lon) = (49.61, 6.13);
        let cache = Cache::new(dir.clone());
        cache.save("report", lat, lon, &Some(DwdReport {
            region: "LU".into(),
            area_name: "Luxembourg".into(),
            office: "MeteoLux".into(),
            issued: "2026-12-23T08:00:00+01:00".into(),
            headline: "Luxembourg report".into(),
            synoptic: String::new(),
            warn_short: String::new(),
            warn_medium: String::new(),
            forecasts: Vec::new(),
        }));
        let client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        client.set_location(lat, lon, "Luxemburg".into(), false, "Europe/Luxembourg".into());
        assert!(client.with_state(|s| s.report.as_ref().and_then(|o| o.as_ref()).is_some()));
        assert!(!client.with_state(|s| s.report_region_refetch(lat, lon, None)));
        assert!(!client.with_state(|s| s.report_region_refetch(lat, lon, Some("Saarland"))));

        // DWD places still refetch when alerts resolve a different report region.
        let (de_lat, de_lon) = (52.40, 13.40);
        client.set_location(de_lat, de_lon, "Berlin".into(), false, "Europe/Berlin".into());
        assert!(client.with_state(|s| s.report_region_refetch(de_lat, de_lon, Some("Brandenburg"))));
        assert!(!client.with_state(|s| s.report_region_refetch(de_lat, de_lon, Some("Berlin"))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn out_of_order_report_completion_is_rejected() {
        let dir = scratch("report-race");
        let (lat, lon) = (52.40, 13.40);
        let client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        client.set_location(lat, lon, "Berlin".into(), false, "Europe/Berlin".into());
        let generation = client.with_state(|s| s.generation);
        let cache = client.with_state(|s| s.cache.clone());
        // While the Berlin report request is in flight, alerts resolve Brandenburg.
        client.with_state(|s| s.report_state = Some("Brandenburg".into()));
        let report = DwdReport {
            region: "Berlin".into(),
            area_name: "Berlin".into(),
            office: "DWD".into(),
            issued: "2026-12-23T08:00:00+01:00".into(),
            headline: "Berlin report".into(),
            synoptic: String::new(),
            warn_short: String::new(),
            warn_medium: String::new(),
            forecasts: Vec::new(),
        };
        client.finish_report(lat, lon, generation, None, Ok(Some(report))).unwrap();
        assert!(client.with_state(|s| s.report.is_none()));
        assert!(cache.load::<Option<DwdReport>>("report", lat, lon, MAX_AGE_SECS).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn map_layers_export_verified_legends_and_stable_timelines() {
        let dir = scratch("map-legends");
        let client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        client.set_location(52.52, 13.405, "Berlin".into(), false, "Europe/Berlin".into());
        let dwd = client.list_map_layers();
        assert_eq!(dwd.len(), 4);
        let temp = dwd.iter().find(|l| l.id == "model-temp").unwrap();
        assert_eq!(temp.kind, FfiMapLayerKind::Temperature);
        assert_eq!(temp.legend.style, FfiMapLayerLegendStyle::ColorScale);
        assert_eq!(temp.legend.unit, "°C");
        assert!(!temp.legend.period.is_empty() && !temp.legend.description.is_empty());
        assert!(temp.legend.stops.len() >= 10);
        let wind = dwd.iter().find(|l| l.id == "model-wind").unwrap();
        assert_eq!(wind.kind, FfiMapLayerKind::Wind);
        assert_eq!(wind.legend.style, FfiMapLayerLegendStyle::WindBarbs);
        assert_eq!(wind.legend.unit, "kt");
        assert!(wind.legend.stops.is_empty());
        let precip = dwd.iter().find(|l| l.id == "model-precip").unwrap();
        assert_eq!(precip.legend.unit, "mm / 3 h");
        assert!(precip.legend.stops.iter().any(|s| s.label == "0.1" || s.label == "0,1"));

        let timeline = client.map_layer_timeline("model-temp".into(), Vec::new());
        assert!(timeline.iter().any(|s| s.is_model));
        assert!(timeline.windows(2).all(|w| !w[0].is_model || w[1].is_model));

        client.set_location(43.65, -79.38, "Toronto".into(), false, "America/Toronto".into());
        let eccc = client.list_map_layers();
        assert_eq!(eccc.len(), 3);
        let eccc_wind = eccc.iter().find(|l| l.id == "model-wind").unwrap();
        assert_eq!(eccc_wind.legend.style, FfiMapLayerLegendStyle::WindArrows);
        assert!(!eccc_wind.legend.stops.is_empty());
        assert_eq!(eccc.iter().find(|l| l.id == "model-precip").unwrap().legend.unit, "mm");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn station_detail_uses_the_stations_own_timezone() {
        let now = DateTime::parse_from_rfc3339("2026-12-28T00:30:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let (date, last, tz, local) = station_detail_time(40.7128, -74.006, now);
        assert_eq!(tz, "-05:00");
        assert_eq!(date, "2026-12-27T00:00:00-05:00");
        assert_eq!(last, "2027-01-06T00:00:00-05:00");
        assert_eq!(local.date_naive().to_string(), "2026-12-27");
    }
}
