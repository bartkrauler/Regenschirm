//! UniFFI bridge over `regenschirm-core` for Android and Wear OS.
//!
//! `RegenschirmClient` owns all per-client state (settings, location, fetched
//! responses, disk-cache handle); `free_fns` exposes stateless settings and
//! saved-place helpers; `types` and `settings` mirror core types across the
//! boundary. Platform callers use the generated Kotlin bindings.
//!
//! Threading contract: every exported method is blocking and the platform calls
//! it on a background dispatcher (usually `Dispatchers.IO`). The state mutex is
//! only held for short reads/writes of `ClientState`, never during HTTP requests
//! or disk-cache I/O, so parallel fetches do not serialise. Fetch methods clone
//! what they need, release the lock, then re-check the location/settings
//! generation under the lock before applying results.

uniffi::setup_scaffolding!();

mod client;
mod free_fns;
mod helpers;
#[cfg(test)]
mod invariant_tests;
mod settings;
mod types;

pub use client::RegenschirmClient;
pub use free_fns::*;
#[cfg(test)]
pub(crate) use helpers::*;
pub use settings::*;
pub use types::*;

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, Utc};
    use regenschirm_core::api::{self, AlertSource, AlertsResponse, CurrentResponse};
    use regenschirm_core::cache::Cache;
    use regenschirm_core::daily;
    use regenschirm_core::location::{self, SavedLocation};
    use regenschirm_core::settings::AppSettings;
    use regenschirm_core::sun::SunResponse;
    use regenschirm_core::ttl;
    use regenschirm_core::units::Units;
    use regenschirm_core::warning_map::WarningMap;
    use std::sync::Arc;

    /// The core language is process-global; parallel tests must not race it.
    static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    pub(crate) fn lock() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn test_client() -> Arc<RegenschirmClient> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-ffi-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        RegenschirmClient::new(dir.to_string_lossy().into_owned())
    }

    #[test]
    fn horizon_extension_setting_and_capability_round_trip() {
        let mut settings = FfiAppSettings::from(&AppSettings::default());
        assert!(settings.horizon_extend, "extension is on by default");
        settings.horizon_extend = false;
        let core: AppSettings = settings.clone().into();
        assert!(!core.horizon_extend);
        assert!(!FfiAppSettings::from(&core).horizon_extend);

        let austria = FfiCapabilities::from(regenschirm_core::provider::capabilities_for(48.2, 16.37));
        assert!(austria.horizon_extend);
        let germany = FfiCapabilities::from(regenschirm_core::provider::capabilities_for(52.52, 13.405));
        assert!(!germany.horizon_extend);
    }

    #[test]
    fn today_range_uses_the_place_day_not_the_device_day() {
        let client = test_client();
        let now = Utc::now();
        let ny = chrono::FixedOffset::east_opt(-5 * 3600).unwrap();
        let ts = |delta_min: i64| (now + chrono::Duration::minutes(delta_min)).with_timezone(&ny).to_rfc3339();
        let record = |timestamp: String, temperature: f64| api::WeatherRecord {
            timestamp, temperature: Some(temperature), precipitation: None,
            precipitation_probability: None, relative_humidity: None,
            condition: None, icon: None, solar: None, sunshine: None,
            wind_speed: None, wind_direction: None, wind_gust_speed: None,
        };
        let weather = api::WeatherResponse {
            weather: vec![record(ts(-60), 3.0), record(ts(48 * 60), 9.0)],
            fallback: false, days4_10_open_meteo: false, daily: Vec::new(),
            hourly_open_meteo: false, confidence: Vec::new(), confidence_open_meteo: false,
        };
        client.with_state(|s| { s.weather = Some(weather); });
        // The newest record at/before now (one hour ago in New York) defines today.
        assert_eq!(client.with_state(|s| s.today_range()), (Some(3.0), Some(3.0)));

        // All records in the future (first step after the current hour): fall
        // back to the oldest record's day instead of showing nothing.
        let future_weather = api::WeatherResponse {
            weather: vec![record(ts(120), 4.0), record(ts(180), 7.0)],
            fallback: false, days4_10_open_meteo: false, daily: Vec::new(),
            hourly_open_meteo: false, confidence: Vec::new(), confidence_open_meteo: false,
        };
        let oldest_date = api::parse_ts(&future_weather.weather[0].timestamp).unwrap().date_naive();
        let expected = daily::aggregate(&future_weather.weather).into_iter()
            .find(|d| d.date == oldest_date).expect("day bucket");
        client.with_state(|s| { s.weather = Some(future_weather); });
        assert_eq!(client.with_state(|s| s.today_range()), (expected.tmin, expected.tmax));
        assert!(client.with_state(|s| s.today_range()).0.is_some());

        // Daily-only providers (MeteoSwiss daily forecast without hourly rows)
        // must still supply today's range to the Now card and widgets.
        let lat = 46.948;
        let lon = 7.447;
        let today = regenschirm_core::provider::local_date(lat, lon, now);
        let daily_weather = api::WeatherResponse {
            weather: Vec::new(),
            fallback: false, days4_10_open_meteo: false,
            daily: vec![api::DailyForecast {
                date: today.to_string(),
                tmin: Some(-1.0), tmax: Some(4.0),
                precipitation: None, precipitation_q10: None, precipitation_q90: None,
                sunshine_min: None, icon: None, condition: None,
            }],
            hourly_open_meteo: false, confidence: Vec::new(), confidence_open_meteo: false,
        };
        client.with_state(|s| {
            s.lat = Some(lat);
            s.lon = Some(lon);
            s.weather = Some(daily_weather);
        });
        assert_eq!(client.with_state(|s| s.today_range()), (Some(-1.0), Some(4.0)));
    }

    #[test]
    fn horizon_switch_marks_cached_weather_stale() {
        let _guard = lock();
        let client = test_client();
        let defaults = FfiAppSettings::from(&AppSettings::default());
        client.update_settings(defaults.clone(), "de".to_string(), false);
        client.set_location(52.52, 13.405, "Berlin".into(), false, "Europe/Berlin".into());
        // Pretend the forecast was just fetched.
        client.with_state(|s| { s.fetched.insert("weather", now_epoch()); });
        assert!(!client.stale_sources().weather);
        // Any unrelated settings push leaves the forecast fresh.
        client.update_settings(defaults.clone(), "de".to_string(), false);
        assert!(!client.stale_sources().weather);
        // Flipping the switch must force a refetch instead of serving the
        // cached horizon for up to a full weather TTL.
        client.update_settings(
            FfiAppSettings { horizon_extend: false, ..defaults },
            "de".to_string(), false,
        );
        assert!(client.stale_sources().weather);
    }

    #[test]
    fn optional_dwd_feeds_round_trip_from_disk_cache() {
        let _guard = lock();
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-ffi-cache-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cache = Cache::new(dir.clone());
        let (lat, lon) = (52.52, 13.405);
        let biowetter = regenschirm_core::biowetter::BiowetterReport {
            last_update: "2026-12-23T08:00:00+01:00".into(),
            zone_id: "1".into(),
            zone_name: "Berlin".into(),
            periods: Vec::new(),
        };
        let fire_danger = regenschirm_core::fire_danger::FireDangerReport {
            station_name: "Berlin".into(),
            distance_km: 1.0,
            issued_date: "2026-12-23".into(),
            days: vec![regenschirm_core::fire_danger::FireDangerDay {
                date: "2026-12-23".into(),
                level: 3,
            }],
            grassland: None,
            nearby_fires: None,
        };
        let flood = regenschirm_core::flood::FloodReport {
            station: "Pegel".into(),
            water: "Spree".into(),
            level: 240.0,
            unit: "cm".into(),
            updated: "2026-12-23T08:00:00+01:00".into(),
        };
        let report = regenschirm_core::report::DwdReport {
            region: "Berlin".into(),
            area_name: "Berlin".into(),
            office: "DWD".into(),
            issued: "2026-12-23T08:00:00+01:00".into(),
            headline: "Test report".into(),
            synoptic: String::new(),
            warn_short: String::new(),
            warn_medium: String::new(),
            forecasts: Vec::new(),
        };
        cache.save("biowetter", lat, lon, &Some(biowetter));
        cache.save("fire_danger", lat, lon, &Some(fire_danger));
        cache.save("flood", lat, lon, &Some(flood));
        cache.save("report", lat, lon, &Some(report));

        let client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        client.set_location(lat, lon, "Berlin".into(), false, "Europe/Berlin".into());
        let stale = client.stale_sources();
        assert!(!stale.biowetter, "biowetter cached");
        assert!(!stale.fire_danger, "fire danger cached");
        assert!(!stale.flood, "flood cached");
        assert!(!stale.report, "report cached");
        client.with_state(|s| {
            assert!(s.biowetter.as_ref().is_some_and(|o| o.is_some()));
            assert!(s.fire_danger.as_ref().and_then(|o| o.as_ref()).is_some_and(|r| r.station_name == "Berlin"));
            assert_eq!(s.flood.as_ref().and_then(|o| o.as_ref()).map(|r| r.station.as_str()), Some("Pegel"));
        });
        assert_eq!(client.report().map(|r| r.headline), Some("Test report".into()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mismatched_cached_report_is_not_loaded() {
        let _guard = lock();
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-ffi-report-cache-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cache = Cache::new(dir.clone());
        let (lat, lon) = (52.40, 13.40);
        cache.save("alerts", lat, lon, &AlertsResponse {
            alerts: Vec::new(),
            location: Some(api::PlaceLocation {
                name: Some("Brandenburg".into()),
                state: Some("Brandenburg".into()),
                warn_cell_id: None,
            }),
            civil_failed: false,
            civil_fetched_at: None,
        });
        cache.save("report", lat, lon, &Some(regenschirm_core::report::DwdReport {
            region: "Berlin".into(),
            area_name: "Berlin".into(),
            office: "DWD".into(),
            issued: "2026-12-23T08:00:00+01:00".into(),
            headline: "Berlin report".into(),
            synoptic: String::new(),
            warn_short: String::new(),
            warn_medium: String::new(),
            forecasts: Vec::new(),
        }));

        let client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        client.set_location(lat, lon, "Berlin".into(), false, "Europe/Berlin".into());
        client.with_state(|s| {
            assert_eq!(s.report_state.as_deref(), Some("Brandenburg"));
            assert!(s.report.is_none(), "mismatched cached report must stay unloaded");
        });
        assert!(client.stale_sources().report, "mismatched report must refetch");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_dwd_cached_report_is_loaded() {
        let _guard = lock();
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-ffi-report-non-dwd-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cache = Cache::new(dir.clone());
        let (lat, lon) = (49.61, 6.13);
        cache.save("report", lat, lon, &Some(regenschirm_core::report::DwdReport {
            region: "LU".into(),
            area_name: "Luxembourg".into(),
            office: "MeteoLux".into(),
            issued: "2026-12-23T08:00:00+01:00".into(),
            headline: "Luxembourg report".into(),
            synoptic: String::new(),
            warn_short: String::new(),
            warn_medium: String::new(),
            forecasts: Vec::new(),
        }));
        let client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        client.set_location(lat, lon, "Luxemburg".into(), false, "Europe/Luxembourg".into());
        client.with_state(|s| {
            assert_eq!(
                s.report.as_ref().and_then(|o| o.as_ref()).map(|r| r.region.as_str()),
                Some("LU"),
            );
        });
        assert!(!client.stale_sources().report);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compressed_overlay_frame_renders_without_second_dim() {
        let _guard = lock();
        let client = test_client();
        let mut frames = regenschirm_core::radar::RadarFrames {
            frames: vec![(
                "2026-12-23T08:00:00+01:00".into(),
                regenschirm_core::radar::RadarFrameData::Overlay(
                    regenschirm_core::radar::RadarOverlayImage {
                        width: 1, height: 1, north: 1.0, south: 0.0, west: 0.0, east: 1.0,
                        rgba: vec![255, 0, 0, 191],
                    },
                ),
            )],
            has_forecast: false,
            quota: None,
        };
        frames.compress_overlays();
        assert!(matches!(
            frames.frames[0].1,
            regenschirm_core::radar::RadarFrameData::Png { dim: false, .. }
        ));
        client.with_state(|s| s.radar_frames_state = Some(frames));
        let image = client.render_radar_frame(0, 1).expect("rendered");
        assert_eq!(image.rgba[3], 191, "stored overlay alpha must not be dimmed twice");
    }

    #[test]
    fn cached_snapshot_round_trips_location() {
        let _guard = lock();
        let client = test_client();
        client.update_settings(FfiAppSettings::from(&AppSettings::default()), "de".to_string(), false);
        assert_eq!(client.tr("About Regenschirm".into()), "Über Regenschirm");
        let empty = client.snapshot();
        assert!(empty.alerts.is_empty() && empty.hourly.is_empty() && empty.daily.is_empty());
        assert!(empty.sources.is_empty(), "no place = no sources: {:?}", empty.sources);
        assert!(client.fetch_current().is_err(), "no location yet");
        let snap = client.set_location(52.52, 13.405, "Berlin".into(), false, "Europe/Berlin".into());
        assert_eq!(snap.place, "Berlin");
        assert!(snap.sources.iter().any(|s| s.name.contains("DWD")), "DWD expected: {:?}", snap.sources);
        let ny = client.set_location(40.71, -74.006, "New York".into(), false, "America/New_York".into());
        assert!(ny.sources.iter().any(|s| s.name.contains("National Weather Service")), "{:?}", ny.sources);
        assert!(!ny.sources.iter().any(|s| s.name.contains("DWD")), "{:?}", ny.sources);
        let sthlm = client.set_location(59.33, 18.07, "Stockholm".into(), false, "Europe/Berlin".into());
        assert!(sthlm.sources.iter().any(|s| s.name.contains("SMHI")), "{:?}", sthlm.sources);
        assert!(!sthlm.sources.iter().any(|s| s.name.contains("DWD")), "{:?}", sthlm.sources);
        assert!(client.stale_sources().current, "nothing fetched yet");
        assert!(client.radar_frames().is_empty());
        assert!(client.render_radar_frame(0, 64).is_none());
        // A new location must not keep the old city's name or cached dashboard.
        let moved = client.set_location(48.14, 11.58, "München".into(), false, "Europe/Berlin".into());
        assert_eq!(moved.place, "München");
        assert!(moved.hourly.is_empty() && moved.alerts.is_empty());
    }

    #[test]
    fn cached_alerts_fill_the_automatic_place_and_count_as_fresh() {
        let _guard = lock();
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-ffi-cache-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = Cache::new(dir.clone());
        cache.save("alerts", 52.52, 13.405, &AlertsResponse {
            alerts: Vec::new(),
            location: Some(api::PlaceLocation {
                name: Some("Berl. - Mitte".into()),
                state: Some("Berlin".into()),
                warn_cell_id: None,
            }),
            civil_failed: false,
            civil_fetched_at: None,
        });
        let client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        let snap = client.set_location(52.52, 13.405, String::new(), true, "Europe/Berlin".into());
        assert_eq!(snap.place, "Berl.");
        assert!(!client.stale_sources().alerts, "cached alerts are inside their TTL");
        let mut settings = FfiAppSettings::from(&AppSettings::default());
        settings.show_state = true;
        client.update_settings(settings, "de".to_string(), false);
        assert_eq!(client.snapshot().place, "Berl., Berlin", "state is opt-in");
        // A resolved main place name is formatted with the region/country options.
        {
            let mut state = client.state.lock().unwrap();
            state.place = "Bielefeld".into();
            state.place_state = Some("Nordrhein-Westfalen".into());
            state.place_country = Some("Deutschland".into());
            state.place_resolved = true;
        }
        let mut settings = FfiAppSettings::from(&AppSettings::default());
        settings.show_state = false;
        settings.show_country = false;
        client.update_settings(settings, "de".to_string(), false);
        assert_eq!(client.snapshot().place, "Bielefeld");
        let mut settings = FfiAppSettings::from(&AppSettings::default());
        settings.show_state = true;
        settings.show_country = true;
        client.update_settings(settings, "de".to_string(), false);
        assert_eq!(client.snapshot().place, "Bielefeld, Nordrhein-Westfalen, Deutschland");
        // A manual name with a state and country is cleaned up for display.
        let snap = client.set_location(52.0, 8.5, "Bielefeld, Nordrhein-Westfalen, Deutschland".into(), false, "Europe/Berlin".into());
        assert_eq!(snap.place, "Bielefeld, Nordrhein-Westfalen, Deutschland");
        let mut settings = FfiAppSettings::from(&AppSettings::default());
        settings.show_state = false;
        settings.show_country = false;
        client.update_settings(settings, "de".to_string(), false);
        assert_eq!(client.snapshot().place, "Bielefeld");
        // Moving away clears the cached place and dashboard.
        let moved = client.set_location(48.14, 11.58, String::new(), true, "Europe/Berlin".into());
        assert_eq!(moved.place, "");
        assert!(moved.alerts.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_keeps_map_visible_for_station_providers_without_warning_polygons() {
        let _guard = lock();
        let client = test_client();
        let snap = client.set_location(
            47.37, 8.54, "Zurich".into(), false, "Europe/Zurich".into(),
        );
        assert!(snap.capabilities.station && snap.capabilities.warning_map);
        assert!(snap.capabilities.has_map);
    }

    #[test]
    fn snapshot_marks_incomplete_and_failed_alerts() {
        let _guard = lock();
        let client = test_client();
        client.update_settings(FfiAppSettings::from(&AppSettings::default()), "en".to_string(), false);
        client.set_location(52.52, 13.405, "Berlin".into(), false, "Europe/Berlin".into());
        assert_eq!(client.snapshot().alerts_note, None);
        client.with_state(|s| {
            s.alerts = Some(AlertsResponse {
                alerts: Vec::new(),
                location: None,
                civil_failed: true,
                civil_fetched_at: Some(1),
            });
            s.alerts_saved = Some(1);
            s.alerts_failed = false;
        });
        assert_eq!(client.snapshot().alerts_note.as_deref(), Some("Warnings could not be updated"));
        client.with_state(|s| {
            s.alerts = Some(AlertsResponse {
                alerts: Vec::new(),
                location: None,
                civil_failed: false,
                civil_fetched_at: Some(1),
            });
            s.alerts_failed = true;
        });
        let note = client.snapshot().alerts_note.unwrap();
        assert!(note.contains("showing the status from"), "{note}");
        client.with_state(|s| {
            s.alerts = None;
            s.alerts_saved = None;
        });
        assert_eq!(client.snapshot().alerts_note.as_deref(), Some("Warnings could not be updated"));
    }

    #[test]
    fn road_weather_availability_and_capability_are_scoped_to_germany_and_finland() {
        let _guard = lock();
        let client = test_client();
        assert!(client.road_weather_available(55.0, 47.5, 6.0, 15.0));
        assert!(client.road_weather_available(61.0, 59.8, 24.0, 26.0));
        assert!(!client.road_weather_available(48.0, 47.0, 2.0, 2.5));
        let germany = FfiCapabilities::from(
            regenschirm_core::provider::capabilities_for(52.52, 13.405),
        );
        assert!(germany.road_weather);
        let finland = FfiCapabilities::from(
            regenschirm_core::provider::capabilities_for(60.1699, 24.9384),
        );
        assert!(finland.road_weather);
        let france = FfiCapabilities::from(
            regenschirm_core::provider::capabilities_for(48.8566, 2.3522),
        );
        assert!(!france.road_weather);
    }

    #[test]
    fn phase4_external_advisories_are_exposed_for_coastal_places() {
        let _guard = lock();
        let client = test_client();
        client.update_settings(
            FfiAppSettings::from(&AppSettings::default()),
            "en".to_string(),
            false,
        );
        let norderney = client.set_location(
            53.7066,
            7.1499,
            "Norderney".into(),
            false,
            "Europe/Berlin".into(),
        );
        assert!(norderney.external_advisories.iter().any(|a| {
            a.kind == FfiAdvisoryKind::StormSurge && a.provider.contains("North Sea")
        }));
        let berlin = client.set_location(
            52.52,
            13.405,
            "Berlin".into(),
            false,
            "Europe/Berlin".into(),
        );
        assert!(berlin.external_advisories.is_empty());
    }

    #[test]
    fn storm_monitor_and_cluster_tracks_expose_parsed_features() {
        let _guard = lock();
        let client = test_client();
        let now = Utc::now();
        let stamp = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let cells_json = format!(
            r#"{{"features":[{{"geometry":{{"type":"Point","coordinates":[13.5,52.5]}},
                "properties":{{"AUTOWARN_RUNTIME":"{stamp}","LIGHTNING_RATE":12,"CELL_CATEGORY_KON":3,"II":46,
                "HAIL_KON":1,"VIL":20,"CTH":950}}}}]}}"#
        );
        let clusters = regenschirm_core::storms::parse_clusters(
            r#"{"features":[{"geometry":{"type":"Point","coordinates":[14.0,53.0]},
                "properties":{"ID":"c1","STATUS":1,"II":48,
                "SSPEED":45,"SDIR":270,"HIST":{"type":"LineString","coordinates":[[13.5,52.5],[14.0,53.0]]}}}]}"#,
        ).unwrap();
        let data = regenschirm_core::storms::StormData::from_parts(
            regenschirm_core::storms::parse_cells(&cells_json).unwrap(),
            std::collections::BTreeMap::new(),
        )
        .with_clusters(clusters);
        client.set_location(52.52, 13.405, "Berlin".into(), false, "Europe/Berlin".into());
        client.with_state(|s| {
            s.units = Units::from_keys("c", "kmh", "hpa", "mm", "m", false, false);
            s.storms = Some(data);
        });
        let entries = client.storm_monitor();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].category_label, "Extreme");
        assert!(entries[0].detail_line.contains("Storm cluster"));
        assert!(entries[0].detail_line.contains("2 track points"));
        assert_eq!(entries[1].category_label, "Severe");
        assert_eq!(entries[1].lightning_text.as_deref(), Some("12 / 5 min"));
        assert!(entries[1].hail_text.is_some());
        let geo = client.storms_geojson(0);
        assert!(geo.tracks.contains("\"type\":\"LineString\""), "{}", geo.tracks);
        assert!(geo.tracks.contains("\"color_hex\":\"#8E24AA\""), "{}", geo.tracks);
    }

    #[test]
    fn phase4_precip_type_capability_and_legend_are_exposed() {
        let _guard = lock();
        let client = test_client();
        client.update_settings(
            FfiAppSettings::from(&AppSettings::default()),
            "en".to_string(),
            false,
        );
        let hamburg = client.set_location(
            53.5511,
            9.9937,
            "Hamburg".into(),
            false,
            "Europe/Berlin".into(),
        );
        assert!(hamburg.capabilities.precip_type_radar);
        // Future slots return no HymecNG image without touching the network.
        assert!(client
            .render_precip_type_frame(Some("2099-01-01T00:00:00Z".into()), 64)
            .unwrap()
            .is_none());
        let precip = client.precip_type_legend();
        assert_eq!(precip.stops.len(), 6);
        assert!(precip.stops.iter().any(|s| s.label == "Freezing rain"));

        let toronto = client.set_location(
            43.6532,
            -79.3832,
            "Toronto".into(),
            false,
            "America/Toronto".into(),
        );
        assert!(toronto.capabilities.precip_type_radar);
        assert!(client
            .render_precip_type_frame(Some("2099-01-01T00:00:00Z".into()), 64)
            .unwrap()
            .is_none());
        let ca_precip = client.precip_type_legend();
        assert_eq!(ca_precip.stops.len(), 5);
        assert!(ca_precip.stops.iter().any(|s| s.label == "Mixed rain/snow"));

        let nyc = client.set_location(
            40.7128,
            -74.006,
            "New York".into(),
            false,
            "America/New_York".into(),
        );
        assert!(nyc.capabilities.precip_type_radar);
        assert!(client
            .render_precip_type_frame(Some("2099-01-01T00:00:00Z".into()), 64)
            .unwrap()
            .is_none());
        let us_precip = client.precip_type_legend();
        assert_eq!(us_precip.stops.len(), 7);
        assert!(us_precip.stops.iter().any(|s| s.label == "Convective rain"));

        let paris = client.set_location(
            48.8566,
            2.3522,
            "Paris".into(),
            false,
            "Europe/Paris".into(),
        );
        assert!(!paris.capabilities.precip_type_radar);
    }

    #[test]
    fn phase4_wind_capability_and_legend_are_exposed() {
        let _guard = lock();
        let client = test_client();
        client.update_settings(
            FfiAppSettings::from(&AppSettings::default()),
            "en".to_string(),
            false,
        );
        let hamburg = client.set_location(
            53.5511,
            9.9937,
            "Hamburg".into(),
            false,
            "Europe/Berlin".into(),
        );
        assert!(hamburg.capabilities.wind_particles);
        let wind = client.wind_particles_legend();
        assert_eq!(wind.stops.len(), 7);
        assert!(!wind.unit.is_empty());
        let bands = client.wind_particles_bands();
        assert_eq!(bands.len(), wind.stops.len());
        assert!(
            bands
                .iter()
                .zip(wind.stops.iter())
                .all(|(band, stop)| band.color_hex == stop.color_hex)
        );
        assert_eq!(bands[0].max_kmh, Some(10.0));
        assert_eq!(bands[6].max_kmh, None);
        let toronto = client.set_location(
            43.6532,
            -79.3832,
            "Toronto".into(),
            false,
            "America/Toronto".into(),
        );
        assert!(toronto.capabilities.wind_particles);
        let paris = client.set_location(
            48.8566,
            2.3522,
            "Paris".into(),
            false,
            "Europe/Paris".into(),
        );
        assert!(!paris.capabilities.wind_particles);
    }

    #[test]
    fn cached_meteoalarm_feed_loads_offline_for_the_new_point() {
        let _guard = lock();
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-ffi-feed-cache-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = Cache::new(dir.clone());
        let xml = include_str!("../../../tests/fixtures/meteoalarm_italy.xml").to_string();
        cache.save_named("meteoalarm_feed_IT", &xml);
        let client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        client.set_location(42.612, 11.734, String::new(), true, "Europe/Rome".into());
        assert!(!client.stale_sources().alerts, "cached feed is inside its TTL");
        client.with_state(|s| {
            let alerts = s.alerts.as_ref().expect("cached MeteoAlarm feed loaded");
            assert!(!alerts.alerts.is_empty());
            assert!(alerts.alerts.iter().all(|a| {
                a.area_desc.as_deref().unwrap_or("").contains("Lazio")
            }));
        });
        // A slightly different fix re-filters the same country feed.
        client.set_location(42.614, 11.726, String::new(), true, "Europe/Rome".into());
        client.with_state(|s| {
            let alerts = s.alerts.as_ref().expect("cached feed loaded for new point");
            assert!(!alerts.alerts.is_empty());
            assert!(alerts.alerts.iter().all(|a| {
                a.area_desc.as_deref().unwrap_or("").contains("Toscana")
            }));
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn warning_popup_keeps_the_local_onset_timezone() {
        let _guard = lock();
        let client = test_client();
        let onset = (Utc::now() + chrono::Duration::days(2))
            .with_timezone(&FixedOffset::east_opt(3600).unwrap());
        let area = regenschirm_core::warning_map::WarningArea {
            event: "Wind".into(),
            severity: "moderate".into(),
            color: (1.0, 0.8, 0.0),
            headline: "Wind".into(),
            description: String::new(),
            instruction: None,
            onset: Some(onset.to_rfc3339()),
            expires: None,
            polygons: vec![regenschirm_core::warning_map::WarningPoly {
                bbox: (41.0, 42.0, 12.0, 13.0),
                rings: vec![vec![
                    (41.0, 12.0), (41.0, 13.0), (42.0, 13.0), (42.0, 12.0), (41.0, 12.0),
                ]],
            }],
            hit_iso: None,
            hit_emma_ids: Vec::new(),
            scope: api::WarningScope::Commune,
            identifier: None,
            area_desc: Some("Flensburg bis Fehmarn".into()),
            sender_name: None,
        };
        client.with_state(|s| {
            s.units = Units::from_keys("c", "kmh", "hpa", "mm", "m", false, false);
            s.warning_map = Some(WarningMap { areas: vec![area] });
        });
        let popup = client.hit_test_warning(41.5, 12.5).expect("popup");
        assert_eq!(popup.area_desc.as_deref(), Some("Flensburg bis Fehmarn"));
        let (local, utc) = client.with_state(|s| {
            (s.units.clock(&onset), s.units.clock(&onset.with_timezone(&Utc).fixed_offset()))
        });
        assert!(popup.validity.contains(&local), "{} should contain {local}", popup.validity);
        assert_ne!(local, utc);
        assert!(!popup.validity.contains(&utc), "{} must not use UTC {utc}", popup.validity);
    }

    #[test]
    fn cached_legacy_nina_alert_without_url_loads_offline() {
        let _guard = lock();
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-ffi-nina-cache-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = Cache::new(dir.clone());
        let alert = api::Alert {
            id: 42,
            severity: Some("severe".into()),
            onset: (Utc::now() - chrono::Duration::hours(1)).to_rfc3339(),
            expires: Some((Utc::now() + chrono::Duration::hours(6)).to_rfc3339()),
            event_de: Some("Gefahrstoffausbreitung".into()),
            event_en: Some("Hazardous material release".into()),
            headline_de: Some("Gefahrstoffausbreitung – Lüften Sie nicht".into()),
            headline_en: Some("Hazardous material release – do not ventilate".into()),
            description_de: Some("Fenster und Türen geschlossen halten.".into()),
            description_en: None,
            instruction_de: None,
            instruction_en: None,
            source: AlertSource::Nina,
            is_civil: None,
            alert_source_label: Some("NINA".into()),
            external_id: Some("mow.DE-ST-ILS-test".into()),
            area_desc: Some("Bennstedt OT Zörnitz".into()),
            sender_name: Some("Integrierte Leitstelle Saalekreis".into()),
            url: None,
            is_cancel: false,
            scope: api::WarningScope::Commune,
        };
        // `url` is skipped when None, matching cache files written before the field existed.
        cache.save("alerts", 52.52, 13.405, &AlertsResponse {
            alerts: vec![alert],
            location: Some(api::PlaceLocation {
                name: Some("Berl. - Mitte".into()),
                state: Some("Berlin".into()),
                warn_cell_id: None,
            }),
            civil_failed: false,
            civil_fetched_at: None,
        });
        let client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        let snap = client.set_location(52.52, 13.405, String::new(), true, "Europe/Berlin".into());
        assert_eq!(snap.alerts.len(), 1, "legacy NINA alert must load offline");
        assert!(snap.alerts[0].is_civil);
        assert_eq!(snap.alerts[0].source_label, "NINA");
        assert!(snap.alerts[0].url.is_none());
        assert!(!client.stale_sources().alerts, "cached alerts are inside their TTL");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn active_alert_ids_cover_active_and_saved_places_and_reject_partial_runs() {
        let _guard = lock();
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-ffi-active-ids-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = Cache::new(dir.clone());
        cache.save_named(
            "meteoalarm_feed_IT",
            &include_str!("../../../tests/fixtures/meteoalarm_italy.xml").to_string(),
        );
        let now = Utc::now();
        let make_alert = |id: i64, external: &str| api::Alert {
            id,
            severity: Some("severe".into()),
            onset: (now - chrono::Duration::hours(1)).to_rfc3339(),
            expires: Some((now + chrono::Duration::hours(6)).to_rfc3339()),
            event_de: Some("Warnung".into()),
            event_en: Some("Warning".into()),
            headline_de: Some("Warnung".into()),
            headline_en: Some("Warning".into()),
            description_de: None,
            description_en: None,
            instruction_de: None,
            instruction_en: None,
            source: AlertSource::Nina,
            is_civil: Some(true),
            alert_source_label: Some("NINA".into()),
            external_id: Some(external.into()),
            area_desc: None,
            sender_name: None,
            url: None,
            is_cancel: false,
            scope: api::WarningScope::Commune,
        };
        let (active_lat, active_lon) = (52.52, 13.405);
        let (saved_lat, saved_lon) = (53.55, 9.99);
        cache.save("alerts", active_lat, active_lon, &AlertsResponse {
            alerts: vec![make_alert(1, "nina.active")],
            location: None,
            civil_failed: false,
            civil_fetched_at: None,
        });
        cache.save("alerts", saved_lat, saved_lon, &AlertsResponse {
            alerts: vec![make_alert(2, "nina.saved")],
            location: None,
            civil_failed: false,
            civil_fetched_at: None,
        });
        let age = regenschirm_core::cache::MAX_AGE_SECS;
        let active_resp: AlertsResponse = cache.load("alerts", active_lat, active_lon, age).unwrap().0;
        let saved_resp: AlertsResponse = cache.load("alerts", saved_lat, saved_lon, age).unwrap().0;
        let settings = AppSettings {
            notify_warnings: true,
            notify_saved_places: true,
            notify_warning_min_severity: "minor".into(),
            ..Default::default()
        };
        let now_utc = Utc::now();
        let active_ids = regenschirm_core::notifications::active_alert_ids(
            &active_resp, &settings, now_utc, None,
        );
        let saved_key = regenschirm_core::notifications::place_id(saved_lat, saved_lon);
        let saved_ids = regenschirm_core::notifications::active_alert_ids(
            &saved_resp, &settings, now_utc, Some(&saved_key),
        );
        let combined = combine_active_alert_ids(
            Some(active_ids.clone()), false, saved_ids.clone(), false,
        ).expect("complete warning checks produce a tag list");
        assert_eq!(combined.len(), 2);
        assert!(combined.contains(&active_ids[0]));
        assert!(combined.contains(&saved_ids[0]));
        assert!(saved_ids[0].starts_with(&format!("alert-{saved_key}-")));

        // A saved place within 2 km in the same EMMA warning region is skipped
        // even when rounding gives it a different place id; both tags stay active.
        let active_key = regenschirm_core::notifications::place_id(active_lat, active_lon);
        let near_active = (41.9028, 12.4964);
        let near_saved = SavedLocation {
            name: "Nearby".into(), lat: 41.906, lon: 12.4964, alert_filter: None,
        };
        let near_key = regenschirm_core::notifications::place_id(near_saved.lat, near_saved.lon);
        assert_ne!(
            near_key,
            regenschirm_core::notifications::place_id(near_active.0, near_active.1),
        );
        assert_eq!(
            regenschirm_core::notifications::skipped_saved_place_ids(
                std::slice::from_ref(&near_saved), near_active.0, near_active.1, Some(&cache),
            ),
            vec![near_key.clone()],
        );
        let same_place_ids = regenschirm_core::notifications::active_alert_ids(
            &active_resp, &settings, now_utc, Some(&active_key),
        );
        let near_ids = regenschirm_core::notifications::active_alert_ids(
            &active_resp, &settings, now_utc, Some(&near_key),
        );
        let mirrored = combine_active_alert_ids(
            Some(active_ids.clone()), false,
            same_place_ids.iter().chain(near_ids.iter()).cloned().collect(), false,
        ).expect("skipped saved tags are kept active");
        assert!(mirrored.contains(&active_ids[0]));
        assert!(mirrored.contains(&same_place_ids[0]));
        assert!(mirrored.contains(&near_ids[0]));

        // Active place A -> active place B with A saved: A's old unscoped
        // notification tag must stay active alongside its saved-place tag.
        let active_a_ids = regenschirm_core::notifications::active_alert_ids(
            &active_resp, &settings, now_utc, None,
        );
        let active_b_ids = regenschirm_core::notifications::active_alert_ids(
            &saved_resp, &settings, now_utc, None,
        );
        let mut saved_a_ids = regenschirm_core::notifications::active_alert_ids(
            &active_resp, &settings, now_utc, Some(&active_key),
        );
        saved_a_ids.extend(active_a_ids.iter().cloned());
        let after_move = combine_active_alert_ids(
            Some(active_b_ids), false, saved_a_ids, false,
        ).expect("moving away keeps saved-place tags");
        assert!(after_move.contains(&active_a_ids[0]));
        assert!(after_move.contains(&format!("alert-{active_key}-{}", active_a_ids[0].strip_prefix("alert-").unwrap())));

        // A failed or partial civil-protection answer makes the list unknown.
        let mut civil_failed = active_resp;
        civil_failed.civil_failed = true;
        let partial_ids = regenschirm_core::notifications::active_alert_ids(
            &civil_failed, &settings, now_utc, None,
        );
        assert_eq!(
            combine_active_alert_ids(
                Some(partial_ids), civil_failed.civil_failed, saved_ids.clone(), false,
            ),
            None,
        );
        // A failed saved-place check makes the whole list unknown too.
        assert_eq!(
            combine_active_alert_ids(Some(active_ids), false, saved_ids, true),
            None,
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn notification_cache_skips_point_filtered_answers_for_nearby_points() {
        let _guard = lock();
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-ffi-point-cache-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = Cache::new(dir.clone());
        // Both points round to 49.75,6.13; the point-filtered generic cache
        // answer saved for one must not be reused for the other.
        cache.save("alerts", 49.7499, 6.13, &AlertsResponse {
            alerts: Vec::new(), location: None, civil_failed: false, civil_fetched_at: None,
        });
        assert!(cached_notification_alerts(&cache, 49.7499, 6.13).is_none());
        assert!(cached_notification_alerts(&cache, 49.7501, 6.13).is_none());
        // MeteoAlarm raw feeds are re-filtered at the exact point,
        // so those cached answers may be reused.
        cache.save_named(
            "meteoalarm_feed_IT",
            &include_str!("../../../tests/fixtures/meteoalarm_italy.xml").to_string(),
        );
        assert!(cached_notification_alerts(&cache, 41.9028, 12.4964).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_cached_alerts_are_refetched_with_cached_fallback() {
        let _guard = lock();
        let at = std::time::SystemTime::UNIX_EPOCH;
        let complete = AlertsResponse {
            alerts: Vec::new(), location: None, civil_failed: false, civil_fetched_at: None,
        };
        let partial = AlertsResponse {
            alerts: Vec::new(), location: None, civil_failed: true, civil_fetched_at: None,
        };
        // A fresh complete answer skips the live call.
        let used = choose_notification_alerts(Some((complete.clone(), at)), || {
            panic!("live call must not run for a complete cache hit")
        }).unwrap();
        assert!(!used.civil_failed);
        // A partial answer triggers a live refetch.
        let refreshed = choose_notification_alerts(Some((partial.clone(), at)), || Ok(complete.clone())).unwrap();
        assert!(!refreshed.civil_failed);
        // If the live refetch fails, the cached partial answer is the fallback.
        let fallback = choose_notification_alerts(Some((partial, at)), || Err("offline".into())).unwrap();
        assert!(fallback.civil_failed);
        // Without a cached answer the live error is returned.
        assert!(choose_notification_alerts(None, || Err("offline".into())).is_err());
    }

    #[test]
    fn check_notifications_returns_cached_saved_and_mirrored_tags() {
        let _guard = lock();
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-ffi-notification-tags-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = Cache::new(dir.clone());
        // Active place: Rome (MeteoAlarm Italy). Use a future-dated copy of the
        // fixture so the warnings are visible.
        let italy = include_str!("../../../tests/fixtures/meteoalarm_italy.xml")
            .replace("2026-", "2099-");
        cache.save_named("meteoalarm_feed_IT", &italy);
        let france = include_str!("../../../tests/fixtures/meteoalarm_france.xml")
            .replace("2026-", "2099-");
        cache.save_named("meteoalarm_feed_FR", &france);
        let (active_lat, active_lon) = (41.9028, 12.4964);
        let near = SavedLocation { name: "Nearby".into(), lat: 41.906, lon: 12.4964, alert_filter: None };
        let far = SavedLocation { name: "Grenoble".into(), lat: 45.1885, lon: 5.7245, alert_filter: None };
        let age = regenschirm_core::cache::MAX_AGE_SECS;
        let active_resp = regenschirm_core::provider::cached_alerts(
            &cache, active_lat, active_lon, age,
        ).expect("cached Italy warnings").0;
        assert!(!active_resp.alerts.is_empty(), "Italy fixture must have active warnings");
        let far_resp = regenschirm_core::provider::cached_alerts(
            &cache, far.lat, far.lon, age,
        ).expect("cached France warnings").0;
        assert!(!far_resp.alerts.is_empty(), "France fixture must have active warnings");

        let mut settings = FfiAppSettings::from(&AppSettings::default());
        settings.notify_warnings = true;
        settings.notify_saved_places = true;
        settings.notify_rain = false;
        settings.notify_storms = false;
        settings.notify_pollen = false;
        settings.notify_aurora = false;
        settings.notify_warning_min_severity = "minor".into();
        settings.saved_locations = location::serialize_saved(&[near.clone(), far.clone()]);
        let client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        let result = client.check_notifications(
            active_lat, active_lon, "Europe/Rome".into(),
            settings.clone(), "en".into(), false,
        );
        let ids = result.active_alert_ids.expect("complete check returns active tags");
        let app_settings: AppSettings = settings.clone().into();
        let now_utc = Utc::now();
        let active_key = regenschirm_core::notifications::place_id(active_lat, active_lon);
        let near_key = regenschirm_core::notifications::place_id(near.lat, near.lon);
        let far_key = regenschirm_core::notifications::place_id(far.lat, far.lon);
        let active_scoped = regenschirm_core::notifications::active_alert_ids(
            &active_resp, &app_settings, now_utc, Some(&active_key),
        );
        let active_legacy = regenschirm_core::notifications::active_alert_ids(
            &active_resp, &app_settings, now_utc, None,
        );
        let mirrored_near = regenschirm_core::notifications::active_alert_ids(
            &active_resp, &app_settings, now_utc, Some(&near_key),
        );
        let far_prefixed = regenschirm_core::notifications::active_alert_ids(
            &far_resp, &app_settings, now_utc, Some(&far_key),
        );
        let far_legacy = regenschirm_core::notifications::active_alert_ids(
            &far_resp, &app_settings, now_utc, None,
        );
        for expected in active_scoped.iter()
            .chain(active_legacy.iter())
            .chain(mirrored_near.iter())
            .chain(far_prefixed.iter())
            .chain(far_legacy.iter())
        {
            assert!(ids.contains(expected), "missing tag {expected} in {ids:?}");
        }

        // A failed saved-place fetch makes the active list unknown.
        let fail_lat = far.lat;
        let fail_lon = far.lon;
        let failing_fetch = move |cache: &Cache, lat: f64, lon: f64, tz: &str| {
            if (lat - fail_lat).abs() < 1e-6 && (lon - fail_lon).abs() < 1e-6 {
                Err("saved place offline".into())
            } else {
                alerts_for_notification_check(cache, lat, lon, tz)
            }
        };
        let failed = crate::client::check_notifications_inner(
            &client, active_lat, active_lon, "Europe/Rome".into(),
            settings, "en".into(), false, failing_fetch,
        );
        assert_eq!(failed.active_alert_ids, None);
        assert!(failed.should_retry);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_notifications_applies_saved_place_alert_filters() {
        let _guard = lock();
        use std::collections::BTreeMap;
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-ffi-filtered-tags-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = Cache::new(dir.clone());
        let italy = include_str!("../../../tests/fixtures/meteoalarm_italy.xml")
            .replace("2026-", "2099-");
        cache.save_named("meteoalarm_feed_IT", &italy);
        let france = include_str!("../../../tests/fixtures/meteoalarm_france.xml")
            .replace("2026-", "2099-");
        cache.save_named("meteoalarm_feed_FR", &france);

        let (active_lat, active_lon) = (41.9028, 12.4964);
        let age = regenschirm_core::cache::MAX_AGE_SECS;
        let active_resp = regenschirm_core::provider::cached_alerts(
            &cache, active_lat, active_lon, age,
        ).expect("cached Italy warnings").0;
        let active_cat = regenschirm_core::alerts::AlertCategory::classify(&active_resp.alerts[0])
            .as_key()
            .to_string();
        let mut mute_active = BTreeMap::new();
        mute_active.insert(active_cat, "off".into());

        let (far_lat, far_lon) = (45.1885, 5.7245);
        let far_resp = regenschirm_core::provider::cached_alerts(
            &cache, far_lat, far_lon, age,
        ).expect("cached France warnings").0;
        let far_cat = regenschirm_core::alerts::AlertCategory::classify(&far_resp.alerts[0])
            .as_key()
            .to_string();
        let mut mute_far = BTreeMap::new();
        mute_far.insert(far_cat, "off".into());

        // Covered saved place mutes its category; far saved place mutes its own.
        let near = SavedLocation {
            name: "Nearby".into(),
            lat: 41.906,
            lon: 12.4964,
            alert_filter: Some(mute_active.clone()),
        };
        let far = SavedLocation {
            name: "Grenoble".into(),
            lat: far_lat,
            lon: far_lon,
            alert_filter: Some(mute_far.clone()),
        };
        let mut settings = FfiAppSettings::from(&AppSettings::default());
        settings.notify_warnings = true;
        settings.notify_saved_places = true;
        settings.notify_rain = false;
        settings.notify_storms = false;
        settings.notify_pollen = false;
        settings.notify_aurora = false;
        settings.notify_warning_min_severity = "minor".into();
        settings.saved_locations = location::serialize_saved(&[near.clone(), far.clone()]);

        let client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        let result = client.check_notifications(
            active_lat, active_lon, "Europe/Rome".into(),
            settings.clone(), "en".into(), false,
        );
        let ids = result.active_alert_ids.expect("complete check returns active tags");
        let app_settings: AppSettings = settings.into();
        let now_utc = Utc::now();
        let near_key = regenschirm_core::notifications::place_id(near.lat, near.lon);
        let far_key = regenschirm_core::notifications::place_id(far.lat, far.lon);

        let all_near = regenschirm_core::notifications::active_alert_ids(
            &active_resp, &app_settings, now_utc, Some(&near_key),
        );
        let filtered_near = regenschirm_core::notifications::active_alert_ids_filtered(
            &active_resp, &app_settings, Some(&mute_active), now_utc, Some(&near_key),
        );
        for dropped in all_near.iter().filter(|id| !filtered_near.contains(id)) {
            assert!(!ids.contains(dropped), "muted skipped tag leaked: {dropped}");
        }
        assert!(filtered_near.len() < all_near.len(), "expected near filter to mute at least one alert");

        let all_far_scoped = regenschirm_core::notifications::active_alert_ids(
            &far_resp, &app_settings, now_utc, Some(&far_key),
        );
        let filtered_far_scoped = regenschirm_core::notifications::active_alert_ids_filtered(
            &far_resp, &app_settings, Some(&mute_far), now_utc, Some(&far_key),
        );
        for dropped in all_far_scoped.iter().filter(|id| !filtered_far_scoped.contains(id)) {
            assert!(!ids.contains(dropped), "muted far tag leaked: {dropped}");
        }
        let all_far_legacy = regenschirm_core::notifications::active_alert_ids(
            &far_resp, &app_settings, now_utc, None,
        );
        let filtered_far_legacy = regenschirm_core::notifications::active_alert_ids_filtered(
            &far_resp, &app_settings, Some(&mute_far), now_utc, None,
        );
        for dropped in all_far_legacy.iter().filter(|id| !filtered_far_legacy.contains(id)) {
            assert!(!ids.contains(dropped), "muted legacy tag leaked: {dropped}");
        }
        assert!(filtered_far_scoped.len() < all_far_scoped.len(), "expected far filter to mute at least one alert");

        // Cross-border entry with the same rounded place_id must not shadow the
        // same-region saved place's filter when mirroring skipped_saved tags.
        let (b_lat, b_lon) = (42.864, 12.98042);
        let border_other = SavedLocation {
            name: "Other region".into(),
            lat: 42.87029,
            lon: b_lon,
            alert_filter: None,
        };
        let border_same = SavedLocation {
            name: "Same region".into(),
            lat: 42.868,
            lon: b_lon,
            alert_filter: Some(mute_active.clone()),
        };
        let border_key = regenschirm_core::notifications::place_id(border_other.lat, b_lon);
        assert_eq!(
            regenschirm_core::notifications::place_id(border_same.lat, b_lon),
            border_key,
        );
        assert_ne!(regenschirm_core::notifications::place_id(b_lat, b_lon), border_key);
        assert!(!regenschirm_core::provider::warning_region_changed(
            b_lat, b_lon, border_same.lat, b_lon,
        ));
        assert!(regenschirm_core::provider::warning_region_changed(
            b_lat, b_lon, border_other.lat, b_lon,
        ));
        let border_resp = active_resp;
        let mut border_settings = FfiAppSettings::from(&AppSettings::default());
        border_settings.notify_warnings = true;
        border_settings.notify_saved_places = true;
        border_settings.notify_rain = false;
        border_settings.notify_storms = false;
        border_settings.notify_pollen = false;
        border_settings.notify_aurora = false;
        border_settings.notify_warning_min_severity = "minor".into();
        border_settings.saved_locations = location::serialize_saved(&[border_other, border_same]);
        let border_app: AppSettings = border_settings.clone().into();
        let border_res = crate::client::check_notifications_inner(
            &client, b_lat, b_lon, "Europe/Rome".into(),
            border_settings, "en".into(), false,
            |_, lat, _, _| {
                if (lat - 42.87029).abs() < 1e-6 {
                    Ok(AlertsResponse {
                        alerts: Vec::new(),
                        location: None,
                        civil_failed: false,
                        civil_fetched_at: None,
                    })
                } else {
                    Ok(border_resp.clone())
                }
            },
        );
        let border_ids = border_res.active_alert_ids.expect("complete border check");
        let border_all = regenschirm_core::notifications::active_alert_ids(
            &border_resp, &border_app, now_utc, Some(&border_key),
        );
        let border_filtered = regenschirm_core::notifications::active_alert_ids_filtered(
            &border_resp, &border_app, Some(&mute_active), now_utc, Some(&border_key),
        );
        for dropped in border_all.iter().filter(|id| !border_filtered.contains(id)) {
            assert!(!border_ids.contains(dropped), "cross-border entry shadowed muted skipped tag: {dropped}");
        }
        assert!(border_filtered.len() < border_all.len(), "expected border filter to mute at least one alert");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_active_check_still_checks_nearby_saved_place() {
        let _guard = lock();
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-ffi-failed-active-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = Cache::new(dir.clone());
        let italy = include_str!("../../../tests/fixtures/meteoalarm_italy.xml")
            .replace("2026-", "2099-");
        cache.save_named("meteoalarm_feed_IT", &italy);
        let (active_lat, active_lon) = (41.9028, 12.4964);
        let near = SavedLocation { name: "Nearby".into(), lat: 41.906, lon: 12.4964, alert_filter: None };
        let near_key = regenschirm_core::notifications::place_id(near.lat, near.lon);
        let mut settings = FfiAppSettings::from(&AppSettings::default());
        settings.notify_warnings = true;
        settings.notify_saved_places = true;
        settings.notify_rain = false;
        settings.notify_storms = false;
        settings.notify_pollen = false;
        settings.notify_aurora = false;
        settings.notify_warning_min_severity = "minor".into();
        settings.saved_locations = location::serialize_saved(std::slice::from_ref(&near));
        let client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        let failing_fetch = move |cache: &Cache, lat: f64, lon: f64, tz: &str| {
            if (lat - active_lat).abs() < 1e-9 && (lon - active_lon).abs() < 1e-9 {
                Err("active place offline".into())
            } else {
                alerts_for_notification_check(cache, lat, lon, tz)
            }
        };
        let result = crate::client::check_notifications_inner(
            &client, active_lat, active_lon, "Europe/Rome".into(),
            settings, "en".into(), false, failing_fetch,
        );
        assert!(result.should_retry);
        assert_eq!(result.active_alert_ids, None);
        assert!(
            result.events.iter().any(|event| event.id.starts_with(&format!("alert-{near_key}-"))),
            "nearby saved warning must not be skipped: {:?}",
            result.events,
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn format_place_name_matches_the_snapshot_rule() {
        let _guard = lock();
        assert_eq!(
            format_place_name("Bielefeld, Nordrhein-Westfalen, Deutschland".into(), false, false),
            "Bielefeld"
        );
        assert_eq!(
            format_place_name("Bielefeld, Nordrhein-Westfalen, Deutschland".into(), true, false),
            "Bielefeld, Nordrhein-Westfalen"
        );
        assert_eq!(
            format_place_name("Bielefeld, Nordrhein-Westfalen, Deutschland".into(), false, true),
            "Bielefeld, Deutschland"
        );
        assert_eq!(
            format_place_name("Bielefeld, Nordrhein-Westfalen, Deutschland".into(), true, true),
            "Bielefeld, Nordrhein-Westfalen, Deutschland"
        );
        assert_eq!(format_place_name("Wien, Österreich".into(), false, false), "Wien");
        assert_eq!(format_place_name("Wien, Österreich".into(), false, true), "Wien, Österreich");
        assert_eq!(format_place_name("Austin, Texas, United States".into(), true, false), "Austin, Texas");
    }

    #[test]
    fn stale_sources_shorten_fallback_ttl_and_respect_failure_backoff() {
        let _guard = lock();
        let client = test_client();
        client.update_settings(FfiAppSettings::from(&AppSettings::default()), "de".to_string(), false);
        client.set_location(52.52, 13.405, "Berlin".into(), false, "Europe/Berlin".into());
        {
            let mut state = client.state.lock().unwrap();
            let mut weather = api::WeatherResponse {
                weather: Vec::new(), fallback: true, days4_10_open_meteo: false, daily: Vec::new(), hourly_open_meteo: false, confidence: Vec::new(), confidence_open_meteo: false,
            };
            weather.fallback = true;
            state.current = Some(CurrentResponse {
                weather: api::CurrentWeather {
                    timestamp: "2026-12-14T10:00:00+01:00".into(),
                    source_id: None, icon: None, condition: None, temperature: None,
                    dew_point: None, relative_humidity: None, pressure_msl: None,
                    visibility: None, cloud_cover: None, precipitation_60: None,
                    sunshine_60: None, solar_60: None, wind_speed_10: None,
                    wind_direction_10: None, wind_gust_speed_10: None,
                },
                sources: Vec::new(),
                fallback: true,
            });
            state.weather = Some(weather);
            state.mark("current");
            state.mark("weather");
        }
        // Inside the shorter fallback window (180 s) neither is stale yet.
        {
            let mut state = client.state.lock().unwrap();
            let recent = now_epoch() - 200;
            state.fetched.insert("current", recent);
            state.fetched.insert("weather", recent);
        }
        let stale = client.stale_sources();
        assert!(stale.current, "200 s > 180 s fallback TTL");
        assert!(stale.weather, "200 s > 180 s fallback TTL");
        {
            let mut state = client.state.lock().unwrap();
            let recent = now_epoch() - 30;
            state.fetched.insert("current", recent);
            state.fetched.insert("weather", recent);
        }
        let stale = client.stale_sources();
        assert!(!stale.current && !stale.weather);
        // A failed alerts fetch is backed off instead of staying stale forever.
        {
            let mut state = client.state.lock().unwrap();
            state.mark_retry("alerts", ttl::ALERTS_TTL_SECS);
        }
        assert!(!client.stale_sources().alerts);
    }

    #[test]
    fn resolve_place_skips_manual_and_backed_off_locations() {
        let _guard = lock();
        let client = test_client();
        client.update_settings(FfiAppSettings::from(&AppSettings::default()), "en".into(), false);
        client.set_location(52.52, 13.405, "Berlin".into(), false, "Europe/Berlin".into());
        // Manual cities carry their own name: no reverse geocoding request.
        let started = std::time::Instant::now();
        client.resolve_place().expect("manual place is already resolved");
        assert!(started.elapsed() < std::time::Duration::from_secs(1));

        // An automatic place waiting on a failed lookup is skipped during backoff.
        {
            let mut state = client.state.lock().unwrap();
            state.automatic = true;
            state.place_resolved = false;
            state.mark_retry("place", ttl::ALERTS_TTL_SECS);
        }
        let started = std::time::Instant::now();
        client.resolve_place().expect("backoff skips the request");
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }

    #[test]
    fn format_clock_follows_the_clock_setting() {
        let _guard = lock();
        let client = test_client();
        let mut settings = default_settings();
        settings.language = "en".into();
        client.update_settings(settings.clone(), "en".to_string(), false);
        assert_eq!(client.format_clock("2026-12-02T14:05:00+01:00".into()), "14:05");
        client.update_settings(settings, "en".to_string(), true);
        assert_eq!(client.format_clock("2026-12-02T14:05:00+01:00".into()), "2:05 PM");
        assert_eq!(client.format_clock("not a date".into()), "not a date");
    }

    #[test]
    fn saved_places_round_trip_through_ffi() {
        let _guard = lock();
        let json = add_saved_place("[]".into(), "Berlin".into(), 52.52, 13.405);
        let json = add_saved_place(json, "Hamburg".into(), 53.55, 9.99);
        let list: Vec<SavedLocation> = location::parse_saved(&json);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "Hamburg");
        let json = remove_saved_place(json, 52.52, 13.405);
        let list: Vec<SavedLocation> = location::parse_saved(&json);
        assert_eq!(list, vec![SavedLocation { name: "Hamburg".into(), lat: 53.55, lon: 9.99, alert_filter: None }]);
        let json = set_saved_alert_filter(json, 53.55, 9.99, "frost".into(), Some("off".into()));
        let list = location::parse_saved(&json);
        assert_eq!(
            list[0].alert_filter.as_ref().and_then(|m| m.get("frost")).map(String::as_str),
            Some("off"),
        );
        let json = set_saved_alert_filter(json, 53.55, 9.99, "frost".into(), Some("high".into()));
        assert_eq!(
            location::parse_saved(&json)[0].alert_filter.as_ref().and_then(|m| m.get("frost")).map(String::as_str),
            Some("off"),
        );
        let json = set_saved_alert_filter(json, 53.55, 9.99, "frost".into(), Some("   ".into()));
        assert_eq!(location::parse_saved(&json)[0].alert_filter, None);
    }

    #[test]
    fn saved_place_preview_exposes_alert_filter() {
        let _guard = lock();
        let client = test_client();
        let mut settings = AppSettings::default();
        let json = add_saved_place("[]".into(), "Berlin".into(), 52.52, 13.405);
        let json = set_saved_alert_filter(json, 52.52, 13.405, "wind".into(), Some("severe".into()));
        settings.saved_locations = json;
        client.update_settings(FfiAppSettings::from(&settings), "en".to_string(), false);
        let preview = client.saved_places_preview(false);
        assert_eq!(preview.len(), 1);
        assert_eq!(preview[0].alert_filter.get("wind").map(String::as_str), Some("severe"));
    }

    #[test]
    fn sun_and_cloud_tiles_carry_tone_and_alpha() {
        let _guard = lock();
        let client = test_client();
        client.update_settings(FfiAppSettings::from(&AppSettings::default()), "en".to_string(), false);
        client.set_location(52.52, 13.405, "Berlin".into(), false, "Europe/Berlin".into());
        {
            let mut state = client.state.lock().unwrap();
            state.sun = Some(SunResponse {
                sunrise: Some("2026-06-21T05:00:00+02:00".into()),
                sunset: Some("2026-06-21T21:30:00+02:00".into()),
                day_length: Some(59_400),
                civil_twilight_begin: None,
                civil_twilight_end: None,
                moon_phase: None,
                moon_illumination: None,
            });
            state.current = Some(CurrentResponse {
                weather: api::CurrentWeather {
                    timestamp: "2026-06-21T12:00:00+02:00".into(),
                    source_id: None,
                    icon: None,
                    condition: None,
                    temperature: None,
                    dew_point: None,
                    relative_humidity: None,
                    pressure_msl: None,
                    visibility: None,
                    cloud_cover: Some(50.0),
                    precipitation_60: None,
                    sunshine_60: None,
                    solar_60: None,
                    wind_speed_10: None,
                    wind_direction_10: None,
                    wind_gust_speed_10: None,
                },
                sources: Vec::new(),
                fallback: false,
            });
        }
        let snap = client.snapshot();
        let sun_tile = snap.tiles.iter().find(|t| t.kind == FfiMetricKind::Sun)
            .expect("sun tile");
        assert!(sun_tile.tone_hex.is_some(), "sun tile needs a tone_hex");
        assert!(sun_tile.tone_alpha.is_some_and(|a| a > 0.0), "sun tile needs a tone_alpha");
        let cloud_tile = snap.tiles.iter().find(|t| t.kind == FfiMetricKind::CloudCover)
            .expect("cloud tile");
        assert_eq!(cloud_tile.tone_hex.as_deref(), Some("#4e99c2"));
        assert_eq!(cloud_tile.tone_alpha, Some(0.18));
    }

    #[test]
    fn sunshine_detail_converts_solar_energy_to_watts() {
        let _guard = lock();
        let client = test_client();
        client.update_settings(FfiAppSettings::from(&AppSettings::default()), "en".to_string(), false);
        client.set_location(52.52, 13.405, "Berlin".into(), false, "Europe/Berlin".into());
        {
            let mut state = client.state.lock().unwrap();
            state.current = Some(CurrentResponse {
                weather: api::CurrentWeather {
                    timestamp: "2026-06-21T12:00:00+02:00".into(),
                    source_id: None,
                    icon: None,
                    condition: None,
                    temperature: Some(21.0),
                    dew_point: None,
                    relative_humidity: None,
                    pressure_msl: None,
                    visibility: None,
                    cloud_cover: None,
                    precipitation_60: None,
                    sunshine_60: Some(60.0),
                    solar_60: Some(0.65),
                    wind_speed_10: None,
                    wind_direction_10: None,
                    wind_gust_speed_10: None,
                },
                sources: Vec::new(),
                fallback: false,
            });
        }
        let detail = client.metric_detail(FfiMetricKind::Sunshine).expect("sunshine detail");
        assert!(
            detail.current_rows.iter().any(|row| row.value == "650 W/m²"),
            "{:?}",
            detail.current_rows
        );
    }

    #[test]
    fn avalanche_tiles_credits_and_detail_load_from_cache() {
        let _guard = lock();
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-ffi-avalanche-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let (lat, lon) = (50.1163, -122.9574);
        let cache = Cache::new(dir.clone());
        let detailed = regenschirm_core::avalanche::AvalancheReport::Detailed(
            regenschirm_core::avalanche::DetailedAvalancheReport {
                avalanche: Some(regenschirm_core::avalanche::AvalancheSection {
                    region: "Sea-to-Sky".into(),
                    level: 3,
                    summary: "Assess the snowpack.".into(),
                    elevations: vec![("Alpine".into(), 3), ("Treeline".into(), 2)],
                    problems: vec![regenschirm_core::avalanche::AvalancheProblem {
                        name: "Storm Slab".into(),
                        comment: "Wind slabs in lee areas.".into(),
                        elevations: vec!["Alpine".into()],
                        aspects: "N, NE".into(),
                        likelihood: "Possible".into(),
                        size: "Small - Large".into(),
                    }],
                    outlook: vec![regenschirm_core::avalanche::AvalancheDay {
                        date: "2027-01-03".into(),
                        level: 2,
                    }],
                    advices: vec!["Make conservative terrain choices.".into()],
                    bulletin_url: "https://avalanche.ca/forecasts/sample".into(),
                }),
                landslide: None,
                source: regenschirm_core::avalanche::AvalancheSource::Canada,
                used_kartverket: false,
            },
        );
        cache.save("avalanche", lat, lon, &Some(detailed));
        let client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        client.update_settings(
            FfiAppSettings::from(&AppSettings::default()),
            "en".to_string(),
            false,
        );
        let snap = client.set_location(lat, lon, "Whistler".into(), false, "America/Vancouver".into());
        assert!(snap.capabilities.avalanche);
        assert!(!client.stale_sources().avalanche);
        let tile = snap.tiles.iter().find(|t| t.kind == FfiMetricKind::Avalanche)
            .expect("avalanche tile");
        assert_eq!(tile.title, "Avalanche");
        assert_eq!(tile.value, "3 · Considerable");
        assert_eq!(tile.sub.as_deref(), Some("Storm Slab"));
        assert_eq!(tile.scale_steps, Some(5));
        assert!(tile.link_url.is_none());
        assert_eq!(tile.tone_hex.as_deref(), Some("#f97316"));
        assert!(snap.sources.iter().any(|s| s.name == "Avalanche Canada"));
        let detail = client.metric_detail(FfiMetricKind::Avalanche).expect("detail");
        assert_eq!(detail.title, "Avalanche");
        assert_eq!(detail.avalanche_elevations.len(), 2);
        assert_eq!(detail.avalanche_problems[0].label, "Storm Slab");
        assert_eq!(detail.avalanche_outlook.len(), 1);
        assert_eq!(detail.avalanche_summary, "Assess the snowpack.");
        assert_eq!(detail.avalanche_advices.len(), 1);
        assert_eq!(detail.external_url.as_deref(), Some("https://avalanche.ca/forecasts/sample"));
        assert!(detail.current_rows.iter().any(|r| r.label == "Region" && r.value == "Sea-to-Sky"));

        // Landslide-only report gets its own title, 4-step scale and credits.
        let landslide = regenschirm_core::avalanche::AvalancheReport::Detailed(
            regenschirm_core::avalanche::DetailedAvalancheReport {
                avalanche: None,
                landslide: Some(regenschirm_core::avalanche::LandslideSection {
                    level: 3,
                    danger_type: "Debris flows".into(),
                    headline: "Landslide warning".into(),
                    warning_text: "Heavy rain.".into(),
                    advice_text: "Stay clear.".into(),
                    consequence_text: "Roads may close.".into(),
                    outlook: Vec::new(),
                    bulletin_url: "https://www.varsom.no/flom-og-jordskred/varsling".into(),
                }),
                source: regenschirm_core::avalanche::AvalancheSource::Norway,
                used_kartverket: true,
            },
        );
        client.with_state(|s| s.avalanche = Some(Some(landslide)));
        let snap = client.snapshot();
        let tile = snap.tiles.iter().find(|t| t.kind == FfiMetricKind::Avalanche)
            .expect("landslide tile");
        assert_eq!(tile.title, "Landslide");
        assert_eq!(tile.value, "3 · Considerable");
        assert_eq!(tile.sub.as_deref(), Some("Debris flows"));
        assert_eq!(tile.scale_steps, Some(4));
        assert_eq!(tile.tone_hex.as_deref(), Some("#f97316"));
        assert!(snap.sources.iter().any(|s| s.name.contains("NVE / Varsom")));
        assert!(snap.sources.iter().any(|s| s.name.contains("Kartverket")));
        let detail = client.metric_detail(FfiMetricKind::Avalanche).expect("landslide detail");
        assert_eq!(detail.title, "Landslide");
        assert_eq!(detail.scale_bands.len(), 4);
        assert_eq!(detail.landslide_headline, "Landslide warning");
        assert!(!detail.landslide_details.is_empty());

        // Alpine link-only uses a direct live link, neutral tone and no gauge.
        client.set_location(46.0207, 7.7491, "Zermatt".into(), false, "Europe/Zurich".into());
        let winter = chrono::TimeZone::with_ymd_and_hms(&chrono::Utc, 2026, 2, 15, 12, 0, 0).single().unwrap();
        let snap = client.snapshot_at(winter);
        let tile = snap.tiles.iter().find(|t| t.kind == FfiMetricKind::Avalanche)
            .expect("link tile");
        assert_eq!(tile.title, "Avalanche");
        assert_eq!(tile.value, "SLF ↗");
        assert_eq!(tile.sub.as_deref(), Some("Official avalanche bulletin"));
        assert_eq!(tile.link_url.as_deref(), Some("https://www.slf.ch/"));
        assert_eq!(tile.scale_steps, None);
        assert!(tile.tone_hex.is_none());
        let detail = client.metric_detail_at(FfiMetricKind::Avalanche, winter).expect("link detail");
        assert_eq!(detail.external_url.as_deref(), Some("https://www.slf.ch/"));
        let summer = chrono::TimeZone::with_ymd_and_hms(&chrono::Utc, 2026, 7, 15, 12, 0, 0).single().unwrap();
        let summer_snap = client.snapshot_at(summer);
        assert!(!summer_snap.tiles.iter().any(|t| t.kind == FfiMetricKind::Avalanche));

        // Cached SLF CAAML bulletin renders as a detailed 5-step tile with
        // Alpine attribution and a render-time localized problem subtitle.
        let alpine = regenschirm_core::avalanche::AvalancheReport::Detailed(
            regenschirm_core::avalanche::DetailedAvalancheReport {
                avalanche: Some(regenschirm_core::avalanche::AvalancheSection {
                    region: "Zermatt".into(),
                    level: 3,
                    summary: "Persistente Schwachschichten.".into(),
                    elevations: vec![("Above treeline".into(), 3)],
                    problems: vec![regenschirm_core::avalanche::AvalancheProblem {
                        name: "wind_slab".into(),
                        comment: "Triebschnee in Rinnen.".into(),
                        elevations: vec!["Above treeline".into()],
                        aspects: regenschirm_core::avalanche::ALL_ASPECTS.into(),
                        likelihood: String::new(),
                        size: "D2".into(),
                    }],
                    outlook: Vec::new(),
                    advices: Vec::new(),
                    bulletin_url: regenschirm_core::external_advisories::SLF_URL.into(),
                }),
                landslide: None,
                source: regenschirm_core::avalanche::AvalancheSource::Alpine(0),
                used_kartverket: false,
            },
        );
        cache.save("avalanche", 46.0207, 7.7491, &Some(alpine));
        let alpine_client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        alpine_client.update_settings(
            FfiAppSettings::from(&AppSettings::default()),
            "de".to_string(),
            false,
        );
        let _ = alpine_client.set_location(46.0207, 7.7491, "Zermatt".into(), false, "Europe/Zurich".into());
        let snap = alpine_client.snapshot_at(winter);
        let tile = snap.tiles.iter().find(|t| t.kind == FfiMetricKind::Avalanche)
            .expect("detailed alpine tile");
        assert_eq!(tile.title, "Lawine");
        assert_eq!(tile.value, "3 · Erheblich");
        assert_eq!(tile.sub.as_deref(), Some("Triebschnee"));
        assert_eq!(tile.scale_steps, Some(5));
        assert!(tile.link_url.is_none());
        assert_eq!(tile.tone_hex.as_deref(), Some("#f97316"));
        assert!(snap.sources.iter().any(|s| s.name == "SLF / WSL (CC BY 4.0)"));
        assert!(snap.sources.iter().any(|s| s.url == "https://www.slf.ch"));
        let detail = alpine_client.metric_detail_at(FfiMetricKind::Avalanche, winter).expect("alpine detail");
        assert_eq!(detail.source, "SLF / WSL");
        assert_eq!(detail.avalanche_problems[0].label, "Triebschnee");
        assert_eq!(detail.avalanche_elevations[0].label, "Über der Waldgrenze");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tile_toggles_go_through_core() {
        let _guard = lock();
        let settings = default_settings();
        assert_eq!(settings.pinned_tiles, vec!["wind", "humidity", "uv-index"]);
        let hidden = toggle_tile_visibility(settings, "wind".into());
        assert!(hidden.hidden_tiles.contains(&"wind".to_string()));
        assert!(!hidden.pinned_tiles.contains(&"wind".to_string()), "hiding unpins");
        let pinned = toggle_tile_pin(hidden, "moon".into());
        assert!(pinned.pinned_tiles.contains(&"moon".to_string()));
        let reset = reset_tiles(pinned);
        assert!(reset.hidden_tiles.is_empty());
        assert_eq!(reset.pinned_tiles, vec!["wind", "humidity", "uv-index"]);
    }
    #[test]
    fn aurora_confidence_and_climate_flow_into_the_snapshot() {
        let _guard = lock();
        let client = test_client();
        let mut settings = FfiAppSettings::from(&AppSettings::default());
        settings.confidence_band = true;
        client.update_settings(settings, "en".to_string(), false);
        client.set_location(52.52, 13.405, "Berlin".into(), false, "Europe/Berlin".into());
        let normals = regenschirm_core::climate::Normals {
            mean: vec![Some(1.0); 365],
        };
        let local_now = chrono::Local::now();
        let stamp = local_now.format("%Y-%m-%dT%H:00:00%:z").to_string();
        let report = regenschirm_core::aurora::build_report(
            Some(60.0),
            Some(4.5),
            vec![regenschirm_core::aurora::KpDay { date: "2026-12-15".into(), max_kp: 4.5 }],
            1.0,
            Some(10.0),
        );
        {
            let mut state = client.state.lock().unwrap();
            state.aurora = Some(report.clone());
            state.climate = Some(normals);
            let mut weather = api::WeatherResponse {
                weather: vec![api::WeatherRecord {
                    timestamp: stamp.clone(),
                    temperature: Some(3.0), precipitation: None,
                    precipitation_probability: None, relative_humidity: None,
                    condition: None, icon: None, solar: None, sunshine: None,
                    wind_speed: None, wind_direction: None, wind_gust_speed: None,
                }],
                fallback: false, days4_10_open_meteo: false, daily: Vec::new(),
                hourly_open_meteo: false,
                confidence: vec![regenschirm_core::confidence::ConfidencePoint {
                    timestamp: stamp.clone(), p10: 1.5, p90: 5.5,
                }],
                confidence_open_meteo: true,
            };
            weather.weather[0].temperature = Some(3.0);
            state.weather = Some(weather);
        }
        let snap = client.snapshot();
        let aurora = snap.tiles.iter().find(|t| t.kind == FfiMetricKind::Aurora)
            .expect("aurora tile");
        assert_eq!(aurora.value, "56 %");
        assert!(aurora.sub.as_deref().is_some_and(|s| s.contains("Kp 4.5")));
        assert!(!snap.hourly.is_empty());
        assert_eq!(snap.hourly[0].temp_p10_c, Some(1.5));
        assert_eq!(snap.hourly[0].temp_p90_c, Some(5.5));
        // Today's forecast mean 3.0 °C vs normal 1.0 °C.
        assert!(snap.climate_line.as_deref().is_some_and(|l| l.contains("2.0 °C warmer")), "{:?}", snap.climate_line);
        assert!(snap.sources.iter().any(|s| s.name.contains("NOAA SWPC")));
        assert!(snap.sources.iter().any(|s| s.name.contains("Open-Meteo")));
        // Disabling the confidence band hides it without refetching the API.
        let mut settings = default_settings();
        settings.language = "en".into();
        settings.confidence_band = false;
        client.update_settings(settings, "en".to_string(), false);
        let snap = client.snapshot();
        assert_eq!(snap.hourly[0].temp_p10_c, None);
        let detail = client.metric_detail(FfiMetricKind::Aurora).expect("aurora detail");
        assert!(detail.current_rows.iter().any(|r| r.label == "OVATION probability"));
    }

    #[test]
    fn daily_probability_is_a_dash_when_the_provider_sends_none() {
        let _guard = lock();
        let client = test_client();
        client.set_location(52.52, 13.405, "Berlin".into(), false, "Europe/Berlin".into());
        let stamp = chrono::Local::now().format("%Y-%m-%dT%H:00:00%:z").to_string();
        let prob_text = |probability: Option<f64>| {
            client.state.lock().unwrap().weather = Some(api::WeatherResponse {
                weather: vec![api::WeatherRecord {
                    timestamp: stamp.clone(),
                    temperature: Some(3.0), precipitation: None,
                    precipitation_probability: probability, relative_humidity: None,
                    condition: None, icon: None, solar: None, sunshine: None,
                    wind_speed: None, wind_direction: None, wind_gust_speed: None,
                }],
                fallback: false, days4_10_open_meteo: false, daily: Vec::new(),
                hourly_open_meteo: false, confidence: Vec::new(), confidence_open_meteo: false,
            });
            client.snapshot().daily[0].prob_text.clone()
        };
        assert_eq!(prob_text(None), "–");
        assert_eq!(prob_text(Some(0.0)), "0 %");
        assert_eq!(prob_text(Some(40.0)), "40 %");
    }

    #[test]
    fn compare_places_reads_preview_cache_through_ffi() {
        let _guard = lock();
        let client = test_client();
        let mut settings = default_settings();
        settings.saved_locations = add_saved_place(
            add_saved_place("[]".into(), "Hamburg".into(), 53.55, 9.99),
            "Berlin".into(), 52.52, 13.405,
        );
        client.update_settings(settings, "en".to_string(), false);
        client.set_location(52.52, 13.405, "Berlin".into(), false, "Europe/Berlin".into());
        {
            let state = client.state.lock().unwrap();
            state.cache.save("current", 52.52, 13.405, &CurrentResponse {
                weather: api::CurrentWeather {
                    timestamp: "2026-12-15T12:00:00+01:00".into(),
                    source_id: None, icon: Some("cloudy".into()), condition: Some("dry".into()),
                    temperature: Some(5.0), dew_point: None, relative_humidity: None,
                    pressure_msl: None, visibility: None, cloud_cover: None,
                    precipitation_60: None, sunshine_60: None, solar_60: None,
                    wind_speed_10: None, wind_direction_10: None, wind_gust_speed_10: None,
                },
                sources: Vec::new(), fallback: false,
            });
            state.cache.save("current", 53.55, 9.99, &CurrentResponse {
                weather: api::CurrentWeather {
                    timestamp: "2026-12-15T12:00:00+01:00".into(),
                    source_id: None, icon: Some("rain".into()), condition: Some("rain".into()),
                    temperature: Some(7.0), dew_point: None, relative_humidity: None,
                    pressure_msl: None, visibility: None, cloud_cover: None,
                    precipitation_60: None, sunshine_60: None, solar_60: None,
                    wind_speed_10: None, wind_direction_10: None, wind_gust_speed_10: None,
                },
                sources: Vec::new(), fallback: false,
            });
        }
        let rows = client.compare_places(false);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "Berlin");
        assert_eq!(rows[0].temp_text.as_deref(), Some("5.0 °C"));
        assert_eq!(rows[0].condition.as_deref(), Some("Dry"));
        assert_eq!(rows[1].name, "Hamburg");
        assert_eq!(rows[1].temp_text.as_deref(), Some("7.0 °C"));
        assert_eq!(rows[1].condition.as_deref(), Some("Rain"));
    }

    #[test]
    fn saved_place_check_without_places_keeps_the_bookkeeping() {
        let _guard = lock();
        let client = test_client();
        let mut settings = FfiAppSettings::from(&AppSettings::default());
        settings.notify_warnings = true;
        settings.notify_saved_places = true;
        settings.notified_alerts = vec!["52.52,13.41|old:minor".into()];
        settings.last_rain_notify = 11;
        settings.last_storm_notify = 22;
        settings.last_pollen_notify_date = "2026-06-01".into();
        settings.last_aurora_notify = 33;
        let result = client.check_saved_place_notifications(
            "Europe/Berlin".into(), settings.clone(), "en".into(), false,
        );
        assert!(result.events.is_empty());
        assert!(!result.should_retry);
        assert_eq!(result.notified_alerts, settings.notified_alerts);
        assert_eq!(result.last_rain_notify, 11);
        assert_eq!(result.last_storm_notify, 22);
        assert_eq!(result.last_pollen_notify_date, "2026-06-01");
        assert_eq!(result.last_aurora_notify, 33);

        // Switched off, a saved place must not cause a request or a retry.
        settings.notify_saved_places = false;
        settings.saved_locations = location::serialize_saved(&[SavedLocation {
            name: "Berlin".into(), lat: 52.52, lon: 13.405, alert_filter: None,
        }]);
        let result = client.check_saved_place_notifications(
            "Europe/Berlin".into(), settings.clone(), "en".into(), false,
        );
        assert!(result.events.is_empty());
        assert!(!result.should_retry);
        assert_eq!(result.notified_alerts, settings.notified_alerts);
    }

    #[test]
    fn generation_guard_rejects_superseded_location_and_setting_fetches() {
        let _guard = lock();
        let client = test_client();
        client.set_location(52.52, 13.405, "Berlin".into(), false, "Europe/Berlin".into());
        let (_, _, _, stale_gen) = client.loc_gen().unwrap();
        assert!(client.with_state(|s| s.still_at_gen(52.52, 13.405, stale_gen)));

        // A setting that changes what the forecast returns invalidates forecast
        // fetches but not the location generation (a location load must survive).
        let settings_gen = client.with_state(|s| s.settings_generation);
        let mut settings = FfiAppSettings::from(&AppSettings::default());
        settings.confidence_band = !settings.confidence_band;
        client.update_settings(settings.clone(), "en".into(), false);
        assert!(client.with_state(|s| s.still_at_gen(52.52, 13.405, stale_gen)));
        assert!(client.with_state(|s| s.settings_generation != settings_gen));

        // An unrelated setting (tile visibility) changes neither generation.
        let (_, _, _, current_gen) = client.loc_gen().unwrap();
        let settings_gen = client.with_state(|s| s.settings_generation);
        settings.hidden_tiles.push("wind".into());
        client.update_settings(settings, "en".into(), false);
        assert!(client.with_state(|s| s.still_at_gen(52.52, 13.405, current_gen)));
        assert!(client.with_state(|s| s.settings_generation == settings_gen));

        // A new location invalidates fetches for the old one.
        client.set_location(48.14, 11.58, "Munich".into(), false, "Europe/Berlin".into());
        assert!(!client.with_state(|s| s.still_at_gen(52.52, 13.405, current_gen)));

        // Invalid coordinates clear the location instead of storing it.
        client.set_location(f64::NAN, 13.405, "Nowhere".into(), false, "Europe/Berlin".into());
        assert!(client.snapshot().place.is_empty());
        assert!(client.loc().is_err());
    }

}
