use super::*;
use super::map::station_detail_time;
    use regenschirm_core::cache::MAX_AGE_SECS;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn scratch(name: &str) -> std::path::PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-ffi-client-{name}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed),
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn expired_storm_data_is_dropped_after_failed_refresh() {
        let dir = scratch("storms");
        let (lat, lon) = (52.52, 13.405);
        let client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        client.set_location(lat, lon, "Berlin".into(), false, "Europe/Berlin".into());
        let generation = client.with_state(|s| s.generation);
        client.with_state(|s| {
            s.storms = Some(StormData::default());
            s.storms_saved = Some(now_epoch() - 21 * 60);
        });
        client.mark_storms_failed(lat, lon, generation);
        assert!(client.with_state(|s| s.storms.is_none()));

        client.with_state(|s| {
            s.storms = Some(StormData::default());
            s.storms_saved = Some(now_epoch() - 5 * 60);
        });
        client.mark_storms_failed(lat, lon, generation);
        assert!(client.with_state(|s| s.storms.is_some()));
        assert!(client.with_state(|s| s.fetched.contains_key("storms")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_cached_saves_and_reloads_negative_result() {
        let dir = scratch("negative");
        let (lat, lon) = (52.52, 13.405);
        let client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        client.set_location(lat, lon, "Berlin".into(), false, "Europe/Berlin".into());
        let generation = client.with_state(|s| s.generation);
        let cache = client.with_state(|s| s.cache.clone());
        client.finish_cached(
            lat, lon, generation, |_| true, "flood", ttl::FLOOD_TTL_SECS,
            Ok(None::<FloodReport>),
            |s, resp| s.flood = Some(resp.clone()),
            |resp| cache.save("flood", lat, lon, resp),
        ).unwrap();
        assert!(client.with_state(|s| matches!(s.flood, Some(None))));
        assert!(!client.stale_sources().flood);

        let reloaded = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        reloaded.set_location(lat, lon, "Berlin".into(), false, "Europe/Berlin".into());
        assert!(reloaded.with_state(|s| matches!(s.flood, Some(None))));
        assert!(!reloaded.stale_sources().flood);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_region_refetch_only_uses_dwd_region_table() {
        let dir = scratch("non-dwd-alerts");
        let (lat, lon) = (49.61, 6.13);
        let cache = Cache::new(dir.clone());
        cache.save("report", lat, lon, &Some(DwdReport {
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
        assert!(client.with_state(|s| s.report.as_ref().and_then(|o| o.as_ref()).is_some()));
        assert!(!client.with_state(|s| s.report_region_refetch(lat, lon, None)));
        assert!(!client.with_state(|s| s.report_region_refetch(lat, lon, Some("Saarland"))));

        // DWD places still refetch when alerts resolve a different report region.
        let (de_lat, de_lon) = (52.40, 13.40);
        client.set_location(de_lat, de_lon, "Berlin".into(), false, "Europe/Berlin".into());
        assert!(client.with_state(|s| s.report_region_refetch(de_lat, de_lon, Some("Brandenburg"))));
        assert!(!client.with_state(|s| s.report_region_refetch(de_lat, de_lon, Some("Berlin"))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn out_of_order_report_completion_is_rejected() {
        let dir = scratch("report-race");
        let (lat, lon) = (52.40, 13.40);
        let client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        client.set_location(lat, lon, "Berlin".into(), false, "Europe/Berlin".into());
        let generation = client.with_state(|s| s.generation);
        let cache = client.with_state(|s| s.cache.clone());
        // While the Berlin report request is in flight, alerts resolve Brandenburg.
        client.with_state(|s| s.report_state = Some("Brandenburg".into()));
        let report = DwdReport {
            region: "Berlin".into(),
            area_name: "Berlin".into(),
            office: "DWD".into(),
            issued: "2026-12-23T08:00:00+01:00".into(),
            headline: "Berlin report".into(),
            synoptic: String::new(),
            warn_short: String::new(),
            warn_medium: String::new(),
            forecasts: Vec::new(),
        };
        client.finish_report(lat, lon, generation, None, Ok(Some(report))).unwrap();
        assert!(client.with_state(|s| s.report.is_none()));
        assert!(cache.load::<Option<DwdReport>>("report", lat, lon, MAX_AGE_SECS).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn map_layers_export_verified_legends_and_stable_timelines() {
        let dir = scratch("map-legends");
        let client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        client.set_location(52.52, 13.405, "Berlin".into(), false, "Europe/Berlin".into());
        let dwd = client.list_map_layers();
        assert_eq!(dwd.len(), 4);
        let temp = dwd.iter().find(|l| l.id == "model-temp").unwrap();
        assert_eq!(temp.kind, FfiMapLayerKind::Temperature);
        assert_eq!(temp.legend.style, FfiMapLayerLegendStyle::ColorScale);
        assert_eq!(temp.legend.unit, "°C");
        assert!(!temp.legend.period.is_empty() && !temp.legend.description.is_empty());
        assert!(temp.legend.stops.len() >= 10);
        let wind = dwd.iter().find(|l| l.id == "model-wind").unwrap();
        assert_eq!(wind.kind, FfiMapLayerKind::Wind);
        assert_eq!(wind.legend.style, FfiMapLayerLegendStyle::WindBarbs);
        assert_eq!(wind.legend.unit, "kt");
        assert!(wind.legend.stops.is_empty());
        let precip = dwd.iter().find(|l| l.id == "model-precip").unwrap();
        assert_eq!(precip.legend.unit, "mm / 3 h");
        assert!(precip.legend.stops.iter().any(|s| s.label == "0.1" || s.label == "0,1"));

        // Pre-seed capabilities so the FFI test never hits the network.
        let start = Utc::now() + chrono::Duration::hours(2);
        regenschirm_core::map_layers::cache_layer_time_capabilities(
            &regenschirm_core::map_layers::DWD_TEMP,
            regenschirm_core::map_layers::LayerTimeCapabilities {
                times: (0..4).map(|h| start + chrono::Duration::hours(h)).collect(),
                reference_time: None,
            },
        );
        let timeline = client.map_layer_timeline("model-temp".into(), Vec::new());
        assert!(timeline.iter().any(|s| s.is_model));
        assert!(timeline.windows(2).all(|w| !w[0].is_model || w[1].is_model));

        client.set_location(43.65, -79.38, "Toronto".into(), false, "America/Toronto".into());
        let eccc = client.list_map_layers();
        assert_eq!(eccc.len(), 4);
        let eccc_sat = eccc.iter().find(|l| l.id == "satellite").unwrap();
        assert_eq!(eccc_sat.kind, FfiMapLayerKind::Satellite);
        assert!(!eccc_sat.supports_time);
        let eccc_wind = eccc.iter().find(|l| l.id == "model-wind").unwrap();
        assert_eq!(eccc_wind.legend.style, FfiMapLayerLegendStyle::WindArrows);
        assert!(!eccc_wind.legend.stops.is_empty());
        assert_eq!(eccc.iter().find(|l| l.id == "model-precip").unwrap().legend.unit, "mm");

        client.set_location(40.71, -74.0, "New York".into(), false, "America/New_York".into());
        let nws = client.list_map_layers();
        assert_eq!(nws.len(), 4);
        let nws_sat = nws.iter().find(|l| l.id == "satellite").unwrap();
        assert_eq!(nws_sat.kind, FfiMapLayerKind::Satellite);
        assert!(!nws_sat.supports_time);
        assert_eq!(nws_sat.attribution, "NOAA nowCOAST");
        assert_eq!(nws_sat.legend.style, FfiMapLayerLegendStyle::Qualitative);
        let nws_wind = nws.iter().find(|l| l.id == "model-wind").unwrap();
        assert_eq!(nws_wind.legend.style, FfiMapLayerLegendStyle::WindBarbs);
        assert_eq!(nws.iter().find(|l| l.id == "model-precip").unwrap().legend.unit, "mm / 6 h");

        client.set_location(35.68, 139.69, "Tokyo".into(), false, "Asia/Tokyo".into());
        let jma = client.list_map_layers();
        assert_eq!(jma.len(), 1);
        assert_eq!(jma[0].kind, FfiMapLayerKind::Satellite);
        assert!(!jma[0].supports_time);
        assert_eq!(jma[0].legend.style, FfiMapLayerLegendStyle::ColorScale);
        assert!(!jma[0].legend.stops.is_empty());
        assert_eq!(jma[0].attribution, "JMA Himawari-9 / NASA GIBS");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swiss_map_layers_export_hail_layers_with_legends() {
        let dir = scratch("map-legends-ch");
        let client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        client.set_location(47.377, 8.542, "Zurich".into(), false, "Europe/Zurich".into());
        let layers = client.list_map_layers();
        assert_eq!(layers.len(), 2);
        let poh = layers.iter().find(|l| l.id == "hail-poh").expect("POH layer");
        assert_eq!(poh.kind, FfiMapLayerKind::Precipitation);
        assert_eq!(poh.attribution, "MeteoSwiss (OGD)");
        assert_eq!(poh.legend.style, FfiMapLayerLegendStyle::ColorScale);
        assert_eq!(poh.legend.unit, "%");
        assert!(!poh.legend.period.is_empty() && !poh.legend.description.is_empty());
        assert_eq!(poh.legend.stops.len(), 6);
        assert!(poh.legend.stops.iter().all(|s| !s.color_hex.is_empty()));
        let meshs = layers.iter().find(|l| l.id == "hail-meshs").expect("MESHS layer");
        assert_eq!(meshs.kind, FfiMapLayerKind::Precipitation);
        assert_eq!(meshs.attribution, "MeteoSwiss (OGD)");
        assert_eq!(meshs.legend.style, FfiMapLayerLegendStyle::ColorScale);
        assert_eq!(meshs.legend.unit, "mm");
        assert!(!meshs.legend.period.is_empty() && !meshs.legend.description.is_empty());
        assert_eq!(meshs.legend.stops.len(), 6);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn station_detail_uses_the_stations_own_timezone() {
        let now = DateTime::parse_from_rfc3339("2026-12-28T00:30:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let (date, last, tz, local) = station_detail_time(40.7128, -74.006, now);
        assert_eq!(tz, "-05:00");
        assert_eq!(date, "2026-12-27T00:00:00-05:00");
        assert_eq!(last, "2027-01-06T00:00:00-05:00");
        assert_eq!(local.date_naive().to_string(), "2026-12-27");
    }

    #[test]
    fn pick_now_overlay_selects_latest_frame_at_or_before_now() {
        let mk = |ts: &str, tag: u8| {
            (
                ts.to_string(),
                FfiRadarWidgetFrame {
                    label: ts.to_string(),
                    image: FfiRadarOverlayImage {
                        width: 1, height: 1, north: 1.0, south: 0.0, west: 0.0, east: 1.0,
                        rgba: vec![tag, 0, 0, 255],
                    },
                },
            )
        };
        let now = DateTime::parse_from_rfc3339("2026-12-28T12:02:00Z")
            .unwrap()
            .with_timezone(&Utc);
        // Past-only frames (e.g. NWS New York): picks the last frame (now), not the oldest!
        let past_only = vec![
            mk("2026-12-28T11:30:00Z", 1),
            mk("2026-12-28T11:45:00Z", 2),
            mk("2026-12-28T12:00:00Z", 3),
        ];
        assert_eq!(super::snapshot::pick_now_overlay(&past_only, now).unwrap().rgba[0], 3);

        // Past + future frames: picks the middle "now" frame.
        let mixed = vec![
            mk("2026-12-28T11:30:00Z", 1),
            mk("2026-12-28T12:00:00Z", 2),
            mk("2026-12-28T12:30:00Z", 3),
        ];
        assert_eq!(super::snapshot::pick_now_overlay(&mixed, now).unwrap().rgba[0], 2);

        // Empty frames -> None.
        assert!(super::snapshot::pick_now_overlay(&[], now).is_none());
    }

    #[test]
    fn finish_cached_saves_and_reloads_avalanche_negative_result() {
        let dir = scratch("avalanche-negative");
        let (lat, lon) = (52.52, 13.405);
        let client = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        client.set_location(lat, lon, "Berlin".into(), false, "Europe/Berlin".into());
        let generation = client.with_state(|s| s.generation);
        let cache = client.with_state(|s| s.cache.clone());
        client.finish_cached(
            lat, lon, generation, |_| true, "avalanche", ttl::AVALANCHE_TTL_SECS,
            Ok(None::<AvalancheReport>),
            |s, resp| s.avalanche = Some(resp.clone()),
            |resp| cache.save("avalanche", lat, lon, resp),
        ).unwrap();
        assert!(client.with_state(|s| matches!(s.avalanche, Some(None))));
        assert!(!client.stale_sources().avalanche);

        let reloaded = RegenschirmClient::new(dir.to_string_lossy().into_owned());
        reloaded.set_location(lat, lon, "Berlin".into(), false, "Europe/Berlin".into());
        assert!(reloaded.with_state(|s| matches!(s.avalanche, Some(None))));
        assert!(!reloaded.stale_sources().avalanche);
        let _ = std::fs::remove_dir_all(&dir);
    }

