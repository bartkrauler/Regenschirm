//! Platform-free view models: the data behind every dashboard tile, chart
//! and detail view, shared by the Linux, Android and Wear OS frontends.
//!
//! Everything here is pure: callers pass a `Units` snapshot and settings, and
//! user-visible strings are translated at render time via `i18n` so cached
//! data respects language switches. Provider-specific wording and source
//! credits are selected with the active `ProviderId`.

use crate::air::{AQI_BOUNDS, AirCurrent, AqiLevel, UV_BOUNDS};
use crate::alerts::{self, severity_rank};
use crate::api::{self, AlertsResponse, WeatherRecord};
use crate::biowetter::BiowetterReport;
use crate::daily::{Day, PrecipKind};
use crate::fire_danger::FireDangerReport;
use crate::i18n::{tr, tr_fmt};
use crate::pollen::{PollenKind, PollenReport};
use crate::radar::Nowcast;
use crate::pressure::Analysis;
use crate::settings::AppSettings;
use crate::storms::StormNowcast;
use crate::sun::SunResponse;
use crate::tone::Tone;
use crate::units::Units;
use crate::uv::DwdUvReport;
use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, Timelike, Utc};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MetricKind {
    Wind,
    Pressure,
    Visibility,
    Humidity,
    CloudCover,
    Precipitation,
    Sunshine,
    Sun,
    AirQuality,
    UvIndex,
    Moon,
    Pollen,
    Biowetter,
    FireDanger,
    Flood,
    Aurora,
}

impl MetricKind {
    /// Canonical order for settings lists and metric pickers.
    pub const ALL: [Self; 16] = [
        Self::Wind,
        Self::Humidity,
        Self::Pressure,
        Self::UvIndex,
        Self::AirQuality,
        Self::Sun,
        Self::Visibility,
        Self::CloudCover,
        Self::Precipitation,
        Self::Sunshine,
        Self::Pollen,
        Self::Biowetter,
        Self::FireDanger,
        Self::Flood,
        Self::Aurora,
        Self::Moon,
    ];

    /// Stable GSettings identifier, independent of labels and order.
    pub fn as_key(self) -> &'static str {
        match self {
            Self::Wind => "wind",
            Self::Pressure => "pressure",
            Self::Visibility => "visibility",
            Self::Humidity => "humidity",
            Self::CloudCover => "cloud-cover",
            Self::Precipitation => "precipitation",
            Self::Sunshine => "sunshine",
            Self::Sun => "sun",
            Self::AirQuality => "air-quality",
            Self::UvIndex => "uv-index",
            Self::Moon => "moon",
            Self::Pollen => "pollen",
            Self::Biowetter => "biowetter",
            Self::FireDanger => "fire-danger",
            Self::Flood => "flood",
            Self::Aurora => "aurora",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|kind| kind.as_key() == key)
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Wind => "wind-symbolic",
            Self::Pressure => "pressure-symbolic",
            Self::Visibility => "visibility-symbolic",
            Self::Humidity => "humidity-symbolic",
            Self::CloudCover => "cloud-symbolic",
            Self::Precipitation => "rain-symbolic",
            Self::Sunshine => "sun-symbolic",
            Self::Sun => "sun-times-symbolic",
            Self::AirQuality => "air-quality-symbolic",
            Self::UvIndex => "uv-symbolic",
            Self::Moon => "moon-symbolic",
            Self::Pollen => "pollen-symbolic",
            Self::Biowetter => "bioweather-symbolic",
            Self::FireDanger => "fire-danger-symbolic",
            Self::Flood => "warning-symbolic",
            Self::Aurora => "aurora-symbolic",
        }
    }

    pub fn title(self) -> String {
        tr(kind_title_key(self))
    }
}


fn kind_title_key(kind: MetricKind) -> &'static str {
    match kind {
        MetricKind::Wind => "Wind",
        MetricKind::Pressure => "Pressure",
        MetricKind::Visibility => "Visibility",
        MetricKind::Humidity => "Humidity",
        MetricKind::CloudCover => "Cloud cover",
        MetricKind::Precipitation => "Precipitation (1 h)",
        MetricKind::Sunshine => "Sunshine (1 h)",
        MetricKind::Sun => "Sun times",
        MetricKind::AirQuality => "Air quality",
        MetricKind::UvIndex => "UV index",
        MetricKind::Moon => "Moon",
        MetricKind::Pollen => "Pollen",
        MetricKind::Biowetter => "Bioweather",
        MetricKind::FireDanger => "Forest fire danger",
        MetricKind::Flood => "River level",
        MetricKind::Aurora => "Aurora",
    }
}

pub fn description(kind: MetricKind) -> String {
    tr(match kind {
        MetricKind::Wind => {
            "Wind is the average movement of air near the ground over the past ten minutes. The direction names where the wind comes from: a westerly wind blows from west to east."
        }
        MetricKind::Pressure => {
            "Air pressure is the weight of the atmosphere at sea level. High and low describe relative pressure distributions, not two fixed values. The trend over about three hours shows whether pressure is rising, falling or almost steady."
        }
        MetricKind::Visibility => {
            "Visibility is the distance at which distant objects can still be clearly recognised. Fog, rain, snow and dust can reduce it."
        }
        MetricKind::Humidity => {
            "Relative humidity says how much water vapour the air holds compared with the maximum possible at its current temperature. Warm air can hold much more moisture than cold air."
        }
        MetricKind::CloudCover => {
            "Cloud cover is the proportion of the sky covered by clouds. It does not by itself say whether rain will fall."
        }
        MetricKind::Precipitation => {
            "Precipitation is the amount measured during the past 60 minutes, not a forecast for the next hour."
        }
        MetricKind::Sunshine => {
            "Sunshine is the number of minutes with direct sunlight during the past hour. Day length and UV intensity are separate values."
        }
        MetricKind::Sun => {
            "Sunrise and sunset mark the local times at which the upper edge of the sun crosses the horizon. Day length is the span between them."
        }
        MetricKind::AirQuality => {
            "The European Air Quality Index summarises several pollutants into one value. Higher values mean worse air quality."
        }
        MetricKind::UvIndex => {
            "The UV index measures the strength of sunburn-effective ultraviolet radiation. Higher values require more protection; it is not the same as temperature or sunshine duration."
        }
        MetricKind::Moon => {
            "The moon phase describes the shape of the illuminated part as seen from Earth. Its illumination is independent of cloud cover and therefore not the same as visibility."
        }
        MetricKind::Pollen => {
            "The DWD pollen hazard index combines the expected load for eight pollen types into seven levels, from no load to high load. It is an orientation, not a medical diagnosis."
        }
        MetricKind::Biowetter => {
            "The DWD bioweather forecast assesses how current weather changes may affect circulation, migraine, rheumatism and respiratory conditions."
        }
        MetricKind::FireDanger => {
            "The DWD Forest Fire Danger Index (WBI) estimates the meteorological fire risk in forests on a five-level scale from 1 (very low) to 5 (very high)."
        }
        MetricKind::Flood => {
            "The nearest PEGELONLINE river gauge, shown only while the water level is above the mean high-water mark. The value is the water level at the gauge, not a forecast."
        }
        MetricKind::Aurora => {
            "The aurora score combines NOAA's OVATION probability (or the Kp index) with darkness at your location and the expected cloud cover. It is an orientation for spotting aurora, not a guarantee."
        }
    })
}

/// Provider-aware description: the pollen tile shows DWD's forecast index in
/// Germany, measured MeteoSwiss concentrations in Switzerland, the Swedish
/// Pollenrapporten forecast in Sweden and Open-Meteo / CAMS elsewhere in
/// Europe.
pub fn description_for(kind: MetricKind, provider: Option<crate::provider::ProviderId>) -> String {
    description_for_with_source(kind, provider, None)
}

/// Like [`description_for`], but uses the loaded pollen report's source tag
/// so fallback and national pollen services are described accurately.
pub fn description_for_with_source(
    kind: MetricKind,
    provider: Option<crate::provider::ProviderId>,
    pollen_source: Option<&str>,
) -> String {
    if kind == MetricKind::Pollen {
        use crate::provider::ProviderId;
        let source = pollen_source.or(match provider {
            Some(ProviderId::Dwd) | None => Some("dwd"),
            Some(ProviderId::MeteoSwiss) => Some("meteoswiss"),
            Some(ProviderId::Smhi) => Some("pollenrapporten"),
            Some(_) => Some("open-meteo"),
        });
        return match source {
            Some("dwd") => description(kind),
            Some("meteoswiss") => tr("The MeteoSwiss pollen stations measure airborne pollen concentrations for seven species. The tile maps the latest daily average to a load class; it is an orientation, not a medical diagnosis."),
            Some("pollenrapporten") => tr("Pollenrapporten (Naturhistoriska riksmuseet) publishes daily pollen levels for Sweden. The tile maps the reported level; it is an orientation, not a medical diagnosis."),
            _ => tr("The Open-Meteo / CAMS pollen forecast shows daily concentrations of six pollen types across Europe. The tile maps the concentration to a load class; it is an orientation, not a medical diagnosis."),
        };
    }
    if kind == MetricKind::Biowetter && provider == Some(crate::provider::ProviderId::Dhmz) {
        return tr("DHMZ publishes a daily biometeorological forecast for five Croatian regions. It describes how the weather may affect sensitive people; it is not medical advice.");
    }
    if kind == MetricKind::FireDanger {
        match provider {
            Some(crate::provider::ProviderId::Dhmz) => return tr("DHMZ publishes a daily forest fire danger index for Croatia on a five-level scale from 1 (very low) to 5 (very high)."),
            Some(crate::provider::ProviderId::Smhi) => return tr("SMHI publishes the Swedish forest fire danger index (FWIF) on a five-level scale from 1 (very low) to 5 (very high)."),
            _ => {}
        }
    }
    if kind == MetricKind::Flood {
        return match provider {
            Some(crate::provider::ProviderId::Imgw) => tr("The nearest IMGW-PIB river gauge, shown only while the water level reaches the official warning threshold. The value is the water level at the gauge, not a forecast."),
            Some(crate::provider::ProviderId::Nws) => tr("The nearest NOAA NWPS river gauge, shown only while it reports an active flood category. The value is the water level at the gauge, not a forecast."),
            Some(crate::provider::ProviderId::OpenMeteo) => tr("The nearest river gauge, shown only while an official flood warning or high-water threshold applies in your area. The value is the water level at the gauge, not a forecast."),
            _ => description(kind),
        };
    }
    description(kind)
}

/// Provider-aware "good to know" text (see `description_for`).
pub fn good_to_know_for(kind: MetricKind, provider: Option<crate::provider::ProviderId>) -> String {
    if kind == MetricKind::Flood {
        return match provider {
            Some(crate::provider::ProviderId::Imgw) => tr("IMGW-PIB warning and alarm thresholds are official hydrological thresholds. Follow regional flood warnings and instructions in an emergency."),
            Some(crate::provider::ProviderId::Nws) => tr("NOAA flood categories and forecasts come from the National Water Prediction Service. Follow local emergency instructions in an emergency."),
            Some(crate::provider::ProviderId::OpenMeteo) => tr("Flood warnings come from the national flood service. Follow regional flood warnings and instructions in an emergency."),
            _ => good_to_know(kind),
        };
    }
    good_to_know(kind)
}

pub fn good_to_know(kind: MetricKind) -> String {
    tr(match kind {
        MetricKind::Wind => {
            "A high average wind speed is not required for strong gusts; short peaks can occur even in a moderate breeze."
        }
        MetricKind::Pressure => {
            "The regional classification is model-based and deliberately leaves uncertain transition situations uncoloured."
        }
        MetricKind::Visibility => {
            "A high value is generally favourable; the cause of poor visibility can vary greatly."
        }
        MetricKind::Humidity => {
            "A high dew point can make heat feel more oppressive because sweat evaporates more slowly."
        }
        MetricKind::CloudCover => {
            "A completely overcast sky can be dry, while rain can also occur where there are gaps in the clouds."
        }
        MetricKind::Precipitation => {
            "A short heavy shower can produce more water in one hour than steady light rain over a whole day."
        }
        MetricKind::Sunshine => {
            "Even without sunshine, UV radiation can be strong enough to require protection."
        }
        MetricKind::Sun => {
            "Atmospheric refraction and the local horizon can shift the visible time slightly."
        }
        MetricKind::AirQuality => {
            "Individual pollutants can differ from the overall index; the pollutant list above shows the main components."
        }
        MetricKind::UvIndex => {
            "UV can be high even when it is cool or partly cloudy. Shade does not replace sun protection."
        }
        MetricKind::Moon => {
            "A full moon can be hidden by clouds, while a thin crescent is easy to see in a clear sky."
        }
        MetricKind::Pollen => {
            "Allergies vary by person and by pollen type; a low overall load can still matter for a specific allergy."
        }
        MetricKind::Biowetter => {
            "Weather sensitivity varies from person to person; the forecast is a general medical-meteorological orientation rather than medical advice."
        }
        MetricKind::FireDanger => {
            "Local forestry authorities issue official bans and warnings; always follow local signs and rules in forests."
        }
        MetricKind::Flood => {
            "Above the mean high-water mark is not an official flood report level. State flood centres publish warnings and report levels; follow them in an emergency."
        }
        MetricKind::Aurora => {
            "Aurora needs a dark sky and a clear view towards the pole. City lights and a bright moon can still hide a display even when the score is high."
        }
    })
}


impl MetricKind {
    /// Settings-page group: 0 Weather, 1 Sun and moon, 2 Air quality, 3 Health and hazards.
    pub fn group(self) -> u8 {
        match self {
            Self::Wind | Self::Humidity | Self::Pressure | Self::Visibility
            | Self::CloudCover | Self::Precipitation | Self::Sunshine => 0,
            Self::Sun | Self::Moon => 1,
            Self::AirQuality | Self::UvIndex => 2,
            Self::Pollen | Self::Biowetter | Self::FireDanger | Self::Flood | Self::Aurora => 3,
        }
    }

    pub fn group_title(self) -> &'static str {
        match self.group() {
            0 => "Weather",
            1 => "Sun and moon",
            2 => "Air quality",
            _ => "Health and hazards",
        }
    }

    pub fn note(self) -> Option<String> {
        match self {
            Self::FireDanger => Some(tr("Only appears at danger level 3 and above.")),
            Self::Flood => Some(tr("Only appears when the nearest gauge reports high water.")),
            Self::Biowetter => Some(tr("Only appears when a hazard is forecast.")),
            Self::Pollen => Some(tr("Uses your personal pollen filter.")),
            Self::Aurora => Some(tr("Only appears when aurora may be visible.")),
            _ => None,
        }
    }
}


/// Where the dashboard briefing pill leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BriefingTarget {
    Alerts,
    Radar,
    Precipitation,
    Metric(MetricKind),
    Report,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BriefingLevel {
    CivilAlert,
    Warning,
    Info,
    Calm,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefingModel {
    pub text: String,
    pub target: BriefingTarget,
    pub level: BriefingLevel,
}

pub struct BriefingInputs<'a> {
    pub alerts: Option<&'a AlertsResponse>,
    pub storm: Option<&'a StormNowcast>,
    pub rain: Option<&'a Nowcast>,
    pub gust_kmh: Option<f64>,
    pub uv_index: Option<f64>,
    pub pollen: Option<&'a PollenReport>,
    pub pollen_filter: &'a [String],
    pub aqi: Option<f64>,
    pub report_headline: Option<&'a str>,
    pub now: DateTime<Utc>,
    pub units: &'a Units,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScaleBand {
    pub range: String,
    pub meaning: String,
    pub tone: Option<Tone>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct MetricDetailModel {
    pub kind: MetricKind,
    pub title: String,
    pub value: String,
    pub current_rows: Vec<(String, String)>,
    pub pollutants: Vec<(String, String)>,
    pub dwd_uv_days: Vec<(String, String)>,
    pub pollen_rows: Vec<(String, String)>,
    /// Storage keys of the pollen kinds the active report publishes (so the
    /// Android filter only offers kinds that can actually be selected).
    pub pollen_kinds: Vec<String>,
    pub biowetter_today: String,
    pub biowetter_recomms: Vec<String>,
    pub biowetter_outlook: Vec<String>,
    pub fire_danger_days: Vec<(String, String)>,
    pub description: String,
    pub scale_bands: Vec<ScaleBand>,
    pub good_to_know: String,
    pub source: String,
}

impl Default for MetricKind {
    fn default() -> Self { MetricKind::Wind }
}


#[derive(Debug, Clone, PartialEq)]
pub struct DailyRowModel {
    pub date: NaiveDate,
    pub weekday: String,
    pub tmin: Option<f64>,
    pub tmax: Option<f64>,
    pub precip_sum: f64,
    /// False when the provider publishes no precipitation amounts.
    pub precip_known: bool,
    pub prob_max: f64,
    pub icon: Option<String>,
    pub wind_max: Option<f64>,
    pub gust_max: Option<f64>,
    pub sunshine_min: Option<f64>,
    /// (temp_max, precip_sum, precip_known, precip_kind label, icon) per
    /// morning/afternoon/evening.
    pub periods: Vec<(Option<f64>, f64, bool, Option<String>, Option<String>)>,
}

impl DailyRowModel {
    pub fn from_day(day: &Day) -> Self {
        Self {
            date: day.date,
            weekday: weekday_short(day.date.weekday()),
            tmin: day.tmin,
            tmax: day.tmax,
            precip_sum: day.precip_sum,
            precip_known: day.precip_known,
            prob_max: day.prob_max,
            icon: day.icon.clone(),
            wind_max: day.wind_max,
            gust_max: day.gust_max,
            sunshine_min: day.sunshine_min,
            periods: day.periods.iter().map(|p| match p {
                Some(p) => (p.temp_max, p.precip_sum, p.precip_known, p.precip_kind.map(|k| k.label()), p.icon.clone()),
                None => (None, 0.0, false, None, None),
            }).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HistoryModel {
    pub rows: Vec<DailyRowModel>,
    pub avg_tmin: Option<f64>,
    pub avg_tmax: Option<f64>,
    pub min_temp: Option<f64>,
    pub max_temp: Option<f64>,
    pub rainy_days: usize,
    pub avg_precip_mm: Option<f64>,
    pub avg_sunshine_h: Option<f64>,
}

impl HistoryModel {
    pub fn from_entries(entries: &[crate::history::HistoryEntry]) -> Self {
        let rows = entries.iter().filter_map(|e| e.day.as_ref().map(DailyRowModel::from_day)).collect();
        let s = crate::history::Summary::from_entries(entries);
        Self {
            rows,
            avg_tmin: s.as_ref().and_then(|s| s.avg_tmin),
            avg_tmax: s.as_ref().and_then(|s| s.avg_tmax),
            min_temp: s.as_ref().and_then(|s| s.min_temp),
            max_temp: s.as_ref().and_then(|s| s.max_temp),
            rainy_days: s.as_ref().map(|s| s.rainy_days).unwrap_or(0),
            avg_precip_mm: s.as_ref().and_then(|s| s.avg_precip),
            avg_sunshine_h: s.as_ref().and_then(|s| s.avg_sunshine_h),
        }
    }
}

/// Inputs for `metric_detail_model` (mirrors the Linux tile popup data).
pub struct MetricInputs<'a> {
    pub value: String,
    pub aurora: Option<&'a crate::aurora::AuroraReport>,
    pub gusts: Option<f64>,
    pub dew_point: Option<f64>,
    pub sun: Option<&'a SunResponse>,
    pub air: Option<&'a AirCurrent>,
    /// `AirResponse.source` when it came from a national provider (e.g. FMI/MET Norway).
    pub air_source: Option<&'a str>,
    pub pressure: Option<&'a Analysis>,
    pub pollen: Option<&'a PollenReport>,
    pub solar_wm2: Option<f64>,
    pub dwd_uv: Option<&'a DwdUvReport>,
    pub uv_peak_time: Option<&'a str>,
    pub biowetter: Option<&'a BiowetterReport>,
    pub fire_danger: Option<&'a FireDangerReport>,
    pub flood: Option<&'a crate::flood::FloodReport>,
    /// Active weather provider (None = legacy DWD behaviour).
    pub provider: Option<crate::provider::ProviderId>,
}

/// Attribution line for a metric, adjusted for the active provider (e.g. DPC
/// has no stations, so its current values are credited to Open-Meteo).
pub fn source_text_for(kind: MetricKind, has_official_uv: bool, provider: Option<crate::provider::ProviderId>) -> String {
    source_text_for_sources(kind, has_official_uv, provider, None, None)
}

/// Like [`source_text_for`], but takes the loaded `AirResponse.source` and
/// `PollenReport.source` tags so national providers and Open-Meteo fallbacks
/// are credited accurately.
pub fn source_text_for_sources(
    kind: MetricKind,
    has_official_uv: bool,
    provider: Option<crate::provider::ProviderId>,
    air_source: Option<&str>,
    pollen_source: Option<&str>,
) -> String {
    use crate::provider::ProviderId;
    if let Some(id) = provider.filter(|id| *id != ProviderId::Dwd) {
        let provider_name = match id {
            ProviderId::Dpc => "Servizio Meteo AM",
            _ => id.display_name(),
        };
        return match kind {
            MetricKind::Pressure if matches!(id, ProviderId::OpenMeteo | ProviderId::HungaroMet | ProviderId::Knmi | ProviderId::Bmkg | ProviderId::Ims) => {
                tr("Open-Meteo; regional analysis: Open-Meteo")
            }
            MetricKind::Pressure => tr_fmt(
                "{provider}; regional analysis: Open-Meteo",
                &[("provider", provider_name)],
            ),
            MetricKind::UvIndex if has_official_uv => tr_fmt(
                "{provider}; hourly curve: Open-Meteo (CAMS)",
                &[("provider", provider_name)],
            ),
            MetricKind::UvIndex => "Open-Meteo (CAMS)".to_string(),
            MetricKind::AirQuality => match air_source {
                Some("fmi") => "FMI (SILAM)".to_string(),
                Some("metno") => "MET Norway".to_string(),
                _ => "Open-Meteo (CAMS)".to_string(),
            },
            MetricKind::Pollen => match pollen_source {
                Some("pollenrapporten") => "Pollenrapporten (NRM)".to_string(),
                Some("open-meteo") => "Open-Meteo (CAMS)".to_string(),
                Some("dwd") | Some("meteoswiss") => provider_name.to_string(),
                _ => match id {
                    ProviderId::Smhi => "Pollenrapporten (NRM)".to_string(),
                    ProviderId::MeteoSwiss => "MeteoSwiss".to_string(),
                    _ => "Open-Meteo (CAMS)".to_string(),
                },
            },
            MetricKind::Sun | MetricKind::Moon => tr("Local astronomical calculation"),
            MetricKind::Flood => match id {
                ProviderId::Imgw => "IMGW-PIB".to_string(),
                ProviderId::Nws => "NOAA NWPS".to_string(),
                ProviderId::OpenMeteo => tr("Regional flood service"),
                _ => "PEGELONLINE (WSV)".to_string(),
            },
            MetricKind::Aurora => "NOAA SWPC".to_string(),
            _ if matches!(id, ProviderId::HungaroMet | ProviderId::Knmi | ProviderId::Bmkg | ProviderId::Ims) => "Open-Meteo".to_string(),
            _ => provider_name.to_string(),
        };
    }
    match kind {
        MetricKind::Pressure => tr("DWD via Bright Sky; regional analysis: DWD ICON via Open-Meteo"),
        MetricKind::UvIndex => {
            if has_official_uv {
                tr("Deutscher Wetterdienst (DWD); hourly curve: Open-Meteo (CAMS)")
            } else {
                "Open-Meteo (CAMS)".to_string()
            }
        }
        MetricKind::AirQuality => "Open-Meteo (CAMS)".to_string(),
        MetricKind::Sun | MetricKind::Moon => tr("Local astronomical calculation"),
        MetricKind::Pollen | MetricKind::Biowetter | MetricKind::FireDanger => tr("Deutscher Wetterdienst (DWD)"),
        MetricKind::Flood => "PEGELONLINE (WSV)".to_string(),
        MetricKind::Aurora => "NOAA SWPC".to_string(),
        _ => tr("Deutscher Wetterdienst (DWD) via Bright Sky"),
    }
}

/// Legend bands for a metric, built from the shared `tone` limits.
pub fn scale_bands(kind: MetricKind, units: &Units) -> Vec<ScaleBand> {
    use crate::tone::*;
    let band = |range: String, meaning: &str, tone: Option<Tone>| ScaleBand {
        range, meaning: tr(meaning), tone,
    };
    match kind {
        MetricKind::Wind => {
            let (a, b, c) = (WIND_LIMITS[0], WIND_LIMITS[1], WIND_LIMITS[2]);
            vec![
                band(format!("< {}", units.wind(a)), "little wind", Some(Tone::Green)),
                band(format!("{} – < {}", units.wind(a), units.wind(b)), "fresh wind", Some(Tone::Yellow)),
                band(format!("{} – < {}", units.wind(b), units.wind(c)), "strong wind", Some(Tone::Orange)),
                band(format!("≥ {}", units.wind(c)), "very strong wind", Some(Tone::Red)),
            ]
        }
        MetricKind::Humidity => vec![
            band(format!("< {} %", units.number(HUMIDITY_BOUNDS[0], 0)), "very dry", Some(Tone::Orange)),
            band(format!("{} – < {} %", units.number(HUMIDITY_BOUNDS[0], 0), units.number(HUMIDITY_COMFORT[0], 0)), "rather dry", Some(Tone::Yellow)),
            band(format!("{} – {} %", units.number(HUMIDITY_COMFORT[0], 0), units.number(HUMIDITY_COMFORT[1], 0)), "usually comfortable", Some(Tone::Green)),
            band(format!("> {} – {} %", units.number(HUMIDITY_COMFORT[1], 0), units.number(HUMIDITY_BOUNDS[1], 0)), "rather humid", Some(Tone::Yellow)),
            band(format!("> {} %", units.number(HUMIDITY_BOUNDS[1], 0)), "very humid", Some(Tone::Orange)),
        ],
        // Bands use the same bounds as UvLevel::from_index (v < bound).
        MetricKind::UvIndex => vec![
            band(format!("< {}", units.number(UV_BOUNDS[0], 0)), "Low", Some(Tone::Green)),
            band(format!("{} – < {}", units.number(UV_BOUNDS[0], 0), units.number(UV_BOUNDS[1], 0)), "Moderate", Some(Tone::Yellow)),
            band(format!("{} – < {}", units.number(UV_BOUNDS[1], 0), units.number(UV_BOUNDS[2], 0)), "High", Some(Tone::Orange)),
            band(format!("{} – < {}", units.number(UV_BOUNDS[2], 0), units.number(UV_BOUNDS[3], 0)), "Very high", Some(Tone::Red)),
            band(format!("≥ {}", units.number(UV_BOUNDS[3], 0)), "Extreme", Some(Tone::Violet)),
        ],
        // Bands use the same bounds as AqiLevel::from_aqi (v <= bound).
        MetricKind::AirQuality => vec![
            band(format!("≤ {}", units.number(AQI_BOUNDS[0], 0)), "Good", Some(Tone::Green)),
            band(format!("> {} – ≤ {}", units.number(AQI_BOUNDS[0], 0), units.number(AQI_BOUNDS[1], 0)), "Fair", Some(Tone::Yellow)),
            band(format!("> {} – ≤ {}", units.number(AQI_BOUNDS[1], 0), units.number(AQI_BOUNDS[2], 0)), "Moderate", Some(Tone::Orange)),
            band(format!("> {} – ≤ {}", units.number(AQI_BOUNDS[2], 0), units.number(AQI_BOUNDS[3], 0)), "Poor", Some(Tone::Red)),
            band(format!("> {} – ≤ {}", units.number(AQI_BOUNDS[3], 0), units.number(AQI_BOUNDS[4], 0)), "Very poor", Some(Tone::Violet)),
            band(format!("> {}", units.number(AQI_BOUNDS[4], 0)), "Extremely poor", Some(Tone::Violet)),
        ],
        MetricKind::Pressure => vec![
            band(tr("Blue"), "High-pressure influence", Some(Tone::Blue(2))),
            band(tr("Red"), "Low-pressure influence", Some(Tone::Red)),
            band(tr("No tint"), "Transitional or uncertain pressure situation", None),
        ],
        MetricKind::Visibility => {
            let v: Vec<String> = VISIBILITY_LIMITS.iter().map(|x| units.visibility(*x)).collect();
            vec![
                band(format!("≥ {}", v[0]), "excellent visibility", Some(Tone::Green)),
                band(format!("{} – < {}", v[1], v[0]), "good visibility", Some(Tone::Yellow)),
                band(format!("{} – < {}", v[2], v[1]), "limited visibility", Some(Tone::Orange)),
                band(format!("< {}", v[2]), "poor visibility", Some(Tone::Red)),
            ]
        }
        MetricKind::CloudCover => vec![
            band(
                format!("{} – {}", units.percent(0.0), units.percent(100.0)),
                "cloudless light grey to overcast dark grey, with a continuous transition",
                Some(Tone::CloudGray(50)),
            ),
        ],
        MetricKind::Precipitation => {
            let a = units.precip(PRECIPITATION_LIMITS[0]);
            let b = units.precip(PRECIPITATION_LIMITS[1]);
            vec![
                band(units.precip(0.0), "dry", None),
                band(format!("> 0 – < {a}"), "light precipitation", Some(Tone::Blue(1))),
                band(format!("{a} – < {b}"), "moderate precipitation", Some(Tone::Blue(2))),
                band(format!("≥ {b}"), "heavy precipitation", Some(Tone::Blue(3))),
            ]
        }
        MetricKind::Sunshine => {
            let a = units.minutes(SUNSHINE_LIMITS[0]);
            let b = units.minutes(SUNSHINE_LIMITS[1]);
            vec![
                band(units.minutes(0.0), "no sunshine", None),
                band(format!("> 0 – < {a}"), "little sunshine", Some(Tone::Gold(1))),
                band(format!("{a} – < {b}"), "some sunshine", Some(Tone::Gold(2))),
                band(format!("≥ {b}"), "much sunshine", Some(Tone::Gold(3))),
            ]
        }
        MetricKind::FireDanger => vec![
            band("1".into(), "Very low", None),
            band("2".into(), "Low", None),
            band("3".into(), "Moderate", Some(Tone::Yellow)),
            band("4".into(), "High", Some(Tone::Orange)),
            band("5".into(), "Very high", Some(Tone::Red)),
        ],
        _ => Vec::new(),
    }
}

/// Generic detail model for every `MetricKind`; sections irrelevant to the
/// requested kind stay empty.
pub fn metric_detail_model(kind: MetricKind, input: &MetricInputs, units: &Units, settings: &AppSettings, today: NaiveDate, hour: u32) -> MetricDetailModel {
    let mut m = MetricDetailModel {
        kind,
        title: kind.title(),
        value: input.value.clone(),
        description: description_for_with_source(
            kind,
            input.provider,
            input.pollen.and_then(|p| p.source.as_deref()),
        ),
        good_to_know: good_to_know_for(kind, input.provider),
        source: source_text_for_sources(
            kind,
            input.dwd_uv.is_some(),
            input.provider,
            input.air_source,
            input.pollen.and_then(|p| p.source.as_deref()),
        ),
        scale_bands: scale_bands(kind, units),
        ..Default::default()
    };
    if kind == MetricKind::Sun {
        if let Some(sun) = input.sun {
            if let Some(sr) = sun.sunrise.as_deref().and_then(api::parse_ts) {
                m.current_rows.push((tr("Sunrise"), units.clock(&sr)));
            }
            if let Some(ss) = sun.sunset.as_deref().and_then(api::parse_ts) {
                m.current_rows.push((tr("Sunset"), units.clock(&ss)));
            }
            if let Some(secs) = sun.day_length {
                m.current_rows.push((tr("Day length"), crate::units::duration(secs)));
            }
        }
    } else {
        m.current_rows.push((tr("Current value"), input.value.clone()));
        if kind == MetricKind::Wind {
            if let Some(g) = input.gusts { m.current_rows.push((tr("Gusts"), units.wind(g))); }
        }
        if kind == MetricKind::Humidity {
            if let Some(dp) = input.dew_point { m.current_rows.push((tr("Dew point"), units.temperature(dp))); }
        }
        if kind == MetricKind::Sunshine {
            if let Some(w) = input.solar_wm2 { m.current_rows.push((tr("Mean global solar irradiance (1 h)"), format!("{} W/m²", units.number(w, 0)))); }
        }
        if kind == MetricKind::Pressure {
            if let Some(p) = input.pressure {
                let trend = match p.trend {
                    crate::pressure::Trend::Rising => tr("Rising"),
                    crate::pressure::Trend::Falling => tr("Falling"),
                    crate::pressure::Trend::Steady => tr("Steady"),
                    crate::pressure::Trend::Unknown => tr("Unknown"),
                };
                m.current_rows.push((tr("Trend"), trend));
                if let Some(d) = p.trend_delta { m.current_rows.push((tr("Change"), units.pressure_magnitude(d))); }
            }
        }
    }
    if kind == MetricKind::AirQuality {
        if let Some(air) = input.air {
            for (label, v) in [("PM2.5", air.pm2_5), ("PM10", air.pm10), ("Ozone", air.ozone), ("Nitrogen dioxide", air.nitrogen_dioxide)] {
                if let Some(v) = v { m.pollutants.push((tr(label), units.concentration(v))); }
            }
        }
    }
    if kind == MetricKind::UvIndex {
        if let Some(uv) = input.dwd_uv {
            if let Some((t, tm, da)) = uv.for_date(today) {
                m.dwd_uv_days.push((weekday_short(today.weekday()), t.to_string()));
                let tomorrow = today + chrono::Duration::days(1);
                let dayafter = today + chrono::Duration::days(2);
                if let Some(v) = tm { m.dwd_uv_days.push((weekday_short(tomorrow.weekday()), v.to_string())); }
                if let Some(v) = da { m.dwd_uv_days.push((weekday_short(dayafter.weekday()), v.to_string())); }
            }
        }
        if let Some(peak) = input.uv_peak_time {
            m.current_rows.push((tr("Peak today"), crate::units::format_hhmm(peak, units.clock_12h)));
        }
    }
    if kind == MetricKind::Pollen {
        if let Some(report) = input.pollen {
            m.pollen_kinds = report.series.iter().map(|(k, _)| k.as_key().to_string()).collect();
            let selected = PollenKind::from_keys(&settings.pollen_filter);
            for (kind, series) in &report.series {
                if !selected.is_empty() && !selected.contains(kind) { continue; }
                if let Some(level) = series.today {
                    m.pollen_rows.push((kind.label(), level.label()));
                }
            }
        }
    }
    if kind == MetricKind::Biowetter {
        if let Some(report) = input.biowetter {
            if let Some(period) = report.period_for(today, hour) {
                m.biowetter_today = period.effects.iter()
                    .filter(|e| e.level >= crate::biowetter::BioLevel::Low)
                    .map(|e| crate::biowetter::short_effect_name(&e.name))
                    .collect::<Vec<_>>().join(", ");
                m.biowetter_recomms = period.recomms.iter().map(|(_, text)| text.clone()).collect();
            }
            m.biowetter_outlook = report.future_periods(today).iter()
                .filter_map(|p| p.effects.iter()
                    .filter(|e| e.level >= crate::biowetter::BioLevel::Low)
                    .max_by_key(|e| e.level)
                    .map(|e| format!("{}: {}", p.display_label(today), crate::biowetter::short_effect_name(&e.name))))
                .collect();
        }
    }
    if kind == MetricKind::FireDanger {
        if let Some(report) = input.fire_danger {
            let mut rows: Vec<(String, String)> = report.days.iter().filter(|d| d.level >= 3)
                .map(|d| (d.date.clone(), crate::fire_danger::level_label(d.level))).collect();
            if let Some(grass) = &report.grassland {
                rows.extend(
                    grass.days.iter().filter(|d| d.level >= 3)
                        .map(|d| (format!("{} · {}", d.date, tr("Grassland (GLFI)")), crate::fire_danger::level_label(d.level))),
                );
            }
            m.fire_danger_days = rows;
        }
    }
    if kind == MetricKind::Flood {
        if let Some(report) = input.flood {
            m.current_rows = vec![
                (tr("Station"), format!("{} · {}", report.station, report.water)),
                (tr("Level"), report.format_level(units)),
                (tr("Updated"), report.updated.clone()),
            ];
        }
    }
    if kind == MetricKind::Aurora {
        if let Some(report) = input.aurora {
            let dash = || "–".to_string();
            m.current_rows = vec![
                (tr("Aurora score"), units.percent(report.score as f64)),
                (
                    tr("OVATION probability"),
                    report.probability.map(|p| units.percent(p)).unwrap_or_else(dash),
                ),
                (
                    tr("Kp index"),
                    report.kp_now.map(|k| format!("{:.1}", k)).unwrap_or_else(dash),
                ),
                (
                    tr("Cloud cover"),
                    report.cloud_cover.map(|c| units.percent(c)).unwrap_or_else(dash),
                ),
            ];
            if !report.kp_days.is_empty() {
                let parts: Vec<String> = report
                    .kp_days
                    .iter()
                    .map(|d| {
                        let day = NaiveDate::parse_from_str(&d.date, "%Y-%m-%d")
                            .map(|date| weekday_short(date.weekday()))
                            .unwrap_or_else(|_| d.date.clone());
                        format!("{day} {:.1}", d.max_kp)
                    })
                    .collect();
                m.current_rows.push((tr("Kp forecast"), parts.join(" · ")));
            }
        }
    }
    m
}

/// Translate a Bright Sky `condition` value.
pub fn condition_text(condition: Option<&str>) -> String {
    let key = match condition.unwrap_or("") {
        "dry" => "Dry",
        "fog" => "Fog",
        "rain" => "Rain",
        "sleet" => "Sleet",
        "snow" => "Snow",
        "hail" => "Hail",
        "thunderstorm" => "Thunderstorm",
        _ => "Unknown",
    };
    crate::i18n::tr(key)
}

/// Short translated weekday name.
pub fn weekday_short(w: chrono::Weekday) -> String {
    let key = match w {
        chrono::Weekday::Mon => "Mon",
        chrono::Weekday::Tue => "Tue",
        chrono::Weekday::Wed => "Wed",
        chrono::Weekday::Thu => "Thu",
        chrono::Weekday::Fri => "Fri",
        chrono::Weekday::Sat => "Sat",
        chrono::Weekday::Sun => "Sun",
    };
    crate::i18n::tr(key)
}

pub fn storm_nowcast_text(nc: Option<&StormNowcast>, units: &Units) -> Option<String> {
    let clock = |ts: &DateTime<FixedOffset>| units.clock(ts);
    match nc? {
        StormNowcast::Active { ends_at } => Some(match ends_at {
            Some(end) => tr_fmt("Thunderstorm nearby · until about {time}", &[("time", &clock(end))]),
            None => tr("Thunderstorm in your area"),
        }),
        StormNowcast::Approaching { starts_in_min, ends_at } => {
            let mut text = if *starts_in_min <= 5 {
                tr("Thunderstorm in the next few minutes")
            } else {
                tr_fmt(
                    "Thunderstorm in about {minutes} minutes",
                    &[("minutes", &starts_in_min.to_string())],
                )
            };
            if let Some(end) = ends_at {
                text.push_str(" · ");
                text.push_str(&tr_fmt("until about {time}", &[("time", &clock(end))]));
            }
            Some(text)
        }
    }
}

/// The chart's next 48 hours, counted from the current hour. The forecast also
/// holds today's hours already past (the daily list needs them), so they are
/// skipped here. A record with an unreadable timestamp is kept.
pub fn next_48(records: &[WeatherRecord], now: DateTime<FixedOffset>) -> Vec<WeatherRecord> {
    let hour = now
        - chrono::Duration::minutes(now.minute() as i64)
        - chrono::Duration::seconds(now.second() as i64)
        - chrono::Duration::nanoseconds(now.nanosecond() as i64);
    let end = hour + chrono::Duration::hours(48);
    records.iter()
        .filter(|r| api::parse_ts(&r.timestamp).is_none_or(|ts| ts >= hour && ts < end))
        .take(48)
        .cloned()
        .collect()
}

/// One-line chart tooltip summary for one hourly record (time, temperature
/// and feels-like, precipitation/probability, wind and gusts). Missing fields
/// are omitted.
pub fn hour_summary(record: &WeatherRecord, units: &Units) -> String {
    let mut parts = Vec::new();
    if let Some(ts) = api::parse_ts(&record.timestamp) {
        parts.push(format!("{} {}", weekday_short(ts.weekday()), units.clock(&ts)));
    }
    if let Some(temperature) = record.temperature {
        let feels = crate::units::apparent_temperature(
            temperature,
            record.relative_humidity,
            record.wind_speed,
        );
        parts.push(format!(
            "{} ({})",
            units.temperature(temperature),
            tr_fmt("feels like {temp}", &[("temp", &units.temperature(feels))]),
        ));
    }
    let kind = PrecipKind::from_record(record.condition.as_deref(), record.icon.as_deref());
    let precip_str = |amount: f64| {
        if amount > 0.0 && kind != PrecipKind::Rain {
            format!("{} {}", units.precip(amount), kind.label())
        } else {
            units.precip(amount)
        }
    };
    match (record.precipitation, record.precipitation_probability) {
        (Some(precipitation), Some(probability)) => parts.push(format!(
            "{} ({})",
            precip_str(precipitation),
            units.percent(probability)
        )),
        (Some(precipitation), None) => parts.push(precip_str(precipitation)),
        (None, Some(probability)) => parts.push(units.percent(probability)),
        (None, None) => {}
    }
    if let Some(speed) = record.wind_speed {
        let mut wind = match record.wind_direction {
            Some(direction) => format!("{} {}", crate::units::direction(direction), units.wind(speed)),
            None => units.wind(speed),
        };
        if let Some(gust) = record.wind_gust_speed {
            wind.push_str(&format!(" ({})", units.wind(gust)));
        }
        parts.push(wind);
    }
    parts.join(" · ")
}

/// Fritsch–Carlson tangents for a run of points, limited so the cubic never
/// overshoots the neighbouring values.
pub fn monotone_tangents(xs: &[f64], ys: &[f64]) -> Vec<f64> {
    let n = xs.len().min(ys.len());
    if n < 2 {
        return vec![0.0; n];
    }
    let mut slopes = Vec::with_capacity(n - 1);
    for i in 0..n - 1 {
        let dx = xs[i + 1] - xs[i];
        slopes.push(if dx == 0.0 { 0.0 } else { (ys[i + 1] - ys[i]) / dx });
    }
    let mut m = vec![0.0; n];
    m[0] = slopes[0];
    m[n - 1] = slopes[n - 2];
    for i in 1..n - 1 {
        m[i] = if slopes[i - 1] * slopes[i] <= 0.0 {
            0.0
        } else {
            (slopes[i - 1] + slopes[i]) / 2.0
        };
    }
    for i in 0..n - 1 {
        if slopes[i] == 0.0 {
            m[i] = 0.0;
            m[i + 1] = 0.0;
            continue;
        }
        let a = m[i] / slopes[i];
        let b = m[i + 1] / slopes[i];
        let s = a * a + b * b;
        if s > 9.0 {
            let t = 3.0 / s.sqrt();
            m[i] = t * a * slopes[i];
            m[i + 1] = t * b * slopes[i];
        }
    }
    m
}


/// Human readable radar nowcast, `None` when it is dry or unknown so the row
/// stays hidden.
pub fn nowcast_text(nc: Option<&Nowcast>, units: &Units) -> Option<String> {
    let clock = |ts: &DateTime<FixedOffset>| units.clock(ts);
    match nc? {
        Nowcast::Dry => None,
        Nowcast::Raining { ends_at } => Some(match ends_at {
            Some(end) => tr_fmt("Raining · until about {time}", &[("time", &clock(end))]),
            None => tr("Currently raining"),
        }),
        Nowcast::Starting { starts_in_min, ends_at } => {
            let mut text = if *starts_in_min <= 5 {
                tr("Rain in the next few minutes")
            } else {
                tr_fmt(
                    "Rain in about {minutes} minutes",
                    &[("minutes", &starts_in_min.to_string())],
                )
            };
            if let Some(end) = ends_at {
                text.push_str(" · ");
                text.push_str(&tr_fmt("until about {time}", &[("time", &clock(end))]));
            }
            Some(text)
        }
    }
}

/// Short watchface label for a rain nowcast ("now" or "20 min").
pub fn nowcast_short(nc: Option<&Nowcast>) -> Option<String> {
    match nc? {
        Nowcast::Dry => None,
        Nowcast::Raining { .. } => Some(tr("now")),
        Nowcast::Starting { starts_in_min, .. } => {
            if *starts_in_min <= 5 {
                Some(tr("now"))
            } else {
                Some(format!("{starts_in_min} min"))
            }
        }
    }
}

/// Short watchface label for a storm nowcast ("now" or "20 min").
pub fn storm_nowcast_short(nc: Option<&StormNowcast>) -> Option<String> {
    match nc? {
        StormNowcast::Active { .. } => Some(tr("now")),
        StormNowcast::Approaching { starts_in_min, .. } => {
            if *starts_in_min <= 5 {
                Some(tr("now"))
            } else {
                Some(format!("{starts_in_min} min"))
            }
        }
    }
}



/// One-line dashboard briefing, first matching priority wins:
/// civil alert → DWD warning → thunderstorm → rain → daily risk → DWD report.
pub fn briefing(input: &BriefingInputs) -> Option<BriefingModel> {
    let de = crate::i18n::lang().is_german();
    if let Some(resp) = input.alerts {
        let active = alerts::visible_alerts(resp, input.now);
        if let Some(a) = active
            .iter()
            .copied()
            .filter(|a| alerts::is_civil(a) && !a.is_cancel)
            .max_by_key(|a| severity_rank(a.severity.as_deref()))
        {
            let headline = a.headline(de);
            let text = if headline.is_empty() { a.event(de) } else { headline };
            return Some(BriefingModel {
                text: format!("{}: {text}", alerts::source_label(a.source)),
                target: BriefingTarget::Alerts,
                level: BriefingLevel::CivilAlert,
            });
        }
        if let Some(a) = active
            .iter()
            .copied()
            .filter(|a| {
                !alerts::is_civil(a)
                    && !a.is_cancel
                    && severity_rank(a.severity.as_deref()) >= severity_rank(Some("moderate"))
            })
            .max_by_key(|a| severity_rank(a.severity.as_deref()))
        {
            let headline = a.headline(de);
            return Some(BriefingModel {
                text: if headline.is_empty() { a.event(de) } else { headline },
                target: BriefingTarget::Alerts,
                level: BriefingLevel::Warning,
            });
        }
    }
    if let Some(text) = storm_nowcast_text(input.storm, input.units) {
        return Some(BriefingModel { text, target: BriefingTarget::Radar, level: BriefingLevel::Warning });
    }
    if let Some(text) = nowcast_text(input.rain, input.units) {
        return Some(BriefingModel { text, target: BriefingTarget::Precipitation, level: BriefingLevel::Info });
    }
    if let Some(gust) = input.gust_kmh.filter(|g| *g >= 50.0) {
        return Some(BriefingModel {
            text: tr_fmt("Gusts up to {gusts}", &[("gusts", &input.units.wind(gust))]),
            target: BriefingTarget::Metric(MetricKind::Wind),
            level: BriefingLevel::Info,
        });
    }
    if let Some(uv) = input.uv_index.filter(|v| *v >= 6.0) {
        return Some(BriefingModel {
            text: tr_fmt("UV index up to {uv}", &[("uv", &input.units.number(uv, 1))]),
            target: BriefingTarget::Metric(MetricKind::UvIndex),
            level: BriefingLevel::Info,
        });
    }
    if let Some(report) = input.pollen {
        let selected = PollenKind::from_keys(input.pollen_filter);
        if let Some((kind, level)) = report
            .highest_today_filtered(&selected)
            .filter(|(_, level)| *level >= crate::pollen::PollenLevel::Moderate)
        {
            return Some(BriefingModel {
                text: tr_fmt(
                    "Pollen: {kind} ({level})",
                    &[("kind", &kind.label()), ("level", &level.label())],
                ),
                target: BriefingTarget::Metric(MetricKind::Pollen),
                level: BriefingLevel::Info,
            });
        }
    }
    if let Some(aqi) = input.aqi {
        let level = AqiLevel::from_aqi(aqi);
        if matches!(
            level,
            AqiLevel::Moderate | AqiLevel::Poor | AqiLevel::VeryPoor | AqiLevel::ExtremelyPoor
        ) {
            return Some(BriefingModel {
                text: format!("{}: {}", tr("Air quality"), tr(level.key())),
                target: BriefingTarget::Metric(MetricKind::AirQuality),
                level: BriefingLevel::Info,
            });
        }
    }
    let headline = input.report_headline.unwrap_or("").trim();
    if !headline.is_empty() {
        return Some(BriefingModel {
            text: headline.to_string(),
            target: BriefingTarget::Report,
            level: BriefingLevel::Calm,
        });
    }
    None
}


/// Width of the high-resolution radar lead-in in hourly-column units.
pub const PRECIP_LEAD_IN_COLUMNS: f64 = 4.0;
const PRECIP_LEAD_IN_TRAVEL_COLUMNS: f64 = 3.0;
const PRECIP_FALLBACK_COLUMNS: f64 = 48.0;

/// One point of the precipitation intensity chart.
#[derive(Debug, Clone, PartialEq)]
pub struct PrecipPoint {
    pub timestamp: String,
    /// Clock time (or weekday at midnight) for the x axis.
    pub axis_text: String,
    pub mm_per_hour: f64,
    pub rate_text: String,
    pub kind: PrecipKind,
    pub kind_label: String,
    /// True for 5-minute radar samples, false for hourly forecast points.
    pub high_res: bool,
    /// Horizontal position in hourly-column units (one hour step = 1.0).
    pub x: f64,
    /// Square-root-scaled height from 0 (dry) to 1 (chart maximum).
    pub y: f64,
    /// Preformatted scrubbing line ("Mon 14:35 · 1.2 mm/h · Rain").
    pub scrub_text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PrecipBand {
    pub label: String,
    pub lower_y: f64,
    pub upper_y: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PrecipAxisTick {
    pub y: f64,
    pub label: String,
}

/// Hourly precipitation probability label at a chart column position.
#[derive(Debug, Clone, PartialEq)]
pub struct PrecipProbability {
    pub x: f64,
    /// Probability in percent (0–100), used to draw the probability-only curve.
    pub probability: f64,
    pub text: String,
    pub timestamp: String,
    /// Clock time (or weekday at midnight) for the x axis, used when the
    /// forecast has probabilities but no precipitation amounts.
    pub axis_text: String,
    /// Preformatted scrubbing line ("Mon 14:00 · 65 %").
    pub scrub_text: String,
}

/// One selectable chart column: an intensity point, or a probability-only hour.
#[derive(Debug, Clone, PartialEq)]
pub struct PrecipSelection {
    pub x: f64,
    pub scrub_text: String,
    /// Index into `PrecipChart::points` when this column has an intensity point.
    pub point_index: Option<usize>,
}

/// Full precipitation chart model shared by GTK4 and Compose.
#[derive(Debug, Clone, PartialEq)]
pub struct PrecipChart {
    pub points: Vec<PrecipPoint>,
    pub probabilities: Vec<PrecipProbability>,
    pub selections: Vec<PrecipSelection>,
    pub bands: Vec<PrecipBand>,
    pub ticks: Vec<PrecipAxisTick>,
    pub summary: String,
    /// Total scrollable width in hourly-column units.
    pub columns: f64,
    /// Position of "now" in the same column units.
    pub now_x: f64,
    /// Whether fresh radar samples form the wider 2 h lead-in.
    pub has_high_res: bool,
}

/// Build the "Precipitation" tab chart from hourly records and optional radar
/// point samples. Fresh samples (at most 15 minutes old) form a wider 2 h
/// lead-in; stale or missing samples fall back to hourly steps across all 48 h.
pub fn precip_chart(
    records: &[WeatherRecord],
    samples: Option<&[(DateTime<FixedOffset>, i16)]>,
    now: DateTime<FixedOffset>,
    units: &Units,
) -> PrecipChart {
    let hourly = next_48(records, now);
    let rates = samples
        .map(|s| crate::radar::rain_rates_from_samples(s, now.with_timezone(&Utc)))
        .unwrap_or_default();
    let has_high_res = !rates.is_empty();

    struct RawPoint {
        ts: DateTime<FixedOffset>,
        mm_per_hour: f64,
        probability: Option<f64>,
        kind: PrecipKind,
        high_res: bool,
        x: f64,
    }
    let mut raw: Vec<RawPoint> = Vec::new();
    let mut now_x;
    let mut probability_cutoff: Option<i64> = None;
    let hourly_x: Box<dyn Fn(&DateTime<FixedOffset>) -> f64>;
    let build_hourly = |x_for: &dyn Fn(&DateTime<FixedOffset>) -> Option<f64>| -> Vec<RawPoint> {
        hourly.iter().filter_map(|r| {
            let mm_per_hour = r.precipitation?;
            let ts = api::parse_ts(&r.timestamp)?;
            let x = x_for(&ts)?;
            Some(RawPoint {
                ts,
                mm_per_hour,
                probability: r.precipitation_probability,
                kind: PrecipKind::from_record(r.condition.as_deref(), r.icon.as_deref()),
                high_res: false,
                x,
            })
        }).collect()
    };

    if has_high_res {
        let first = rates[0].0;
        let last = rates[rates.len() - 1].0;
        let span_ms = (last.timestamp_millis() - first.timestamp_millis()).max(1) as f64;
        for (ts, mm_per_hour) in &rates {
            let frac = ((ts.timestamp_millis() - first.timestamp_millis()) as f64 / span_ms)
                .clamp(0.0, 1.0);
            raw.push(RawPoint {
                ts: *ts,
                mm_per_hour: *mm_per_hour,
                probability: None,
                kind: PrecipKind::Rain,
                high_res: true,
                x: 0.5 + frac * PRECIP_LEAD_IN_TRAVEL_COLUMNS,
            });
        }
        let lead_end = last;
        probability_cutoff = Some(lead_end.timestamp_millis());
        let now_frac = ((now.timestamp_millis() - first.timestamp_millis()) as f64 / span_ms)
            .clamp(0.0, 1.0);
        now_x = 0.5 + now_frac * PRECIP_LEAD_IN_TRAVEL_COLUMNS;
        hourly_x = Box::new(move |ts| {
            PRECIP_LEAD_IN_COLUMNS
                + (ts.timestamp_millis() - lead_end.timestamp_millis()) as f64 / 3_600_000.0
        });
        raw.extend(build_hourly(&|ts| {
            (ts.timestamp_millis() > lead_end.timestamp_millis()).then(|| hourly_x(ts))
        }));
    } else {
        let origin = hourly.first().and_then(|r| api::parse_ts(&r.timestamp)).unwrap_or(now);
        now_x = 0.5 + (now.timestamp_millis() - origin.timestamp_millis()) as f64 / 3_600_000.0;
        hourly_x = Box::new(move |ts| {
            0.5 + (ts.timestamp_millis() - origin.timestamp_millis()) as f64 / 3_600_000.0
        });
        raw.extend(build_hourly(&|ts| Some(hourly_x(ts))));
    }
    raw.sort_by(|a, b| a.x.total_cmp(&b.x));
    let probabilities: Vec<PrecipProbability> = hourly.iter().filter_map(|r| {
        let probability = r.precipitation_probability?;
        let ts = api::parse_ts(&r.timestamp)?;
        // Strict cutoff: the hour at the lead-in end is drawn by the radar
        // lead-in (no point of its own), so it must keep its probability.
        if probability_cutoff.is_some_and(|cutoff| ts.timestamp_millis() < cutoff) {
            return None;
        }
        let axis_text = if ts.hour() == 0 && ts.minute() == 0 {
            weekday_short(ts.weekday())
        } else {
            units.clock(&ts)
        };
        let text = units.percent(probability);
        let scrub_text = format!(
            "{} {} · {}",
            weekday_short(ts.weekday()),
            units.clock(&ts),
            text,
        );
        Some(PrecipProbability {
            x: hourly_x(&ts),
            probability,
            text,
            timestamp: ts.to_rfc3339(),
            axis_text,
            scrub_text,
        })
    }).collect();

    let limits = crate::tone::PRECIPITATION_LIMITS;
    let max_rate = raw.iter().map(|p| p.mm_per_hour).fold(0.0_f64, f64::max);
    let scale_max = max_rate.max(limits[1]);
    let y_of = |mm_per_hour: f64| (mm_per_hour.max(0.0) / scale_max).sqrt().clamp(0.0, 1.0);

    let points: Vec<PrecipPoint> = raw.into_iter().map(|p| {
        let clock = units.clock(&p.ts);
        let axis_text = if p.ts.hour() == 0 && p.ts.minute() == 0 {
            weekday_short(p.ts.weekday())
        } else {
            clock.clone()
        };
        let rate_text = units.precip_rate(p.mm_per_hour);
        let kind_label = p.kind.label();
        let mut scrub_text = format!("{} {} · {}", weekday_short(p.ts.weekday()), clock, rate_text);
        if let Some(probability) = p.probability {
            scrub_text.push_str(&format!(" · {}", units.percent(probability)));
        }
        if p.mm_per_hour > 0.0 {
            scrub_text.push_str(&format!(" · {kind_label}"));
        }
        PrecipPoint {
            timestamp: p.ts.to_rfc3339(),
            axis_text,
            mm_per_hour: p.mm_per_hour,
            rate_text,
            kind: p.kind,
            kind_label,
            high_res: p.high_res,
            x: p.x,
            y: y_of(p.mm_per_hour),
            scrub_text,
        }
    }).collect();

    let max_x = points.iter().map(|p| p.x)
        .chain(probabilities.iter().map(|p| p.x))
        .reduce(f64::max);
    let base_columns = if has_high_res { PRECIP_LEAD_IN_COLUMNS } else { PRECIP_FALLBACK_COLUMNS };
    // Shorter forecasts (e.g. ECCC's 24 hours) end at their last column
    // instead of scrolling through an empty remainder.
    let columns = max_x.map_or(base_columns, |max_x| max_x + 0.5);
    now_x = now_x.clamp(0.0, columns);

    let limit_light = y_of(limits[0]);
    let limit_heavy = y_of(limits[1]);
    let bands = vec![
        PrecipBand {
            label: precipitation_label(limits[0] / 2.0),
            lower_y: 0.0,
            upper_y: limit_light,
        },
        PrecipBand {
            label: precipitation_label((limits[0] + limits[1]) / 2.0),
            lower_y: limit_light,
            upper_y: limit_heavy,
        },
        PrecipBand {
            label: precipitation_label(limits[1]),
            lower_y: limit_heavy,
            upper_y: 1.0,
        },
    ];
    let mut ticks = vec![
        PrecipAxisTick { y: limit_light, label: units.precip_rate(limits[0]) },
        PrecipAxisTick { y: limit_heavy, label: units.precip_rate(limits[1]) },
    ];
    if scale_max > limits[1] + f64::EPSILON {
        ticks.push(PrecipAxisTick { y: 1.0, label: units.precip_rate(scale_max) });
    }

    let peak_probability = hourly.iter()
        .filter_map(|r| r.precipitation_probability.map(|p| (p, units.percent(p))))
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, text)| text);
    let summary = if points.is_empty() {
        match peak_probability.filter(|_| !probabilities.is_empty()) {
            Some(peak) => tr_fmt("Peak rain probability {peak}", &[("peak", &peak)]),
            None => tr("No data"),
        }
    } else if max_rate <= 0.0 {
        tr("Dry")
    } else {
        let peak = points.iter().max_by(|a, b| a.mm_per_hour.total_cmp(&b.mm_per_hour)).unwrap();
        let mut text = tr_fmt("Peak precipitation {peak}", &[("peak", &peak.rate_text)]);
        if peak.kind != PrecipKind::Rain {
            text.push_str(" \u{00B7} ");
            text.push_str(&peak.kind_label);
        }
        text
    };

    let mut selections: Vec<PrecipSelection> = points.iter().enumerate().map(|(index, point)| {
        PrecipSelection {
            x: point.x,
            scrub_text: point.scrub_text.clone(),
            point_index: Some(index),
        }
    }).collect();
    for probability in &probabilities {
        if !points.iter().any(|point| (point.x - probability.x).abs() < 1e-6) {
            selections.push(PrecipSelection {
                x: probability.x,
                scrub_text: probability.scrub_text.clone(),
                point_index: None,
            });
        }
    }
    selections.sort_by(|a, b| a.x.total_cmp(&b.x));

    PrecipChart {
        points,
        probabilities,
        selections,
        bands,
        ticks,
        summary,
        columns,
        now_x,
        has_high_res,
    }
}

/// One-line summary for a run of hourly records: wind maxima in wind mode,
/// otherwise peak precipitation and temperature range.
pub fn hourly_overview(records: &[WeatherRecord], wind_mode: bool, units: &Units) -> String {
    if wind_mode {
        let winds: Vec<f64> = records.iter().filter_map(|r| r.wind_speed).collect();
        if winds.is_empty() {
            return String::new();
        }
        let max_w = winds.into_iter().fold(0.0_f64, f64::max);
        let max_g = records.iter().filter_map(|r| r.wind_gust_speed).fold(0.0_f64, f64::max);
        let mut text = tr_fmt("Wind up to {wind}", &[("wind", &units.wind(max_w))]);
        if max_g > 0.0 {
            text.push_str(" \u{00B7} ");
            text.push_str(&tr_fmt("Gusts up to {gusts}", &[("gusts", &units.wind(max_g))]));
        }
        return text;
    }
    let precs: Vec<f64> = records.iter().filter_map(|r| r.precipitation).collect();
    let temps: Vec<f64> = records.iter().filter_map(|r| r.temperature).collect();
    if precs.is_empty() && temps.is_empty() {
        return String::new();
    }
    let max_p = precs.iter().copied().fold(0.0_f64, f64::max);
    let mut text = if precs.is_empty() {
        String::new()
    } else {
        tr_fmt("Peak precipitation {peak}", &[("peak", &units.precip(max_p))])
    };
    if let (Some(tmin), Some(tmax)) = (
        temps.iter().copied().reduce(f64::min),
        temps.iter().copied().reduce(f64::max),
    ) {
        if !text.is_empty() {
            text.push_str(" \u{00B7} ");
        }
        text.push_str(&tr_fmt(
            "temperature {min} to {max}",
            &[("min", &units.temperature(tmin)), ("max", &units.temperature(tmax))],
        ));
    }
    text
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

fn visibility_key(meters: f64) -> &'static str {
    let limits = crate::tone::VISIBILITY_LIMITS;
    if meters >= limits[0] {
        "excellent visibility"
    } else if meters >= limits[1] {
        "good visibility"
    } else if meters >= limits[2] {
        "limited visibility"
    } else {
        "poor visibility"
    }
}

fn precipitation_key(mm: f64) -> &'static str {
    let limits = crate::tone::PRECIPITATION_LIMITS;
    if mm <= 0.0 {
        "dry"
    } else if mm < limits[0] {
        "light precipitation"
    } else if mm < limits[1] {
        "moderate precipitation"
    } else {
        "heavy precipitation"
    }
}

fn sunshine_key(minutes: f64) -> &'static str {
    let limits = crate::tone::SUNSHINE_LIMITS;
    if minutes <= 0.0 {
        "no sunshine"
    } else if minutes < limits[0] {
        "little sunshine"
    } else if minutes < limits[1] {
        "some sunshine"
    } else {
        "much sunshine"
    }
}

fn cloud_cover_key(percent: f64) -> &'static str {
    if percent < 20.0 {
        "almost cloudless"
    } else if percent < 40.0 {
        "mostly clear"
    } else if percent < 60.0 {
        "partly cloudy"
    } else if percent < 80.0 {
        "mostly cloudy"
    } else {
        "completely overcast"
    }
}

/// Short visibility band ("Sehr gute Sicht"), shared by all frontends.
pub fn visibility_label(meters: f64) -> String {
    capitalize_first(&tr(visibility_key(meters)))
}

/// Short cloud-cover band ("Überwiegend klar"), shared by all frontends.
pub fn cloud_cover_label(percent: f64) -> String {
    capitalize_first(&tr(cloud_cover_key(percent)))
}

/// Short precipitation band ("Leichter Niederschlag"), shared by all frontends.
pub fn precipitation_label(mm: f64) -> String {
    capitalize_first(&tr(precipitation_key(mm)))
}

/// Short sunshine band ("Etwas Sonnenschein"), shared by all frontends.
pub fn sunshine_label(minutes: f64) -> String {
    capitalize_first(&tr(sunshine_key(minutes)))
}

/// Logarithmic clarity for the visibility horizon: 0 m = 0, 1 km ~ 0.21,
/// 4 km ~ 0.49, 10 km ~ 0.74, >= 25 km = 1.
pub fn visibility_clarity(meters: f64) -> f64 {
    if !meters.is_finite() {
        return 0.0;
    }
    ((1.0 + meters.max(0.0) / 1000.0).ln() / 26.0_f64.ln()).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record() -> WeatherRecord {
        WeatherRecord {
            timestamp: "2026-11-30T14:00:00+01:00".to_string(),
            temperature: Some(7.0),
            precipitation: Some(0.4),
            precipitation_probability: Some(65.0),
            relative_humidity: Some(80.0),
            condition: Some("rain".into()),
            icon: None,
            solar: None,
            sunshine: None,
            wind_speed: Some(18.0),
            wind_direction: Some(270.0),
            wind_gust_speed: Some(32.0),
        }
    }

    fn test_units() -> Units {
        Units {
            temp: crate::units::TempUnit::C,
            wind: crate::units::WindUnit::Kmh,
            pressure: crate::units::PressureUnit::Hpa,
            precip: crate::units::PrecipUnit::Mm,
            vis: crate::units::VisUnit::M,
            comma: false,
            clock_12h: false,
        }
    }

    #[test]
    fn hour_summary_shows_all_available_data() {
        let text = hour_summary(&record(), &test_units());
        assert!(text.contains("14:00"), "{text}");
        assert!(text.contains("7.0 °C"), "{text}");
        assert!(text.contains("0.4 mm"), "{text}");
        assert!(text.contains("65 %"), "{text}");
        assert!(text.contains("W 18.0 km/h"), "{text}");
        assert!(text.contains("32.0 km/h"), "{text}");
    }

    fn record_at(timestamp: &str) -> WeatherRecord {
        WeatherRecord { timestamp: timestamp.to_string(), ..record() }
    }

    #[test]
    fn the_chart_starts_at_the_current_hour() {
        let day: Vec<_> = (0..24)
            .map(|h| record_at(&format!("2026-12-02T{h:02}:00:00+01:00")))
            .collect();
        let now = api::parse_ts("2026-12-02T14:35:00+01:00").unwrap();
        let shown = next_48(&day, now);
        assert_eq!(shown.len(), 10);
        assert_eq!(shown[0].timestamp, "2026-12-02T14:00:00+01:00");
        assert_eq!(shown[9].timestamp, "2026-12-02T23:00:00+01:00");

        // Exactly on the hour the current hour is still shown.
        let on_the_hour = api::parse_ts("2026-12-02T14:00:00+01:00").unwrap();
        assert_eq!(next_48(&day, on_the_hour)[0].timestamp, "2026-12-02T14:00:00+01:00");
    }

    #[test]
    fn the_chart_shows_at_most_48_hours_and_keeps_unreadable_records() {
        let start = api::parse_ts("2026-12-02T00:00:00+01:00").unwrap();
        let mut records: Vec<_> = (0..72)
            .map(|h| record_at(&(start + chrono::Duration::hours(h)).to_rfc3339()))
            .collect();
        records.insert(30, record_at("not a date"));
        let shown = next_48(&records, start);
        assert_eq!(shown.len(), 48);
        assert!(shown.iter().any(|r| r.timestamp == "not a date"));
    }

    #[test]
    fn the_chart_stops_after_48_hours_for_six_hourly_records() {
        let start = api::parse_ts("2026-12-18T06:00:00+01:00").unwrap();
        let records: Vec<_> = (0..23)
            .map(|step| record_at(&(start + chrono::Duration::hours(step * 6)).to_rfc3339()))
            .collect();
        let now = api::parse_ts("2026-12-18T08:00:00+01:00").unwrap();
        let shown = next_48(&records, now);
        assert_eq!(shown.len(), 8);
        let end = api::parse_ts("2026-12-20T08:00:00+01:00").unwrap();
        assert!(shown.iter().all(|r| api::parse_ts(&r.timestamp).unwrap() < end));
    }

    #[test]
    fn fire_danger_description_matches_provider() {
        let dhmz = super::description_for(
            MetricKind::FireDanger,
            Some(crate::provider::ProviderId::Dhmz),
        );
        assert!(dhmz.contains("DHMZ"), "{dhmz}");
        assert!(!dhmz.contains("DWD"), "{dhmz}");
    }

    #[test]
    fn hour_summary_keeps_the_probability_without_an_amount() {
        let mut record = record();
        record.precipitation = None;
        let text = hour_summary(&record, &test_units());
        assert!(text.contains("65 %"), "{text}");
    }

    #[test]
    fn hour_summary_labels_snow_and_hail() {
        let mut record = record();
        record.condition = Some("snow".into());
        let text = hour_summary(&record, &test_units());
        assert!(text.contains("0.4 mm Snow"), "{text}");
    }

    #[test]
    fn monotone_tangents_do_not_overshoot() {
        let xs = [0.0, 1.0, 2.0];
        let rising = [0.0, 1.0, 2.0];
        assert_eq!(monotone_tangents(&xs, &rising), vec![1.0, 1.0, 1.0]);

        let peak = [0.0, 4.0, 0.0];
        let m = monotone_tangents(&xs, &peak);
        assert_eq!(m[1], 0.0, "a peak must stay flat, not swing past it");

        let plateau = [2.0, 2.0, 2.0];
        assert_eq!(monotone_tangents(&xs, &plateau), vec![0.0, 0.0, 0.0]);

        let curb = [0.0, 1.0, 1.0];
        let m = monotone_tangents(&xs, &curb);
        assert!(m.iter().all(|v| v.is_finite()));
        assert!(m.iter().all(|v| *v >= 0.0));
    }

    #[test]
    fn monotone_tangents_tolerate_duplicate_x_values() {
        let xs = [0.0, 0.0, 1.0];
        let ys = [0.0, 1.0, 2.0];
        let m = monotone_tangents(&xs, &ys);
        assert!(m.iter().all(|v| v.is_finite()), "{m:?}");
    }


    #[test]
    fn briefing_priority_civil_then_weather_then_report() {
        use crate::api::AlertSource;
        use chrono::Utc;
        let mut civil: crate::api::Alert =
            serde_json::from_str::<AlertsResponse>(include_str!("../../../tests/fixtures/alerts.json")).unwrap()
                .alerts
                .remove(0);
        civil.source = AlertSource::Nina;
        civil.severity = Some("moderate".into());
        civil.expires = None;
        civil.is_cancel = false;
        civil.external_id = Some("nina-test".into());
        let resp = AlertsResponse { alerts: vec![civil], location: None, civil_failed: false, civil_fetched_at: None };
        let storm = StormNowcast::Approaching { starts_in_min: 10, ends_at: None };
        let units = test_units();
        let now = Utc::now();

        let civil_briefing = briefing(&BriefingInputs {
            alerts: Some(&resp),
            storm: Some(&storm),
            rain: None,
            gust_kmh: None,
            uv_index: None,
            pollen: None,
            pollen_filter: &[],
            aqi: None,
            report_headline: Some("DWD-Lage"),
            now,
            units: &units,
        })
        .unwrap();
        assert_eq!(civil_briefing.level, BriefingLevel::CivilAlert);
        assert_eq!(civil_briefing.target, BriefingTarget::Alerts);
        assert!(civil_briefing.text.starts_with("NINA:"), "{}", civil_briefing.text);

        let rain = Nowcast::Starting { starts_in_min: 10, ends_at: None };
        let rain_briefing = briefing(&BriefingInputs {
            alerts: None,
            storm: None,
            rain: Some(&rain),
            gust_kmh: None,
            uv_index: Some(7.0),
            pollen: None,
            pollen_filter: &[],
            aqi: Some(70.0),
            report_headline: Some("DWD-Lage"),
            now,
            units: &units,
        })
        .unwrap();
        assert_eq!(rain_briefing.target, BriefingTarget::Precipitation);
        assert_eq!(rain_briefing.level, BriefingLevel::Info);

        let calm = briefing(&BriefingInputs {
            alerts: None,
            storm: None,
            rain: Some(&Nowcast::Dry),
            gust_kmh: Some(10.0),
            uv_index: Some(1.0),
            pollen: None,
            pollen_filter: &[],
            aqi: Some(10.0),
            report_headline: Some("DWD-Lage"),
            now,
            units: &units,
        })
        .unwrap();
        assert_eq!(calm.target, BriefingTarget::Report);
        assert_eq!(calm.level, BriefingLevel::Calm);
        assert_eq!(calm.text, "DWD-Lage");

        let gust = briefing(&BriefingInputs {
            alerts: None,
            storm: None,
            rain: None,
            gust_kmh: Some(55.0),
            uv_index: Some(7.0),
            pollen: None,
            pollen_filter: &[],
            aqi: None,
            report_headline: Some("DWD-Lage"),
            now,
            units: &units,
        })
        .unwrap();
        assert_eq!(gust.target, BriefingTarget::Metric(MetricKind::Wind));
        assert_eq!(gust.level, BriefingLevel::Info);
    }

    #[test]
    fn metric_kind_keys_round_trip() {
        assert_eq!(MetricKind::ALL.len(), 16);
        for kind in MetricKind::ALL {
            assert_eq!(MetricKind::from_key(kind.as_key()), Some(kind));
        }
        assert_eq!(MetricKind::Wind.group(), 0);
        assert_eq!(MetricKind::Moon.group(), 1);
        assert_eq!(MetricKind::UvIndex.group(), 2);
        assert_eq!(MetricKind::Pollen.group(), 3);
        assert!(MetricKind::FireDanger.note().is_some());
        assert!(MetricKind::Wind.note().is_none());
        assert_eq!(MetricKind::ALL[0].title(), "Wind");
    }

    #[test]
    fn weekday_and_condition_text() {
        use chrono::Datelike;
        let d = NaiveDate::from_ymd_opt(2026, 11, 23).unwrap();
        assert_eq!(weekday_short(d.weekday()), "Mon");
        assert_eq!(condition_text(Some("rain")), "Rain");
        assert_eq!(condition_text(None), "Unknown");
    }

    #[test]
    fn detail_model_only_includes_sections_for_its_own_kind() {
        let air = crate::air::AirCurrent {
            european_aqi: Some(25.0),
            pm2_5: Some(8.0),
            pm10: Some(15.0),
            ozone: None,
            nitrogen_dioxide: None,
            uv_index: Some(1.0),
        };
        let input = MetricInputs {
            value: "18.0 km/h".into(),
            aurora: None,
            gusts: Some(30.0),
            dew_point: Some(5.0),
            sun: None,
            air: Some(&air),
            air_source: Some("open-meteo"),
            pressure: None,
            pollen: None,
            solar_wm2: None,
            dwd_uv: None,
            uv_peak_time: Some("13:00"),
            biowetter: None,
            fire_danger: None,
            flood: None,
            provider: None,
        };
        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let u = test_units();
        let settings = AppSettings::default();
        let wind = metric_detail_model(MetricKind::Wind, &input, &u, &settings, today, 12);
        assert!(wind.pollutants.is_empty());
        assert!(!wind.current_rows.iter().any(|(l, _)| l == "Peak today"));
        let aqi = metric_detail_model(MetricKind::AirQuality, &input, &u, &settings, today, 12);
        assert_eq!(aqi.pollutants.len(), 2);
        assert!(!scale_bands(MetricKind::Pressure, &u).is_empty());
        assert!(!scale_bands(MetricKind::Visibility, &u).is_empty());
    }

    #[test]
    fn visibility_and_cloud_labels_are_translated() {
        use crate::i18n::{tr_lang, Lang};
        let de = |key: &str| capitalize_first(&tr_lang(Lang::De, key));
        assert_eq!(visibility_key(20_000.0), "excellent visibility");
        assert_eq!(visibility_key(5_000.0), "good visibility");
        assert_eq!(visibility_key(2_000.0), "limited visibility");
        assert_eq!(visibility_key(500.0), "poor visibility");
        assert_eq!(cloud_cover_key(5.0), "almost cloudless");
        assert_eq!(cloud_cover_key(30.0), "mostly clear");
        assert_eq!(cloud_cover_key(50.0), "partly cloudy");
        assert_eq!(cloud_cover_key(70.0), "mostly cloudy");
        assert_eq!(cloud_cover_key(95.0), "completely overcast");
        assert_eq!(de(visibility_key(20_000.0)), "Sehr gute Sicht");
        assert_eq!(de(visibility_key(2_000.0)), "Eingeschränkte Sicht");
        assert_eq!(de(cloud_cover_key(50.0)), "Teilweise bewölkt");
        assert_eq!(de(cloud_cover_key(95.0)), "Vollständig bedeckt");
    }

    #[test]
    fn precipitation_and_sunshine_labels() {
        use crate::i18n::{tr_lang, Lang};
        let de = |key: &str| capitalize_first(&tr_lang(Lang::De, key));
        assert_eq!(precipitation_key(0.0), "dry");
        assert_eq!(precipitation_key(0.2), "light precipitation");
        assert_eq!(precipitation_key(1.0), "moderate precipitation");
        assert_eq!(precipitation_key(5.0), "heavy precipitation");
        assert_eq!(de(precipitation_key(0.0)), "Trocken");
        assert_eq!(de(precipitation_key(5.0)), "Starker Niederschlag");
        assert_eq!(sunshine_key(0.0), "no sunshine");
        assert_eq!(sunshine_key(10.0), "little sunshine");
        assert_eq!(sunshine_key(30.0), "some sunshine");
        assert_eq!(sunshine_key(50.0), "much sunshine");
        assert_eq!(de(sunshine_key(30.0)), "Etwas Sonnenschein");
        assert_eq!(de(sunshine_key(50.0)), "Viel Sonnenschein");
    }

    #[test]
    fn visibility_clarity_is_monotonic_and_bounded() {
        assert_eq!(visibility_clarity(-5.0), 0.0);
        assert_eq!(visibility_clarity(0.0), 0.0);
        assert_eq!(visibility_clarity(25_000.0), 1.0);
        assert_eq!(visibility_clarity(100_000.0), 1.0);
        let mid = visibility_clarity(4_000.0);
        assert!((0.45..0.55).contains(&mid), "{mid}");
        assert!(visibility_clarity(1_000.0) < mid);
        assert!(visibility_clarity(10_000.0) > mid);
    }

    #[test]
    fn source_text_credits_national_providers() {
        use crate::provider::ProviderId;
        let pressure = source_text_for(MetricKind::Pressure, false, Some(ProviderId::GeoSphere));
        assert!(pressure.contains("GeoSphere Austria"), "{pressure}");
        assert!(pressure.contains("Open-Meteo"), "{pressure}");
        assert_eq!(
            source_text_for(MetricKind::Pressure, false, Some(ProviderId::OpenMeteo)),
            tr("Open-Meteo; regional analysis: Open-Meteo")
        );
        let uv = source_text_for(MetricKind::UvIndex, true, Some(ProviderId::Eccc));
        assert!(uv.contains("Environment and Climate Change Canada"), "{uv}");
        assert!(uv.contains("Open-Meteo"), "{uv}");
        assert_eq!(
            source_text_for(MetricKind::UvIndex, false, Some(ProviderId::Eccc)),
            "Open-Meteo (CAMS)"
        );
        assert_eq!(
            source_text_for(MetricKind::Wind, false, Some(ProviderId::Smhi)),
            "SMHI"
        );
        // DPC now pairs Radar-DPC with Servizio Meteo AM observations/forecasts.
        assert_eq!(
            source_text_for(MetricKind::Wind, false, Some(ProviderId::Dpc)),
            "Servizio Meteo AM"
        );
        assert_eq!(
            source_text_for(MetricKind::Pressure, false, Some(ProviderId::Dpc)),
            tr("Servizio Meteo AM; regional analysis: Open-Meteo")
        );
        assert_eq!(
            source_text_for_sources(
                MetricKind::AirQuality,
                false,
                Some(ProviderId::Fmi),
                Some("fmi"),
                None,
            ),
            "FMI (SILAM)"
        );
        assert_eq!(
            source_text_for_sources(
                MetricKind::AirQuality,
                false,
                Some(ProviderId::MetNo),
                Some("metno"),
                None,
            ),
            "MET Norway"
        );
        assert_eq!(
            source_text_for_sources(
                MetricKind::Pollen,
                false,
                Some(ProviderId::Smhi),
                None,
                Some("pollenrapporten"),
            ),
            "Pollenrapporten (NRM)"
        );
        assert_eq!(
            source_text_for_sources(
                MetricKind::Pollen,
                false,
                Some(ProviderId::GeoSphere),
                None,
                Some("open-meteo"),
            ),
            "Open-Meteo (CAMS)"
        );
        assert!(source_text_for(MetricKind::Pressure, false, Some(ProviderId::Dwd))
            .contains("DWD via Bright Sky"));
        let jma_pressure = source_text_for(MetricKind::Pressure, false, Some(ProviderId::Jma));
        assert!(jma_pressure.contains("Japan Meteorological Agency"), "{jma_pressure}");
        assert!(jma_pressure.contains("regional analysis: Open-Meteo"), "{jma_pressure}");
    }

    #[test]
    fn hourly_overview_hides_missing_data() {
        let u = test_units();
        assert_eq!(hourly_overview(&[], false, &u), "");
        assert_eq!(hourly_overview(&[], true, &u), "");
        let empty = WeatherRecord {
            timestamp: "2026-12-13T06:00:00+00:00".into(), temperature: None,
            precipitation: None, precipitation_probability: None, relative_humidity: None,
            condition: None, icon: None, solar: None, sunshine: None,
            wind_speed: None, wind_direction: None, wind_gust_speed: None,
        };
        assert_eq!(hourly_overview(std::slice::from_ref(&empty), false, &u), "");
        assert_eq!(hourly_overview(&[empty], true, &u), "");
    }

    #[test]
    fn nowcast_short_labels_use_minutes_not_clock_times() {
        assert_eq!(nowcast_short(Some(&Nowcast::Dry)), None);
        assert_eq!(
            nowcast_short(Some(&Nowcast::Starting { starts_in_min: 20, ends_at: None })),
            Some("20 min".to_string()),
        );
        assert_eq!(
            nowcast_short(Some(&Nowcast::Starting { starts_in_min: 4, ends_at: None })),
            Some(tr("now")),
        );
        assert_eq!(
            nowcast_short(Some(&Nowcast::Raining { ends_at: None })),
            Some(tr("now")),
        );
        assert_eq!(
            storm_nowcast_short(Some(&StormNowcast::Approaching { starts_in_min: 35, ends_at: None })),
            Some("35 min".to_string()),
        );
        assert_eq!(
            storm_nowcast_short(Some(&StormNowcast::Active { ends_at: None })),
            Some(tr("now")),
        );
        assert_eq!(storm_nowcast_short(None), None);
    }

    fn precip_record(
        timestamp: String,
        precipitation: Option<f64>,
        condition: Option<&str>,
    ) -> WeatherRecord {
        WeatherRecord {
            timestamp,
            temperature: Some(10.0),
            precipitation,
            precipitation_probability: Some(50.0),
            relative_humidity: None,
            condition: condition.map(str::to_string),
            icon: None,
            solar: None,
            sunshine: None,
            wind_speed: None,
            wind_direction: None,
            wind_gust_speed: None,
        }
    }

    fn hourly_precip_records(start: DateTime<FixedOffset>, amount: f64) -> Vec<WeatherRecord> {
        (0..48)
            .map(|hour| {
                let ts = start + chrono::Duration::hours(hour);
                precip_record(ts.to_rfc3339(), Some(amount), Some("rain"))
            })
            .collect()
    }

    #[test]
    fn precip_chart_uses_fresh_radar_lead_in_then_hourly_points() {
        let u = test_units();
        let now = DateTime::parse_from_rfc3339("2026-12-23T14:12:00+01:00").unwrap();
        let start = DateTime::parse_from_rfc3339("2026-12-23T14:00:00+01:00").unwrap();
        let records = hourly_precip_records(start, 0.2);
        // 25 samples from 14:05 to 16:05; the first one is before "now".
        let samples: Vec<(DateTime<FixedOffset>, i16)> = (0..25)
            .map(|i| {
                let ts = DateTime::parse_from_rfc3339("2026-12-23T14:05:00+01:00").unwrap()
                    + chrono::Duration::minutes(i * 5);
                let value = if i == 3 { 50 } else { 0 }; // 6.0 mm/h at 14:20
                (ts, value)
            })
            .collect();
        let chart = precip_chart(&records, Some(&samples), now, &u);
        assert!(chart.has_high_res);
        let lead: Vec<&PrecipPoint> = chart.points.iter().filter(|p| p.high_res).collect();
        assert_eq!(lead.len(), 24, "current 14:10 through 16:05 in 5-minute steps");
        assert!((lead[0].x - 0.5).abs() < 1e-9);
        assert!((lead.last().unwrap().x - 3.5).abs() < 1e-9);
        assert!(lead.iter().all(|p| p.kind == PrecipKind::Rain));
        let peak = chart.points.iter().find(|p| p.high_res && p.mm_per_hour > 0.0).unwrap();
        assert!((peak.mm_per_hour - 6.0).abs() < 1e-9);
        assert!((peak.y - 1.0).abs() < 1e-9);
        assert!(peak.scrub_text.contains("6.0 mm/h"), "{}", peak.scrub_text);

        let hourly: Vec<&PrecipPoint> = chart.points.iter().filter(|p| !p.high_res).collect();
        assert_eq!(hourly.len(), 45, "hours at or before the lead-in end are not duplicated");
        assert!(hourly[0].timestamp.starts_with("2026-12-23T17:00:00+01:00"));
        assert!(hourly[0].x > PRECIP_LEAD_IN_COLUMNS);
        assert!(hourly.windows(2).all(|w| w[1].x - w[0].x > 0.99));
        assert!(hourly[0].scrub_text.contains("50 %"), "{}", hourly[0].scrub_text);
        assert_eq!(chart.probabilities.len(), 45);
        assert!(chart.probabilities.iter().all(|p| p.text == "50 %"));
        assert!((chart.probabilities[0].x - hourly[0].x).abs() < 1e-9);
        assert_eq!(chart.probabilities[0].timestamp.as_str(), hourly[0].timestamp.as_str());
        assert_eq!(chart.bands.len(), 3);
        assert_eq!(chart.ticks.len(), 3, "extra top tick for > 2 mm/h peak");
        assert!((chart.bands[0].upper_y - (0.5_f64 / 6.0).sqrt()).abs() < 1e-9);
        assert_eq!(chart.bands[0].lower_y, 0.0);
        assert_eq!(chart.bands[2].upper_y, 1.0);
        assert!(chart.summary.contains("6.0 mm/h"), "{}", chart.summary);
        assert!(chart.columns > 48.0);
        assert!(chart.now_x > 0.5 && chart.now_x < 3.5);
    }

    #[test]
    fn precip_chart_keeps_forecast_hour_at_radar_lead_in_end() {
        let u = test_units();
        let now = DateTime::parse_from_rfc3339("2026-12-23T14:12:00+01:00").unwrap();
        let start = DateTime::parse_from_rfc3339("2026-12-23T14:00:00+01:00").unwrap();
        let records = hourly_precip_records(start, 0.2);
        // The last fresh sample lands exactly on the 16:00 forecast hour.
        let samples: Vec<(DateTime<FixedOffset>, i16)> = (0..25)
            .map(|i| (
                DateTime::parse_from_rfc3339("2026-12-23T14:00:00+01:00").unwrap()
                    + chrono::Duration::minutes(i * 5),
                0,
            ))
            .collect();
        let chart = precip_chart(&records, Some(&samples), now, &u);
        assert!(chart.has_high_res);
        // The boundary hour belongs to the radar lead-in, so no hourly point.
        assert!(!chart
            .points
            .iter()
            .any(|p| !p.high_res && p.timestamp.starts_with("2026-12-23T16:00:00+01:00")));
        // ...but it must not vanish from the chart either.
        let boundary = chart
            .probabilities
            .iter()
            .find(|p| p.timestamp == "2026-12-23T16:00:00+01:00")
            .expect("hour at the lead-in end keeps its probability column");
        assert!((boundary.x - PRECIP_LEAD_IN_COLUMNS).abs() < 1e-9);
        assert!(chart
            .selections
            .iter()
            .any(|s| (s.x - PRECIP_LEAD_IN_COLUMNS).abs() < 1e-9 && s.point_index.is_none()));
    }

    #[test]
    fn precip_chart_falls_back_to_hourly_when_radar_is_stale() {
        let u = test_units();
        let now = DateTime::parse_from_rfc3339("2026-12-23T14:30:00+01:00").unwrap();
        let start = DateTime::parse_from_rfc3339("2026-12-23T14:00:00+01:00").unwrap();
        let records = hourly_precip_records(start, 0.4);
        let stale = vec![(
            DateTime::parse_from_rfc3339("2026-12-23T14:05:00+01:00").unwrap(),
            10,
        )];
        let chart = precip_chart(&records, Some(&stale), now, &u);
        assert!(!chart.has_high_res);
        assert_eq!(chart.points.len(), 48);
        assert!(chart.points.iter().all(|p| !p.high_res));
        assert!((chart.points[0].x - 0.5).abs() < 1e-9);
        assert!((chart.points[1].x - 1.5).abs() < 1e-9);
        assert_eq!(chart.probabilities.len(), 48);
        assert!((chart.probabilities[0].x - 0.5).abs() < 1e-9);
        assert_eq!(chart.columns, 48.0);
        assert!((chart.now_x - 1.0).abs() < 1e-9);
        assert_eq!(chart.ticks.len(), 2);

        let without_radar = precip_chart(&records, None, now, &u);
        assert_eq!(without_radar, chart);
    }

    #[test]
    fn precip_chart_shows_probability_only_forecasts_and_keeps_them_in_width() {
        let u = test_units();
        let now = DateTime::parse_from_rfc3339("2026-12-23T14:30:00+01:00").unwrap();
        let start = DateTime::parse_from_rfc3339("2026-12-23T14:00:00+01:00").unwrap();
        let mut records = hourly_precip_records(start, 0.0);
        for record in &mut records {
            record.precipitation = None;
        }
        let chart = precip_chart(&records, None, now, &u);
        assert!(chart.points.is_empty());
        assert_eq!(chart.probabilities.len(), 48);
        assert_eq!(chart.probabilities[0].probability, 50.0);
        assert_eq!(chart.probabilities[0].timestamp, "2026-12-23T14:00:00+01:00");
        assert_eq!(chart.probabilities[0].axis_text, "14:00");
        assert!(chart.probabilities[0].scrub_text.contains("50 %"), "{}", chart.probabilities[0].scrub_text);
        assert!(chart.summary.contains("Peak rain probability 50 %"), "{}", chart.summary);
        assert_eq!(chart.selections.len(), 48);
        assert!(chart.selections.iter().all(|s| s.point_index.is_none()));
        assert_eq!(chart.columns, 48.0);

        let now = DateTime::parse_from_rfc3339("2026-12-23T14:12:00+01:00").unwrap();
        let samples = vec![
            (DateTime::parse_from_rfc3339("2026-12-23T14:10:00+01:00").unwrap(), 0),
            (DateTime::parse_from_rfc3339("2026-12-23T14:15:00+01:00").unwrap(), 0),
        ];
        let high_res = precip_chart(&records, Some(&samples), now, &u);
        assert!(high_res.points.iter().all(|p| p.high_res));
        let last = high_res.probabilities.last().unwrap();
        assert!(
            high_res.columns >= last.x + 0.5 - 1e-9,
            "columns {} must include trailing probability at {}",
            high_res.columns,
            last.x,
        );
    }

    #[test]
    fn precip_chart_keeps_dry_days_calm_and_uses_kind_colors() {
        let u = test_units();
        let now = DateTime::parse_from_rfc3339("2026-12-23T14:00:00+01:00").unwrap();
        let start = DateTime::parse_from_rfc3339("2026-12-23T14:00:00+01:00").unwrap();
        let dry = precip_chart(&hourly_precip_records(start, 0.0), None, now, &u);
        assert_eq!(dry.summary, "Dry");
        assert_eq!(dry.points.len(), 48);
        assert!(dry.points.iter().all(|p| p.y == 0.0), "dry baseline stays at zero");
        assert!(dry.points[0].scrub_text.contains("0.0 mm/h"), "{}", dry.points[0].scrub_text);
        assert!(!dry.points[0].scrub_text.contains("Rain"), "{}", dry.points[0].scrub_text);
        assert_eq!(dry.bands.len(), 3);

        let mut snow = precip_record("2026-12-23T14:00:00+01:00".into(), Some(1.0), Some("snow"));
        snow.icon = Some("snow".into());
        let chart = precip_chart(&[snow], None, now, &u);
        assert_eq!(chart.points[0].kind, PrecipKind::Snow);
        assert_eq!(chart.points[0].kind_label, "Snow");
        assert!(chart.points[0].scrub_text.contains("Snow"), "{}", chart.points[0].scrub_text);
        assert!(chart.summary.contains("Snow"), "{}", chart.summary);

        let missing = precip_record("2026-12-23T14:00:00+01:00".into(), None, None);
        let empty = precip_chart(&[missing], None, now, &u);
        assert!(empty.points.is_empty());
        assert_eq!(empty.summary, "Peak rain probability 50 %");
    }

    #[test]
    fn precip_chart_only_uses_weekday_axis_label_at_exact_midnight() {
        use chrono::Datelike;
        let u = test_units();
        let now = DateTime::parse_from_rfc3339("2026-12-24T00:02:00+01:00").unwrap();
        let sample = |ts: &str, value: i16| {
            (DateTime::parse_from_rfc3339(ts).unwrap(), value)
        };
        let samples = vec![
            sample("2026-12-23T23:55:00+01:00", 0),
            sample("2026-12-24T00:00:00+01:00", 10),
            sample("2026-12-24T00:05:00+01:00", 20),
            sample("2026-12-24T00:30:00+01:00", 5),
        ];
        let chart = precip_chart(&[], Some(&samples), now, &u);
        assert!(!chart.points.is_empty());
        let midnight = chart.points.iter()
            .find(|p| p.timestamp.starts_with("2026-12-24T00:00:00"))
            .expect("midnight sample");
        assert_eq!(
            midnight.axis_text,
            weekday_short(NaiveDate::from_ymd_opt(2026, 12, 24).unwrap().weekday()),
        );
        let half = chart.points.iter()
            .find(|p| p.timestamp.starts_with("2026-12-24T00:30:00"))
            .expect("00:30 sample");
        assert_eq!(half.axis_text, "00:30");
    }

    #[test]
    fn uv_and_aqi_bands_cover_each_other_without_overlap() {
        let u = test_units();
        let uv: Vec<String> = scale_bands(MetricKind::UvIndex, &u).into_iter().map(|b| b.range).collect();
        assert_eq!(uv, vec!["< 3", "3 – < 6", "6 – < 8", "8 – < 11", "≥ 11"]);
        let aqi: Vec<String> = scale_bands(MetricKind::AirQuality, &u).into_iter().map(|b| b.range).collect();
        assert_eq!(aqi, vec!["≤ 20", "> 20 – ≤ 40", "> 40 – ≤ 60", "> 60 – ≤ 80", "> 80 – ≤ 100", "> 100"]);
        // Each classifier boundary agrees with the band's own label.
        assert_eq!(crate::air::UvLevel::from_index(6.0), crate::air::UvLevel::High);
        assert_eq!(AqiLevel::from_aqi(20.0), AqiLevel::Good);
        assert_eq!(AqiLevel::from_aqi(100.0), AqiLevel::VeryPoor);
        assert_eq!(AqiLevel::from_aqi(100.1), AqiLevel::ExtremelyPoor);
    }

    #[test]
    fn fire_danger_detail_rows_filter_and_label_glfi() {
        use crate::fire_danger::{FireDangerDay, FireDangerReport};
        let grass = FireDangerReport {
            station_name: "Berlin".into(),
            distance_km: 3.0,
            issued_date: "2026-07-10".into(),
            days: vec![
                FireDangerDay { date: "2026-07-10".into(), level: 4 },
                FireDangerDay { date: "2026-07-11".into(), level: 2 },
            ],
            grassland: None,
        };
        let mixed = FireDangerReport {
            station_name: "Berlin".into(),
            distance_km: 5.0,
            issued_date: "2026-07-10".into(),
            days: vec![
                FireDangerDay { date: "2026-07-10".into(), level: 2 },
                FireDangerDay { date: "2026-07-11".into(), level: 3 },
            ],
            grassland: Some(Box::new(grass.clone())),
        };
        let grass_only = FireDangerReport {
            station_name: "Berlin".into(),
            distance_km: 3.0,
            issued_date: "2026-07-10".into(),
            days: vec![],
            grassland: Some(Box::new(grass)),
        };
        let today = NaiveDate::from_ymd_opt(2026, 7, 10).unwrap();
        let u = test_units();
        let settings = AppSettings::default();
        let make_input = |fire_danger| MetricInputs {
            value: String::new(),
            aurora: None,
            gusts: None,
            dew_point: None,
            sun: None,
            air: None,
            air_source: None,
            pressure: None,
            pollen: None,
            solar_wm2: None,
            dwd_uv: None,
            uv_peak_time: None,
            biowetter: None,
            fire_danger,
            flood: None,
            provider: None,
        };
        let m = metric_detail_model(MetricKind::FireDanger, &make_input(Some(&mixed)), &u, &settings, today, 12);
        assert_eq!(m.fire_danger_days, vec![
            ("2026-07-11".to_string(), crate::fire_danger::level_label(3)),
            (format!("2026-07-10 · {}", tr("Grassland (GLFI)")), crate::fire_danger::level_label(4)),
        ]);
        let g = metric_detail_model(MetricKind::FireDanger, &make_input(Some(&grass_only)), &u, &settings, today, 12);
        assert_eq!(g.fire_danger_days, vec![
            (format!("2026-07-10 · {}", tr("Grassland (GLFI)")), crate::fire_danger::level_label(4)),
        ]);
    }
}
