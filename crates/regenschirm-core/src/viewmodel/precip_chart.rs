use chrono::{DateTime, Datelike, FixedOffset, Timelike, Utc};

use super::formatting::{next_48, precipitation_label, weekday_short};
use crate::api;
use crate::api::WeatherRecord;
use crate::daily::PrecipKind;
use crate::i18n::{tr, tr_fmt};
use crate::units::Units;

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
    type HourlyX = Box<dyn Fn(&DateTime<FixedOffset>) -> f64>;
    let hourly_x: HourlyX;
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
