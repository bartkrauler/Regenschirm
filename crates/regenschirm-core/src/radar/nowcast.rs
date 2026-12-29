use chrono::{DateTime, Duration, FixedOffset, Utc};

use super::{MAX_FRAMES, MAX_TOTAL_CELLS, RadarGrid, decode};

/// Rain at the location below this value is treated as dry so radar noise
/// does not trigger a nowcast or a notification. 2 = 0.24 mm/h.
pub const RAIN_THRESHOLD: i16 = 2;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Nowcast {
    Dry,
    Raining { ends_at: Option<DateTime<FixedOffset>> },
    Starting { starts_in_min: i64, ends_at: Option<DateTime<FixedOffset>> },
}

/// Point samples at one coordinate from decoded radar frames, oldest first.
/// `None` when no frame covers the coordinate.
pub fn samples_from_frames(
    frames: &[(String, RadarGrid)],
    lat: f64,
    lon: f64,
) -> Option<Vec<(DateTime<FixedOffset>, i16)>> {
    let mut samples: Vec<(DateTime<FixedOffset>, i16)> = frames.iter()
        .filter_map(|(ts, grid)| Some((crate::api::parse_ts(ts)?, grid.sample(lat, lon)?)))
        .collect();
    if samples.is_empty() { return None; }
    samples.sort_by_key(|(ts, _)| *ts);
    Some(samples)
}

/// Radar sample unit (`0.01 mm / 5 min`) expressed in mm/h.
pub const RADAR_SAMPLE_MM_PER_HOUR: f64 = 0.12;

/// Convert point samples into mm/h for the precipitation chart. Samples
/// older than 15 minutes mean the radar feed is stale and yield an empty
/// series so the chart falls back to the hourly forecast.
pub fn rain_rates_from_samples(
    samples: &[(DateTime<FixedOffset>, i16)],
    now: DateTime<Utc>,
) -> Vec<(DateTime<FixedOffset>, f64)> {
    let mut sorted = samples.to_vec();
    sorted.sort_by_key(|(ts, _)| *ts);
    let Some(current) = sorted.iter().rposition(|(ts, _)| ts.with_timezone(&Utc) <= now) else {
        return Vec::new();
    };
    if now.signed_duration_since(sorted[current].0.with_timezone(&Utc)) > Duration::minutes(15) {
        return Vec::new();
    }
    let horizon = now + Duration::minutes(125);
    let rates: Vec<_> = sorted.into_iter().skip(current)
        .filter(|(ts, _)| ts.with_timezone(&Utc) <= horizon)
        .map(|(ts, value)| (ts, value.max(0) as f64 * RADAR_SAMPLE_MM_PER_HOUR))
        .collect();
    if rates.len() < 2
        || rates.first().zip(rates.last()).is_none_or(|(first, last)| first.0 >= last.0)
    {
        return Vec::new();
    }
    rates
}

/// Default nowcast wrapper for DWD/GeoSphere: requires a complete dry horizon
/// 105 minutes ahead with 5- or 15-minute frame steps.
pub fn nowcast_from_samples(samples: Vec<(DateTime<FixedOffset>, i16)>, now: DateTime<Utc>) -> Option<Nowcast> {
    nowcast_from_samples_with_horizon(samples, now, 105, Some(&[5, 15]))
}

/// Shared nowcast classification for providers whose dry coverage is shorter
/// than two hours or uses another frame cadence. `steps == None` skips the
/// regular-step check (used by CHMI's +10..+60 min archive).
pub(crate) fn nowcast_from_samples_with_horizon(
    samples: Vec<(DateTime<FixedOffset>, i16)>,
    now: DateTime<Utc>,
    dry_horizon_minutes: i64,
    steps: Option<&[i64]>,
) -> Option<Nowcast> {
    let current = samples.iter().rposition(|(ts, _)| ts.with_timezone(&Utc) <= now)?;
    if now.signed_duration_since(samples[current].0.with_timezone(&Utc)) > Duration::minutes(15) {
        return None;
    }
    if samples[current].1 >= RAIN_THRESHOLD {
        let ends_at = samples.iter().skip(current + 1)
            .find(|(_, v)| *v < RAIN_THRESHOLD)
            .map(|(ts, _)| *ts);
        return Some(Nowcast::Raining { ends_at });
    }

    let start = (current + 1..samples.len())
        .find(|&i| samples[i].1 >= RAIN_THRESHOLD);
    let Some(start) = start else {
        // Frames end 2 h after the newest run, and that run is up to ~9 min
        // old: "now + 2 h" is never reached. Allow the same 15 minutes the
        // current frame may be old. DWD sends 5-minute steps, GeoSphere 15.
        let horizon = now + Duration::minutes(dry_horizon_minutes);
        let covered = match steps {
            None => samples.last().is_some_and(|(ts, _)| ts.with_timezone(&Utc) >= horizon),
            Some(allowed) => {
                let step = samples[current..].windows(2).next().map(|w| w[1].0 - w[0].0);
                let regular = step.is_some_and(|d| {
                    allowed.iter().any(|m| d == Duration::minutes(*m))
                });
                regular
                    && samples.last()
                        .is_some_and(|(ts, _)| ts.with_timezone(&Utc) >= horizon)
                    && samples[current..].windows(2)
                        .all(|w| Some(w[1].0 - w[0].0) == step)
            }
        };
        return covered.then_some(Nowcast::Dry);
    };

    let starts_in_min = (samples[start].0.with_timezone(&Utc) - now).num_minutes().max(0);
    let ends_at = samples.iter().skip(start + 1)
        .find(|(_, v)| *v < RAIN_THRESHOLD)
        .map(|(ts, _)| *ts);
    Some(Nowcast::Starting { starts_in_min, ends_at })
}

/// Sample a radar response at one coordinate without cloning it, decoding only
/// frames newer than 15 minutes (older frames can no longer affect the nowcast).
pub fn samples_from_response(
    resp: &crate::api::RadarResponse,
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> Option<Vec<(DateTime<FixedOffset>, i16)>> {
    let bbox = resp.bbox.as_deref()?;
    // Same guards as decode_all: a hostile answer with many frames must not
    // inflate unbounded grids here.
    if resp.radar.len() > MAX_FRAMES {
        return None;
    }
    let cutoff = now - Duration::minutes(15);
    let mut total_cells = 0u64;
    let mut samples = Vec::new();
    for frame in &resp.radar {
        let Some(ts) = crate::api::parse_ts(&frame.timestamp) else { continue };
        if ts.with_timezone(&Utc) < cutoff { continue; }
        let Ok(grid) = decode(&frame.precipitation_5, bbox) else { continue };
        total_cells = total_cells.checked_add(grid.values.len() as u64)?;
        if total_cells > MAX_TOTAL_CELLS {
            return None;
        }
        if let Some(value) = grid.sample(lat, lon) {
            samples.push((ts, value));
        }
    }
    samples.sort_by_key(|(ts, _)| *ts);
    (!samples.is_empty()).then_some(samples)
}
