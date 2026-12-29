//! Regional MSL-pressure analysis from DWD ICON through Open-Meteo.
//!
//! A single pressure value cannot tell whether a location lies in a high or a
//! low. We therefore look at a coarse 7×7 pressure field and use the trend over
//! the last three hours to explain how the situation is developing.

use crate::api::{ApiResult, get_json_url};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

pub const URL: &str = "https://api.open-meteo.com/v1/forecast";

const GRID_SIZE: usize = 7;
const GRID_RADIUS: i32 = 3;
const SPACING_KM: f64 = 150.0;
const MIN_AVAILABLE: usize = 40; // 80 % of 49
const EXTREMUM_DELTA_HPA: f64 = 2.0;
const CENTER_DELTA_HPA: f64 = 0.5;
const TREND_DELTA_HPA: f64 = 0.5;
const EARTH_RADIUS_KM: f64 = 6371.0088;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Influence {
    High,
    Low,
    Neutral,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Trend {
    Rising,
    Falling,
    Steady,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Analysis {
    pub influence: Influence,
    pub trend: Trend,
    /// Pressure change over roughly three hours, in hPa.
    pub trend_delta: Option<f64>,
    /// Smoothed pressure at the location minus the regional median, in hPa.
    pub regional_offset: Option<f64>,
}

impl Default for Analysis {
    fn default() -> Self {
        Self {
            influence: Influence::Neutral,
            trend: Trend::Unknown,
            trend_delta: None,
            regional_offset: None,
        }
    }
}

#[derive(Debug, Deserialize)]
struct PointResponse {
    #[serde(default)]
    current: Option<Current>,
    #[serde(default)]
    hourly: Option<Hourly>,
}

#[derive(Debug, Deserialize)]
struct Current {
    #[serde(default)]
    pressure_msl: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct Hourly {
    #[serde(default)]
    time: Vec<i64>,
    #[serde(default)]
    pressure_msl: Vec<Option<f64>>,
}

type Grid = [[Option<f64>; GRID_SIZE]; GRID_SIZE];

/// Fetch the current regional pressure field and the central trend.
pub fn fetch(lat: f64, lon: f64) -> ApiResult<Analysis> {
    let points = grid_points(lat, lon);
    let lats = points
        .iter()
        .map(|(la, _)| format!("{la:.5}"))
        .collect::<Vec<_>>()
        .join(",");
    let lons = points
        .iter()
        .map(|(_, lo)| format!("{lo:.5}"))
        .collect::<Vec<_>>()
        .join(",");

    let responses: Vec<PointResponse> = get_json_url(
        URL,
        &[
            ("latitude", lats),
            ("longitude", lons),
            ("current", "pressure_msl".to_string()),
            ("hourly", "pressure_msl".to_string()),
            ("past_hours", "3".to_string()),
            ("forecast_hours", "1".to_string()),
            ("timezone", "UTC".to_string()),
            ("timeformat", "unixtime".to_string()),
            ("cell_selection", "nearest".to_string()),
        ],
    )?;

    if responses.len() != GRID_SIZE * GRID_SIZE {
        return Err(format!(
            "pressure grid returned {} points, expected {}",
            responses.len(),
            GRID_SIZE * GRID_SIZE
        ));
    }

    // Open-Meteo answers one object per requested coordinate in request order,
    // matching the row-major order from `grid_points`.
    let mut grid: Grid = [[None; GRID_SIZE]; GRID_SIZE];
    let mut center_hourly = Vec::new();
    for (idx, response) in responses.into_iter().enumerate() {
        let row = idx / GRID_SIZE;
        let col = idx % GRID_SIZE;
        grid[row][col] = response.current.and_then(|c| c.pressure_msl);
        if idx == GRID_SIZE * GRID_SIZE / 2
            && let Some(hourly) = response.hourly {
                center_hourly = hourly
                    .time
                    .into_iter()
                    .zip(hourly.pressure_msl)
                    .filter_map(|(t, p)| p.map(|p| (t, p)))
                    .collect();
            }
    }

    let now = chrono::Utc::now().timestamp();
    Ok(analyse(&grid, &center_hourly, now))
}

fn grid_points(lat: f64, lon: f64) -> Vec<(f64, f64)> {
    let mut points = Vec::with_capacity(GRID_SIZE * GRID_SIZE);
    for row in -GRID_RADIUS..=GRID_RADIUS {
        for col in -GRID_RADIUS..=GRID_RADIUS {
            points.push(offset_km(
                lat,
                lon,
                col as f64 * SPACING_KM,
                row as f64 * SPACING_KM,
            ));
        }
    }
    points
}

/// Point reached by moving `east_km` east and `north_km` north (geodesic).
fn offset_km(lat: f64, lon: f64, east_km: f64, north_km: f64) -> (f64, f64) {
    let distance = east_km.hypot(north_km) / EARTH_RADIUS_KM;
    if distance == 0.0 {
        return (lat, lon);
    }
    let bearing = east_km.atan2(north_km);
    let lat1 = lat.to_radians();
    let lon1 = lon.to_radians();
    let lat2 = (lat1.sin() * distance.cos() + lat1.cos() * distance.sin() * bearing.cos()).asin();
    let lon2 = lon1
        + (bearing.sin() * distance.sin() * lat1.cos())
            .atan2(distance.cos() - lat1.sin() * lat2.sin());
    let mut out_lon = lon2 * 180.0 / PI;
    out_lon = (out_lon + 180.0).rem_euclid(360.0) - 180.0;
    (lat2 * 180.0 / PI, out_lon)
}

// shortcut: regional anomaly and extremum heuristic, not closed-isobar
// membership; upgrade if exact synoptic system assignment is needed.
/// Classify the centre as High/Low only when it is at least 0.5 hPa from the
/// regional median and the field contains a matching interior extremum at
/// least 2 hPa beyond the median; otherwise Neutral. The trend is reported
/// whenever enough history exists, even if the grid is too incomplete to
/// classify influence.
fn analyse(grid: &Grid, hourly: &[(i64, f64)], now: i64) -> Analysis {
    let (trend, trend_delta) = trend_at(hourly, now);
    let mut result = Analysis {
        trend,
        trend_delta,
        ..Analysis::default()
    };

    let available = grid.iter().flatten().filter(|v| v.is_some()).count();
    if available < MIN_AVAILABLE || grid[GRID_RADIUS as usize][GRID_RADIUS as usize].is_none() {
        return result;
    }

    let smooth = smooth(grid);
    let center = match smooth[GRID_RADIUS as usize][GRID_RADIUS as usize] {
        Some(v) => v,
        None => return result,
    };
    let mut values: Vec<f64> = smooth.iter().flatten().filter_map(|v| *v).collect();
    if values.len() < MIN_AVAILABLE {
        return result;
    }
    values.sort_by(f64::total_cmp);
    let median = median(&values);

    let mut has_high = false;
    let mut has_low = false;
    for row in 1..GRID_SIZE - 1 {
        for col in 1..GRID_SIZE - 1 {
            let Some(v) = smooth[row][col] else { continue };
            let mut neighbours = Vec::with_capacity(8);
            let mut all_present = true;
            for dr in -1..=1 {
                for dc in -1..=1 {
                    if dr == 0 && dc == 0 {
                        continue;
                    }
                    match smooth[(row as i32 + dr) as usize][(col as i32 + dc) as usize] {
                        Some(n) => neighbours.push(n),
                        None => all_present = false,
                    }
                }
            }
            if !all_present {
                continue;
            }
            let is_high = v >= neighbours.iter().copied().fold(f64::NEG_INFINITY, f64::max)
                && neighbours.iter().any(|n| v > *n)
                && v >= median + EXTREMUM_DELTA_HPA;
            let is_low = v <= neighbours.iter().copied().fold(f64::INFINITY, f64::min)
                && neighbours.iter().any(|n| v < *n)
                && v <= median - EXTREMUM_DELTA_HPA;
            has_high |= is_high;
            has_low |= is_low;
        }
    }

    result.regional_offset = Some(center - median);
    result.influence = if center >= median + CENTER_DELTA_HPA && has_high {
        Influence::High
    } else if center <= median - CENTER_DELTA_HPA && has_low {
        Influence::Low
    } else {
        Influence::Neutral
    };
    result
}

fn smooth(grid: &Grid) -> Grid {
    const WEIGHTS: [[f64; 3]; 3] = [[1.0, 2.0, 1.0], [2.0, 4.0, 2.0], [1.0, 2.0, 1.0]];
    let mut out = [[None; GRID_SIZE]; GRID_SIZE];
    for (row, out_row) in out.iter_mut().enumerate() {
        for (col, cell) in out_row.iter_mut().enumerate() {
            let mut sum = 0.0;
            let mut weight_sum = 0.0;
            for dr in -1..=1 {
                for dc in -1..=1 {
                    let r = row as i32 + dr;
                    let c = col as i32 + dc;
                    if r < 0 || c < 0 || r >= GRID_SIZE as i32 || c >= GRID_SIZE as i32 {
                        continue;
                    }
                    if let Some(v) = grid[r as usize][c as usize] {
                        let w = WEIGHTS[(dr + 1) as usize][(dc + 1) as usize];
                        sum += v * w;
                        weight_sum += w;
                    }
                }
            }
            if weight_sum > 0.0 {
                *cell = Some(sum / weight_sum);
            }
        }
    }
    out
}

fn median(sorted: &[f64]) -> f64 {
    let mid = sorted.len() / 2;
    if sorted.len().is_multiple_of(2) {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    } else {
        sorted[mid]
    }
}

/// Compare the latest hourly value with the value roughly three hours before.
fn trend_at(hourly: &[(i64, f64)], now: i64) -> (Trend, Option<f64>) {
    let latest = hourly
        .iter()
        .filter(|(t, _)| *t <= now + 30 * 60)
        .max_by_key(|(t, _)| *t);
    let Some(&(latest_t, latest_p)) = latest else {
        return (Trend::Unknown, None);
    };
    let target = latest_t - 3 * 3600;
    let previous = hourly
        .iter()
        .filter(|(t, _)| *t < latest_t && (t - target).abs() <= 30 * 60)
        .min_by_key(|(t, _)| (t - target).abs());
    let Some(&(previous_t, previous_p)) = previous else {
        return (Trend::Unknown, None);
    };
    let span = latest_t - previous_t;
    if !(2.5 * 3600.0..=3.5 * 3600.0).contains(&(span as f64)) {
        return (Trend::Unknown, None);
    }
    let delta = latest_p - previous_p;
    let trend = if delta >= TREND_DELTA_HPA {
        Trend::Rising
    } else if delta <= -TREND_DELTA_HPA {
        Trend::Falling
    } else {
        Trend::Steady
    };
    (trend, Some(delta))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid_with(mut f: impl FnMut(i32, i32) -> f64) -> Grid {
        let mut grid = [[None; GRID_SIZE]; GRID_SIZE];
        for (row, row_cells) in grid.iter_mut().enumerate() {
            for (col, cell) in row_cells.iter_mut().enumerate() {
                *cell = Some(f(row as i32, col as i32));
            }
        }
        grid
    }

    fn analysed(grid: &Grid) -> Analysis {
        analyse(grid, &[], chrono::Utc::now().timestamp())
    }

    #[test]
    fn parse_multi_point_fixture() {
        let points: Vec<PointResponse> =
            serde_json::from_str(include_str!("../../../tests/fixtures/pressure_grid.json")).unwrap();
        assert_eq!(points.len(), 2);
        assert_eq!(
            points[0].current.as_ref().unwrap().pressure_msl,
            Some(1015.2)
        );
        assert_eq!(points[1].hourly.as_ref().unwrap().pressure_msl.len(), 4);
    }

    #[test]
    fn detects_regional_high_and_low() {
        let high = grid_with(|r, c| 1025.0 - 1.5 * (r - 3).abs().max((c - 3).abs()) as f64);
        assert_eq!(analysed(&high).influence, Influence::High);

        let low = grid_with(|r, c| 1005.0 + 1.5 * (r - 3).abs().max((c - 3).abs()) as f64);
        assert_eq!(analysed(&low).influence, Influence::Low);
    }

    #[test]
    fn flat_featureless_field_is_neutral() {
        assert_eq!(
            analysed(&grid_with(|_, _| 1015.0)).influence,
            Influence::Neutral
        );
    }

    #[test]
    fn monotonic_gradient_is_neutral() {
        let gradient = grid_with(|r, c| 1005.0 + c as f64 * 2.0 + r as f64 * 0.2);
        assert_eq!(analysed(&gradient).influence, Influence::Neutral);
    }

    #[test]
    fn boundary_extremum_is_not_a_centre() {
        let grid = grid_with(|r, c| if r == 0 && c == 0 { 1040.0 } else { 1015.0 });
        assert_eq!(analysed(&grid).influence, Influence::Neutral);
    }

    #[test]
    fn incomplete_field_is_neutral() {
        let mut grid: Grid = [[None; GRID_SIZE]; GRID_SIZE];
        grid[3][3] = Some(1025.0);
        assert_eq!(analysed(&grid).influence, Influence::Neutral);
    }

    #[test]
    fn pressure_trends() {
        let now = 2_000_000_000;
        let series = |delta: f64| {
            vec![
                (now - 4 * 3600, 1012.0),
                (now - 3 * 3600, 1012.0),
                (now - 2 * 3600, 1012.0),
                (now, 1012.0 + delta),
            ]
        };
        let (trend, delta) = trend_at(&series(1.2), now);
        assert_eq!(trend, Trend::Rising);
        assert!((delta.unwrap() - 1.2).abs() < 1e-9);
        let (trend, delta) = trend_at(&series(-1.2), now);
        assert_eq!(trend, Trend::Falling);
        assert!((delta.unwrap() + 1.2).abs() < 1e-9);
        let (trend, delta) = trend_at(&series(0.2), now);
        assert_eq!(trend, Trend::Steady);
        assert!((delta.unwrap() - 0.2).abs() < 1e-9);
        assert_eq!(trend_at(&[], now), (Trend::Unknown, None));
    }

    #[test]
    fn grid_points_are_distinct_and_centred() {
        let points = grid_points(52.52, 13.41);
        assert_eq!(points.len(), 49);
        assert!((points[24].0 - 52.52).abs() < 1e-9);
        assert!((points[24].1 - 13.41).abs() < 1e-9);
        assert_ne!(points[0], points[48]);
    }

    #[test]
    fn offsets_wrap_across_the_dateline() {
        let (lat, lon) = offset_km(0.0, 179.9, 300.0, 0.0);
        assert!(lat.abs() < 0.1);
        assert!((-180.0..0.0).contains(&lon));
    }
}
