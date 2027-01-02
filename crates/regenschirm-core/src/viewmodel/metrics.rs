use chrono::{Datelike, NaiveDate};

use super::formatting::weekday_short;
use crate::air::{AQI_BOUNDS, AirCurrent, UV_BOUNDS};
use crate::api;
use crate::biowetter::BiowetterReport;
use crate::fire_danger::FireDangerReport;
use crate::i18n::{tr, tr_fmt};
use crate::pollen::{PollenKind, PollenReport};
use crate::pressure::Analysis;
use crate::settings::AppSettings;
use crate::sun::SunResponse;
use crate::tone::Tone;
use crate::units::Units;
use crate::uv::DwdUvReport;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[derive(Default)]
pub enum MetricKind {
    #[default]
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
    Avalanche,
}

impl MetricKind {
    /// Canonical order for settings lists and metric pickers.
    pub const ALL: [Self; 17] = [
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
        Self::Avalanche,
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
            Self::Avalanche => "avalanche",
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
            Self::Avalanche => "avalanche-symbolic",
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
        MetricKind::Avalanche => "Avalanche",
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
        MetricKind::Avalanche => {
            "In Alpine regions Regenschirm links directly to the official regional avalanche service during the winter season, without a network request."
        }
    })
}

/// Description for the official Canadian AQHI health-risk scale.
pub fn aqhi_description() -> String {
    tr("Environment and Climate Change Canada publishes the Air Quality Health Index (AQHI) from 1 (low risk) to 10+ (very high risk). Pollutant details come from Open-Meteo / CAMS.")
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
            Some(crate::provider::ProviderId::MeteoSwiss) => return tr("FOEN (BAFU) publishes the Swiss forest fire danger warning on a five-level scale from 1 (very low) to 5 (very high)."),
            Some(crate::provider::ProviderId::Eccc) => return tr("Natural Resources Canada (CWFIS) publishes the daily Canadian fire danger rating on a five-level scale from 1 (very low) to 5 (very high)."),
            Some(crate::provider::ProviderId::Nws) => return tr("NOAA SPC fire weather outlooks and NWS fire danger indices are mapped to a five-level scale from 1 (very low) to 5 (very high)."),
            _ => {}
        }
    }
    if kind == MetricKind::Flood {
        return match provider {
            Some(crate::provider::ProviderId::Imgw) => tr("The nearest IMGW-PIB river gauge, shown only while the water level reaches the official warning threshold. The value is the water level at the gauge, not a forecast."),
            Some(crate::provider::ProviderId::Nws) => tr("The nearest NOAA NWPS river gauge, shown only while it reports an active flood category. The value is the water level at the gauge, not a forecast."),
            Some(crate::provider::ProviderId::MeteoSwiss)
            | Some(crate::provider::ProviderId::Eccc)
            | Some(crate::provider::ProviderId::Fmi)
            | Some(crate::provider::ProviderId::OpenMeteo) => tr("The nearest river gauge, shown only while an official flood warning or high-water threshold applies in your area. The value is the water level at the gauge, not a forecast."),
            _ => description(kind),
        };
    }
    if kind == MetricKind::Avalanche {
        return match provider {
            Some(crate::provider::ProviderId::Eccc) => tr("Avalanche Canada publishes daily regional avalanche danger ratings on a five-level scale from 1 (low) to 5 (extreme), with avalanche problems and a short outlook."),
            Some(crate::provider::ProviderId::MetNo) => tr("NVE / Varsom publishes daily avalanche danger ratings on a five-level scale from 1 (low) to 5 (extreme) and landslide warnings from yellow to red (levels 2 to 4)."),
            Some(crate::provider::ProviderId::Dwd)
            | Some(crate::provider::ProviderId::MeteoSwiss)
            | Some(crate::provider::ProviderId::GeoSphere)
            | Some(crate::provider::ProviderId::Dpc)
            | Some(crate::provider::ProviderId::OpenMeteo) => tr("The regional avalanche warning services publish daily EAWS CAAML v6 bulletins on the five-level European danger scale from 1 (low) to 5 (extreme), with danger ratings by elevation, avalanche problems, the snowpack situation and a tendency."),
            _ => tr("In Alpine regions Regenschirm links directly to the official regional avalanche service during the winter season, without a network request."),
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
            Some(crate::provider::ProviderId::MeteoSwiss)
            | Some(crate::provider::ProviderId::Eccc)
            | Some(crate::provider::ProviderId::Fmi)
            | Some(crate::provider::ProviderId::OpenMeteo) => tr("Flood warnings come from the national flood service. Follow regional flood warnings and instructions in an emergency."),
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
        MetricKind::Avalanche => {
            "An avalanche bulletin describes regional danger, not conditions on a specific slope. Check local terrain, weather and avalanche forecasts before going into the mountains."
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
            Self::Pollen | Self::Biowetter | Self::FireDanger | Self::Flood | Self::Aurora
            | Self::Avalanche => 3,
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
            Self::Avalanche => Some(tr("Only appears in covered mountain regions when a bulletin is active.")),
            _ => None,
        }
    }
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
    pub avalanche_elevations: Vec<(String, String)>,
    pub avalanche_problems: Vec<(String, String)>,
    pub avalanche_outlook: Vec<(String, String)>,
    pub avalanche_summary: String,
    pub avalanche_advices: Vec<String>,
    pub landslide_headline: String,
    pub landslide_details: Vec<(String, String)>,
    pub external_url: Option<String>,
    pub description: String,
    pub scale_bands: Vec<ScaleBand>,
    pub good_to_know: String,
    pub source: String,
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
    pub avalanche: Option<&'a crate::avalanche::AvalancheReport>,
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
        let provider_name = id.spec().metric_source_name.unwrap_or(id.display_name());
        return match kind {
            MetricKind::Pressure if id.spec().current_open_meteo_by_design() => {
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
                Some("eccc") => "Environment and Climate Change Canada (AQHI)".to_string(),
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
                ProviderId::MeteoSwiss => "FOEN / BAFU Hydrodata".to_string(),
                ProviderId::Eccc => "Environment and Climate Change Canada".to_string(),
                ProviderId::Fmi => "Syke".to_string(),
                ProviderId::OpenMeteo => tr("Regional flood service"),
                _ => "PEGELONLINE (WSV)".to_string(),
            },
            MetricKind::FireDanger => match id {
                ProviderId::MeteoSwiss => "FOEN / BAFU".to_string(),
                ProviderId::Eccc => "NRCan CWFIS".to_string(),
                ProviderId::Nws => "NOAA SPC / NWS".to_string(),
                _ => provider_name.to_string(),
            },
            MetricKind::Aurora => "NOAA SWPC".to_string(),
            MetricKind::Avalanche => match id {
                ProviderId::Eccc => "Avalanche Canada".to_string(),
                ProviderId::MetNo => "NVE / Varsom".to_string(),
                _ => tr("Regional avalanche service"),
            },
            _ if id.spec().current_open_meteo_by_design() => "Open-Meteo".to_string(),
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
        MetricKind::Avalanche => tr("Regional avalanche service"),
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
        MetricKind::Avalanche => avalanche_scale_bands(),
        _ => Vec::new(),
    }
}

fn avalanche_scale_bands() -> Vec<ScaleBand> {
    use crate::tone::Tone;
    let band = |level: &str, meaning: &str, tone: Tone| ScaleBand {
        range: level.to_string(),
        meaning: tr(meaning),
        tone: Some(tone),
    };
    vec![
        band("1", "Low", Tone::Green),
        band("2", "Moderate", Tone::Yellow),
        band("3", "Considerable", Tone::Orange),
        band("4", "High", Tone::Red),
        band("5", "Extreme", Tone::Violet),
    ]
}

/// Four-step NVE landslide warning scale (green, yellow, orange, red).
pub fn landslide_scale_bands() -> Vec<ScaleBand> {
    use crate::tone::Tone;
    let band = |level: &str, meaning: &str, tone: Tone| ScaleBand {
        range: level.to_string(),
        meaning: tr(meaning),
        tone: Some(tone),
    };
    vec![
        band("1", "Low", Tone::Green),
        band("2", "Moderate", Tone::Yellow),
        band("3", "Considerable", Tone::Orange),
        band("4", "High", Tone::Red),
    ]
}

/// Four-band Canadian AQHI health-risk scale (matches `air::aqhi_level`).
pub fn aqhi_scale_bands() -> Vec<ScaleBand> {
    use crate::tone::Tone;
    let band = |range: &str, meaning: &str, tone: Tone| ScaleBand {
        range: range.to_string(),
        meaning: tr(meaning),
        tone: Some(tone),
    };
    vec![
        band("1–3", "Low", Tone::Green),
        band("4–6", "Moderate", Tone::Orange),
        band("7–10", "High", Tone::Red),
        band("10+", "Very high", Tone::Violet),
    ]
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
        if kind == MetricKind::Wind
            && let Some(g) = input.gusts { m.current_rows.push((tr("Gusts"), units.wind(g))); }
        if kind == MetricKind::Humidity
            && let Some(dp) = input.dew_point { m.current_rows.push((tr("Dew point"), units.temperature(dp))); }
        if kind == MetricKind::Sunshine
            && let Some(w) = input.solar_wm2 { m.current_rows.push((tr("Mean global solar irradiance (1 h)"), format!("{} W/m²", units.number(w, 0)))); }
        if kind == MetricKind::Pressure
            && let Some(p) = input.pressure {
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
    if kind == MetricKind::AirQuality
        && let Some(air) = input.air {
            if air.aqhi.is_some() {
                if let Some(station) = air.aqhi_station.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    m.current_rows.push((tr("Station"), station.to_string()));
                }
                m.scale_bands = aqhi_scale_bands();
                m.description = aqhi_description();
            }
            for (label, v) in [("PM2.5", air.pm2_5), ("PM10", air.pm10), ("Ozone", air.ozone), ("Nitrogen dioxide", air.nitrogen_dioxide)] {
                if let Some(v) = v { m.pollutants.push((tr(label), units.concentration(v))); }
            }
        }
    if kind == MetricKind::UvIndex {
        if let Some(uv) = input.dwd_uv
            && let Some((t, tm, da)) = uv.for_date(today) {
                m.dwd_uv_days.push((weekday_short(today.weekday()), t.to_string()));
                let tomorrow = today + chrono::Duration::days(1);
                let dayafter = today + chrono::Duration::days(2);
                if let Some(v) = tm { m.dwd_uv_days.push((weekday_short(tomorrow.weekday()), v.to_string())); }
                if let Some(v) = da { m.dwd_uv_days.push((weekday_short(dayafter.weekday()), v.to_string())); }
            }
        if let Some(peak) = input.uv_peak_time {
            m.current_rows.push((tr("Peak today"), crate::units::format_hhmm(peak, units.clock_12h)));
        }
    }
    if kind == MetricKind::Pollen
        && let Some(report) = input.pollen {
            m.pollen_kinds = report.series.iter().map(|(k, _)| k.as_key().to_string()).collect();
            let selected = PollenKind::from_keys(&settings.pollen_filter);
            for (kind, series) in &report.series {
                if !selected.is_empty() && !selected.contains(kind) { continue; }
                if let Some(level) = series.today {
                    m.pollen_rows.push((kind.label(), level.label()));
                }
            }
        }
    if kind == MetricKind::Biowetter
        && let Some(report) = input.biowetter {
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
    if kind == MetricKind::FireDanger
        && let Some(report) = input.fire_danger {
            let mut rows: Vec<(String, String)> = report.days.iter().filter(|d| d.level >= 3)
                .map(|d| (d.date.clone(), crate::fire_danger::level_label(d.level))).collect();
            if let Some(grass) = &report.grassland {
                rows.extend(
                    grass.days.iter().filter(|d| d.level >= 3)
                        .map(|d| (format!("{} · {}", d.date, tr("Grassland (GLFI)")), crate::fire_danger::level_label(d.level))),
                );
            }
            m.fire_danger_days = rows;
            if let Some(fires) = &report.nearby_fires
                && fires.count > 0
            {
                m.current_rows.push((
                    tr("Active wildfire hotspots"),
                    tr_fmt(
                        "{count} within {radius} km (nearest {dist} km)",
                        &[
                            ("count", &fires.count.to_string()),
                            ("radius", &fires.radius_km.to_string()),
                            ("dist", &units.number(fires.nearest_km, 0)),
                        ],
                    ),
                ));
            }
        }
    if kind == MetricKind::Flood
        && let Some(report) = input.flood {
            m.current_rows = vec![
                (tr("Station"), format!("{} · {}", report.station, report.water)),
                (tr("Level"), report.format_level(units)),
                (tr("Updated"), report.updated.clone()),
            ];
        }
    if kind == MetricKind::Avalanche
        && let Some(report) = input.avalanche {
            let day_label = |date: &str| {
                NaiveDate::parse_from_str(date, "%Y-%m-%d")
                    .map(|d| weekday_short(d.weekday()))
                    .unwrap_or_else(|_| date.to_string())
            };
            match report {
                crate::avalanche::AvalancheReport::LinkOnly { service_name, url } => {
                    m.source = service_name.clone();
                    m.external_url = Some(url.clone());
                }
                crate::avalanche::AvalancheReport::Detailed(detailed) => {
                    if detailed.avalanche.is_none() && detailed.landslide.is_some() {
                        m.title = tr("Landslide");
                        m.scale_bands = landslide_scale_bands();
                    }
                    m.source = match detailed.source {
                        crate::avalanche::AvalancheSource::Canada => "Avalanche Canada".to_string(),
                        crate::avalanche::AvalancheSource::Norway => {
                            if detailed.landslide.is_some() && detailed.used_kartverket {
                                "NVE / Varsom · Kartverket".to_string()
                            } else {
                                "NVE / Varsom".to_string()
                            }
                        }
                        crate::avalanche::AvalancheSource::Alpine(service) => {
                            crate::avalanche::alpine_service_name(service).to_string()
                        }
                    };
                    if let Some(avalanche) = &detailed.avalanche {
                        if m.external_url.is_none() && !avalanche.bulletin_url.is_empty() {
                            m.external_url = Some(avalanche.bulletin_url.clone());
                        }
                        if !avalanche.region.is_empty() {
                            m.current_rows.push((tr("Region"), avalanche.region.clone()));
                        }
                        m.avalanche_summary = avalanche.summary.clone();
                        m.avalanche_advices = avalanche.advices.clone();
                        m.avalanche_elevations = avalanche
                            .elevations
                            .iter()
                            .map(|(name, level)| {
                                (
                                    crate::avalanche::format_elevation_label(name),
                                    format!("{level} · {}", crate::avalanche::level_label(*level)),
                                )
                            })
                            .collect();
                        m.avalanche_problems = avalanche
                            .problems
                            .iter()
                            .map(|problem| {
                                let mut parts = Vec::new();
                                if !problem.elevations.is_empty() {
                                    parts.push(
                                        problem
                                            .elevations
                                            .iter()
                                            .map(|elevation| {
                                                crate::avalanche::format_elevation_label(elevation)
                                            })
                                            .collect::<Vec<_>>()
                                            .join(", "),
                                    );
                                }
                                if !problem.aspects.is_empty() {
                                    parts.push(crate::avalanche::format_aspects(&problem.aspects));
                                }
                                if !problem.likelihood.is_empty() {
                                    parts.push(problem.likelihood.clone());
                                }
                                if !problem.size.is_empty() {
                                    parts.push(problem.size.clone());
                                }
                                let mut value = parts.join(" · ");
                                if !problem.comment.is_empty() {
                                    if !value.is_empty() {
                                        value.push('\n');
                                    }
                                    value.push_str(&problem.comment);
                                }
                                (
                                    crate::avalanche::format_problem_name(&problem.name),
                                    value,
                                )
                            })
                            .collect();
                        m.avalanche_outlook = avalanche
                            .outlook
                            .iter()
                            .map(|day| {
                                (
                                    day_label(&day.date),
                                    format!("{} · {}", day.level, crate::avalanche::level_label(day.level)),
                                )
                            })
                            .collect();
                    }
                    if let Some(landslide) = &detailed.landslide {
                        if m.external_url.is_none() && !landslide.bulletin_url.is_empty() {
                            m.external_url = Some(landslide.bulletin_url.clone());
                        }
                        m.landslide_headline = landslide.headline.clone();
                        let mut rows = Vec::new();
                        if !landslide.danger_type.is_empty() {
                            rows.push((tr("Danger type"), landslide.danger_type.clone()));
                        }
                        if !landslide.warning_text.is_empty() {
                            rows.push((tr("Warning"), landslide.warning_text.clone()));
                        }
                        if !landslide.advice_text.is_empty() {
                            rows.push((tr("Advice"), landslide.advice_text.clone()));
                        }
                        if !landslide.consequence_text.is_empty() {
                            rows.push((tr("Consequences"), landslide.consequence_text.clone()));
                        }
                        for day in &landslide.outlook {
                            rows.push((
                                day_label(&day.date),
                                format!("{} · {}", day.level, crate::avalanche::landslide_level_label(day.level)),
                            ));
                        }
                        m.landslide_details = rows;
                    }
                }
            }
        }
    if kind == MetricKind::Aurora
        && let Some(report) = input.aurora {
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
    m
}
