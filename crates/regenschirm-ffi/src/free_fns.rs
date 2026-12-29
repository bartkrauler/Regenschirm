//! Free exported functions operating on settings snapshots and saved places.
//!
//! Settings mutations live here rather than on `RegenschirmClient` so Android UI
//! state (`SettingsRepository`) can hold immutable `FfiAppSettings` copies and
//! delegate tile/pollen mutations to core without keeping a client alive.

use crate::settings::FfiAppSettings;
use crate::types::{FfiGeoBounds, FfiTimelineSlot};
use chrono::{DateTime, Utc};
use regenschirm_core::location::{self, SavedLocation};
use regenschirm_core::map_layers::{self, TimelineSlot};
use regenschirm_core::pollen::PollenKind;
use regenschirm_core::settings::AppSettings;
use regenschirm_core::stations;

/// Toggle whether `key` is hidden; hiding a tile also unpins it (core rule).
#[uniffi::export]
pub fn toggle_tile_visibility(settings: FfiAppSettings, key: String) -> FfiAppSettings {
    let mut s: AppSettings = settings.into();
    s.toggle_tile_visibility(&key);
    (&s).into()
}

#[uniffi::export]
pub fn toggle_tile_pin(settings: FfiAppSettings, key: String) -> FfiAppSettings {
    let mut s: AppSettings = settings.into();
    s.toggle_tile_pin(&key);
    (&s).into()
}

/// Unknown pollen keys are ignored; core keeps the filter in canonical order.
#[uniffi::export]
pub fn toggle_pollen_filter(settings: FfiAppSettings, kind_key: String) -> FfiAppSettings {
    let mut s: AppSettings = settings.into();
    if let Some(kind) = PollenKind::from_key(&kind_key) {
        s.toggle_pollen_filter(kind);
    }
    (&s).into()
}

#[uniffi::export]
pub fn reset_tiles(settings: FfiAppSettings) -> FfiAppSettings {
    let mut s: AppSettings = settings.into();
    s.reset_tiles();
    (&s).into()
}

#[uniffi::export]
pub fn default_settings() -> FfiAppSettings {
    (&AppSettings::default()).into()
}

/// Format a stored place for display (used by the Android settings/search UI
/// and saved places).
#[uniffi::export]
pub fn format_place_name(raw: String, show_state: bool, show_country: bool) -> String {
    location::format_place(&raw, None, None, show_state, show_country)
}

/// Returns the updated saved-places JSON; core deduplicates and inserts the
/// newest place first.
#[uniffi::export]
pub fn add_saved_place(saved_json: String, name: String, lat: f64, lon: f64) -> String {
    let mut list = location::parse_saved(&saved_json);
    location::add_saved(&mut list, SavedLocation { name, lat, lon, alert_filter: None });
    location::serialize_saved(&list)
}

/// Removes by coordinate match (~1 km tolerance in core); the name is unused.
#[uniffi::export]
pub fn remove_saved_place(saved_json: String, lat: f64, lon: f64) -> String {
    let mut list = location::parse_saved(&saved_json);
    location::remove_saved(&mut list, &SavedLocation { name: String::new(), lat, lon, alert_filter: None });
    location::serialize_saved(&list)
}

/// Update one warning-category override for a saved place; `None` restores the
/// global minimum severity.
#[uniffi::export]
pub fn set_saved_alert_filter(
    saved_json: String,
    lat: f64,
    lon: f64,
    category_key: String,
    min_severity: Option<String>,
) -> String {
    let mut list = location::parse_saved(&saved_json);
    location::set_saved_alert_filter(&mut list, lat, lon, &category_key, min_severity.as_deref());
    location::serialize_saved(&list)
}

fn utc_from_epoch_secs(epoch_secs: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(epoch_secs, 0).unwrap_or(DateTime::UNIX_EPOCH)
}

fn timeline_slot_from_ffi(slot: FfiTimelineSlot) -> TimelineSlot {
    TimelineSlot { timestamp: slot.timestamp, is_model: slot.is_model }
}

fn timeline_slot_to_ffi(slot: TimelineSlot) -> FfiTimelineSlot {
    FfiTimelineSlot { timestamp: slot.timestamp, is_model: slot.is_model }
}

#[uniffi::export]
pub fn merge_timeline_slots(
    radar_frames: Vec<String>,
    model_slots: Vec<FfiTimelineSlot>,
) -> Vec<FfiTimelineSlot> {
    let model_slots: Vec<TimelineSlot> = model_slots
        .into_iter()
        .map(timeline_slot_from_ffi)
        .collect();
    map_layers::merge_timeline_slots(&radar_frames, &model_slots)
        .into_iter()
        .map(timeline_slot_to_ffi)
        .collect()
}

#[uniffi::export]
pub fn resolve_timeline_index(
    slots: Vec<FfiTimelineSlot>,
    selected_timestamp: Option<String>,
    jump_to_first_model: bool,
    prefer_model: Option<bool>,
    now_epoch_secs: i64,
) -> u32 {
    let slots: Vec<TimelineSlot> = slots.into_iter().map(timeline_slot_from_ffi).collect();
    map_layers::resolve_timeline_index(
        &slots,
        selected_timestamp.as_deref(),
        jump_to_first_model,
        prefer_model,
        utc_from_epoch_secs(now_epoch_secs),
    )
    .map(|index| index as u32)
    .unwrap_or(0)
}

#[uniffi::export]
pub fn now_frame_index(timestamps: Vec<String>, now_epoch_secs: i64) -> u32 {
    map_layers::now_frame_index(&timestamps, utc_from_epoch_secs(now_epoch_secs))
        .map(|index| index as u32)
        .unwrap_or(0)
}

#[uniffi::export]
pub fn station_viewport_bounds(
    lats: Vec<f64>,
    lons: Vec<f64>,
    centre_lon: f64,
    pad: f64,
) -> Option<FfiGeoBounds> {
    if lats.len() != lons.len()
        || lats.iter().chain(lons.iter()).any(|value| !value.is_finite())
    {
        return None;
    }
    let points: Vec<(f64, f64)> = lats.into_iter().zip(lons).collect();
    stations::viewport_bounds_from_points(&points, centre_lon, pad).map(|bounds| FfiGeoBounds {
        north: bounds.north,
        south: bounds.south,
        west: bounds.west,
        east: bounds.east,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(timestamp: &str, is_model: bool) -> FfiTimelineSlot {
        FfiTimelineSlot { timestamp: timestamp.into(), is_model }
    }

    fn epoch(timestamp: &str) -> i64 {
        regenschirm_core::api::parse_ts(timestamp).unwrap().timestamp()
    }

    #[test]
    fn merge_and_resolve_timeline_free_fns_delegate_to_core() {
        let merged = merge_timeline_slots(
            vec!["2026-01-01T12:00:00Z".into(), "2026-01-01T11:00:00Z".into()],
            vec![
                slot("2026-01-01T11:30:00Z", true),
                slot("2026-01-01T13:00:00Z", true),
                slot("2026-01-01T13:00:00Z", true),
            ],
        );
        let got: Vec<_> = merged
            .iter()
            .map(|slot| (slot.timestamp.as_str(), slot.is_model))
            .collect();
        assert_eq!(
            got,
            vec![
                ("2026-01-01T11:00:00Z", false),
                ("2026-01-01T12:00:00Z", false),
                ("2026-01-01T13:00:00Z", true),
            ],
        );

        let now = epoch("2026-01-01T12:05:00Z");
        assert_eq!(resolve_timeline_index(vec![], None, false, None, now), 0);
        assert_eq!(resolve_timeline_index(merged.clone(), None, false, None, now), 1);
        assert_eq!(resolve_timeline_index(merged.clone(), None, true, None, now), 2);
        assert_eq!(
            resolve_timeline_index(
                merged.clone(),
                Some("2026-01-01T10:00:00Z".into()),
                false,
                Some(true),
                now,
            ),
            2,
        );
        assert_eq!(
            resolve_timeline_index(
                merged,
                Some("not-a-time".into()),
                false,
                None,
                now,
            ),
            1,
        );
    }

    #[test]
    fn now_frame_index_free_fn_handles_empty_ties_and_garbage() {
        let now = epoch("2026-01-01T14:04:00Z");
        assert_eq!(now_frame_index(vec![], now), 0);
        let frames = vec!["2026-01-01T14:00:00Z".into(), "2026-01-01T14:05:00Z".into()];
        assert_eq!(now_frame_index(frames.clone(), now), 1);
        assert_eq!(now_frame_index(frames, epoch("2026-01-01T14:02:30Z")), 0);
        assert_eq!(now_frame_index(vec!["not a timestamp".into()], now), 0);
    }

    #[test]
    fn station_viewport_bounds_free_fn_matches_android_contract() {
        let wrapped = station_viewport_bounds(
            vec![10.0, 20.0, 10.0, 20.0],
            vec![170.0, 175.0, -175.0, -170.0],
            177.5,
            0.05,
        )
        .unwrap();
        assert!(wrapped.west > wrapped.east);
        assert!((wrapped.west - 169.95).abs() < 1e-9);
        assert!((wrapped.east + 169.95).abs() < 1e-9);
        assert!((wrapped.north - 20.05).abs() < 1e-9);
        assert!((wrapped.south - 9.95).abs() < 1e-9);

        let world = station_viewport_bounds(
            vec![-80.0, 80.0, -80.0, 80.0],
            vec![-180.0, 180.0, -180.0, 180.0],
            0.0,
            0.05,
        )
        .unwrap();
        assert_eq!((world.west, world.east), (-180.0, 180.0));

        assert!(station_viewport_bounds(vec![10.0], vec![10.0, 20.0], 0.0, 0.05).is_none());
        assert!(station_viewport_bounds(vec![f64::NAN], vec![10.0], 0.0, 0.05).is_none());
        assert!(station_viewport_bounds(vec![10.0], vec![f64::INFINITY], 0.0, 0.05).is_none());
        assert!(station_viewport_bounds(vec![], vec![], 0.0, 0.05).is_none());
        assert!(station_viewport_bounds(vec![10.0], vec![20.0], f64::NAN, 0.05).is_none());
        assert!(station_viewport_bounds(vec![10.0], vec![20.0], 0.0, -1.0).is_none());
    }
}
