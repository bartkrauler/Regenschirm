//! Hungarian Meteorological Service (HungaroMet) radar composites.
//!
//! Forecasts/history/current come from Open-Meteo; warnings via MeteoAlarm.
//! Radar is the pure-Rust path: a directory of small `.nc.zip` files holding
//! NetCDF-3 classic (`CDF\x01`) reflectivity grids, inflated with flate2
//! under a hard 4 MB cap and parsed without any C NetCDF/HDF5 dependency.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, HistoryHandler, RadarHandler, WeatherHandler};
use crate::api::{ApiResult, WeatherResponse};
use crate::provider::{
    ProviderId, cached_get_bytes, limit_radar_frames, map_ordered,
};
use crate::radar::{
    RadarFrameData, RadarFrames, RadarOverlayImage, WIDGET_FALLBACK_5MIN, WIDGET_RADAR_FRAMES,
    color_rgba_for,
};
use chrono::{DateTime, NaiveDateTime, Utc};
use std::io::Read as _;
use std::time::Duration as StdDuration;

const DIR_URL: &str = "https://odp.met.hu/weather/radar/composite/nc/refl2D_pscappi/";
const BODY_LIMIT: u64 = 2 * 1024 * 1024;
const TTL: StdDuration = StdDuration::from_secs(120);
/// Hard cap on the inflated NetCDF payload (the real grids are ~0.8 MB).
const MAX_INFLATED: u64 = 4 * 1024 * 1024;
const OVERLAY_MAX_DIM: u32 = 512;

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<crate::api::CurrentResponse> {
    crate::provider::open_meteo::current_weather(lat, lon)
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let mut resp = crate::provider::open_meteo::weather(lat, lon)?;
    resp.hourly_open_meteo = true;
    Ok(resp)
}

pub fn history_day(lat: f64, lon: f64, date: &str) -> ApiResult<Option<WeatherResponse>> {
    crate::provider::open_meteo::history_day(lat, lon, date)
}

// ---- ZIP inflate (single deflated entry) ----

/// Inflate the first entry of a ZIP archive, rejecting anything whose
/// decompressed size exceeds the 4 MB hard cap.
fn inflate_zip(bytes: &[u8]) -> ApiResult<Vec<u8>> {
    if bytes.len() < 30 || &bytes[..4] != b"PK\x03\x04" {
        return Err("HungaroMet radar: not a ZIP".to_string());
    }
    let u16le = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
    let u32le = |at: usize| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    let method = u16le(8);
    let name_len = u16le(26) as usize;
    let extra_len = u16le(28) as usize;
    let data_start = 30 + name_len + extra_len;
    if data_start > bytes.len() {
        return Err("HungaroMet radar: truncated ZIP header".to_string());
    }
    let name = String::from_utf8_lossy(&bytes[30..30 + name_len]);
    if !name.ends_with(".nc") {
        return Err("HungaroMet radar: ZIP entry is not NetCDF".to_string());
    }
    let mut out = Vec::new();
    if method == 0 {
        let stored = u32le(22) as usize;
        let end = data_start.checked_add(stored).filter(|e| *e <= bytes.len())
            .ok_or("HungaroMet radar: truncated ZIP entry")?;
        out.extend_from_slice(&bytes[data_start..end]);
        if out.len() as u64 > MAX_INFLATED {
            return Err("HungaroMet radar: inflated payload over 4 MB cap".to_string());
        }
        return Ok(out);
    }
    if method != 8 {
        return Err("HungaroMet radar: unsupported ZIP compression".to_string());
    }
    flate2::read::DeflateDecoder::new(&bytes[data_start..])
        .take(MAX_INFLATED + 1)
        .read_to_end(&mut out)
        .map_err(|e| format!("HungaroMet radar ZIP inflate: {e}"))?;
    if out.len() as u64 > MAX_INFLATED {
        return Err("HungaroMet radar: inflated payload over 4 MB cap".to_string());
    }
    Ok(out)
}

// ---- NetCDF-3 classic reader (only what these grids use) ----

struct NcGrid {
    width: usize,
    height: usize,
    la1: f64,
    lo1: f64,
    dx: f64,
    dy: f64,
    gmtime: String,
    /// Raw reflectivity bytes, row-major from La1 southward.
    raw: Vec<u8>,
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> ApiResult<&'a [u8]> {
        let end = self.pos.checked_add(n).ok_or("NetCDF offset overflow")?;
        let slice = self.data.get(self.pos..end).ok_or("NetCDF truncated")?;
        self.pos = end;
        Ok(slice)
    }
    fn i32(&mut self) -> ApiResult<i32> {
        Ok(i32::from_be_bytes(self.take(4)?.try_into().map_err(|_| "NetCDF int")?))
    }
    fn name(&mut self) -> ApiResult<String> {
        let len = usize::try_from(self.i32()?).map_err(|_| "NetCDF name length")?;
        if len > 1024 {
            return Err("NetCDF name too long".to_string());
        }
        let raw = self.take(len)?;
        let text = String::from_utf8_lossy(raw).into_owned();
        let pad = (4 - len % 4) % 4;
        self.take(pad)?;
        Ok(text)
    }
    /// Skip one attribute list (absent = tag 0, count 0).
    fn skip_attrs(&mut self) -> ApiResult<()> {
        let _tag = self.i32()?;
        let count = self.i32()?;
        if count < 0 || count > 4096 {
            return Err("NetCDF attribute count out of range".to_string());
        }
        for _ in 0..count {
            let _ = self.name()?;
            let typ = self.i32()?;
            let nelems = usize::try_from(self.i32()?).map_err(|_| "NetCDF attr size")?;
            if nelems > 1_000_000 {
                return Err("NetCDF attribute too large".to_string());
            }
            let size = match typ {
                1 | 2 => 1,
                3 => 2,
                4 | 5 => 4,
                6 => 8,
                _ => return Err("NetCDF attribute type unsupported".to_string()),
            };
            let total = nelems
                .checked_mul(size)
                .ok_or("NetCDF attribute overflow")?;
            self.take(total)?;
            self.take((4 - total % 4) % 4)?;
        }
        Ok(())
    }
}

struct NcVar {
    dims: Vec<usize>,
    dim_names: Vec<String>,
    typ: i32,
    begin: usize,
}

fn parse_nc3(data: &[u8]) -> ApiResult<NcGrid> {
    if data.len() < 8 || &data[..4] != b"CDF\x01" {
        return Err("HungaroMet radar: not NetCDF-3 classic".to_string());
    }
    let mut cur = Cursor { data, pos: 4 };
    let _numrecs = cur.i32()?;
    let dim_tag = cur.i32()?;
    let dim_count = cur.i32()?;
    if !(0..=64).contains(&dim_count) || (dim_tag == 0 && dim_count != 0) {
        return Err("NetCDF dimension list out of range".to_string());
    }
    let mut dims: Vec<(String, usize)> = Vec::new();
    for _ in 0..dim_count {
        let name = cur.name()?;
        let size = usize::try_from(cur.i32()?).map_err(|_| "NetCDF dim size")?;
        if size > 8192 {
            return Err("NetCDF dimension too large".to_string());
        }
        dims.push((name, size));
    }
    cur.skip_attrs()?; // global attributes
    let var_tag = cur.i32()?;
    let var_count = cur.i32()?;
    if !(0..=256).contains(&var_count) || (var_tag == 0 && var_count != 0) {
        return Err("NetCDF variable list out of range".to_string());
    }
    let mut vars: Vec<(String, NcVar)> = Vec::new();
    for _ in 0..var_count {
        let name = cur.name()?;
        let ndims = usize::try_from(cur.i32()?).map_err(|_| "NetCDF var dims")?;
        if ndims > 8 {
            return Err("NetCDF var dims too many".to_string());
        }
        let mut dim_names = Vec::new();
        let mut dim_sizes = Vec::new();
        for _ in 0..ndims {
            let id = usize::try_from(cur.i32()?).map_err(|_| "NetCDF dim id")?;
            let (dname, dsize) = dims.get(id).ok_or("NetCDF dim id out of range")?;
            dim_names.push(dname.clone());
            dim_sizes.push(*dsize);
        }
        cur.skip_attrs()?;
        let typ = cur.i32()?;
        let _vsize = cur.i32()?;
        let begin = usize::try_from(cur.i32()?).map_err(|_| "NetCDF begin")?;
        vars.push((name, NcVar { dims: dim_sizes, dim_names, typ, begin }));
    }
    let get = |want: &str| -> ApiResult<&NcVar> {
        vars.iter().find(|(n, _)| n == want).map(|(_, v)| v)
            .ok_or_else(|| format!("NetCDF missing variable {want}"))
    };
    let scalar_f32 = |var: &NcVar| -> ApiResult<f64> {
        if var.typ != 5 || !var.dims.is_empty() {
            return Err("NetCDF scalar is not a float".to_string());
        }
        let end = var.begin.checked_add(4).ok_or("NetCDF scalar overflow")?;
        let raw = data.get(var.begin..end).ok_or("NetCDF scalar truncated")?;
        Ok(f64::from(f32::from_be_bytes(raw.try_into().map_err(|_| "NetCDF float")?)))
    };
    let dx = scalar_f32(get("Dx")?)?;
    let dy = scalar_f32(get("Dy")?)?;
    let la1 = scalar_f32(get("La1")?)?;
    let lo1 = scalar_f32(get("Lo1")?)?;
    if !dx.is_finite() || !dy.is_finite() || dx <= 0.0 || dy <= 0.0 || !la1.is_finite() || !lo1.is_finite() {
        return Err("NetCDF grid coordinates out of range".to_string());
    }
    let gm = get("GMTime")?;
    let gm_len = gm.dims.first().copied().unwrap_or(0);
    let gm_end = gm.begin.checked_add(gm_len).ok_or("NetCDF GMTime overflow")?;
    let gmtime = String::from_utf8_lossy(
        data.get(gm.begin..gm_end).ok_or("NetCDF GMTime truncated")?,
    )
    .into_owned();
    let grid_var = get("refl2D_pscappi")?;
    let height =
        grid_var.dim_names.iter().position(|n| n == "maxLatPoints").map(|i| grid_var.dims[i])
            .ok_or("NetCDF lat dimension missing")?;
    let width =
        grid_var.dim_names.iter().position(|n| n == "maxLonPoints").map(|i| grid_var.dims[i])
            .ok_or("NetCDF lon dimension missing")?;
    if grid_var.typ != 1 || !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
        return Err("NetCDF grid dimensions out of range".to_string());
    }
    let (north, south, west, east) = overlay_bounds(la1, lo1, dx, dy, width, height);
    if !valid_overlay_bounds(north, south, west, east) {
        return Err("NetCDF grid bounds out of range".to_string());
    }
    let count = width.checked_mul(height).ok_or("NetCDF grid overflow")?;
    let raw = data
        .get(grid_var.begin..grid_var.begin.checked_add(count).ok_or("NetCDF grid overflow")?)
        .ok_or("NetCDF grid truncated")?
        .to_vec();
    Ok(NcGrid { width, height, la1, lo1, dx, dy, gmtime, raw })
}

/// dBZ from a raw byte: `dBZ = raw/2 - 32`, 0 (and sub-zero) dry, 255 nodata.
/// Marshall-Palmer `Z = 200 R^1.6` turns dBZ into mm/h, then the shared
/// palette value.
fn dbz_to_value(raw: u8) -> Option<i16> {
    if raw < 64 || raw == 255 {
        return None;
    }
    let dbz = f64::from(raw) / 2.0 - 32.0;
    if dbz <= 0.0 {
        return None;
    }
    let z = 10f64.powf(dbz / 10.0);
    let rain = (z / 200.0).powf(1.0 / 1.6);
    let value = (rain / 0.12).round().clamp(1.0, 300.0) as i16;
    (value > 0).then_some(value)
}

fn merc_y(lat: f64) -> f64 {
    let rad = lat.clamp(-85.05, 85.05).to_radians();
    (rad.tan() + 1.0 / rad.cos()).ln()
}

/// WGS84 bounds of a grid whose first cell centre is `(la1, lo1)` and whose
/// rows/columns run south/east by `(dy, dx)` degrees.
fn overlay_bounds(
    la1: f64,
    lo1: f64,
    dx: f64,
    dy: f64,
    width: usize,
    height: usize,
) -> (f64, f64, f64, f64) {
    let north = la1 + dy / 2.0;
    let south = la1 - (height as f64 - 0.5) * dy;
    let west = lo1 - dx / 2.0;
    let east = lo1 + (width as f64 - 0.5) * dx;
    (north, south, west, east)
}

fn valid_overlay_bounds(north: f64, south: f64, west: f64, east: f64) -> bool {
    south < north
        && (-85.05..=85.05).contains(&north)
        && (-85.05..=85.05).contains(&south)
        && east > west
        && (-180.0..=180.0).contains(&west)
        && (-180.0..=180.0).contains(&east)
}

/// Resample the WGS84 grid directly onto a Web-Mercator overlay capped at
/// `OVERLAY_MAX_DIM`: columns are linear in both projections, rows need the
/// Mercator inverse.
fn grid_to_overlay(grid: &NcGrid) -> RadarOverlayImage {
    let (north, south, west, east) =
        overlay_bounds(grid.la1, grid.lo1, grid.dx, grid.dy, grid.width, grid.height);
    let max_dim = grid.width.max(grid.height);
    let (width, height) = if max_dim > OVERLAY_MAX_DIM as usize {
        let scale = f64::from(OVERLAY_MAX_DIM) / max_dim as f64;
        (
            ((grid.width as f64 * scale).round() as u32).max(1),
            ((grid.height as f64 * scale).round() as u32).max(1),
        )
    } else {
        (grid.width as u32, grid.height as u32)
    };
    let (y_north, y_south) = (merc_y(north), merc_y(south));
    let out_w = width as usize;
    let out_h = height as usize;
    let mut rgba = vec![0u8; out_w * out_h * 4];
    for row in 0..out_h {
        // Mercator y at this output row's centre, back to latitude, then to
        // the nearest source row.
        let frac = (row as f64 + 0.5) / out_h as f64;
        let y = y_north + (y_south - y_north) * frac;
        let lat = (y.exp()).atan().to_degrees() * 2.0 - 90.0;
        let src_row = (((grid.la1 - lat) / grid.dy).round() as i64)
            .clamp(0, grid.height as i64 - 1) as usize;
        for col in 0..out_w {
            let src_col = (((col as f64 + 0.5) / out_w as f64) * grid.width as f64) as usize;
            let src_col = src_col.min(grid.width - 1);
            let raw = grid.raw[src_row * grid.width + src_col];
            if let Some(v) = dbz_to_value(raw) {
                let di = (row * out_w + col) * 4;
                rgba[di..di + 4].copy_from_slice(&color_rgba_for(v));
            }
        }
    }
    RadarOverlayImage {
        width,
        height,
        north,
        south,
        west,
        east,
        rgba,
    }
}

/// Validate + parse one listing filename, returning its UTC stamp.
fn file_time(name: &str) -> Option<DateTime<Utc>> {
    let stem = name.strip_suffix(".nc.zip")?;
    let stamp = stem.strip_prefix("radar_composite-refl2D_pscappi-")?;
    let naive = NaiveDateTime::parse_from_str(stamp, "%Y%m%d_%H%M").ok()?;
    // Reject impossible fields the parser already guards (month 13 etc. fail
    // above); the stamp must round-trip to the same digits.
    if stamp.len() != 13 || !stamp.as_bytes()[8].eq(&b'_') {
        return None;
    }
    Some(DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc))
}

fn gmtime_to_utc(text: &str) -> Option<DateTime<Utc>> {
    let digits: String = text.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 12 {
        return None;
    }
    let naive = NaiveDateTime::parse_from_str(&digits[..12], "%Y%m%d%H%M").ok()?;
    Some(DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc))
}

/// Newest-first validated filenames from a directory listing.
fn parse_listing(html: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for part in html.split("href=\"") {
        let Some(end) = part.find('"') else { continue };
        let name = &part[..end];
        if file_time(name).is_some() {
            names.push(name.to_string());
        }
    }
    names.sort();
    names.dedup();
    names.reverse();
    names
}

pub fn radar_frames(lat: f64, lon: f64, coverage: &str) -> ApiResult<RadarFrames> {
    radar_frames_limited(lat, lon, coverage, Utc::now(), None)
}

pub(crate) fn widget_radar_frames(
    lat: f64,
    lon: f64,
    coverage: &str,
    now: DateTime<Utc>,
) -> ApiResult<RadarFrames> {
    radar_frames_limited(lat, lon, coverage, now, Some(WIDGET_RADAR_FRAMES))
}

fn radar_frames_limited(
    lat: f64,
    lon: f64,
    _coverage: &str,
    now: DateTime<Utc>,
    max_frames: Option<usize>,
) -> ApiResult<RadarFrames> {
    let bytes = cached_get_bytes(DIR_URL, &[], BODY_LIMIT, TTL)?;
    let html = String::from_utf8_lossy(&bytes);
    let mut names = parse_listing(&html);
    names.truncate(24);
    if names.is_empty() {
        return Err("HungaroMet radar listing had no usable files".to_string());
    }
    // Listings are newest-first; frame selection expects oldest-first.
    names.reverse();
    if max_frames.is_some() {
        let timestamps: Vec<String> = names.iter()
            .map(|name| {
                file_time(name)
                    .map(|time| crate::provider::to_local_rfc3339(
                        &time.to_rfc3339(), ProviderId::HungaroMet, lat, lon,
                    ))
                    .unwrap_or_default()
            })
            .collect();
        names = limit_radar_frames(names, &timestamps, now, max_frames, WIDGET_FALLBACK_5MIN);
    }
    let jobs: Vec<String> = names;
    let fetched_options: Vec<Option<(DateTime<Utc>, RadarOverlayImage)>> =
        map_ordered(&jobs, 4, |name| {
            let url = format!("{DIR_URL}{name}");
            let zip = cached_get_bytes(&url, &[], BODY_LIMIT, TTL).ok()?;
            let nc = inflate_zip(&zip).ok()?;
            let grid = parse_nc3(&nc).ok()?;
            let time = gmtime_to_utc(&grid.gmtime).or_else(|| file_time(name))?;
            Some((time, grid_to_overlay(&grid)))
        });
    let mut fetched: Vec<(DateTime<Utc>, RadarOverlayImage)> =
        fetched_options.into_iter().flatten().collect();
    // Sort by UTC instant: local RFC3339 strings break lexical order across DST fall-back.
    fetched.sort_by_key(|(time, _)| *time);
    let frames: Vec<(String, RadarFrameData)> = fetched
        .into_iter()
        .map(|(time, img)| {
            (
                crate::provider::to_local_rfc3339(
                    &time.to_rfc3339(),
                    crate::provider::ProviderId::HungaroMet,
                    lat,
                    lon,
                ),
                RadarFrameData::Overlay(img),
            )
        })
        .collect();
    if frames.is_empty() {
        return Err("HungaroMet radar frames unavailable".to_string());
    }
    Ok(RadarFrames { frames, has_forecast: false, quota: None })
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["HU"],
    tz: TzRule::EuDst(60),
    base_credits: &[(
        "Hungarian Meteorological Service (HungaroMet) (CC BY 4.0)",
        "https://odp.met.hu",
    )],
    forecast_days: 10,
    current: CurrentHandler::OpenMeteoByDesign,
    weather: WeatherHandler::OpenMeteoHourlyByDesign(super::hungaromet::weather),
    history: HistoryHandler::OpenMeteoByDesign(super::hungaromet::history_day),
    alerts: AlertsHandler::MeteoAlarm,
    radar: RadarHandler::Coverage {
        frames: super::hungaromet::radar_frames,
        widget: super::hungaromet::widget_radar_frames,
    },
    ..ProviderSpec::new(
        super::ProviderId::HungaroMet,
        "hungaromet",
        "Hungarian Meteorological Service (HungaroMet)",
    )
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip_inflate_is_capped_and_rejects_non_zips() {
        let zip = include_bytes!("../../../../tests/fixtures/hungaromet_mini.nc.zip");
        let nc = inflate_zip(zip).expect("mini zip inflates");
        assert_eq!(&nc[..4], b"CDF\x01");
        assert!(inflate_zip(b"not a zip").is_err());
        // A deflated payload just over the cap must be rejected, not read.
        let big_payload = vec![9u8; (MAX_INFLATED as usize) + 1024];
        let mut buf = Vec::new();
        {
            use std::io::Write as _;
            let mut enc = flate2::write::DeflateEncoder::new(&mut buf, flate2::Compression::fast());
            enc.write_all(&big_payload).unwrap();
            enc.finish().unwrap();
        }
        let mut forged = Vec::new();
        forged.extend_from_slice(b"PK\x03\x04");
        forged.extend_from_slice(&0u16.to_le_bytes()); // version
        forged.extend_from_slice(&0u16.to_le_bytes()); // flags
        forged.extend_from_slice(&8u16.to_le_bytes()); // method deflate
        forged.extend_from_slice(&[0u8; 12]); // time/date/crc/sizes(unk)
        let name = b"radar_composite-refl2D_pscappi-20261221_1115.nc";
        forged.extend_from_slice(&(name.len() as u16).to_le_bytes());
        forged.extend_from_slice(&0u16.to_le_bytes()); // extra
        forged.extend_from_slice(name);
        forged.extend_from_slice(&buf);
        assert!(inflate_zip(&forged).is_err(), "over-cap payload rejected");
    }

    #[test]
    fn mini_netcdf3_parses_vars_and_values() {
        let zip = include_bytes!("../../../../tests/fixtures/hungaromet_mini.nc.zip");
        let nc = inflate_zip(zip).unwrap();
        let grid = parse_nc3(&nc).unwrap();
        assert_eq!((grid.width, grid.height), (3, 2));
        assert_eq!(grid.la1, 47.0);
        assert_eq!(grid.lo1, 19.0);
        assert!((grid.dx - 0.05).abs() < 1e-6);
        assert!((grid.dy - 0.05).abs() < 1e-6);
        assert_eq!(grid.gmtime, "202612211115");
        // Transparency: 0 dry, 255 nodata, sub-zero dBZ dry.
        assert_eq!(dbz_to_value(0), None);
        assert_eq!(dbz_to_value(255), None);
        assert_eq!(dbz_to_value(63), None);
        // dBZ 16 -> ~0.37 mm/h -> palette value 3; dBZ 28 -> ~2 mm/h -> 17.
        assert_eq!(dbz_to_value(96), Some(3));
        assert_eq!(dbz_to_value(120), Some(17));
        let img = grid_to_overlay(&grid);
        assert_eq!((img.width, img.height), (3, 2));
        let px = |x: usize, y: usize| {
            let i = (y * 3 + x) * 4;
            img.rgba[i..i + 4].to_vec()
        };
        assert_eq!(px(0, 0), vec![0, 0, 0, 0]);
        assert_eq!(px(1, 0), color_rgba_for(3).to_vec());
        assert_eq!(px(2, 0), color_rgba_for(17).to_vec());
        assert_eq!(px(0, 1), vec![0, 0, 0, 0], "255 nodata transparent");
        assert!(img.north > grid.la1 && img.south < grid.la1);
        assert!(img.west < grid.lo1 && img.east > grid.lo1);
        assert_eq!(gmtime_to_utc(&grid.gmtime).unwrap().format("%Y-%m-%d %H:%M").to_string(), "2026-12-21 11:15");
    }

    #[test]
    fn large_grids_downscale_to_512_and_reject_bad_bounds() {
        assert!(valid_overlay_bounds(46.0, 45.0, 19.0, 20.0));
        assert!(!valid_overlay_bounds(90.0, 45.0, 19.0, 20.0));
        assert!(!valid_overlay_bounds(46.0, 85.06, 19.0, 20.0));
        assert!(!valid_overlay_bounds(46.0, 45.0, 179.9, 180.1));
        assert!(!valid_overlay_bounds(46.0, 45.0, 20.0, 19.0));
        let grid = NcGrid {
            width: 800,
            height: 600,
            la1: 46.0,
            lo1: 19.0,
            dx: 0.01,
            dy: 0.01,
            gmtime: String::new(),
            raw: vec![0; 800 * 600],
        };
        let (north, south, west, east) = overlay_bounds(
            grid.la1, grid.lo1, grid.dx, grid.dy, grid.width, grid.height,
        );
        let img = grid_to_overlay(&grid);
        assert_eq!((img.width, img.height), (512, 384));
        assert_eq!((img.north, img.south, img.west, img.east), (north, south, west, east));
    }

    #[test]
    fn rejects_hdf5_and_bad_listings() {
        assert!(parse_nc3(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]).is_err());
        assert!(parse_nc3(b"CDF\x02\x00\x00\x00\x00").is_err(), "64-bit offsets rejected");
        let html = include_str!("../../../../tests/fixtures/hungaromet_dir.html");
        let names = parse_listing(html);
        assert!(!names.is_empty());
        assert!(names.windows(2).all(|w| w[0] > w[1]), "newest first");
        assert!(names.iter().all(|n| file_time(n).is_some()));
        assert!(file_time("radar_composite-refl2D_pscappi-20261301_1115.nc.zip").is_none(), "month 13");
        assert!(file_time("../evil.nc.zip").is_none());
        // Zero Dx in a NetCDF file must be rejected instead of producing NaN bounds.
        let mut zero_dx = inflate_zip(include_bytes!("../../../../tests/fixtures/hungaromet_mini.nc.zip")).unwrap();
        zero_dx[308..312].copy_from_slice(&0.0f32.to_be_bytes());
        assert!(parse_nc3(&zero_dx).is_err(), "zero Dx rejected");
    }

    #[test]
    #[ignore = "network: live HungaroMet, Open-Meteo and MeteoAlarm"]
    fn live_hungaromet_radar_and_open_meteo() {
        let _ = current_weather(47.4979, 19.0402).expect("live current");
        let forecast = weather(47.4979, 19.0402).expect("live forecast");
        assert!(forecast.hourly_open_meteo && !forecast.weather.is_empty());
        let frames = radar_frames(47.4979, 19.0402, "150km").expect("live radar");
        assert!(!frames.is_empty());
        let _ = crate::provider::alerts(47.4979, 19.0402, "Europe/Budapest").expect("live alerts");
    }
}