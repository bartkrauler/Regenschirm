//! Platform-free view models: the data behind every dashboard tile, chart
//! and detail view, shared by the Linux, Android and Wear OS frontends.
//!
//! Everything here is pure: callers pass a `Units` snapshot and settings, and
//! user-visible strings are translated at render time via `i18n` so cached
//! data respects language switches. Provider-specific wording and source
//! credits are selected with the active `ProviderId`.

use crate::daily::Day;
use chrono::{Datelike, NaiveDate};

mod briefing;
mod formatting;
mod metrics;
mod precip_chart;

pub use briefing::{BriefingInputs, BriefingLevel, BriefingModel, BriefingTarget, briefing};
pub use formatting::{
    cloud_cover_label, condition_text, hour_summary, hourly_overview, monotone_tangents,
    next_48, nowcast_short, nowcast_text, precipitation_label, storm_nowcast_short,
    storm_nowcast_text, sunshine_label, visibility_clarity, visibility_label, weekday_short,
};
pub use metrics::{
    MetricDetailModel, MetricInputs, MetricKind, ScaleBand, aqhi_description, description,
    description_for, description_for_with_source, good_to_know, good_to_know_for,
    landslide_scale_bands,
    metric_detail_model, scale_bands, source_text_for, source_text_for_sources,
};
pub use precip_chart::{
    PRECIP_LEAD_IN_COLUMNS, PrecipAxisTick, PrecipBand, PrecipChart, PrecipPoint,
    PrecipProbability, PrecipSelection, precip_chart,
};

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
    pub periods: Vec<DailyPeriod>,
}

/// (temp_max, precip_sum, precip_known, precip_kind label, icon) per period.
pub type DailyPeriod = (Option<f64>, f64, bool, Option<String>, Option<String>);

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

#[cfg(test)]
mod tests;
