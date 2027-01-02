//! Offline invariant tests for non-finite/degenerate inputs, cache behavior
//! and provider routing. No network access, no external fixtures.

use chrono::{DateTime, NaiveDate, Utc};
use regenschirm_core::air::AirCurrent;
use regenschirm_core::api::WeatherRecord;
use regenschirm_core::cache::{Cache, MAX_AGE_SECS};
use regenschirm_core::flood::FloodReport;
use regenschirm_core::pressure::{Analysis, Influence, Trend};
use regenschirm_core::provider::{self, Capabilities, ProviderId};
use regenschirm_core::radar::{self, RadarOverlayImage};
use regenschirm_core::settings::AppSettings;
use regenschirm_core::units::Units;
use regenschirm_core::viewmodel::{
    self, BriefingInputs, MetricInputs, MetricKind,
};
use regenschirm_core::wind_field::WindGrid;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration as StdDuration, SystemTime};

fn units() -> Units {
    Units::from_keys("c", "kmh", "hpa", "mm", "m", false, false)
}

fn scratch(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "regenschirm-invariants-{}-{}-{tag}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed),
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn sample_record(timestamp: &str) -> WeatherRecord {
    WeatherRecord {
        timestamp: timestamp.to_string(),
        temperature: Some(7.0),
        precipitation: Some(0.4),
        precipitation_probability: Some(65.0),
        relative_humidity: Some(80.0),
        condition: Some("rain".into()),
        icon: Some("rain".into()),
        solar: Some(1.0),
        sunshine: Some(12.0),
        wind_speed: Some(18.0),
        wind_direction: Some(270.0),
        wind_gust_speed: Some(32.0),
    }
}

fn nonfinite_record(timestamp: &str, value: f64) -> WeatherRecord {
    WeatherRecord {
        timestamp: timestamp.to_string(),
        temperature: Some(value),
        precipitation: Some(value),
        precipitation_probability: Some(value),
        relative_humidity: Some(value),
        condition: Some("rain".into()),
        icon: Some("rain".into()),
        solar: Some(value),
        sunshine: Some(value),
        wind_speed: Some(value),
        wind_direction: Some(value),
        wind_gust_speed: Some(value),
    }
}

#[test]
fn viewmodel_handles_empty_single_hour_and_non_finite_records() {
    let now = DateTime::parse_from_rfc3339("2026-12-29T12:34:56+01:00").unwrap();
    let now_utc = now.with_timezone(&Utc);
    let ts = "2026-12-29T13:00:00+01:00";
    let u = units();
    let settings = AppSettings::default();
    let today = NaiveDate::from_ymd_opt(2026, 12, 29).unwrap();

    // Empty inputs: no panic and coherent empty models.
    assert!(viewmodel::next_48(&[], now).is_empty());
    let empty_chart = viewmodel::precip_chart(&[], None, now, &u);
    assert!(empty_chart.points.is_empty());
    assert!(empty_chart.probabilities.is_empty());
    assert!(empty_chart.selections.is_empty());
    assert!(empty_chart.columns.is_finite() && empty_chart.columns > 0.0);
    assert!(!empty_chart.summary.is_empty());
    assert!(viewmodel::hourly_overview(&[], false, &u).is_empty());
    assert!(viewmodel::hourly_overview(&[], true, &u).is_empty());
    assert!(viewmodel::monotone_tangents(&[], &[]).is_empty());
    let empty_briefing = viewmodel::briefing(&BriefingInputs {
        alerts: None,
        storm: None,
        rain: None,
        gust_kmh: None,
        uv_index: None,
        pollen: None,
        pollen_filter: &[],
        aqi: None,
        report_headline: None,
        now: now_utc,
        units: &u,
    });
    assert!(empty_briefing.is_none());

    // Single-hour input: all chart/summary functions render it.
    let single = vec![sample_record(ts)];
    assert_eq!(viewmodel::next_48(&single, now).len(), 1);
    let chart = viewmodel::precip_chart(&single, None, now, &u);
    assert_eq!(chart.points.len(), 1);
    assert!((chart.points[0].mm_per_hour - 0.4).abs() < 1e-9);
    assert!(chart.points[0].x.is_finite());
    assert!(chart.points[0].y.is_finite());
    assert!((0.0..=1.0).contains(&chart.points[0].y));
    assert!(!viewmodel::hourly_overview(&single, false, &u).is_empty());
    assert!(!viewmodel::hourly_overview(&single, true, &u).is_empty());
    assert!(!viewmodel::hour_summary(&single[0], &u).is_empty());
    assert_eq!(viewmodel::monotone_tangents(&[0.0], &[1.0]), vec![0.0]);
    let empty_input = MetricInputs {
        value: String::new(),
        aurora: None,
        gusts: None,
        dew_point: None,
        sun: None,
        air: None,
        air_source: None,
        pressure: None,
        pollen: None,
        solar_wm2: None,
        dwd_uv: None,
        uv_peak_time: None,
        biowetter: None,
        fire_danger: None,
        flood: None,
        avalanche: None,
        provider: None,
    };
    let detail = viewmodel::metric_detail_model(
        MetricKind::Wind,
        &empty_input,
        &u,
        &settings,
        today,
        12,
    );
    assert_eq!(detail.kind, MetricKind::Wind);
    assert!(!detail.title.is_empty());

    // Non-finite numeric fields in every accepted shape must not panic.
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let records = vec![nonfinite_record(ts, value)];
        assert_eq!(viewmodel::next_48(&records, now).len(), 1);

        let chart = viewmodel::precip_chart(&records, None, now, &u);
        assert!(chart.columns.is_finite() && chart.columns > 0.0);
        assert!(chart.now_x.is_finite());
        assert!(chart.points.iter().all(|p| p.x.is_finite()));
        assert!(chart.ticks.iter().all(|t| t.y.is_finite()));

        let _ = viewmodel::hourly_overview(&records, false, &u);
        let _ = viewmodel::hourly_overview(&records, true, &u);
        let _ = viewmodel::hour_summary(&records[0], &u);

        let tangents = viewmodel::monotone_tangents(
            &[0.0, 0.0, 1.0, 2.0],
            &[0.0, value, value, 1.0],
        );
        assert_eq!(tangents.len(), 4);
        assert_eq!(
            viewmodel::monotone_tangents(&[0.0, 1.0], &[value, value]).len(),
            2,
        );

        let air = AirCurrent {
            european_aqi: Some(value),
            pm2_5: Some(value),
            pm10: Some(value),
            ozone: Some(value),
            nitrogen_dioxide: Some(value),
            uv_index: Some(value),
            aqhi: None,
            aqhi_station: None,
        };
        let pressure = Analysis {
            influence: Influence::Neutral,
            trend: Trend::Unknown,
            trend_delta: Some(value),
            regional_offset: Some(value),
        };
        let flood = FloodReport {
            station: "Gauge".into(),
            water: "River".into(),
            level: value,
            unit: "cm".into(),
            updated: "2026-12-29T12:00:00+00:00".into(),
        };
        let input = MetricInputs {
            value: "value".into(),
            aurora: None,
            gusts: Some(value),
            dew_point: Some(value),
            sun: None,
            air: Some(&air),
            air_source: None,
            pressure: Some(&pressure),
            pollen: None,
            solar_wm2: Some(value),
            dwd_uv: None,
            uv_peak_time: None,
            biowetter: None,
            fire_danger: None,
            flood: Some(&flood),
            avalanche: None,
            provider: Some(ProviderId::Dwd),
        };
        for kind in MetricKind::ALL {
            let detail =
                viewmodel::metric_detail_model(kind, &input, &u, &settings, today, 12);
            assert_eq!(detail.kind, kind);
            assert!(!detail.title.is_empty());
        }

        let briefing = viewmodel::briefing(&BriefingInputs {
            alerts: None,
            storm: None,
            rain: None,
            gust_kmh: Some(value),
            uv_index: Some(value),
            pollen: None,
            pollen_filter: &[],
            aqi: Some(value),
            report_headline: None,
            now: now_utc,
            units: &u,
        });
        if let Some(briefing) = briefing {
            assert!(!briefing.text.is_empty());
        }
    }
}

fn test_overlay(width: u32, height: u32) -> RadarOverlayImage {
    RadarOverlayImage {
        width,
        height,
        north: 1.0,
        south: 0.0,
        west: 0.0,
        east: 1.0,
        rgba: vec![255; width as usize * height as usize * 4],
    }
}

#[test]
fn radar_helpers_handle_degenerate_dimensions_and_non_finite_coordinates() {
    let img = test_overlay(4, 4);
    assert_eq!(radar::overlay_is_wet(&img, 0.5, 0.5), Some(true));
    assert_eq!(radar::overlay_is_wet(&img, 2.0, 2.0), None);

    assert!(radar::crop_overlay_around(&img, 0.5, 0.5, f64::NAN, 2).is_none());
    assert!(radar::crop_overlay_around(&img, 0.5, 0.5, 0.0, 2).is_none());
    assert!(radar::crop_overlay_around(&img, 0.5, 0.5, -10.0, 2).is_none());
    // Infinite radius clamps to the overlay instead of overflowing.
    let full = radar::crop_overlay_around(&img, 0.5, 0.5, f64::INFINITY, 2);
    if let Some(out) = full {
        assert!(out.width <= 2 && out.height <= 2);
        assert_eq!(out.rgba.len(), out.width as usize * out.height as usize * 4);
    }
    let crop = radar::crop_overlay_around(&img, 0.5, 0.5, 100_000.0, 2)
        .expect("overlay crop inside bounds");
    assert!(crop.width <= 2 && crop.height <= 2);
    assert_eq!(crop.rgba.len(), crop.width as usize * crop.height as usize * 4);

    for (lat, lon) in [
        (f64::NAN, 0.5),
        (0.5, f64::NAN),
        (f64::NAN, f64::NAN),
        (f64::INFINITY, 0.5),
        (0.5, f64::NEG_INFINITY),
    ] {
        assert!(radar::overlay_is_wet(&img, lat, lon).is_none());
        assert!(radar::crop_overlay_around(&img, lat, lon, 1000.0, 4).is_none());
    }

    let empty = test_overlay(0, 0);
    assert_eq!(radar::overlay_is_wet(&empty, 0.5, 0.5), None);
    assert!(radar::crop_overlay_around(&empty, 0.5, 0.5, 1000.0, 4).is_none());
    let zero_width = test_overlay(0, 4);
    let zero_height = test_overlay(4, 0);
    assert_eq!(radar::overlay_is_wet(&zero_width, 0.5, 0.5), None);
    assert_eq!(radar::overlay_is_wet(&zero_height, 0.5, 0.5), None);
    assert!(radar::crop_overlay_around(&zero_width, 0.5, 0.5, 1000.0, 4).is_none());
    assert!(radar::crop_overlay_around(&zero_height, 0.5, 0.5, 1000.0, 4).is_none());

    // downscale_rgba has unsigned dimensions; zero sizes and zero max_dim are safe.
    assert_eq!(radar::downscale_rgba(&[], 0, 0, 0), (0, 0, Vec::new()));
    assert_eq!(radar::downscale_rgba(&[], 0, 10, 5), (0, 10, Vec::new()));
    assert_eq!(
        radar::downscale_rgba(&[1, 2, 3, 4], 1, 1, 0),
        (1, 1, vec![1, 2, 3, 4]),
    );
    let (w, h, scaled) = radar::downscale_rgba(&img.rgba, 4, 4, 2);
    assert_eq!((w, h), (2, 2));
    assert_eq!(scaled.len(), 16);
    let (w, h, unchanged) = radar::downscale_rgba(&img.rgba, 4, 4, 10);
    assert_eq!((w, h), (4, 4));
    assert_eq!(unchanged, img.rgba);
}

#[test]
fn wind_grid_sample_rejects_non_finite_out_of_bounds_and_malformed_inputs() {
    let grid = WindGrid {
        width: 2,
        height: 2,
        north: 10.0,
        south: 0.0,
        west: 0.0,
        east: 10.0,
        u: vec![1.0, 2.0, 3.0, 4.0],
        v: vec![5.0, 6.0, 7.0, 8.0],
    };
    assert!(grid.sample(5.0, 5.0).is_some());
    for (lat, lon) in [
        (f64::NAN, 5.0),
        (5.0, f64::NAN),
        (f64::NAN, f64::NAN),
        (f64::INFINITY, 5.0),
        (5.0, f64::NEG_INFINITY),
        (-1.0, 5.0),
        (11.0, 5.0),
        (5.0, -1.0),
        (5.0, 11.0),
    ] {
        assert_eq!(grid.sample(lat, lon), None, "lat={lat}, lon={lon}");
    }

    let empty = WindGrid {
        width: 0,
        height: 0,
        north: 10.0,
        south: 0.0,
        west: 0.0,
        east: 10.0,
        u: Vec::new(),
        v: Vec::new(),
    };
    assert_eq!(empty.sample(5.0, 5.0), None);

    let bad_bounds = WindGrid {
        north: f64::NAN,
        ..grid.clone()
    };
    assert_eq!(bad_bounds.sample(5.0, 5.0), None);

    let malformed = WindGrid {
        u: vec![1.0, 2.0, 3.0],
        ..grid.clone()
    };
    assert_eq!(malformed.sample(5.0, 5.0), None);

    let non_finite_values = WindGrid {
        u: vec![f64::NAN as f32, f32::INFINITY, f32::NEG_INFINITY, 3.0],
        v: vec![f32::NAN; 4],
        ..grid
    };
    assert_eq!(
        non_finite_values.sample(10.0, 10.0),
        Some((0.0, 0.0)),
    );
}

#[test]
fn cache_roundtrip_coordinate_buckets_expiry_and_corruption() {
    let dir = scratch("cache");
    let cache = Cache::new(dir.clone());
    let payload = vec![1_i32, 2, 3];

    // Save + load roundtrip through the public Cache API.
    cache.save("weather", 52.521, 13.401, &payload);
    let (loaded, saved_at): (Vec<i32>, SystemTime) =
        cache.load("weather", 52.521, 13.401, MAX_AGE_SECS).expect("roundtrip");
    assert_eq!(loaded, payload);
    assert!(saved_at <= SystemTime::now());

    // Coordinates in the same hundredth-degree bucket share an entry; a
    // different bucket does not collide.
    let (nearby, _): (Vec<i32>, SystemTime) =
        cache.load("weather", 52.519, 13.404, MAX_AGE_SECS).expect("same bucket");
    assert_eq!(nearby, payload);
    assert!(cache.load::<Vec<i32>>("weather", 52.53, 13.40, MAX_AGE_SECS).is_none());
    assert!(cache.load::<Vec<i32>>("weather", 52.52, 13.41, MAX_AGE_SECS).is_none());

    // An expired named entry is not returned even with a zero max age.
    let old = SystemTime::now()
        .checked_sub(StdDuration::from_secs(60))
        .expect("system clock");
    cache.save_named_at("expired", old, &"payload");
    let zero_age = StdDuration::ZERO.as_secs() as i64;
    assert!(cache.load_named::<String>("expired", zero_age).is_none());
    assert!(cache.load_named::<String>("expired", MAX_AGE_SECS).is_some());

    // Corrupted and truncated JSON files are treated as cache misses.
    cache.save("corrupt", 0.0, 0.0, &payload);
    let corrupt_path = cache.data_dir().join("corrupt_0.00_0.00.json");
    std::fs::write(&corrupt_path, b"{not json").unwrap();
    assert!(cache.load::<Vec<i32>>("corrupt", 0.0, 0.0, MAX_AGE_SECS).is_none());

    cache.save_named("truncated", &payload);
    let named_path = cache.data_dir().join("truncated.json");
    let bytes = std::fs::read(&named_path).unwrap();
    std::fs::write(&named_path, &bytes[..bytes.len() / 2]).unwrap();
    assert!(cache.load_named::<Vec<i32>>("truncated", MAX_AGE_SECS).is_none());
    assert!(cache.load_named::<Vec<i32>>("missing", MAX_AGE_SECS).is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

const ALL_PROVIDERS: [ProviderId; 31] = [
    ProviderId::Dwd,
    ProviderId::GeoSphere,
    ProviderId::Smhi,
    ProviderId::Nws,
    ProviderId::Eccc,
    ProviderId::MetNo,
    ProviderId::Dmi,
    ProviderId::Fmi,
    ProviderId::MeteoSwiss,
    ProviderId::MetEireann,
    ProviderId::Imgw,
    ProviderId::Lhmt,
    ProviderId::MeteoLux,
    ProviderId::Hko,
    ProviderId::Nea,
    ProviderId::Chmi,
    ProviderId::Dhmz,
    ProviderId::Arso,
    ProviderId::Imo,
    ProviderId::Rmi,
    ProviderId::Ilmateenistus,
    ProviderId::Anm,
    ProviderId::Dpc,
    ProviderId::Jma,
    ProviderId::HungaroMet,
    ProviderId::Knmi,
    ProviderId::Ipma,
    ProviderId::Lvgmc,
    ProviderId::Bmkg,
    ProviderId::Ims,
    ProviderId::OpenMeteo,
];

fn has_map_from_flags(caps: Capabilities) -> bool {
    caps.radar
        || caps.warning_map
        || caps.lightning_map
        || caps.map_layers
        || caps.station
        || caps.road_weather
}

#[test]
fn provider_routing_keys_and_capabilities_are_coherent() {
    // Extreme and non-finite coordinates route safely and produce usable caps.
    for (lat, lon) in [
        (0.0, 0.0),
        (90.0, 180.0),
        (-90.0, -180.0),
        (f64::NAN, f64::NAN),
        (f64::INFINITY, 0.0),
    ] {
        let id = provider::resolve(lat, lon);
        assert!(!id.as_key().is_empty());
        let caps = provider::capabilities_for(lat, lon);
        assert!(caps.forecast_days > 0, "lat={lat}, lon={lon}");
        assert_eq!(caps.has_map(), has_map_from_flags(caps));
    }

    let mut keys = HashSet::new();
    let mut names = HashSet::new();
    for id in ALL_PROVIDERS {
        let key = id.as_key();
        let name = id.display_name();
        assert!(!key.trim().is_empty(), "{id:?} has an empty key");
        assert!(!name.trim().is_empty(), "{id:?} has an empty display name");
        assert!(keys.insert(key), "duplicate provider key: {key}");
        assert!(names.insert(name), "duplicate provider display name: {name}");
        let caps = provider::capabilities(id);
        assert!(caps.forecast_days > 0, "{id:?} has no forecast days");
        assert_eq!(caps.has_map(), has_map_from_flags(caps), "{id:?}");
    }
    assert!(ProviderId::Dwd.as_key() != ProviderId::OpenMeteo.as_key());

    assert!(!Capabilities::default().has_map());
    assert!(provider::capabilities(ProviderId::Dwd).has_map());
    assert!(!provider::capabilities(ProviderId::OpenMeteo).has_map());

    let representatives = [
        ((52.52, 13.405), ProviderId::Dwd),
        ((48.21, 16.37), ProviderId::GeoSphere),
        ((59.329, 18.069), ProviderId::Smhi),
        ((40.713, -74.006), ProviderId::Nws),
        ((47.377, 8.542), ProviderId::MeteoSwiss),
        ((35.68, 139.69), ProviderId::Jma),
        ((64.146, -21.942), ProviderId::Imo),
        ((48.8566, 2.3522), ProviderId::OpenMeteo),
    ];
    for ((lat, lon), expected) in representatives {
        assert_eq!(provider::resolve(lat, lon), expected, "lat={lat}, lon={lon}");
        let caps = provider::capabilities_for(lat, lon);
        assert_eq!(caps.has_map(), has_map_from_flags(caps), "{expected:?}");
        assert!(caps.forecast_days > 0, "{expected:?}");
    }
}
