//! FFI records and enums mirrored from `regenschirm-core`.
//!
//! UniFFI records cannot contain core types directly, so these structs form a
//! flat boundary: core viewmodels preformat localized/unit strings (see
//! `FfiDashboardSnapshot`) and the Android/Wear UIs only render them. Enums
//! mirror core 1:1; the exhaustive `From` matches mean a new core variant fails
//! to compile here until this binding is updated.

use regenschirm_core::api::{AlertSource, WarningScope};
use regenschirm_core::daily::PrecipKind;
use regenschirm_core::external_advisories::{AdvisoryKind, ExternalAdvisory};
use regenschirm_core::map_layers::{MapLayerKind, MapLayerLegendStyle};
use regenschirm_core::notifications::{NotificationChannel as CoreChannel, NotificationEvent as CoreEvent};
use regenschirm_core::road_weather::IceRisk;
use regenschirm_core::viewmodel::{self, MetricKind};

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

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiPlace { pub name: String, pub lat: f64, pub lon: f64 }

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiLocation { pub lat: f64, pub lon: f64, pub city: Option<String>, pub ip: bool }

#[derive(uniffi::Record, Debug, Clone, Default)]
pub struct FfiStaleFlags {
    pub current: bool, pub weather: bool, pub alerts: bool, pub radar: bool,
    pub storms: bool, pub warning_map: bool, pub air: bool, pub uv: bool,
    pub sun: bool, pub pressure: bool, pub pollen: bool, pub biowetter: bool,
    pub fire_danger: bool, pub flood: bool, pub report: bool,
    pub aurora: bool, pub climate: bool, pub avalanche: bool,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiMetricKind {
    Wind, Pressure, Visibility, Humidity, CloudCover, Precipitation, Sunshine,
    Sun, AirQuality, UvIndex, Moon, Pollen, Biowetter, FireDanger, Flood, Aurora,
    Avalanche,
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
            MetricKind::Flood => Self::Flood,
            MetricKind::Aurora => Self::Aurora,
            MetricKind::Avalanche => Self::Avalanche,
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
            FfiMetricKind::Flood => Self::Flood,
            FfiMetricKind::Aurora => Self::Aurora,
            FfiMetricKind::Avalanche => Self::Avalanche,
        }
    }
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiWarningScope { Commune, Coastal, InlandLake }

impl From<WarningScope> for FfiWarningScope {
    fn from(scope: WarningScope) -> Self {
        match scope {
            WarningScope::Commune => Self::Commune,
            WarningScope::Coastal => Self::Coastal,
            WarningScope::InlandLake => Self::InlandLake,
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
    Precipitation,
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
            viewmodel::BriefingTarget::Precipitation => FfiBriefingTarget::Precipitation,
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
    pub is_civil: bool,
    pub scope: FfiWarningScope,
    pub scope_label: Option<String>,
    pub area_desc: Option<String>, pub sender_name: Option<String>,
    pub url: Option<String>,
    pub is_cancel: bool,
    /// Preformatted plain text for the clipboard or a share sheet.
    pub share_text: String,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiAdvisoryKind { StormSurge, Avalanche }

#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct FfiExternalAdvisory {
    pub kind: FfiAdvisoryKind,
    pub title: String,
    pub provider: String,
    pub url: String,
}

impl From<ExternalAdvisory> for FfiExternalAdvisory {
    fn from(advisory: ExternalAdvisory) -> Self {
        Self {
            kind: match advisory.kind {
                AdvisoryKind::StormSurge => FfiAdvisoryKind::StormSurge,
                AdvisoryKind::Avalanche => FfiAdvisoryKind::Avalanche,
            },
            title: advisory.title,
            provider: advisory.provider,
            url: advisory.url.to_string(),
        }
    }
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiHourlyRecord {
    pub timestamp: String,
    pub time_text: String,
    pub temp_text: Option<String>,
    /// Preformatted one-line summary shown when this hour is selected.
    pub summary: String,
    pub temp_c: Option<f64>, pub precip_prob: Option<f64>,
    pub humidity: Option<f64>, pub wind_kmh: Option<f64>, pub wind_dir: Option<f64>,
    pub gust_kmh: Option<f64>, pub icon: Option<String>,
    pub solar: Option<f64>, pub sunshine_min: Option<f64>,
    /// Opt-in 10–90 % ensemble temperature band for this hour.
    pub temp_p10_c: Option<f64>, pub temp_p90_c: Option<f64>,
    /// Preformatted chart labels ("18,0 km/h", "N").
    pub wind_text: Option<String>, pub wind_dir_text: Option<String>,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiPrecipKind { Rain, Sleet, Snow, Hail }

impl From<PrecipKind> for FfiPrecipKind {
    fn from(kind: PrecipKind) -> Self {
        match kind {
            PrecipKind::Rain => Self::Rain,
            PrecipKind::Sleet => Self::Sleet,
            PrecipKind::Snow => Self::Snow,
            PrecipKind::Hail => Self::Hail,
        }
    }
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiPrecipPoint {
    pub timestamp: String,
    pub axis_text: String,
    pub mm_per_hour: f64,
    pub rate_text: String,
    pub kind: FfiPrecipKind,
    pub kind_label: String,
    pub high_res: bool,
    pub x: f64,
    pub y: f64,
    pub scrub_text: String,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiPrecipProbability {
    pub x: f64,
    pub probability: f64,
    pub text: String,
    pub timestamp: String,
    pub axis_text: String,
    pub scrub_text: String,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiPrecipSelection {
    pub x: f64,
    pub scrub_text: String,
    pub point_index: Option<i32>,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiPrecipBand {
    pub label: String,
    pub lower_y: f64,
    pub upper_y: f64,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiPrecipTick {
    pub y: f64,
    pub label: String,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiPrecipChart {
    pub points: Vec<FfiPrecipPoint>,
    pub probabilities: Vec<FfiPrecipProbability>,
    pub selections: Vec<FfiPrecipSelection>,
    pub bands: Vec<FfiPrecipBand>,
    pub ticks: Vec<FfiPrecipTick>,
    pub summary: String,
    pub columns: f64,
    pub now_x: f64,
    pub has_high_res: bool,
}

impl From<viewmodel::PrecipChart> for FfiPrecipChart {
    fn from(chart: viewmodel::PrecipChart) -> Self {
        Self {
            points: chart.points.into_iter().map(|p| FfiPrecipPoint {
                timestamp: p.timestamp,
                axis_text: p.axis_text,
                mm_per_hour: p.mm_per_hour,
                rate_text: p.rate_text,
                kind: p.kind.into(),
                kind_label: p.kind_label,
                high_res: p.high_res,
                x: p.x,
                y: p.y,
                scrub_text: p.scrub_text,
            }).collect(),
            probabilities: chart.probabilities.into_iter().map(|p| FfiPrecipProbability {
                x: p.x,
                probability: p.probability,
                text: p.text,
                timestamp: p.timestamp,
                axis_text: p.axis_text,
                scrub_text: p.scrub_text,
            }).collect(),
            selections: chart.selections.into_iter().map(|s| FfiPrecipSelection {
                x: s.x,
                scrub_text: s.scrub_text,
                point_index: s.point_index.map(|index| index as i32),
            }).collect(),
            bands: chart.bands.into_iter().map(|b| FfiPrecipBand {
                label: b.label,
                lower_y: b.lower_y,
                upper_y: b.upper_y,
            }).collect(),
            ticks: chart.ticks.into_iter().map(|t| FfiPrecipTick {
                y: t.y,
                label: t.label,
            }).collect(),
            summary: chart.summary,
            columns: chart.columns,
            now_x: chart.now_x,
            has_high_res: chart.has_high_res,
        }
    }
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
    /// "–" when the provider publishes no probability; `prob_max` is 0 then.
    pub prob_text: String,
    pub tmin_text: Option<String>, pub tmax_text: Option<String>,
    pub precip_text: String, pub wind_text: Option<String>, pub gust_text: Option<String>,
    pub sunshine_text: Option<String>,
    pub icon: Option<String>, pub wind_max: Option<f64>, pub gust_max: Option<f64>,
    pub sunshine_min: Option<f64>, pub periods: Vec<FfiDayPeriod>,
    pub precip_q10: Option<f64>, pub precip_q90: Option<f64>,
    /// Native precipitation quantile range ("2,7 mm – 13,0 mm") when present.
    pub precip_range_text: Option<String>,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiMetricTile {
    pub kind: FfiMetricKind, pub title: String, pub value: String,
    /// Secondary line ("Gusts 32 km/h", "Dew point 5 °C", "8 h 12 min").
    pub sub: Option<String>,
    pub raw: Option<f64>, pub tone_hex: Option<String>,
    /// Opaque mix intensity of `tone_hex` over the card surface (0..1).
    pub tone_alpha: Option<f32>,
    /// Direct official bulletin URL for link-only tiles (Alpine avalanche).
    pub link_url: Option<String>,
    /// Number of segments in the tile's step gauge (5 avalanche, 4 landslide).
    pub scale_steps: Option<u8>,
}

/// Provider feature flags for the current coordinates; the UI uses these to
/// hide or disable sections instead of issuing doomed fetches.
#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiCapabilities {
    pub station: bool, pub forecast_days: u8, pub radar: bool,
    pub rain_nowcast: bool, pub warnings: bool,
    pub warning_map: bool, pub civil_alerts: bool, pub storms: bool,
    pub lightning_map: bool,
    /// Radar, warning polygons or lightning: the map section is shown.
    pub has_map: bool,
    pub history: bool, pub report: bool, pub pollen: bool,
    pub biowetter: bool, pub fire_danger: bool, pub avalanche: bool,
    /// The provider's WMS serves raster map layers as PNG.
    pub map_layers: bool,
    /// River-gauge flood context is available via the flood facade.
    pub flood: bool,
    /// DWD SWSMOS road-weather points are available around this location.
    pub road_weather: bool,
    /// Precipitation-type radar overlay is available for past/current radar.
    pub precip_type_radar: bool,
    /// DWD WCS 10 m wind field is available for animated wind-flow particles.
    pub wind_particles: bool,
    /// The outlook can be extended to 10 days from Open-Meteo where the national
    /// provider stops short (e.g. GeoSphere, DMI, ARSO; enabled by default).
    pub horizon_extend: bool,
}

impl From<regenschirm_core::provider::Capabilities> for FfiCapabilities {
    fn from(c: regenschirm_core::provider::Capabilities) -> Self {
        Self {
            station: c.station, forecast_days: c.forecast_days, radar: c.radar,
            rain_nowcast: c.rain_nowcast, warnings: c.warnings,
            warning_map: c.warning_map,
            civil_alerts: c.civil_alerts, storms: c.storms,
            lightning_map: c.lightning_map, has_map: c.has_map(),
            history: c.history,
            report: c.report, pollen: c.pollen, biowetter: c.biowetter,
            fire_danger: c.fire_danger, avalanche: c.avalanche,
            map_layers: c.map_layers, flood: c.flood,
            road_weather: c.road_weather,
            precip_type_radar: c.precip_type_radar,
            wind_particles: c.wind_particles,
            horizon_extend: c.horizon_extend,
        }
    }
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiSource { pub name: String, pub url: String }

/// Complete dashboard model for one location, built by `ClientState::snapshot_inner`
/// under the client lock and consumed by stateless UI renderers.
#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiDashboardSnapshot {
    pub place: String,
    pub automatic: bool,
    /// The place name is final (manual city or reverse-geocoded main place).
    pub place_resolved: bool,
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
    /// Contextual official storm-surge / avalanche links for the place.
    pub external_advisories: Vec<FfiExternalAdvisory>,
    pub has_active_civil_alert: bool,
    /// Hint when the warnings could not be refreshed; also shown with no alerts.
    pub alerts_note: Option<String>,
    pub capabilities: FfiCapabilities,
    /// The outlook tail after the national horizon came from Open-Meteo.
    pub outlook_extended: bool,
    /// One-line comparison of today's forecast with the 1991–2020 normal.
    pub climate_line: Option<String>,
    /// Shared radar-quota note (KNMI anonymous WMS), when radar reported one.
    pub radar_quota_note: Option<String>,
    pub briefing: Option<FfiBriefing>,
    pub hourly: Vec<FfiHourlyRecord>,
    pub precip_chart: FfiPrecipChart,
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
    pub pollen_kinds: Vec<String>,
    pub biowetter_today: String,
    pub biowetter_recomms: Vec<String>,
    pub biowetter_outlook: Vec<String>,
    pub fire_danger_days: Vec<FfiLabelValue>,
    pub avalanche_elevations: Vec<FfiLabelValue>,
    pub avalanche_problems: Vec<FfiLabelValue>,
    pub avalanche_outlook: Vec<FfiLabelValue>,
    pub avalanche_summary: String,
    pub avalanche_advices: Vec<String>,
    pub landslide_headline: String,
    pub landslide_details: Vec<FfiLabelValue>,
    pub external_url: Option<String>,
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
pub struct FfiStormMonitorEntry {
    pub lat: f64,
    pub lon: f64,
    pub distance_km: f64,
    pub direction_from_user: String,
    pub category_label: String,
    pub color_hex: String,
    pub movement_text: Option<String>,
    pub lightning_text: Option<String>,
    pub hail_text: Option<String>,
    pub detail_line: String,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiPrecipTypeFrame {
    pub image: FfiRadarOverlayImage,
    pub fallback: bool,
    pub attribution: String,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiMapLayerKind {
    Satellite,
    Temperature,
    Wind,
    Precipitation,
    Smoke,
    Lightning,
}

impl From<MapLayerKind> for FfiMapLayerKind {
    fn from(kind: MapLayerKind) -> Self {
        match kind {
            MapLayerKind::Satellite => Self::Satellite,
            MapLayerKind::Temperature => Self::Temperature,
            MapLayerKind::Wind => Self::Wind,
            MapLayerKind::Precipitation => Self::Precipitation,
            MapLayerKind::Smoke => Self::Smoke,
            MapLayerKind::Lightning => Self::Lightning,
        }
    }
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiMapLayerLegendStyle {
    ColorScale,
    WindBarbs,
    WindArrows,
    Qualitative,
}

impl From<MapLayerLegendStyle> for FfiMapLayerLegendStyle {
    fn from(style: MapLayerLegendStyle) -> Self {
        match style {
            MapLayerLegendStyle::ColorScale => Self::ColorScale,
            MapLayerLegendStyle::WindBarbs => Self::WindBarbs,
            MapLayerLegendStyle::WindArrows => Self::WindArrows,
            MapLayerLegendStyle::Qualitative => Self::Qualitative,
        }
    }
}

#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct FfiLegendStop {
    pub color_hex: String,
    pub label: String,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct FfiMapLayerLegend {
    pub style: FfiMapLayerLegendStyle,
    pub unit: String,
    pub period: String,
    pub description: String,
    pub stops: Vec<FfiLegendStop>,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct FfiMapLayerInfo {
    pub id: String,
    pub title: String,
    pub attribution: String,
    pub kind: FfiMapLayerKind,
    pub supports_time: bool,
    pub step_hours: u32,
    pub max_hours: u32,
    pub legend: FfiMapLayerLegend,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiTimelineSlot {
    pub timestamp: String,
    pub is_model: bool,
}

#[derive(uniffi::Record, Debug, Clone, Copy, PartialEq)]
pub struct FfiGeoBounds {
    pub north: f64,
    pub south: f64,
    pub west: f64,
    pub east: f64,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiMapLayerImage {
    pub png: Vec<u8>,
    pub north: f64, pub south: f64, pub west: f64, pub east: f64,
    pub attribution: String,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct FfiWindSpeedBand {
    /// Upper speed in km/h; `None` is the open-ended top band.
    pub max_kmh: Option<f64>,
    pub color_hex: String,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiWindGrid {
    pub width: u32,
    pub height: u32,
    pub north: f64,
    pub south: f64,
    pub west: f64,
    pub east: f64,
    /// Row-major (north -> south, west -> east), metres per second.
    pub u: Vec<f32>,
    pub v: Vec<f32>,
    pub attribution: String,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiWarningPopup {
    pub event: String, pub severity: String, pub color_hex: String,
    pub headline: String, pub description: String,
    pub instruction: Option<String>, pub expires: Option<String>, pub validity: String,
    pub scope: FfiWarningScope, pub scope_label: Option<String>,
    pub area_desc: Option<String>,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiStationCluster {
    pub lat: f64,
    pub lon: f64,
    pub count: u32,
    pub id: Option<String>,
    pub name: Option<String>,
    pub elevation_m: Option<f64>,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiStationClusters {
    pub clusters: Vec<FfiStationCluster>,
    /// Credits for the providers that contributed markers in this viewport.
    pub attribution: Vec<FfiSource>,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiStationDetail {
    pub station: Option<String>,
    pub condition: Option<String>,
    pub icon: Option<String>,
    pub timestamp_text: Option<String>,
    pub temp_text: Option<String>,
    pub feels_like_text: Option<String>,
    pub wind_text: Option<String>,
    pub gust_text: Option<String>,
    pub humidity_text: Option<String>,
    pub pressure_text: Option<String>,
    pub precipitation_text: Option<String>,
    pub visibility_text: Option<String>,
    pub dew_point_text: Option<String>,
    pub cloud_cover_text: Option<String>,
    pub hourly: Vec<FfiHourlyRecord>,
    pub daily: Vec<FfiDailyRow>,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiIceRisk { None, Caution, High }

impl From<IceRisk> for FfiIceRisk {
    fn from(risk: IceRisk) -> Self {
        match risk {
            IceRisk::None => Self::None,
            IceRisk::Caution => Self::Caution,
            IceRisk::High => Self::High,
        }
    }
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiRoadCluster {
    pub lat: f64,
    pub lon: f64,
    pub count: u32,
    pub risk: FfiIceRisk,
    pub id: Option<String>,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiRoadClusterList {
    pub clusters: Vec<FfiRoadCluster>,
    pub attribution: String,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiRoadHour {
    pub time_text: String,
    pub road_temp_text: Option<String>,
    pub air_temp_text: Option<String>,
    pub dew_point_text: Option<String>,
    pub condition_label: String,
    pub risk: FfiIceRisk,
    pub precip_text: String,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiRoadStationDetail {
    pub name: String,
    pub road_type_label: Option<String>,
    pub surface_label: Option<String>,
    pub elevation_m: Option<f64>,
    pub current_condition: String,
    pub current_risk: FfiIceRisk,
    pub hours: Vec<FfiRoadHour>,
    pub attribution: String,
    pub observed_time_text: Option<String>,
    pub road_temp_text: Option<String>,
    pub air_temp_text: Option<String>,
    pub dew_point_text: Option<String>,
    pub friction_text: Option<String>,
    pub precip_text: Option<String>,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiStormGeoJson {
    pub polygons: String,
    pub points: String,
    /// 30-minute motion arrows as GeoJSON LineString features.
    pub arrows: String,
    /// Cluster history tracks as GeoJSON LineString features.
    pub tracks: String,
    /// Lightning forecast areas exist (DWD); false for DMI/FMI strike points.
    pub has_areas: bool,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiSavedPlacePreview {
    pub name: String, pub lat: f64, pub lon: f64,
    pub icon: Option<String>, pub temp_c: Option<f64>, pub temp_text: Option<String>,
    pub has_warning: bool,
    /// Per-category warning overrides (`"off"` or a minimum severity).
    pub alert_filter: std::collections::HashMap<String, String>,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiCompareDay {
    pub date: String, pub weekday: String, pub icon: Option<String>,
    pub tmin_text: Option<String>, pub tmax_text: Option<String>, pub precip_text: Option<String>,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiPlaceComparison {
    pub name: String, pub lat: f64, pub lon: f64,
    pub temp_text: Option<String>, pub icon: Option<String>, pub condition: Option<String>,
    pub alert_count: u32,
    pub max_alert_severity: Option<String>,
    pub has_civil_alert: bool,
    pub days: Vec<FfiCompareDay>,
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
pub enum FfiNotificationChannel { Warnings, CivilAlerts, Rain, Storms, Pollen, Aurora }

impl From<CoreChannel> for FfiNotificationChannel {
    fn from(c: CoreChannel) -> Self {
        match c {
            CoreChannel::Warnings => Self::Warnings,
            CoreChannel::CivilAlerts => Self::CivilAlerts,
            CoreChannel::Rain => Self::Rain,
            CoreChannel::Storms => Self::Storms,
            CoreChannel::Pollen => Self::Pollen,
            CoreChannel::Aurora => Self::Aurora,
        }
    }
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiNotificationEvent {
    pub channel: FfiNotificationChannel, pub id: String,
    pub title: String, pub body: String, pub high_priority: bool,
}

impl From<CoreEvent> for FfiNotificationEvent {
    fn from(e: CoreEvent) -> Self {
        Self {
            channel: e.channel.into(), id: e.id, title: e.title, body: e.body,
            high_priority: e.high_priority,
        }
    }
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct FfiNotificationCheckResult {
    pub events: Vec<FfiNotificationEvent>,
    pub notified_alerts: Vec<String>,
    pub last_rain_notify: i64, pub last_storm_notify: i64,
    pub last_pollen_notify_date: String,
    pub last_aurora_notify: i64,
    /// True when an enabled feed failed, so WorkManager should retry later
    /// instead of treating the check as a quiet success.
    pub should_retry: bool,
    /// Notification tags of all currently active warnings. `None` when any
    /// warning request failed (or only saved places were checked), so stale
    /// notifications must not be removed from an incomplete list.
    pub active_alert_ids: Option<Vec<String>>,
}

#[derive(uniffi::Record, Debug, Clone, Copy, PartialEq, Eq)]
pub struct FfiWidgetRadarRequest {
    pub start_min: i32,
    pub end_min: i32,
    pub max_frames: u32,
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
    /// A nowcast was loaded, so a missing `rain_nowcast` text means dry. False
    /// when the request failed or the outlook is too short to call it dry.
    pub has_rain_nowcast: bool,
    pub storm_nowcast: Option<String>,
    pub rain_nowcast_short: Option<String>,
    pub storm_nowcast_short: Option<String>,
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
    pub aqi_value: Option<String>,
    pub aqi_primary: Option<String>,
    pub aqi_tone_hex: Option<String>,
    pub radar_now: Option<FfiRadarOverlayImage>,
    /// Up to six frames (~15 min apart) for the animated homescreen radar.
    pub radar_frames: Vec<FfiRadarWidgetFrame>,
    /// Unix epoch when the current-conditions data was fetched (0 = unknown).
    pub current_saved_at: i64,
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
    /// Preformatted plain text for the clipboard or a share sheet.
    pub share_text: String,
}
