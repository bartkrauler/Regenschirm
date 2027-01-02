//! Offline invariant tests for the FFI client boundary. No network calls.

use crate::{FfiAppSettings, RegenschirmClient};
use chrono::{Duration, FixedOffset, TimeZone, Utc};
use regenschirm_core::api::{CurrentResponse, CurrentWeather, WeatherRecord, WeatherResponse};
use regenschirm_core::cache::{weather_key, Cache};
use regenschirm_core::i18n::{Lang, tr_lang};
use regenschirm_core::settings::AppSettings;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-ffi-invariants-{}-{}-{tag}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed),
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp cache dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn future_timestamp_hours(offset_hours: i64) -> String {
    let tz = FixedOffset::east_opt(3600).expect("UTC+1");
    (Utc::now() + Duration::hours(offset_hours))
        .with_timezone(&tz)
        .to_rfc3339()
}

fn save_weather(cache: &Cache, lat: f64, lon: f64, record: WeatherRecord) {
    let response = WeatherResponse {
        weather: vec![record],
        fallback: false,
        days4_10_open_meteo: false,
        daily: Vec::new(),
        hourly_open_meteo: false,
        confidence: Vec::new(),
        confidence_open_meteo: false,
    };
    // Default settings use horizon_extend=true and confidence_band=false.
    cache.save(&weather_key(true, false), lat, lon, &response);
}

#[test]
fn snapshot_before_location_is_empty_and_coherent() {
    let _guard = crate::tests::lock();
    let dir = TempDir::new("empty");
    let client = RegenschirmClient::new(dir.path().to_string_lossy().into_owned());

    let snap = client.snapshot();
    assert_eq!(snap.place, "");
    assert!(snap.alerts.is_empty());
    assert!(snap.external_advisories.is_empty());
    assert!(snap.hourly.is_empty());
    assert!(snap.daily.is_empty());
    assert!(snap.tiles.is_empty());
    assert!(snap.pinned.is_empty());
    assert!(snap.sources.is_empty());
    assert!(snap.alerts_note.is_none());
    assert!(snap.radar_quota_note.is_none());
    assert!(snap.briefing.is_none());
    assert!(!snap.outlook_extended);
    assert!(!snap.capabilities.avalanche);
    assert!(snap.precip_chart.points.is_empty());
    assert!(snap.precip_chart.probabilities.is_empty());
    assert!(snap.precip_chart.columns.is_finite() && snap.precip_chart.columns > 0.0);
    assert!(snap.precip_chart.now_x.is_finite());
    assert!(snap.capabilities.forecast_days > 0);
}

#[test]
fn link_only_avalanche_snapshot_is_neutral_and_links_directly() {
    let _guard = crate::tests::lock();
    let dir = TempDir::new("avalanche-link");
    let client = RegenschirmClient::new(dir.path().to_string_lossy().into_owned());
    client.set_location(47.4917, 11.0955, "Garmisch".into(), false, "Europe/Berlin".into());
    client.with_state(|s| {
        s.avalanche = Some(Some(
            regenschirm_core::avalanche::AvalancheReport::LinkOnly {
                service_name: "LfU Bayern".into(),
                url: regenschirm_core::external_advisories::LFU_BAVARIA_URL.into(),
            },
        ));
    });
    let winter = Utc.with_ymd_and_hms(2026, 2, 15, 12, 0, 0).single().unwrap();
    let snap = client.snapshot_at(winter);
    assert!(snap.capabilities.avalanche);
    let tile = snap.tiles.iter().find(|t| t.kind == crate::FfiMetricKind::Avalanche)
        .expect("avalanche link tile");
    assert_eq!(tile.value, "LfU Bayern ↗");
    assert!(tile.link_url.as_deref().is_some_and(|url| url.starts_with("https://")));
    assert!(tile.tone_hex.is_none());
    assert!(tile.scale_steps.is_none());
    let summer = Utc.with_ymd_and_hms(2026, 7, 15, 12, 0, 0).single().unwrap();
    let summer_snap = client.snapshot_at(summer);
    assert!(
        !summer_snap.tiles.iter().any(|t| t.kind == crate::FfiMetricKind::Avalanche),
        "stale link-only advisory must not outlive the winter season"
    );
}

#[test]
fn set_location_accepts_valid_and_edge_coordinates() {
    let _guard = crate::tests::lock();
    let dir = TempDir::new("coordinates");
    let client = RegenschirmClient::new(dir.path().to_string_lossy().into_owned());

    for (lat, lon, place, tz) in [
        (52.52, 13.405, "Berlin", "Europe/Berlin"),
        (0.0, 0.0, "Null Island", "Etc/UTC"),
        (78.223, 15.646, "Longyearbyen", "Arctic/Longyearbyen"),
        (90.0, 0.0, "North Pole", "Etc/UTC"),
    ] {
        let snap = client.set_location(lat, lon, place.into(), false, tz.into());
        assert_eq!(snap.place, place);
        assert!(snap.capabilities.forecast_days > 0);
        assert!(snap.hourly.is_empty(), "fresh cache has no forecast");
        assert!(snap.alerts.is_empty());
        assert!(snap.precip_chart.points.is_empty());
        assert!(snap.precip_chart.columns.is_finite() && snap.precip_chart.columns > 0.0);

        let again = client.snapshot();
        assert_eq!(again.place, place);
        assert_eq!(again.capabilities.forecast_days, snap.capabilities.forecast_days);
        assert_eq!(again.sources.len(), snap.sources.len());
    }
}

#[test]
fn cached_single_hour_weather_renders_and_preserves_fields() {
    let _guard = crate::tests::lock();
    let dir = TempDir::new("single-hour");
    let cache = Cache::new(dir.path().to_path_buf());
    let (lat, lon) = (52.52, 13.405);
    let timestamp = future_timestamp_hours(1);
    save_weather(
        &cache,
        lat,
        lon,
        WeatherRecord {
            timestamp: timestamp.clone(),
            temperature: Some(7.5),
            precipitation: Some(0.4),
            precipitation_probability: Some(65.0),
            relative_humidity: Some(80.0),
            condition: Some("rain".into()),
            icon: Some("rain".into()),
            solar: Some(0.2),
            sunshine: Some(12.0),
            wind_speed: Some(18.0),
            wind_direction: Some(270.0),
            wind_gust_speed: Some(32.0),
        },
    );

    let client = RegenschirmClient::new(dir.path().to_string_lossy().into_owned());
    let snap = client.set_location(lat, lon, "Berlin".into(), false, "Europe/Berlin".into());

    assert_eq!(snap.place, "Berlin");
    assert_eq!(snap.hourly.len(), 1, "single cached forecast hour");
    let hour = &snap.hourly[0];
    assert_eq!(hour.timestamp, timestamp);
    assert_eq!(hour.temp_c, Some(7.5));
    assert_eq!(hour.precip_prob, Some(65.0));
    assert_eq!(hour.humidity, Some(80.0));
    assert_eq!(hour.wind_kmh, Some(18.0));
    assert_eq!(hour.wind_dir, Some(270.0));
    assert_eq!(hour.gust_kmh, Some(32.0));
    assert_eq!(hour.icon.as_deref(), Some("rain"));
    assert!(
        hour.summary.contains("7.5") || hour.summary.contains("7,5"),
        "{}",
        hour.summary
    );

    assert_eq!(snap.precip_chart.points.len(), 1);
    assert_eq!(snap.precip_chart.points[0].mm_per_hour, 0.4);
    assert!(!snap.precip_chart.has_high_res);
    assert_eq!(snap.daily.len(), 1);
    assert_eq!(snap.daily[0].tmin, Some(7.5));
    assert_eq!(snap.daily[0].tmax, Some(7.5));
    assert_eq!(snap.today_min, Some(7.5));
    assert_eq!(snap.today_max, Some(7.5));
    assert!(snap.sources.iter().any(|source| source.name.contains("DWD")));
}

#[test]
fn cached_edge_numeric_values_render_without_panicking() {
    let _guard = crate::tests::lock();
    let dir = TempDir::new("edge-values");
    let cache = Cache::new(dir.path().to_path_buf());
    let (lat, lon) = (59.33, 18.07);
    let timestamp = future_timestamp_hours(1);
    save_weather(
        &cache,
        lat,
        lon,
        WeatherRecord {
            timestamp: timestamp.clone(),
            temperature: Some(-273.15),
            precipitation: Some(1.0e6),
            precipitation_probability: Some(150.0),
            relative_humidity: Some(1000.0),
            condition: Some("snow".into()),
            icon: Some("snow".into()),
            solar: Some(1.0e9),
            sunshine: Some(1440.0),
            wind_speed: Some(500.0),
            wind_direction: Some(720.0),
            wind_gust_speed: Some(900.0),
        },
    );

    let client = RegenschirmClient::new(dir.path().to_string_lossy().into_owned());
    let snap = client.set_location(lat, lon, "Stockholm".into(), false, "Europe/Berlin".into());

    assert_eq!(snap.place, "Stockholm");
    assert_eq!(snap.hourly.len(), 1);
    let hour = &snap.hourly[0];
    assert_eq!(hour.timestamp, timestamp);
    assert_eq!(hour.temp_c, Some(-273.15));
    assert_eq!(hour.precip_prob, Some(150.0));
    assert_eq!(hour.humidity, Some(1000.0));
    assert_eq!(hour.wind_kmh, Some(500.0));
    assert_eq!(hour.gust_kmh, Some(900.0));
    assert!(!hour.summary.is_empty());

    assert_eq!(snap.precip_chart.points.len(), 1);
    assert_eq!(snap.precip_chart.points[0].mm_per_hour, 1.0e6);
    assert!(snap.precip_chart.columns.is_finite() && snap.precip_chart.columns > 0.0);
    assert!(snap.precip_chart.ticks.iter().all(|tick| tick.y.is_finite()));
    assert!(!snap.sources.is_empty());
}

#[test]
fn concurrent_clients_keep_their_own_language() {
    let _guard = crate::tests::lock();
    let global = regenschirm_core::i18n::lang();
    let dir = TempDir::new("languages");
    let cache = Cache::new(dir.path().to_path_buf());
    let (lat, lon) = (52.52, 13.405);
    cache.save(
        "current",
        lat,
        lon,
        &CurrentResponse {
            weather: CurrentWeather {
                timestamp: Utc::now().to_rfc3339(),
                source_id: None,
                icon: Some("cloudy".into()),
                condition: Some("cloudy".into()),
                temperature: Some(10.0),
                dew_point: None,
                relative_humidity: Some(50.0),
                pressure_msl: None,
                visibility: None,
                cloud_cover: None,
                precipitation_60: None,
                sunshine_60: None,
                solar_60: None,
                wind_speed_10: None,
                wind_direction_10: None,
                wind_gust_speed_10: None,
            },
            sources: Vec::new(),
            fallback: false,
        },
    );
    let settings = FfiAppSettings::from(&AppSettings::default());
    let make_client = |language: &str| {
        let client = RegenschirmClient::new(dir.path().to_string_lossy().into_owned());
        client.update_settings(settings.clone(), language.to_string(), false);
        client.set_location(lat, lon, "Berlin".into(), false, "Europe/Berlin".into());
        client
    };
    let de = Arc::new(make_client("de"));
    let fr = Arc::new(make_client("fr"));
    let barrier = Arc::new(Barrier::new(2));
    let de_thread = {
        let client = de.clone();
        let barrier = barrier.clone();
        let settings = settings.clone();
        std::thread::spawn(move || {
            for _ in 0..100 {
                barrier.wait();
                assert_eq!(
                    client.tr("Cloud cover".into()),
                    tr_lang(Lang::De, "Cloud cover")
                );
                assert!(client.list_map_layers().iter().any(|l| {
                    l.title == tr_lang(Lang::De, "Temperature (ICON)")
                }));
                let snap = client.snapshot();
                assert!(snap.tiles.iter().any(|tile| {
                    tile.kind == crate::FfiMetricKind::Humidity
                        && tile.title == tr_lang(Lang::De, "Humidity")
                }));
                let result = client.check_saved_place_notifications(
                    "Europe/Berlin".into(),
                    settings.clone(),
                    "de".into(),
                    false,
                );
                assert!(result.events.is_empty());
            }
        })
    };
    let fr_thread = {
        let client = fr.clone();
        let barrier = barrier.clone();
        let settings = settings.clone();
        std::thread::spawn(move || {
            for _ in 0..100 {
                barrier.wait();
                assert_eq!(
                    client.tr("Cloud cover".into()),
                    tr_lang(Lang::Fr, "Cloud cover")
                );
                assert!(client.list_map_layers().iter().any(|l| {
                    l.title == tr_lang(Lang::Fr, "Temperature (ICON)")
                }));
                let snap = client.snapshot();
                assert!(snap.tiles.iter().any(|tile| {
                    tile.kind == crate::FfiMetricKind::Humidity
                        && tile.title == tr_lang(Lang::Fr, "Humidity")
                }));
                let result = client.check_saved_place_notifications(
                    "Europe/Berlin".into(),
                    settings.clone(),
                    "fr".into(),
                    false,
                );
                assert!(result.events.is_empty());
            }
        })
    };
    de_thread.join().unwrap();
    fr_thread.join().unwrap();
    assert_eq!(regenschirm_core::i18n::lang(), global);
}
