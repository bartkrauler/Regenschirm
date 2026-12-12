//! Platform-free view models: the data behind every dashboard tile, chart
//! and detail view, shared by the Linux, Android and Wear OS frontends.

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
}

impl MetricKind {
    pub const ALL: [Self; 14] = [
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
    })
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
            Self::Pollen | Self::Biowetter | Self::FireDanger => 3,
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
            Self::Biowetter => Some(tr("Only appears when a hazard is forecast.")),
            Self::Pollen => Some(tr("Uses your personal pollen filter.")),
            _ => None,
        }
    }
}

/// All mandatory attributions shown in About dialogs and map footers.
pub const SOURCE_ATTRIBUTION: &[(&str, &str)] = &[
    ("Deutscher Wetterdienst (DWD) via Bright Sky", "https://brightsky.dev"),
    ("Open-Meteo (CAMS)", "https://open-meteo.com"),
    ("sunrise-sunset.org", "https://sunrise-sunset.org"),
    ("OpenStreetMap contributors (Nominatim)", "https://www.openstreetmap.org/copyright"),
    ("OpenFreeMap", "https://openfreemap.org"),
    ("© OpenMapTiles", "https://openmaptiles.org"),
    ("Data from OpenStreetMap", "https://www.openstreetmap.org/copyright"),
    ("BBK / NINA (warnung.bund.de)", "https://warnung.bund.de"),
];

/// Where the dashboard briefing pill leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BriefingTarget {
    Alerts,
    Radar,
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
    pub prob_max: f64,
    pub icon: Option<String>,
    pub wind_max: Option<f64>,
    pub gust_max: Option<f64>,
    pub sunshine_min: Option<f64>,
    /// (temp_max, precip_sum, precip_kind label, icon) per morning/afternoon/evening.
    pub periods: Vec<(Option<f64>, f64, Option<String>, Option<String>)>,
}

impl DailyRowModel {
    pub fn from_day(day: &Day) -> Self {
        Self {
            date: day.date,
            weekday: weekday_short(day.date.weekday()),
            tmin: day.tmin,
            tmax: day.tmax,
            precip_sum: day.precip_sum,
            prob_max: day.prob_max,
            icon: day.icon.clone(),
            wind_max: day.wind_max,
            gust_max: day.gust_max,
            sunshine_min: day.sunshine_min,
            periods: day.periods.iter().map(|p| match p {
                Some(p) => (p.temp_max, p.precip_sum, p.precip_kind.map(|k| k.label()), p.icon.clone()),
                None => (None, 0.0, None, None),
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
    pub avg_precip_mm: f64,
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
            avg_precip_mm: s.as_ref().map(|s| s.avg_precip).unwrap_or(0.0),
            avg_sunshine_h: s.as_ref().and_then(|s| s.avg_sunshine_h),
        }
    }
}

/// Inputs for `metric_detail_model` (mirrors the Linux tile popup data).
pub struct MetricInputs<'a> {
    pub value: String,
    pub gusts: Option<f64>,
    pub dew_point: Option<f64>,
    pub sun: Option<&'a SunResponse>,
    pub air: Option<&'a AirCurrent>,
    pub pressure: Option<&'a Analysis>,
    pub pollen: Option<&'a PollenReport>,
    pub solar_wm2: Option<f64>,
    pub dwd_uv: Option<&'a DwdUvReport>,
    pub uv_peak_time: Option<&'a str>,
    pub biowetter: Option<&'a BiowetterReport>,
    pub fire_danger: Option<&'a FireDangerReport>,
}

pub fn source_text(kind: MetricKind, has_dwd_uv: bool) -> String {
    match kind {
        MetricKind::Pressure => tr("DWD via Bright Sky; regional analysis: DWD ICON via Open-Meteo"),
        MetricKind::UvIndex => {
            if has_dwd_uv {
                tr("Deutscher Wetterdienst (DWD); hourly curve: Open-Meteo (CAMS)")
            } else {
                "Open-Meteo (CAMS)".to_string()
            }
        }
        MetricKind::AirQuality => "Open-Meteo (CAMS)".to_string(),
        MetricKind::Sun | MetricKind::Moon => "sunrise-sunset.org".to_string(),
        MetricKind::Pollen | MetricKind::Biowetter | MetricKind::FireDanger => tr("Deutscher Wetterdienst (DWD)"),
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
        MetricKind::UvIndex => vec![
            band(format!("< {}", units.number(UV_BOUNDS[0], 0)), "Low", Some(Tone::Green)),
            band(format!("{}-{}", units.number(UV_BOUNDS[0], 0), units.number(UV_BOUNDS[1], 0)), "Moderate", Some(Tone::Yellow)),
            band(format!("{}-{}", units.number(UV_BOUNDS[1], 0), units.number(UV_BOUNDS[2], 0)), "High", Some(Tone::Orange)),
            band(format!("{}-{}", units.number(UV_BOUNDS[2], 0), units.number(UV_BOUNDS[3], 0)), "Very high", Some(Tone::Red)),
            band(format!("> {}", units.number(UV_BOUNDS[3], 0)), "Extreme", Some(Tone::Violet)),
        ],
        MetricKind::AirQuality => vec![
            band(format!("< {}", units.number(AQI_BOUNDS[0], 0)), "Good", Some(Tone::Green)),
            band(format!("{}-{}", units.number(AQI_BOUNDS[0], 0), units.number(AQI_BOUNDS[1], 0)), "Fair", Some(Tone::Yellow)),
            band(format!("{}-{}", units.number(AQI_BOUNDS[1], 0), units.number(AQI_BOUNDS[2], 0)), "Moderate", Some(Tone::Orange)),
            band(format!("{}-{}", units.number(AQI_BOUNDS[2], 0), units.number(AQI_BOUNDS[3], 0)), "Poor", Some(Tone::Red)),
            band(format!("> {}", units.number(AQI_BOUNDS[3], 0)), "Very poor", Some(Tone::Violet)),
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

/// Generic detail model for all 14 metric kinds.
pub fn metric_detail_model(kind: MetricKind, input: &MetricInputs, units: &Units, settings: &AppSettings, today: NaiveDate, hour: u32) -> MetricDetailModel {
    let mut m = MetricDetailModel {
        kind,
        title: kind.title(),
        value: input.value.clone(),
        description: description(kind),
        good_to_know: good_to_know(kind),
        source: source_text(kind, input.dwd_uv.is_some()),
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
            m.fire_danger_days = report.days.iter().filter(|d| d.level >= 3)
                .map(|d| (d.date.clone(), crate::fire_danger::level_label(d.level))).collect();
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
    records.iter()
        .filter(|r| api::parse_ts(&r.timestamp).is_none_or(|ts| ts >= hour))
        .take(48)
        .cloned()
        .collect()
}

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



/// One-line dashboard briefing, first matching priority wins:
/// civil alert → DWD warning → thunderstorm → rain → daily risk → DWD report.
pub fn briefing(input: &BriefingInputs) -> Option<BriefingModel> {
    let de = input.units.comma;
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
        return Some(BriefingModel { text, target: BriefingTarget::Radar, level: BriefingLevel::Info });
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


pub fn hourly_overview(records: &[WeatherRecord], wind_mode: bool, units: &Units) -> String {
    if wind_mode {
        let max_w = records.iter().filter_map(|r| r.wind_speed).fold(0.0_f64, f64::max);
        let max_g = records.iter().filter_map(|r| r.wind_gust_speed).fold(0.0_f64, f64::max);
        let mut text = tr_fmt("Wind up to {wind}", &[("wind", &units.wind(max_w))]);
        if max_g > 0.0 {
            text.push_str(" \u{00B7} ");
            text.push_str(&tr_fmt("Gusts up to {gusts}", &[("gusts", &units.wind(max_g))]));
        }
        return text;
    }
    let max_p = records.iter().filter_map(|r| r.precipitation).fold(0.0_f64, f64::max);
    let temps: Vec<f64> = records.iter().filter_map(|r| r.temperature).collect();
    let mut text = tr_fmt("Peak precipitation {peak}", &[("peak", &units.precip(max_p))]);
    if let (Some(tmin), Some(tmax)) = (
        temps.iter().copied().reduce(f64::min),
        temps.iter().copied().reduce(f64::max),
    ) {
        text.push_str(" \u{00B7} ");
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
        let resp = AlertsResponse { alerts: vec![civil], location: None, civil_failed: false };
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
        assert_eq!(rain_briefing.target, BriefingTarget::Radar);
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
        assert_eq!(MetricKind::ALL.len(), 14);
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
            gusts: Some(30.0),
            dew_point: Some(5.0),
            sun: None,
            air: Some(&air),
            pressure: None,
            pollen: None,
            solar_wm2: None,
            dwd_uv: None,
            uv_peak_time: Some("13:00"),
            biowetter: None,
            fire_danger: None,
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
}
