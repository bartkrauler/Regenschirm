use chrono::{DateTime, Utc};

use super::formatting::{nowcast_text, storm_nowcast_text};
use super::metrics::MetricKind;
use crate::air::AqiLevel;
use crate::alerts::{self, severity_rank};
use crate::api::AlertsResponse;
use crate::i18n::{tr, tr_fmt};
use crate::pollen::{PollenKind, PollenReport};
use crate::radar::Nowcast;
use crate::storms::StormNowcast;
use crate::units::Units;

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
