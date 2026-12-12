//! UniFFI bridge over `regenschirm-core` for Android and Wear OS.
//!
//! All methods are blocking; the platform calls them on a background
//! dispatcher. The internal mutex is only held to read/write state, never
//! during an HTTP request, so parallel fetches do not serialise.

uniffi::setup_scaffolding!();

use regenschirm_core::air::{AqiLevel, AirResponse};
use regenschirm_core::alerts::{self, visible_alerts};
use regenschirm_core::api::{self, AlertSource, AlertsResponse, CurrentResponse, RadarResponse, WeatherResponse};
use regenschirm_core::cache::{Cache, MAX_AGE_SECS};
use regenschirm_core::daily;
use regenschirm_core::fire_danger::{self, FireDangerReport};
use regenschirm_core::history::{self, YearChoice};
use regenschirm_core::i18n::{Lang, set_lang, tr, tr_fmt};
use regenschirm_core::location::{self, Place, SavedLocation};
use regenschirm_core::notifications::{self, NotificationChannel as CoreChannel};
use regenschirm_core::pollen::{self, PollenKind, PollenReport};
use regenschirm_core::pressure::{self, Analysis, Influence};
use regenschirm_core::radar::{self, Nowcast};
use regenschirm_core::report::{self, DwdReport};
use regenschirm_core::settings::{AppSettings, radar_request_for};
use regenschirm_core::storms::{self, StormData};
use regenschirm_core::sun::{self, SunResponse};
use regenschirm_core::tone::{self, Tone};
use regenschirm_core::ttl;
use regenschirm_core::units::{self, Units};
use regenschirm_core::uv::{self, DwdUvReport};
use regenschirm_core::viewmodel::{self, MetricKind};
use regenschirm_core::warning_map::{self, WarningMap};
use chrono::{DateTime, Datelike, FixedOffset, Timelike, Utc};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(uniffi::Error, Debug)]
pub enum FfiError {
    Message { msg: String },
}

impl std::fmt::Display for FfiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FfiError::Message { msg } => write!(f, "{msg}"),
        }
    }
}
impl std::error::Error for FfiError {}
fn err(e: String) -> FfiError { FfiError::Message { msg: e } }

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiAppSettings {
    pub location_mode: String,
    pub city_name: String,
    pub city_lat: f64,
    pub city_lon: f64,
    pub saved_locations: String,
    pub show_state: bool,
    pub language: String,
    pub unit_temperature: String,
    pub unit_wind: String,
    pub unit_pressure: String,
    pub unit_precipitation: String,
    pub unit_visibility: String,
    pub color_scheme: String,
    pub weather_background: bool,
    pub autoplay: bool,
    pub radar_coverage: String,
    pub notify_warnings: bool,
    pub notify_warning_min_severity: String,
    pub notify_rain: bool,
    pub notify_storms: bool,
    pub notify_pollen: bool,
    pub pollen_filter: Vec<String>,
    pub hidden_tiles: Vec<String>,
    pub pinned_tiles: Vec<String>,
    pub map_show_warnings: bool,
    pub notified_alerts: Vec<String>,
    pub last_rain_notify: i64,
    pub last_storm_notify: i64,
    pub last_pollen_notify_date: String,
}

impl From<FfiAppSettings> for AppSettings {
    fn from(s: FfiAppSettings) -> Self {
        AppSettings {
            location_mode: s.location_mode, city_name: s.city_name, city_lat: s.city_lat,
            city_lon: s.city_lon, saved_locations: s.saved_locations, language: s.language,
            show_state: s.show_state,
            unit_temperature: s.unit_temperature, unit_wind: s.unit_wind,
            unit_pressure: s.unit_pressure, unit_precipitation: s.unit_precipitation,
            unit_visibility: s.unit_visibility, color_scheme: s.color_scheme,
            weather_background: s.weather_background, autoplay: s.autoplay,
            radar_coverage: s.radar_coverage, notify_warnings: s.notify_warnings,
            notify_warning_min_severity: s.notify_warning_min_severity,
            notify_rain: s.notify_rain, notify_storms: s.notify_storms,
            notify_pollen: s.notify_pollen, pollen_filter: s.pollen_filter,
            hidden_tiles: s.hidden_tiles, pinned_tiles: s.pinned_tiles,
            map_show_warnings: s.map_show_warnings, notified_alerts: s.notified_alerts,
            last_rain_notify: s.last_rain_notify, last_storm_notify: s.last_storm_notify,
            last_pollen_notify_date: s.last_pollen_notify_date,
        }
    }
}

impl From<&AppSettings> for FfiAppSettings {
    fn from(s: &AppSettings) -> Self {
        FfiAppSettings {
            location_mode: s.location_mode.clone(), city_name: s.city_name.clone(),
            city_lat: s.city_lat, city_lon: s.city_lon, saved_locations: s.saved_locations.clone(),
            show_state: s.show_state,
            language: s.language.clone(), unit_temperature: s.unit_temperature.clone(),
            unit_wind: s.unit_wind.clone(), unit_pressure: s.unit_pressure.clone(),
            unit_precipitation: s.unit_precipitation.clone(),
            unit_visibility: s.unit_visibility.clone(), color_scheme: s.color_scheme.clone(),
            weather_background: s.weather_background, autoplay: s.autoplay,
            radar_coverage: s.radar_coverage.clone(), notify_warnings: s.notify_warnings,
            notify_warning_min_severity: s.notify_warning_min_severity.clone(),
            notify_rain: s.notify_rain, notify_storms: s.notify_storms,
            notify_pollen: s.notify_pollen, pollen_filter: s.pollen_filter.clone(),
            hidden_tiles: s.hidden_tiles.clone(), pinned_tiles: s.pinned_tiles.clone(),
            map_show_warnings: s.map_show_warnings, notified_alerts: s.notified_alerts.clone(),
            last_rain_notify: s.last_rain_notify, last_storm_notify: s.last_storm_notify,
            last_pollen_notify_date: s.last_pollen_notify_date.clone(),
        }
    }
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiPlace { pub name: String, pub lat: f64, pub lon: f64 }

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiLocation { pub lat: f64, pub lon: f64, pub city: Option<String>, pub ip: bool }

#[derive(uniffi::Record, Debug, Clone, Default)]
pub struct FfiStaleFlags {
    pub current: bool, pub weather: bool, pub alerts: bool, pub radar: bool,
    pub storms: bool, pub warning_map: bool, pub air: bool, pub uv: bool,
    pub sun: bool, pub pressure: bool, pub pollen: bool, pub biowetter: bool,
    pub fire_danger: bool, pub report: bool,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiMetricKind {
    Wind, Pressure, Visibility, Humidity, CloudCover, Precipitation, Sunshine,
    Sun, AirQuality, UvIndex, Moon, Pollen, Biowetter, FireDanger,
}

impl From<MetricKind> for FfiMetricKind {
    fn from(k: MetricKind) -> Self {
        match k {
            MetricKind::Wind => Self::Wind, MetricKind::Pressure => Self::Pressure,
            MetricKind::Visibility => Self::Visibility, MetricKind::Humidity => Self::Humidity,
            MetricKind::CloudCover => Self::CloudCover, MetricKind::Precipitation => Self::Precipitation,
            MetricKind::Sunshine => Self::Sunshine, MetricKind::Sun => Self::Sun,
            MetricKind::AirQuality => Self::AirQuality, MetricKind::UvIndex => Self::UvIndex,
            MetricKind::Moon => Self::Moon, MetricKind::Pollen => Self::Pollen,
            MetricKind::Biowetter => Self::Biowetter, MetricKind::FireDanger => Self::FireDanger,
        }
    }
}

impl From<FfiMetricKind> for MetricKind {
    fn from(k: FfiMetricKind) -> Self {
        match k {
            FfiMetricKind::Wind => Self::Wind, FfiMetricKind::Pressure => Self::Pressure,
            FfiMetricKind::Visibility => Self::Visibility, FfiMetricKind::Humidity => Self::Humidity,
            FfiMetricKind::CloudCover => Self::CloudCover, FfiMetricKind::Precipitation => Self::Precipitation,
            FfiMetricKind::Sunshine => Self::Sunshine, FfiMetricKind::Sun => Self::Sun,
            FfiMetricKind::AirQuality => Self::AirQuality, FfiMetricKind::UvIndex => Self::UvIndex,
            FfiMetricKind::Moon => Self::Moon, FfiMetricKind::Pollen => Self::Pollen,
            FfiMetricKind::Biowetter => Self::Biowetter, FfiMetricKind::FireDanger => Self::FireDanger,
        }
    }
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiAlertSource { Dwd, Nina, Katwarn, Biowapp, Lhp, Police }

impl From<AlertSource> for FfiAlertSource {
    fn from(source: AlertSource) -> Self {
        match source {
            AlertSource::Dwd => Self::Dwd,
            AlertSource::Nina => Self::Nina,
            AlertSource::Katwarn => Self::Katwarn,
            AlertSource::Biowapp => Self::Biowapp,
            AlertSource::Lhp => Self::Lhp,
            AlertSource::Police => Self::Police,
        }
    }
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiBriefingTarget {
    Alerts,
    Radar,
    Metric { kind: FfiMetricKind },
    Report,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiBriefingLevel { CivilAlert, Warning, Info, Calm }

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiBriefing {
    pub text: String,
    pub target: FfiBriefingTarget,
    pub level: FfiBriefingLevel,
}

impl From<viewmodel::BriefingModel> for FfiBriefing {
    fn from(b: viewmodel::BriefingModel) -> Self {
        let target = match b.target {
            viewmodel::BriefingTarget::Alerts => FfiBriefingTarget::Alerts,
            viewmodel::BriefingTarget::Radar => FfiBriefingTarget::Radar,
            viewmodel::BriefingTarget::Metric(kind) => {
                FfiBriefingTarget::Metric { kind: kind.into() }
            }
            viewmodel::BriefingTarget::Report => FfiBriefingTarget::Report,
        };
        let level = match b.level {
            viewmodel::BriefingLevel::CivilAlert => FfiBriefingLevel::CivilAlert,
            viewmodel::BriefingLevel::Warning => FfiBriefingLevel::Warning,
            viewmodel::BriefingLevel::Info => FfiBriefingLevel::Info,
            viewmodel::BriefingLevel::Calm => FfiBriefingLevel::Calm,
        };
        Self { text: b.text, target, level }
    }
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiAlert {
    pub id: i64, pub severity: Option<String>, pub event: String, pub headline: String,
    pub description: String, pub instruction: Option<String>, pub onset: String,
    pub expires: Option<String>, pub color_hex: String, pub validity: String,
    pub source: FfiAlertSource, pub source_label: String,
    pub area_desc: Option<String>, pub sender_name: Option<String>,
    pub is_cancel: bool,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiHourlyRecord {
    pub timestamp: String,
    pub time_text: String,
    pub temp_text: Option<String>,
    /// Preformatted one-line summary shown when this hour is selected.
    pub summary: String,
    pub temp_c: Option<f64>, pub precip_mm: Option<f64>, pub precip_prob: Option<f64>,
    pub humidity: Option<f64>, pub wind_kmh: Option<f64>, pub wind_dir: Option<f64>,
    pub gust_kmh: Option<f64>, pub icon: Option<String>, pub condition: Option<String>,
    pub solar: Option<f64>, pub sunshine_min: Option<f64>,
    /// Preformatted chart labels ("0,6 mm", "18,0 km/h", "N").
    pub precip_text: Option<String>, pub wind_text: Option<String>,
    pub wind_dir_text: Option<String>,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiDayPeriod {
    pub temp_max: Option<f64>, pub precip_sum: f64,
    pub temp_text: Option<String>, pub precip_text: String,
    pub kind: Option<String>, pub icon: Option<String>,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiDailyRow {
    pub date: String, pub weekday: String,
    pub tmin: Option<f64>, pub tmax: Option<f64>, pub precip_sum: f64, pub prob_max: f64,
    pub tmin_text: Option<String>, pub tmax_text: Option<String>,
    pub precip_text: String, pub wind_text: Option<String>, pub gust_text: Option<String>,
    pub sunshine_text: Option<String>,
    pub icon: Option<String>, pub wind_max: Option<f64>, pub gust_max: Option<f64>,
    pub sunshine_min: Option<f64>, pub periods: Vec<FfiDayPeriod>,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiMetricTile {
    pub kind: FfiMetricKind, pub title: String, pub value: String,
    /// Secondary line ("Gusts 32 km/h", "Dew point 5 °C", "8 h 12 min").
    pub sub: Option<String>,
    pub raw: Option<f64>, pub tone_hex: Option<String>,
    /// Opaque mix intensity of `tone_hex` over the card surface (0..1).
    pub tone_alpha: Option<f32>,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiSource { pub name: String, pub url: String }

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiDashboardSnapshot {
    pub place: String,
    pub automatic: bool,
    pub decimal_comma: bool,
    pub station: Option<String>,
    /// "Station name · 3,2 km · 52 m" (Linux hero format).
    pub station_text: Option<String>,
    pub condition: Option<String>,
    pub icon: Option<String>,
    pub timestamp: Option<String>,
    pub timestamp_text: Option<String>,
    pub temp_c: Option<f64>,
    pub feels_like_c: Option<f64>,
    /// Core-formatted strings ("21,5 °C") so frontends do not duplicate unit logic.
    pub temp_text: Option<String>,
    pub feels_like_text: Option<String>,
    pub today_min_text: Option<String>,
    pub today_max_text: Option<String>,
    pub wind_text: Option<String>,
    pub gust_text: Option<String>,
    pub sunrise: Option<String>,
    pub sunset: Option<String>,
    pub moon_phase: Option<String>,
    pub moon_illumination: Option<f64>,
    pub dew_point_c: Option<f64>,
    pub humidity: Option<f64>,
    pub pressure_hpa: Option<f64>,
    pub visibility_m: Option<f64>,
    pub cloud_cover: Option<f64>,
    pub precip_60_mm: Option<f64>,
    pub sunshine_60_min: Option<f64>,
    pub solar_60: Option<f64>,
    pub wind_kmh: Option<f64>,
    pub wind_dir: Option<f64>,
    pub gust_kmh: Option<f64>,
    pub uv_index: Option<f64>,
    pub aqi: Option<f64>,
    pub pollen_label: Option<String>,
    pub today_min: Option<f64>,
    pub today_max: Option<f64>,
    pub rain_nowcast: Option<String>,
    pub storm_nowcast: Option<String>,
    /// "dry" | "raining" | "starting" when radar covers the location.
    pub rain_kind: Option<String>,
    pub report_headline: Option<String>,
    pub report_issued: Option<String>,
    pub alerts: Vec<FfiAlert>,
    pub has_active_civil_alert: bool,
    pub briefing: Option<FfiBriefing>,
    pub hourly: Vec<FfiHourlyRecord>,
    pub daily: Vec<FfiDailyRow>,
    pub tiles: Vec<FfiMetricTile>,
    pub pinned: Vec<FfiMetricTile>,
    pub sources: Vec<FfiSource>,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiLabelValue { pub label: String, pub value: String }

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiScaleBand { pub range: String, pub meaning: String, pub tone_hex: Option<String> }

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiMetricDetailModel {
    pub kind: FfiMetricKind,
    pub title: String,
    pub value: String,
    pub current_rows: Vec<FfiLabelValue>,
    pub pollutants: Vec<FfiLabelValue>,
    pub dwd_uv_days: Vec<FfiLabelValue>,
    pub pollen_rows: Vec<FfiLabelValue>,
    pub biowetter_today: String,
    pub biowetter_recomms: Vec<String>,
    pub biowetter_outlook: Vec<String>,
    pub fire_danger_days: Vec<FfiLabelValue>,
    pub description: String,
    pub scale_bands: Vec<FfiScaleBand>,
    pub good_to_know: String,
    pub source: String,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiRadarOverlayImage {
    pub width: u32, pub height: u32,
    pub north: f64, pub south: f64, pub west: f64, pub east: f64,
    pub rgba: Vec<u8>,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiWarningPopup {
    pub event: String, pub severity: String, pub color_hex: String,
    pub headline: String, pub description: String,
    pub instruction: Option<String>, pub expires: Option<String>, pub validity: String,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiStormGeoJson { pub polygons: String, pub points: String }

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiSavedPlacePreview {
    pub name: String, pub lat: f64, pub lon: f64,
    pub icon: Option<String>, pub temp_c: Option<f64>, pub temp_text: Option<String>,
    pub has_warning: bool,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiHistoryModel {
    pub rows: Vec<FfiDailyRow>,
    pub days_with_data: u32,
    pub avg_tmin: Option<f64>, pub avg_tmax: Option<f64>,
    pub avg_tmin_text: Option<String>, pub avg_tmax_text: Option<String>,
    pub min_temp: Option<f64>, pub max_temp: Option<f64>,
    pub rainy_days: u32, pub avg_precip_mm: f64, pub avg_precip_text: String,
    pub avg_sunshine_h: Option<f64>, pub avg_sunshine_text: Option<String>,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiNotificationChannel { Warnings, CivilAlerts, Rain, Storms, Pollen }

impl From<CoreChannel> for FfiNotificationChannel {
    fn from(c: CoreChannel) -> Self {
        match c {
            CoreChannel::Warnings => Self::Warnings,
            CoreChannel::CivilAlerts => Self::CivilAlerts,
            CoreChannel::Rain => Self::Rain,
            CoreChannel::Storms => Self::Storms,
            CoreChannel::Pollen => Self::Pollen,
        }
    }
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiNotificationEvent {
    pub channel: FfiNotificationChannel, pub id: String,
    pub title: String, pub body: String, pub high_priority: bool,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiNotificationCheckResult {
    pub events: Vec<FfiNotificationEvent>,
    pub notified_alerts: Vec<String>,
    pub last_rain_notify: i64, pub last_storm_notify: i64,
    pub last_pollen_notify_date: String,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiRadarWidgetFrame {
    pub label: String,
    pub image: FfiRadarOverlayImage,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiWidgetSnapshot {
    pub place: String,
    pub temp_c: Option<f64>,
    pub temp_text: String,
    pub icon: Option<String>,
    pub condition: String,
    pub today_min_c: Option<f64>,
    pub today_max_c: Option<f64>,
    pub today_min_text: Option<String>,
    pub today_max_text: Option<String>,
    pub wind_kmh: Option<f64>,
    pub gust_kmh: Option<f64>,
    pub wind_text: Option<String>,
    pub gust_text: Option<String>,
    pub warning: Option<String>,
    pub rain_nowcast: Option<String>,
    pub storm_nowcast: Option<String>,
    pub next_hours: Vec<FfiHourlyRecord>,
    pub sunrise: Option<String>,
    pub sunset: Option<String>,
    pub sunrise_text: Option<String>,
    pub sunset_text: Option<String>,
    pub uv_index: Option<f64>,
    pub pollen_label: Option<String>,
    pub aqi: Option<f64>,
    pub has_active_civil_alert: bool,
    pub civil_alert_headline: Option<String>,
    pub next_24h: Vec<FfiHourlyRecord>,
    pub hourly_summary: String,
    pub daily: Vec<FfiDailyRow>,
    pub aqi_label: Option<String>,
    pub aqi_primary: Option<String>,
    pub aqi_tone_hex: Option<String>,
    pub radar_now: Option<FfiRadarOverlayImage>,
    /// Up to six frames (~15 min apart) for the animated homescreen radar.
    pub radar_frames: Vec<FfiRadarWidgetFrame>,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiReport {
    pub region: String,
    pub area_name: String,
    pub office: String,
    pub issued: String,
    pub headline: String,
    pub synoptic: String,
    pub warn_short: String,
    pub warn_medium: String,
    pub forecasts: Vec<FfiLabelValue>,
}

struct ClientState {
    cache: Cache,
    settings: AppSettings,
    units: Units,
    lat: Option<f64>,
    lon: Option<f64>,
    place: String,
    automatic: bool,
    tz: String,
    current: Option<CurrentResponse>,
    weather: Option<WeatherResponse>,
    alerts: Option<AlertsResponse>,
    radar: Option<RadarResponse>,
    storms: Option<StormData>,
    warning_map: Option<WarningMap>,
    air: Option<AirResponse>,
    uv: Option<Option<DwdUvReport>>,
    sun: Option<SunResponse>,
    pressure: Option<Analysis>,
    pollen: Option<Option<PollenReport>>,
    biowetter: Option<Option<regenschirm_core::biowetter::BiowetterReport>>,
    fire_danger: Option<Option<FireDangerReport>>,
    report: Option<Option<DwdReport>>,
    report_state: Option<String>,
    rain_samples: Option<Vec<(DateTime<FixedOffset>, i16)>>,
    fetched: HashMap<&'static str, i64>,
}

fn now_epoch() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn epoch_of(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn effective_units(s: &AppSettings, system_is_german: bool, clock_12h: bool) -> Units {
    let german = match s.language.as_str() {
        "de" => true,
        "en" => false,
        _ => system_is_german,
    };
    Units::from_keys(&s.unit_temperature, &s.unit_wind, &s.unit_pressure,
        &s.unit_precipitation, &s.unit_visibility, german, clock_12h)
}

fn apply_lang(s: &AppSettings, system_is_german: bool) {
    set_lang(match s.language.as_str() {
        "de" => Lang::De,
        "en" => Lang::En,
        _ => if system_is_german { Lang::De } else { Lang::En },
    });
}

fn floor5(dt: DateTime<chrono::Local>) -> DateTime<chrono::Local> {
    let naive = dt.naive_local().with_second(0).unwrap().with_nanosecond(0).unwrap();
    let floored_min = (naive.minute() / 5) * 5;
    let naive = naive.with_minute(floored_min).unwrap();
    naive.and_local_timezone(dt.timezone()).single().unwrap_or(dt)
}

fn next48_records(s: &ClientState, now: DateTime<FixedOffset>) -> Vec<regenschirm_core::api::WeatherRecord> {
    s.weather.as_ref().map(|w| viewmodel::next_48(&w.weather, now)).unwrap_or_default()
}

/// Pick the "now" frame and up to `max_frames` future frames roughly 15
/// minutes apart (DWD delivers a 5-minute grid) for the animated radar widget.
fn select_widget_radar_indices(
    timestamps: &[String],
    now_utc: DateTime<Utc>,
    max_frames: usize,
) -> Vec<usize> {
    if timestamps.is_empty() || max_frames == 0 {
        return Vec::new();
    }
    let now_index = timestamps
        .iter()
        .rposition(|ts| api::parse_ts(ts).is_some_and(|t| t.with_timezone(&Utc) <= now_utc))
        .unwrap_or(0);
    let mut indices = vec![now_index];
    let mut next_pick = now_utc + chrono::Duration::minutes(12);
    for (index, ts) in timestamps.iter().enumerate().skip(now_index + 1) {
        if indices.len() >= max_frames {
            break;
        }
        let Some(parsed) = api::parse_ts(ts) else { continue };
        let parsed = parsed.with_timezone(&Utc);
        if parsed >= next_pick {
            indices.push(index);
            next_pick = parsed + chrono::Duration::minutes(12);
        }
    }
    indices
}

fn tone_hex(class: Option<&str>) -> Option<String> {
    class.and_then(Tone::from_class).map(|t| t.hex_color().to_string())
}

impl ClientState {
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

    fn mark_at(&mut self, key: &'static str, epoch: i64) {
        self.fetched.insert(key, epoch);
    }

    fn mark(&mut self, key: &'static str) {
        self.mark_at(key, now_epoch());
    }

    fn load_cached(&mut self) {
        let (Some(lat), Some(lon)) = (self.lat, self.lon) else { return };
        // Offline starts show the last good dashboard, like the Linux app; a
        // stale answer is replaced by the fetch that follows `set_location`.
        // The saved timestamp is kept so widget freshness checks stay correct.
        let max_age = MAX_AGE_SECS;
        macro_rules! cached {
            ($name:literal, $ty:ty, $field:ident) => {
                if self.$field.is_none() {
                    if let Some((value, saved)) = self.cache.load::<$ty>($name, lat, lon, max_age) {
                        self.$field = Some(value);
                        self.mark_at($name, epoch_of(saved));
                    }
                }
            };
        }
        cached!("current", CurrentResponse, current);
        cached!("weather", WeatherResponse, weather);
        if self.alerts.is_none() {
            if let Some((value, saved)) = self.cache.load::<AlertsResponse>("alerts", lat, lon, max_age) {
                // Automatic mode: the cached DWD area name is the place name.
                if self.place.is_empty() {
                    if let Some(place) = ttl::place_from_alerts(self.automatic, &value) {
                        self.place = place;
                    }
                }
                self.report_state = value.location.as_ref().and_then(|l| l.state.clone());
                self.alerts = Some(value);
                self.mark_at("alerts", epoch_of(saved));
            }
        }
        cached!("air", AirResponse, air);
        cached!("sun", SunResponse, sun);
        cached!("pressure", Analysis, pressure);
        if self.uv.is_none() {
            if let Some((value, saved)) = self.cache.load::<Option<DwdUvReport>>("uv", lat, lon, max_age) {
                self.uv = Some(value);
                self.mark_at("uv", epoch_of(saved));
            }
        }
        if self.pollen.is_none() {
            if let Some((value, saved)) = self.cache.load::<Option<PollenReport>>("pollen", lat, lon, max_age) {
                self.pollen = Some(value);
                self.mark_at("pollen", epoch_of(saved));
            }
        }
    }

    fn today_range(&self) -> (Option<f64>, Option<f64>) {
        let Some(w) = &self.weather else { return (None, None) };
        let today = chrono::Local::now().date_naive();
        match daily::aggregate(&w.weather).into_iter().find(|d| d.date == today) {
            Some(d) => (d.tmin, d.tmax),
            None => (None, None),
        }
    }

    fn rain_nowcast(&self) -> Option<Nowcast> {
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
                        ts.as_deref().and_then(|t| api::parse_ts(t)).map(|t| u.clock(&t))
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
                let today = chrono::Local::now().date_naive();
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
                    .and_then(|r| r.today(today)).filter(|l| *l >= 3)
                    .map(|v| (format!("{} · {}", v, fire_danger::level_label(v)), Some(v as f64), tone::fire_danger(v).map(str::to_string)))
            }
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
                let today = chrono::Local::now().date_naive();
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
            _ => None,
        }
    }

    fn tiles(&self) -> Vec<FfiMetricTile> {
        MetricKind::ALL.iter().filter(|k| !self.settings.hidden_tiles.contains(&k.as_key().to_string()))
            .filter_map(|&kind| {
                let (value, raw, class) = self.tile_value(kind);
                value.map(|v| {
                    let (tone_hex, tone_alpha) = if kind == MetricKind::CloudCover {
                        (raw.map(|p| tone::cloud_tint_hex(p)), Some(0.18f32))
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
        let de = u.comma;
        let now_utc = Utc::now();
        let has_active_civil_alert = self
            .alerts
            .as_ref()
            .is_some_and(|resp| alerts::has_active_civil_alert(resp, now_utc));
        let alerts = self.alerts.as_ref().map(|resp| {
            let mut list = visible_alerts(resp, now_utc);
            alerts::sort_alerts(&mut list);
            list.into_iter().map(|a| {
                let (r, g, b) = regenschirm_core::alerts::severity_color(a.severity.as_deref());
                FfiAlert {
                    id: a.id, severity: a.severity.clone(), event: a.event(de),
                    headline: a.headline(de), description: a.description(de),
                    instruction: a.instruction(de), onset: a.onset.clone(), expires: a.expires.clone(),
                    color_hex: format!("#{:02x}{:02x}{:02x}", (r * 255.0).round() as u8, (g * 255.0).round() as u8, (b * 255.0).round() as u8),
                    validity: regenschirm_core::alerts::alert_validity_text(a, u),
                    source: a.source.into(),
                    source_label: alerts::source_label(a.source),
                    area_desc: a.area_desc.clone(),
                    sender_name: a.sender_name.clone(),
                    is_cancel: a.is_cancel,
                }
            }).collect()
        }).unwrap_or_default();
        let now_fixed = chrono::Local::now().fixed_offset();
        let hourly = self.weather.as_ref().map(|resp| {
            viewmodel::next_48(&resp.weather, now_fixed).iter().map(|r| FfiHourlyRecord {
                timestamp: r.timestamp.clone(),
                time_text: api::parse_ts(&r.timestamp).map(|ts| u.clock(&ts)).unwrap_or_else(|| r.timestamp.clone()),
                temp_text: r.temperature.map(|t| u.temperature(t)),
                summary: viewmodel::hour_summary(r, u),
                temp_c: r.temperature,
                precip_mm: r.precipitation, precip_prob: r.precipitation_probability,
                humidity: r.relative_humidity, wind_kmh: r.wind_speed, wind_dir: r.wind_direction,
                gust_kmh: r.wind_gust_speed, icon: r.icon.clone(), condition: r.condition.clone(),
                solar: r.solar, sunshine_min: r.sunshine,
                precip_text: r.precipitation.map(|v| u.precip(v)),
                wind_text: r.wind_speed.map(|v| u.wind(v)),
                wind_dir_text: r.wind_direction.map(units::direction),
            }).collect()
        }).unwrap_or_default();
        let daily_rows = self.weather.as_ref().map(|resp| {
            daily::aggregate(&resp.weather).iter().map(|d| FfiDailyRow {
                date: d.date.to_string(), weekday: viewmodel::weekday_short(d.date.weekday()),
                tmin: d.tmin, tmax: d.tmax, precip_sum: d.precip_sum, prob_max: d.prob_max,
                tmin_text: d.tmin.map(|v| u.temperature(v)),
                tmax_text: d.tmax.map(|v| u.temperature(v)),
                precip_text: u.precip(d.precip_sum),
                wind_text: d.wind_max.map(|v| u.wind(v)),
                gust_text: d.gust_max.map(|v| u.wind(v)),
                sunshine_text: d.sunshine_min.map(|m| format!("{} h", u.number(m / 60.0, 1))),
                icon: d.icon.clone(), wind_max: d.wind_max, gust_max: d.gust_max,
                sunshine_min: d.sunshine_min,
                periods: d.periods.iter().map(|p| match p {
                    Some(p) => FfiDayPeriod { temp_max: p.temp_max, precip_sum: p.precip_sum,
                        temp_text: p.temp_max.map(|v| u.temperature(v)),
                        precip_text: u.precip(p.precip_sum),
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
                if t.kind == FfiMetricKind::Moon {
                    if let Some(sub) = t.sub.clone() {
                        t.value = sub;
                    }
                }
                t
            })
            .collect();
        let report_ref = self.report.as_ref().and_then(|o| o.as_ref());
        let today = chrono::Local::now().date_naive();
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
        let place = location::format_place(
            &self.place,
            self.report_state.as_deref(),
            self.settings.show_state,
        );
        FfiDashboardSnapshot {
            place,
            automatic: self.automatic,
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
            alerts, hourly, daily: daily_rows, tiles, pinned,
            has_active_civil_alert,
            briefing,
            sources: viewmodel::SOURCE_ATTRIBUTION.iter().map(|(name, url)| FfiSource {
                name: name.to_string(), url: url.to_string(),
            }).collect(),
        }
    }
}

#[derive(uniffi::Object)]
pub struct RegenschirmClient {
    state: Mutex<ClientState>,
}

impl RegenschirmClient {
    fn with_state<R>(&self, f: impl FnOnce(&mut ClientState) -> R) -> R {
        f(&mut self.state.lock().unwrap())
    }
    fn loc(&self) -> Result<(f64, f64, String), FfiError> {
        self.with_state(|s| s.loc())
    }
}

#[uniffi::export]
impl RegenschirmClient {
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
                units: effective_units(&AppSettings::default(), false, false),
                lat: None, lon: None, place: String::new(), automatic: true, tz: String::new(),
                current: None, weather: None, alerts: None, radar: None, storms: None,
                warning_map: None, air: None, uv: None, sun: None, pressure: None,
                pollen: None, biowetter: None, fire_danger: None, report: None,
                report_state: None, rain_samples: None, fetched: HashMap::new(),
            }),
        })
    }

    pub fn update_settings(&self, settings: FfiAppSettings, system_is_german: bool, clock_12h: bool) {
        let settings: AppSettings = settings.into();
        apply_lang(&settings, system_is_german);
        self.with_state(|s| {
            s.units = effective_units(&settings, system_is_german, clock_12h);
            s.settings = settings;
        });
    }

    pub fn set_location(&self, lat: f64, lon: f64, place: String, automatic: bool, tz: String) -> FfiDashboardSnapshot {
        self.with_state(|s| {
            s.lat = Some(lat); s.lon = Some(lon); s.place = place; s.automatic = automatic; s.tz = tz;
            // Everything below belongs to the previous coordinates: drop it so
            // the new place never shows the old city's radar, warnings or pollen.
            s.current = None; s.weather = None; s.alerts = None; s.radar = None;
            s.storms = None; s.warning_map = None; s.air = None; s.uv = None;
            s.sun = None; s.pressure = None; s.pollen = None; s.biowetter = None;
            s.fire_danger = None; s.report = None; s.report_state = None;
            s.rain_samples = None; s.fetched.clear();
            s.load_cached();
            s.snapshot_inner()
        })
    }

    pub fn fetch_current(&self) -> Result<(), FfiError> {
        let (lat, lon, tz) = self.loc()?;
        let resp = api::current_weather(lat, lon, &tz).map_err(err)?;
        self.with_state(|s| {
            if s.still_at(lat, lon) {
                s.cache.save("current", lat, lon, &resp);
                s.current = Some(resp); s.mark("current");
            }
        });
        Ok(())
    }

    pub fn fetch_weather(&self) -> Result<(), FfiError> {
        let (lat, lon, tz) = self.loc()?;
        let start = ttl::day_start(chrono::Local::now());
        let resp = api::weather(lat, lon, &start.to_rfc3339(), &(start + chrono::Duration::days(10)).to_rfc3339(), &tz).map_err(err)?;
        self.with_state(|s| {
            if s.still_at(lat, lon) {
                s.cache.save("weather", lat, lon, &resp);
                s.weather = Some(resp); s.mark("weather");
            }
        });
        Ok(())
    }

    /// Returns true when the DWD report region changed and `fetch_report` should rerun.
    pub fn fetch_alerts(&self) -> Result<bool, FfiError> {
        let (lat, lon, tz) = self.loc()?;
        let resp = alerts::fetch_combined(lat, lon, &tz).map_err(err)?;
        Ok(self.with_state(|s| {
            if !s.still_at(lat, lon) { return false; }
            s.cache.save("alerts", lat, lon, &resp);
            let new_state = resp.location.as_ref().and_then(|l| l.state.clone());
            if let Some(p) = ttl::place_from_alerts(s.automatic, &resp) { s.place = p; }
            let prev_region = report::region_for(s.report_state.as_deref(), lat, lon);
            let next_region = report::region_for(new_state.as_deref(), lat, lon);
            let loaded_region = s.report.as_ref().and_then(|o| o.as_ref()).map(|r| r.region.as_str());
            let refetch = next_region.is_some()
                && (next_region != prev_region || loaded_region.is_some_and(|r| Some(r) != next_region));
            if new_state.is_some() { s.report_state = new_state; }
            s.alerts = Some(resp); s.mark("alerts");
            refetch
        }))
    }

    pub fn fetch_radar(&self) -> Result<(), FfiError> {
        let (lat, lon, tz) = self.loc()?;
        let coverage = self.with_state(|s| s.settings.radar_coverage.clone());
        let (_bucket, req_lat, req_lon, distance) = radar_request_for(&coverage, lat, lon);
        let now = chrono::Local::now();
        let date = floor5(now - chrono::Duration::hours(2)).to_rfc3339();
        let last = floor5(now + chrono::Duration::hours(2)).to_rfc3339();
        let resp = api::radar(req_lat, req_lon, distance, &date, &last, &tz).map_err(err)?;
        // Extract only the point samples (a few dozen values) outside the lock;
        // snapshot() then re-evaluates them against the current time.
        let samples = radar::samples_from_response(&resp, lat, lon, Utc::now());
        self.with_state(|s| {
            // A slow whole-Germany answer must not overwrite a newer, smaller
            // coverage request the user switched to while it was downloading.
            if s.still_at(lat, lon) && s.settings.radar_coverage == coverage {
                s.radar = Some(resp); s.rain_samples = samples; s.mark("radar");
            }
        });
        Ok(())
    }

    pub fn fetch_storms(&self) -> Result<(), FfiError> {
        let (lat, lon, _) = self.loc()?;
        let resp = storms::fetch(lat, lon, Utc::now()).map_err(err)?;
        self.with_state(|s| if s.still_at(lat, lon) { s.storms = Some(resp); s.mark("storms"); });
        Ok(())
    }

    /// Lightweight storm fetch for the watch, which only needs the nowcast.
    pub fn fetch_storms_local(&self) -> Result<(), FfiError> {
        let (lat, lon, _) = self.loc()?;
        let resp = storms::fetch_local(lat, lon, Utc::now()).map_err(err)?;
        self.with_state(|s| if s.still_at(lat, lon) { s.storms = Some(resp); s.mark("storms"); });
        Ok(())
    }

    pub fn fetch_warning_map(&self) -> Result<(), FfiError> {
        let (lat, lon, _) = self.loc()?;
        let resp = warning_map::fetch(lat, lon, Utc::now()).map_err(err)?;
        self.with_state(|s| if s.still_at(lat, lon) { s.warning_map = Some(resp); s.mark("warning_map"); });
        Ok(())
    }

    pub fn fetch_air(&self) -> Result<(), FfiError> {
        let (lat, lon, _) = self.loc()?;
        let resp = regenschirm_core::air::fetch(lat, lon).map_err(err)?;
        self.with_state(|s| if s.still_at(lat, lon) { s.cache.save("air", lat, lon, &resp); s.air = Some(resp); s.mark("air"); });
        Ok(())
    }

    pub fn fetch_uv(&self) -> Result<(), FfiError> {
        let (lat, lon, _) = self.loc()?;
        let resp = uv::fetch(lat, lon).map_err(err)?;
        self.with_state(|s| if s.still_at(lat, lon) { s.cache.save("uv", lat, lon, &resp); s.uv = Some(resp); s.mark("uv"); });
        Ok(())
    }

    pub fn fetch_sun(&self) -> Result<(), FfiError> {
        let (lat, lon, _) = self.loc()?;
        let resp = sun::fetch(lat, lon).map_err(err)?;
        self.with_state(|s| if s.still_at(lat, lon) { s.cache.save("sun", lat, lon, &resp); s.sun = Some(resp); s.mark("sun"); });
        Ok(())
    }

    pub fn fetch_pressure(&self) -> Result<(), FfiError> {
        let (lat, lon, _) = self.loc()?;
        let resp = pressure::fetch(lat, lon).map_err(err)?;
        self.with_state(|s| if s.still_at(lat, lon) { s.cache.save("pressure", lat, lon, &resp); s.pressure = Some(resp); s.mark("pressure"); });
        Ok(())
    }

    pub fn fetch_pollen(&self) -> Result<(), FfiError> {
        let (lat, lon, _) = self.loc()?;
        let resp = pollen::fetch(lat, lon).map_err(err)?;
        self.with_state(|s| if s.still_at(lat, lon) { s.cache.save("pollen", lat, lon, &resp); s.pollen = Some(resp); s.mark("pollen"); });
        Ok(())
    }

    pub fn fetch_biowetter(&self) -> Result<(), FfiError> {
        let (lat, lon, _) = self.loc()?;
        let resp = regenschirm_core::biowetter::fetch(lat, lon).map_err(err)?;
        self.with_state(|s| if s.still_at(lat, lon) { s.biowetter = Some(resp); s.mark("biowetter"); });
        Ok(())
    }

    pub fn fetch_fire_danger(&self) -> Result<(), FfiError> {
        let (lat, lon, _) = self.loc()?;
        let cache = self.with_state(|s| s.cache.clone());
        let resp = fire_danger::fetch(&cache, lat, lon).map_err(err)?;
        self.with_state(|s| if s.still_at(lat, lon) { s.fire_danger = Some(resp); s.mark("fire_danger"); });
        Ok(())
    }

    pub fn fetch_report(&self) -> Result<(), FfiError> {
        let (lat, lon, _) = self.loc()?;
        let state_name = self.with_state(|s| s.report_state.clone());
        let resp = report::fetch(lat, lon, state_name.as_deref()).map_err(err)?;
        self.with_state(|s| if s.still_at(lat, lon) { s.report = Some(resp); s.mark("report"); });
        Ok(())
    }

    pub fn stale_sources(&self) -> FfiStaleFlags {
        self.with_state(|s| {
            let stale = |key: &'static str, ttl_secs: u64| {
                let fetched = s.fetched.get(key).and_then(|e| {
                    UNIX_EPOCH.checked_add(std::time::Duration::from_secs(*e as u64))
                });
                ttl::is_stale(fetched, ttl_secs)
            };
            let sun_fetched = s.fetched.get("sun").and_then(|e| {
                UNIX_EPOCH.checked_add(std::time::Duration::from_secs(*e as u64))
            });
            FfiStaleFlags {
                current: stale("current", ttl::CURRENT_TTL_SECS),
                weather: stale("weather", ttl::WEATHER_TTL_SECS),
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
                report: stale("report", ttl::REPORT_TTL_SECS),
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
                gusts: s.current.as_ref().and_then(|c| c.weather.wind_gust_speed_10),
                dew_point: s.current.as_ref().and_then(|c| c.weather.dew_point),
                sun: s.sun.as_ref(),
                air: s.air.as_ref().map(|a| &a.current),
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
            };
            let now = chrono::Local::now();
            let m = viewmodel::metric_detail_model(kind, &input, &s.units, &s.settings, now.date_naive(), now.hour());
            let lv = |rows: &Vec<(String, String)>| rows.iter().map(|(l, v)| FfiLabelValue { label: l.clone(), value: v.clone() }).collect();
            Some(FfiMetricDetailModel {
                kind: m.kind.into(), title: m.title, value: m.value,
                current_rows: lv(&m.current_rows), pollutants: lv(&m.pollutants),
                dwd_uv_days: lv(&m.dwd_uv_days), pollen_rows: lv(&m.pollen_rows),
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
        self.with_state(|s| s.radar.as_ref().map(|r| r.radar.iter().map(|f| f.timestamp.clone()).collect()).unwrap_or_default())
    }

    pub fn render_radar_frame(&self, index: u32, max_dim: u32) -> Option<FfiRadarOverlayImage> {
        // Clone only the requested frame + bbox out of the lock; decode and
        // reproject without blocking parallel fetches.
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
            Some(map) => warning_map::to_geojson(map),
            None => r#"{"type":"FeatureCollection","features":[]}"#.to_string(),
        })
    }

    pub fn hit_test_warning(&self, lat: f64, lon: f64) -> Option<FfiWarningPopup> {
        self.with_state(|s| {
            let area = s.warning_map.as_ref().and_then(|m| m.hit_test(lat, lon))?;
            let (r, g, b) = area.color;
            let validity = area.expires.as_deref().and_then(api::parse_ts)
                .map(|ts| {
                    let time = format!("{} {}", viewmodel::weekday_short(ts.weekday()), s.units.clock(&ts));
                    regenschirm_core::i18n::tr_fmt("until {time}", &[("time", &time)])
                })
                .unwrap_or_default();
            Some(FfiWarningPopup {
                event: area.event.clone(), severity: area.severity.clone(),
                color_hex: format!("#{:02x}{:02x}{:02x}", (r * 255.0).round() as u8, (g * 255.0).round() as u8, (b * 255.0).round() as u8),
                headline: area.headline.clone(), description: area.description.clone(),
                instruction: area.instruction.clone(), expires: area.expires.clone(),
                validity,
            })
        })
    }

    /// `frame_index` indexes the radar frame timestamps; the matching 5-minute
    /// storm bucket is derived from that frame's timestamp.
    pub fn storms_geojson(&self, frame_index: u32) -> FfiStormGeoJson {
        self.with_state(|s| {
            let timestamps: Vec<String> = s.radar.as_ref()
                .map(|r| r.radar.iter().map(|f| f.timestamp.clone()).collect()).unwrap_or_default();
            let bucket = timestamps.get(frame_index as usize)
                .and_then(|ts| storms::bucket_ts(ts))
                .unwrap_or_else(|| storms::bucket_epoch(Utc::now().timestamp()) + frame_index as i64);
            match &s.storms {
                Some(data) => {
                    let (polygons, points) = storms::to_geojson(data, bucket);
                    FfiStormGeoJson { polygons, points }
                }
                None => FfiStormGeoJson {
                    polygons: r#"{"type":"FeatureCollection","features":[]}"#.into(),
                    points: r#"{"type":"FeatureCollection","features":[]}"#.into(),
                },
            }
        })
    }

    pub fn search_city(&self, query: String) -> Result<Vec<FfiPlace>, FfiError> {
        let lang = self.with_state(|s| if s.units.comma { "de" } else { "en" });
        location::search_city_rate_limited(&query, lang).map(|places| {
            places.into_iter().map(|p: Place| FfiPlace { name: p.name, lat: p.lat, lon: p.lon }).collect()
        }).map_err(err)
    }

    pub fn ip_location(&self) -> Result<FfiLocation, FfiError> {
        location::ip_location().map(|(lat, lon, city)| FfiLocation { lat, lon, city, ip: true }).map_err(err)
    }

    pub fn saved_places_preview(&self, fetch_stale: bool) -> Vec<FfiSavedPlacePreview> {
        let (saved_json, cache) = self.with_state(|s| (s.settings.saved_locations.clone(), s.cache.clone()));
        let units = self.with_state(|s| s.units);
        let tz = self.with_state(|s| if s.tz.is_empty() { "Etc/UTC".to_string() } else { s.tz.clone() });
        let saved: Vec<SavedLocation> = location::parse_saved(&saved_json);
        std::thread::scope(|scope| {
            let handles: Vec<_> = saved.into_iter().map(|place| {
                let cache = &cache;
                let tz = &tz;
                scope.spawn(move || {
                    let mut cur = cache.load::<CurrentResponse>("current", place.lat, place.lon, ttl::CURRENT_TTL_SECS as i64).map(|(v, _)| v);
                    let mut al = cache.load::<AlertsResponse>("alerts", place.lat, place.lon, ttl::ALERTS_TTL_SECS as i64).map(|(v, _)| v);
                    if fetch_stale && (cur.is_none() || al.is_none()) {
                        if cur.is_none() {
                            cur = api::current_weather(place.lat, place.lon, tz).ok();
                            if let Some(c) = &cur { cache.save("current", place.lat, place.lon, c); }
                        }
                        if al.is_none() {
                            al = alerts::fetch_combined(place.lat, place.lon, tz).ok();
                            if let Some(a) = &al { cache.save("alerts", place.lat, place.lon, a); }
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
                    }
                })
            }).collect();
            handles.into_iter().map(|handle| {
                handle.join().unwrap_or_else(|_| FfiSavedPlacePreview {
                    name: String::new(), lat: 0.0, lon: 0.0, icon: None, temp_c: None,
                    temp_text: None, has_warning: false,
                })
            }).collect()
        })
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
                precip_sum: d.precip_sum, prob_max: d.prob_max,
                tmin_text: d.tmin.map(|v| units.temperature(v)),
                tmax_text: d.tmax.map(|v| units.temperature(v)),
                precip_text: units.precip(d.precip_sum),
                wind_text: d.wind_max.map(|v| units.wind(v)),
                gust_text: d.gust_max.map(|v| units.wind(v)),
                sunshine_text: d.sunshine_min.map(|m| format!("{} h", units.number(m / 60.0, 1))),
                icon: d.icon.clone(),
                wind_max: d.wind_max, gust_max: d.gust_max, sunshine_min: d.sunshine_min,
                periods: d.periods.iter().map(|(t, p, k, i)| FfiDayPeriod {
                    temp_max: *t, precip_sum: *p,
                    temp_text: t.map(|v| units.temperature(v)),
                    precip_text: units.precip(*p),
                    kind: k.clone(), icon: i.clone(),
                }).collect(),
            }).collect(),
            days_with_data: summary.as_ref().map(|s| s.days_with_data as u32).unwrap_or(0),
            avg_tmin: model.avg_tmin, avg_tmax: model.avg_tmax,
            avg_tmin_text: model.avg_tmin.map(|v| units.temperature(v)),
            avg_tmax_text: model.avg_tmax.map(|v| units.temperature(v)),
            min_temp: model.min_temp, max_temp: model.max_temp,
            rainy_days: model.rainy_days as u32, avg_precip_mm: model.avg_precip_mm,
            avg_precip_text: units.precip(model.avg_precip_mm),
            avg_sunshine_h: model.avg_sunshine_h,
            avg_sunshine_text: model.avg_sunshine_h.map(|h| format!("{} h", units.number(h, 1))),
        })
    }

    pub fn check_notifications(&self, lat: f64, lon: f64, tz: String, settings: FfiAppSettings, system_is_german: bool, clock_12h: bool) -> FfiNotificationCheckResult {
        let settings: AppSettings = settings.into();
        apply_lang(&settings, system_is_german);
        let units = effective_units(&settings, system_is_german, clock_12h);
        let now = chrono::Local::now();
        let today = now.date_naive().to_string();
        let alerts = if settings.notify_warnings { alerts::fetch_combined(lat, lon, &tz).ok() } else { None };
        let rain = if settings.notify_rain {
            let date = (now - chrono::Duration::minutes(15)).to_rfc3339();
            let last = (now + chrono::Duration::hours(2)).to_rfc3339();
            api::radar(lat, lon, 20_000, &date, &last, &tz).ok()
                .and_then(|resp| radar::samples_from_response(&resp, lat, lon, Utc::now()))
                .and_then(|samples| radar::nowcast_from_samples(samples, Utc::now()))
        } else { None };
        let storm = if settings.notify_storms {
            let offset = *now.offset();
            storms::fetch_local(lat, lon, Utc::now()).ok()
                .and_then(|data| data.nowcast(lat, lon, Utc::now(), offset))
        } else { None };
        // The pollen index updates once a day; do not fetch it before the
        // notification window or after today's alert was already sent.
        let pollen_due = settings.notify_pollen
            && notifications::pollen_notify_allowed(&today, now.hour(), &settings.last_pollen_notify_date);
        let pollen_rep = if pollen_due { pollen::fetch(lat, lon).ok().flatten() } else { None };
        let r = notifications::check_notifications(
            alerts.as_ref(), rain, storm, pollen_rep.as_ref(),
            &settings, &units, Utc::now(), &today, now.hour(),
        );
        FfiNotificationCheckResult {
            events: r.events.into_iter().map(|e| FfiNotificationEvent {
                channel: e.channel.into(), id: e.id, title: e.title, body: e.body,
                high_priority: e.high_priority,
            }).collect(),
            notified_alerts: r.notified_alerts,
            last_rain_notify: r.last_rain_notify,
            last_storm_notify: r.last_storm_notify,
            last_pollen_notify_date: r.last_pollen_notify_date,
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
            })
        })
    }

    pub fn widget_snapshot(&self, lat: f64, lon: f64, place: String, tz: String, settings: FfiAppSettings, system_is_german: bool, clock_12h: bool, include_radar_image: bool) -> FfiWidgetSnapshot {
        self.update_settings(settings, system_is_german, clock_12h);
        let automatic = place.is_empty();
        self.set_location(lat, lon, place.clone(), automatic, tz.clone());
        // Widgets and watch faces refresh far more often than the sources
        // change: reuse cached answers still inside their TTL. Glance/Wear
        // timeouts are short, so fetch the rest in parallel and use a tiny
        // radar crop instead of the full configured coverage.
        let stale = self.stale_sources();
        let units = self.with_state(|s| s.units);
        let radar_frames_slot = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            if stale.current { scope.spawn(|| { let _ = self.fetch_current(); }); }
            if stale.weather { scope.spawn(|| { let _ = self.fetch_weather(); }); }
            if stale.alerts { scope.spawn(|| { let _ = self.fetch_alerts(); }); }
            if stale.sun { scope.spawn(|| { let _ = self.fetch_sun(); }); }
            if stale.air { scope.spawn(|| { let _ = self.fetch_air(); }); }
            if stale.uv { scope.spawn(|| { let _ = self.fetch_uv(); }); }
            if stale.pollen { scope.spawn(|| { let _ = self.fetch_pollen(); }); }
            scope.spawn(|| {
                let Ok((lat, lon, _)) = self.loc() else { return };
                if let Ok(resp) = storms::fetch_local(lat, lon, Utc::now()) {
                    self.with_state(|s| if s.still_at(lat, lon) {
                        s.storms = Some(resp);
                        s.mark("storms");
                    });
                }
            });
            scope.spawn(|| {
                let Ok((lat, lon, tz)) = self.loc() else { return };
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
                    _ => match api::radar(req_lat, req_lon, distance, &date, &last, &tz) {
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
                    let timestamps: Vec<String> = resp.radar.iter()
                        .map(|frame| frame.timestamp.clone()).collect();
                    let indices = select_widget_radar_indices(&timestamps, Utc::now(), 6);
                    resp.bbox.as_ref().map(|bbox| {
                        indices.iter().filter_map(|&index| {
                            let frame = resp.radar.get(index)?;
                            let grid = radar::decode(&frame.precipitation_5, bbox).ok()?;
                            let img = radar::render_mercator_rgba(&grid, 200)?;
                            let label = api::parse_ts(&frame.timestamp)
                                .map(|ts| units.clock(&ts))
                                .unwrap_or_else(|| frame.timestamp.clone());
                            Some(FfiRadarWidgetFrame {
                                label,
                                image: FfiRadarOverlayImage {
                                    width: img.width, height: img.height,
                                    north: img.north, south: img.south,
                                    west: img.west, east: img.east, rgba: img.rgba,
                                },
                            })
                        }).collect()
                    }).unwrap_or_default()
                } else {
                    Vec::new()
                };
                *radar_frames_slot.lock().unwrap() = frames;
                self.with_state(|s| if s.still_at(lat, lon) {
                    s.rain_samples = samples;
                    s.mark("radar");
                });
            });
        });
        let snap = self.snapshot();
        let radar_frames = radar_frames_slot.into_inner().unwrap();
        let radar_now = radar_frames.first().map(|f| f.image.clone());
        let warning = snap.alerts.first().map(|a| {
            if a.event.is_empty() { a.headline.clone() } else { a.event.clone() }
        });
        let sunrise_text = snap.sunrise.as_deref().and_then(api::parse_ts).map(|ts| units.clock(&ts));
        let sunset_text = snap.sunset.as_deref().and_then(api::parse_ts).map(|ts| units.clock(&ts));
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
            next_hours: snap.hourly.iter().take(5).cloned().collect(),
            sunrise: snap.sunrise.clone(), sunset: snap.sunset.clone(),
            sunrise_text, sunset_text,
            uv_index: snap.uv_index, pollen_label: snap.pollen_label.clone(), aqi: snap.aqi,
            has_active_civil_alert: snap.has_active_civil_alert,
            civil_alert_headline: snap.alerts.iter()
                .find(|a| a.source != FfiAlertSource::Dwd && !a.is_cancel)
                .map(|a| if a.headline.is_empty() { a.event.clone() } else { a.headline.clone() }),
            next_24h: snap.hourly.iter().take(24).cloned().collect(),
            hourly_summary,
            daily: snap.daily.iter().take(10).cloned().collect(),
            aqi_label, aqi_primary, aqi_tone_hex,
            radar_now,
            radar_frames,
        }
    }

    pub fn tr(&self, msgid: String) -> String {
        tr(&msgid)
    }

    /// Format an RFC3339 timestamp in the selected 12/24-hour clock.
    pub fn format_clock(&self, timestamp: String) -> String {
        let units = self.with_state(|s| s.units);
        api::parse_ts(&timestamp).map(|ts| units.clock(&ts)).unwrap_or(timestamp)
    }
}


/// Free functions so `SettingsRepository` tile/pollen mutations go through core.
#[uniffi::export]
pub fn toggle_tile_visibility(settings: FfiAppSettings, key: String) -> FfiAppSettings {
    let mut s: AppSettings = settings.into();
    s.toggle_tile_visibility(&key);
    (&s).into()
}

#[uniffi::export]
pub fn toggle_tile_pin(settings: FfiAppSettings, key: String) -> FfiAppSettings {
    let mut s: AppSettings = settings.into();
    s.toggle_tile_pin(&key);
    (&s).into()
}

#[uniffi::export]
pub fn toggle_pollen_filter(settings: FfiAppSettings, kind_key: String) -> FfiAppSettings {
    let mut s: AppSettings = settings.into();
    if let Some(kind) = PollenKind::from_key(&kind_key) {
        s.toggle_pollen_filter(kind);
    }
    (&s).into()
}

#[uniffi::export]
pub fn reset_tiles(settings: FfiAppSettings) -> FfiAppSettings {
    let mut s: AppSettings = settings.into();
    s.reset_tiles();
    (&s).into()
}

#[uniffi::export]
pub fn default_settings() -> FfiAppSettings {
    (&AppSettings::default()).into()
}

/// Format a stored place for display (used by the Android settings/search UI
/// for old saved entries that still carry ", Deutschland").
#[uniffi::export]
pub fn format_place_name(raw: String, show_state: bool) -> String {
    location::format_place(&raw, None, show_state)
}

#[uniffi::export]
pub fn add_saved_place(saved_json: String, name: String, lat: f64, lon: f64) -> String {
    let mut list = location::parse_saved(&saved_json);
    location::add_saved(&mut list, SavedLocation { name, lat, lon });
    location::serialize_saved(&list)
}

#[uniffi::export]
pub fn remove_saved_place(saved_json: String, lat: f64, lon: f64) -> String {
    let mut list = location::parse_saved(&saved_json);
    location::remove_saved(&mut list, &SavedLocation { name: String::new(), lat, lon });
    location::serialize_saved(&list)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The core language is process-global; parallel tests must not race it.
    static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn lock() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn test_client() -> Arc<RegenschirmClient> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-ffi-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        RegenschirmClient::new(dir.to_string_lossy().into_owned())
    }

    #[test]
    fn widget_radar_indices_pick_now_and_fifteen_minute_steps() {
        let start = DateTime::parse_from_rfc3339("2026-11-22T23:00:00+01:00").unwrap();
        let timestamps: Vec<String> = (0..27)
            .map(|i| (start + chrono::Duration::minutes(5 * i)).to_rfc3339())
            .collect();
        let now = DateTime::parse_from_rfc3339("2026-11-22T23:12:00+01:00")
            .unwrap().with_timezone(&Utc);
        let picks = select_widget_radar_indices(&timestamps, now, 6);
        assert_eq!(picks, vec![2, 5, 8, 11, 14, 17]);
        // Fewer frames than requested: no duplicates, just stop at the end.
        let short = select_widget_radar_indices(&timestamps[..5], now, 6);
        assert_eq!(short, vec![2]);
        assert!(select_widget_radar_indices(&[], now, 6).is_empty());
        assert!(select_widget_radar_indices(&timestamps, now, 0).is_empty());
    }

    #[test]
    fn cached_snapshot_round_trips_location() {
        let _guard = lock();
        let client = test_client();
        client.update_settings(FfiAppSettings::from(&AppSettings::default()), true, false);
        assert_eq!(client.tr("About Regenschirm".into()), "Über Regenschirm");
        let empty = client.snapshot();
        assert!(empty.alerts.is_empty() && empty.hourly.is_empty() && empty.daily.is_empty());
        assert_eq!(empty.sources.len(), viewmodel::SOURCE_ATTRIBUTION.len());
        assert!(client.fetch_current().is_err(), "no location yet");
        let snap = client.set_location(52.52, 13.405, "Berlin".into(), false, "Europe/Berlin".into());
        assert_eq!(snap.place, "Berlin");
        assert!(client.stale_sources().current, "nothing fetched yet");
        assert!(client.radar_frames().is_empty());
        assert!(client.render_radar_frame(0, 64).is_none());
        // A new location must not keep the old city's name or cached dashboard.
        let moved = client.set_location(48.14, 11.58, "München".into(), false, "Europe/Berlin".into());
        assert_eq!(moved.place, "München");
        assert!(moved.hourly.is_empty() && moved.alerts.is_empty());
    }

    #[test]
    fn cached_alerts_fill_the_automatic_place_and_count_as_fresh() {
        let _guard = lock();
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-ffi-cache-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = Cache::new(dir.clone());
        cache.save("alerts", 52.52, 13.405, &AlertsResponse {
            alerts: Vec::new(),
            location: Some(api::PlaceLocation {
                name: Some("Berl. - Mitte".into()),
                state: Some("Berlin".into()),
                warn_cell_id: None,
            }),
            civil_failed: false,
        });
        let client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        let snap = client.set_location(52.52, 13.405, String::new(), true, "Europe/Berlin".into());
        assert_eq!(snap.place, "Berl. - Mitte");
        assert!(!client.stale_sources().alerts, "cached alerts are inside their TTL");
        let mut settings = FfiAppSettings::from(&AppSettings::default());
        settings.show_state = true;
        client.update_settings(settings, true, false);
        assert_eq!(client.snapshot().place, "Berl. - Mitte, Berlin", "state is opt-in");
        // A manual name with a state and country is cleaned up for display.
        let snap = client.set_location(52.0, 8.5, "Bielefeld, Nordrhein-Westfalen, Deutschland".into(), false, "Europe/Berlin".into());
        assert_eq!(snap.place, "Bielefeld, Nordrhein-Westfalen");
        let mut settings = FfiAppSettings::from(&AppSettings::default());
        settings.show_state = false;
        client.update_settings(settings, true, false);
        assert_eq!(client.snapshot().place, "Bielefeld");
        // Moving away clears the cached place and dashboard.
        let moved = client.set_location(48.14, 11.58, String::new(), true, "Europe/Berlin".into());
        assert_eq!(moved.place, "");
        assert!(moved.alerts.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn format_place_name_matches_the_snapshot_rule() {
        let _guard = lock();
        assert_eq!(format_place_name("Bielefeld, Nordrhein-Westfalen, Deutschland".into(), false), "Bielefeld");
        assert_eq!(
            format_place_name("Bielefeld, Nordrhein-Westfalen, Deutschland".into(), true),
            "Bielefeld, Nordrhein-Westfalen"
        );
        assert_eq!(format_place_name("Wien, Österreich".into(), false), "Wien, Österreich");
    }

    #[test]
    fn format_clock_follows_the_clock_setting() {
        let _guard = lock();
        let client = test_client();
        let mut settings = default_settings();
        settings.language = "en".into();
        client.update_settings(settings.clone(), false, false);
        assert_eq!(client.format_clock("2026-12-02T14:05:00+01:00".into()), "14:05");
        client.update_settings(settings, false, true);
        assert_eq!(client.format_clock("2026-12-02T14:05:00+01:00".into()), "2:05 PM");
        assert_eq!(client.format_clock("not a date".into()), "not a date");
    }

    #[test]
    fn saved_places_round_trip_through_ffi() {
        let _guard = lock();
        let json = add_saved_place("[]".into(), "Berlin".into(), 52.52, 13.405);
        let json = add_saved_place(json, "Hamburg".into(), 53.55, 9.99);
        let list: Vec<SavedLocation> = location::parse_saved(&json);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "Hamburg");
        let json = remove_saved_place(json, 52.52, 13.405);
        let list: Vec<SavedLocation> = location::parse_saved(&json);
        assert_eq!(list, vec![SavedLocation { name: "Hamburg".into(), lat: 53.55, lon: 9.99 }]);
    }

    #[test]
    fn sun_and_cloud_tiles_carry_tone_and_alpha() {
        let _guard = lock();
        let client = test_client();
        client.update_settings(FfiAppSettings::from(&AppSettings::default()), false, false);
        client.set_location(52.52, 13.405, "Berlin".into(), false, "Europe/Berlin".into());
        {
            let mut state = client.state.lock().unwrap();
            state.sun = Some(SunResponse {
                sunrise: Some("2026-06-21T05:00:00+02:00".into()),
                sunset: Some("2026-06-21T21:30:00+02:00".into()),
                day_length: Some(59_400),
                moon_phase: None,
                moon_illumination: None,
            });
            state.current = Some(CurrentResponse {
                weather: api::CurrentWeather {
                    timestamp: "2026-06-21T12:00:00+02:00".into(),
                    source_id: None,
                    icon: None,
                    condition: None,
                    temperature: None,
                    dew_point: None,
                    relative_humidity: None,
                    pressure_msl: None,
                    visibility: None,
                    cloud_cover: Some(50.0),
                    precipitation_60: None,
                    sunshine_60: None,
                    solar_60: None,
                    wind_speed_10: None,
                    wind_direction_10: None,
                    wind_gust_speed_10: None,
                },
                sources: Vec::new(),
            });
        }
        let snap = client.snapshot();
        let sun_tile = snap.tiles.iter().find(|t| t.kind == FfiMetricKind::Sun)
            .expect("sun tile");
        assert!(sun_tile.tone_hex.is_some(), "sun tile needs a tone_hex");
        assert!(sun_tile.tone_alpha.is_some_and(|a| a > 0.0), "sun tile needs a tone_alpha");
        let cloud_tile = snap.tiles.iter().find(|t| t.kind == FfiMetricKind::CloudCover)
            .expect("cloud tile");
        assert_eq!(cloud_tile.tone_hex.as_deref(), Some("#4e99c2"));
        assert_eq!(cloud_tile.tone_alpha, Some(0.18));
    }

    #[test]
    fn sunshine_detail_converts_solar_energy_to_watts() {
        let _guard = lock();
        let client = test_client();
        client.update_settings(FfiAppSettings::from(&AppSettings::default()), false, false);
        client.set_location(52.52, 13.405, "Berlin".into(), false, "Europe/Berlin".into());
        {
            let mut state = client.state.lock().unwrap();
            state.current = Some(CurrentResponse {
                weather: api::CurrentWeather {
                    timestamp: "2026-06-21T12:00:00+02:00".into(),
                    source_id: None,
                    icon: None,
                    condition: None,
                    temperature: Some(21.0),
                    dew_point: None,
                    relative_humidity: None,
                    pressure_msl: None,
                    visibility: None,
                    cloud_cover: None,
                    precipitation_60: None,
                    sunshine_60: Some(60.0),
                    solar_60: Some(0.65),
                    wind_speed_10: None,
                    wind_direction_10: None,
                    wind_gust_speed_10: None,
                },
                sources: Vec::new(),
            });
        }
        let detail = client.metric_detail(FfiMetricKind::Sunshine).expect("sunshine detail");
        assert!(
            detail.current_rows.iter().any(|row| row.value == "650 W/m²"),
            "{:?}",
            detail.current_rows
        );
    }

    #[test]
    fn tile_toggles_go_through_core() {
        let _guard = lock();
        let settings = default_settings();
        assert_eq!(settings.pinned_tiles, vec!["wind", "humidity", "uv-index"]);
        let hidden = toggle_tile_visibility(settings, "wind".into());
        assert!(hidden.hidden_tiles.contains(&"wind".to_string()));
        assert!(!hidden.pinned_tiles.contains(&"wind".to_string()), "hiding unpins");
        let pinned = toggle_tile_pin(hidden, "moon".into());
        assert!(pinned.pinned_tiles.contains(&"moon".to_string()));
        let reset = reset_tiles(pinned);
        assert!(reset.hidden_tiles.is_empty());
        assert_eq!(reset.pinned_tiles, vec!["wind", "humidity", "uv-index"]);
    }
}
