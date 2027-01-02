use super::overlay::encode_png_rgba;
use super::projection::smhi_palette_rgba;
use super::*;
use base64::Engine;
use chrono::{DateTime, Duration, FixedOffset, Utc};

    #[test]
    fn png_encoder_round_trips_rgba_and_writes_valid_crc() {
        let rgba = vec![
            255, 0, 0, 191, 0, 0, 0, 0,
            0, 128, 255, 191, 10, 20, 30, 191,
        ];
        let png = encode_png_rgba(2, 2, &rgba).expect("encode");
        // Validate every chunk checksum independently (covers IHDR, IDAT and IEND).
        let crc_of = |bytes: &[u8]| -> u32 {
            let mut crc = 0xffff_ffffu32;
            for &byte in bytes {
                crc ^= byte as u32;
                for _ in 0..8 {
                    crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
                }
            }
            !crc
        };
        let mut pos = 8;
        let mut saw_idat = false;
        let mut ihdr_crc = 0;
        while pos + 12 <= png.len() {
            let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
            let kind = &png[pos + 4..pos + 8];
            let data = &png[pos + 8..pos + 8 + len];
            let stored = u32::from_be_bytes(
                png[pos + 8 + len..pos + 12 + len].try_into().unwrap(),
            );
            let mut type_and_data = Vec::with_capacity(4 + len);
            type_and_data.extend_from_slice(kind);
            type_and_data.extend_from_slice(data);
            assert_eq!(
                stored, crc_of(&type_and_data),
                "CRC for chunk {}", String::from_utf8_lossy(kind),
            );
            match kind {
                b"IHDR" => {
                    assert_eq!(data, [0, 0, 0, 2, 0, 0, 0, 2, 8, 6, 0, 0, 0]);
                    ihdr_crc = stored;
                }
                b"IDAT" => saw_idat |= !data.is_empty(),
                _ => {}
            }
            pos += 12 + len;
        }
        assert_eq!(pos, png.len(), "complete chunk stream");
        assert_eq!(ihdr_crc, 0x72b6_0d24, "known-good IHDR CRC");
        assert!(saw_idat, "non-empty IDAT chunk");
        assert!(png.ends_with(&[b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82]));
        let (w, h, decoded) = decode_png_rgba(&png).expect("decode");
        assert_eq!((w, h), (2, 2));
        assert_eq!(decoded, rgba);
        assert!(encode_png_rgba(2, 2, &[0; 8]).is_err());
        assert!(encode_png_rgba(0, 1, &[]).is_err());
    }

    #[test]
    fn compress_overlays_keeps_final_alpha() {
        let img = RadarOverlayImage {
            width: 1, height: 1, north: 1.0, south: 0.0, west: 0.0, east: 1.0,
            rgba: vec![255, 0, 0, 191],
        };
        let mut frames = RadarFrames {
            frames: vec![("2026-12-23T08:00:00+01:00".into(), RadarFrameData::Overlay(img))],
            has_forecast: true,
            quota: None,
        };
        frames.compress_overlays();
        let decoded = match &frames.frames[0].1 {
            RadarFrameData::Png { bytes, north, south, west, east, dim } => {
                assert!(!*dim, "stored overlays already carry final alpha");
                overlay_from_png(bytes, *north, *south, *west, *east, *dim).expect("decode")
            }
            _ => panic!("overlay was not compressed"),
        };
        assert_eq!(decoded.rgba, vec![255, 0, 0, 191]);
    }

    #[test]
    fn widget_fetch_indices_include_bounded_past_fallback() {
        let start = DateTime::parse_from_rfc3339("2026-11-22T23:00:00+01:00").unwrap();
        let timestamps: Vec<String> = (0..12)
            .map(|i| (start + Duration::minutes(5 * i)).to_rfc3339())
            .collect();
        let now = DateTime::parse_from_rfc3339("2026-11-22T23:12:00+01:00")
            .unwrap().with_timezone(&Utc);
        // Current index is 2: fallback past frames + current + evenly spaced future picks.
        let with_3 = widget_fetch_indices(&timestamps, now, 6, WIDGET_FALLBACK_5MIN);
        assert!(with_3.starts_with(&[0, 1, 2]));
        assert_eq!(*with_3.last().unwrap(), 11);
        let with_1 = widget_fetch_indices(&timestamps, now, 6, 1);
        assert!(with_1.starts_with(&[1, 2]));
        assert_eq!(*with_1.last().unwrap(), 11);
        // All future: nothing to fall back to, do not fetch forecast-only data.
        let future = timestamps[3..].to_vec();
        assert!(widget_fetch_indices(&future, now, 6, 3).is_empty());
    }

    #[test]
    fn widget_radar_indices_handle_future_past_and_custom_windows() {
        // 49 frames at 5-minute steps: -2 h .. +2 h around index 24 (23:10).
        let start = DateTime::parse_from_rfc3339("2026-11-22T21:10:00+01:00").unwrap();
        let timestamps: Vec<String> = (0..49)
            .map(|i| (start + Duration::minutes(5 * i)).to_rfc3339())
            .collect();
        let now = DateTime::parse_from_rfc3339("2026-11-22T23:12:00+01:00")
            .unwrap().with_timezone(&Utc);

        // Default window (0..+120): starts at now (24), ends at +120 (48), 6 frames.
        let future_picks = select_widget_radar_indices(&timestamps, now, 6);
        assert_eq!(future_picks.len(), 6);
        assert_eq!(future_picks[0], 24);
        assert_eq!(*future_picks.last().unwrap(), 48);

        // Custom past-only window (-60..0): starts at 12, ends at 24, 6 frames.
        let past_req = WidgetRadarRequest::new(-60, 0, 6);
        let past_picks = select_widget_radar_indices_for(&timestamps, now, past_req);
        assert_eq!(past_picks.len(), 6);
        assert_eq!(past_picks[0], 12);
        assert_eq!(*past_picks.last().unwrap(), 24);

        // Custom symmetric window (-60..+60): includes endpoints and always contains now (24).
        let both_req = WidgetRadarRequest::new(-60, 60, 6);
        let both_picks = select_widget_radar_indices_for(&timestamps, now, both_req);
        assert_eq!(both_picks.len(), 6);
        assert_eq!(both_picks[0], 12);
        assert_eq!(*both_picks.last().unwrap(), 36);
        assert!(both_picks.contains(&24), "must include now: {both_picks:?}");

        // Static request (max_frames = 1): returns only now.
        let static_picks = select_widget_radar_indices_for(
            &timestamps, now, WidgetRadarRequest::new(-60, 60, 1),
        );
        assert_eq!(static_picks, vec![24]);

        // Past-only radar (like NWS New York, 10-min steps, -110..0):
        // default future window automatically mirrors into the past and animates!
        let nws_start = DateTime::parse_from_rfc3339("2026-11-22T21:20:00+01:00").unwrap();
        let nws_ts: Vec<String> = (0..12)
            .map(|i| (nws_start + Duration::minutes(10 * i)).to_rfc3339())
            .collect();
        let nws_picks = select_widget_radar_indices(&nws_ts, now, 6);
        assert_eq!(nws_picks.len(), 6);
        assert_eq!(nws_picks[0], 0);
        assert_eq!(*nws_picks.last().unwrap(), 11);

        // Past-only radar with shorter future window (0..+60) mirrors to -60..0.
        let nws_60 = select_widget_radar_indices_for(
            &nws_ts, now, WidgetRadarRequest::new(0, 60, 6),
        );
        assert_eq!(nws_60.len(), 6);
        assert_eq!(nws_60[0], 5); // 22:10 = -60 min
        assert_eq!(*nws_60.last().unwrap(), 11); // 23:10 = now

        // Edge cases
        assert!(select_widget_radar_indices(&[], now, 6).is_empty());
        assert!(select_widget_radar_indices(&timestamps, now, 0).is_empty());
        // Single-frame radar (e.g. ARSO): returns that single frame.
        assert_eq!(select_widget_radar_indices(&timestamps[24..25], now, 6), vec![0]);
    }

    #[test]
    fn decode_fixture_frame() {
        let r: crate::api::RadarResponse =
            serde_json::from_str(include_str!("../../../../tests/fixtures/radar_small.json")).unwrap();
        let bbox = r.bbox.unwrap();
        let g = decode(&r.radar[0].precipitation_5, &bbox).unwrap();
        assert_eq!(g.width, 21);
        assert_eq!(g.height, 21);
        assert_eq!(g.values.len(), 441);
    }

    #[test]
    fn rejects_oversized_bbox_before_inflating() {
        let err = decode("eF5jGAWjYBTQEQAAA3IAAQ==", &[0, 0, 100_000, 100_000])
            .err().expect("oversized bbox");
        assert!(err.contains("too large"), "{err}");
        // i32 extremes overflow a u64 cell count without panicking.
        assert!(decode("eF5jGAWjYBTQEQAAA3IAAQ==", &[i32::MIN, i32::MIN, i32::MAX, i32::MAX]).is_err());
    }

    #[test]
    fn inflate_stops_one_byte_past_the_grid() {
        use std::io::Write;
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(&[0u8; 2000]).unwrap();
        let comp = enc.finish().unwrap();
        // 21x21 i16 grid expects 882 bytes; the payload holds 2000.
        assert_eq!(inflate_capped(&comp, 882).unwrap().len(), 883);
    }

    #[test]
    fn projection_matches_api_reference() {
        // radar_small.json was fetched for lat=52.52 lon=13.405,
        // bbox=[406,774,426,794], latlon_position={x:9.502,y:10.26}.
        let (cf, rf) = full_pixel(52.52, 13.405);
        let x = cf - 774.0;
        let y = rf - 406.0;
        assert!((x - 9.502).abs() < 0.02, "x={x}");
        assert!((y - 10.26).abs() < 0.02, "y={y}");
    }

    #[test]
    fn mercator_center() {
        let (lat, lon) = tile_pixel_latlon(0, 0, 0, 128.0, 128.0, 256.0);
        assert!(lat.abs() < 1e-9);
        assert!(lon.abs() < 1e-9);
    }

    #[test]
    fn color_scale() {
        assert_eq!(color_for(0), [0, 0, 0, 0]);
        assert_eq!(color_for(-3), [0, 0, 0, 0]);
        assert_eq!(color_for(1)[3], 191);       // light rain, opaque-ish
        assert_eq!(color_for(1000)[..3], [0xe0, 0x1b, 0x24]); // extreme
    }

    #[test]
    fn premul_argb_matches_color_for() {
        for v in -5..=300 {
            let [r, g, b, a] = color_for(v);
            let expected = if a == 0 {
                0
            } else {
                let scale = |c: u8| (c as u32 * a as u32 + 127) / 255;
                ((a as u32) << 24) | (scale(r) << 16) | (scale(g) << 8) | scale(b)
            };
            assert_eq!(premul_argb_for(v), expected, "mismatch at value {v}");
        }
    }

    #[test]
    fn viewport_lut_paints_wet_skips_dry_and_detects_miss() {
        let (cf, rf) = full_pixel(TEST_LAT, TEST_LON);
        let (c, r) = (cf.round() as i32, rf.round() as i32);
        let wet = RadarGrid { values: vec![50; 9], width: 3, height: 3, top: r - 1, left: c - 1 };
        let lut = ViewportLut::build(&wet, 64, 64, TEST_LAT, TEST_LON, 8.0, 0.0, 256.0);
        assert!(lut.has_overlap(), "Berlin grid must overlap Berlin viewport");

        let mut buf = vec![0u8; 64 * 64 * 4];
        lut.paint_argb32(&wet, &mut buf, 64 * 4);
        let center_off = (32 * 64 + 32) * 4;
        assert_eq!(
            &buf[center_off..center_off + 4],
            &premul_argb_for(50).to_ne_bytes(),
            "viewport center must paint Berlin rain pixel"
        );

        let dry = RadarGrid { values: vec![0; 9], width: 3, height: 3, top: r - 1, left: c - 1 };
        let mut dry_buf = vec![0u8; 64 * 64 * 4];
        lut.paint_argb32(&dry, &mut dry_buf, 64 * 4);
        assert!(dry_buf.iter().all(|&b| b == 0), "dry grid must stay transparent");

        let rotated = ViewportLut::build(&wet, 64, 64, TEST_LAT, TEST_LON, 8.0, 0.5, 256.0);
        assert!(rotated.has_overlap());
        let mut rot_buf = vec![0u8; 64 * 64 * 4];
        rotated.paint_argb32(&wet, &mut rot_buf, 64 * 4);
        assert_eq!(&rot_buf[center_off..center_off + 4], &premul_argb_for(50).to_ne_bytes());

        let outside = ViewportLut::build(&wet, 64, 64, 0.0, 0.0, 8.0, 0.0, 256.0);
        assert!(!outside.has_overlap(), "viewport at equator must not overlap Berlin grid");
    }

    #[test]
    fn viewport_lut_respects_tile_size() {
        // The same ground area is one zoom level lower with 512 px vector tiles;
        // both must map every viewport pixel to the same radar cell.
        let (cf, rf) = full_pixel(TEST_LAT, TEST_LON);
        let (c, r) = (cf.round() as i32, rf.round() as i32);
        let wet = RadarGrid { values: vec![50; 9], width: 3, height: 3, top: r - 1, left: c - 1 };
        let raster = ViewportLut::build(&wet, 64, 64, TEST_LAT, TEST_LON, 8.0, 0.0, 256.0);
        let vector = ViewportLut::build(&wet, 64, 64, TEST_LAT, TEST_LON, 7.0, 0.0, 512.0);
        let mut raster_buf = vec![0u8; 64 * 64 * 4];
        let mut vector_buf = vec![0u8; 64 * 64 * 4];
        raster.paint_argb32(&wet, &mut raster_buf, 64 * 4);
        vector.paint_argb32(&wet, &mut vector_buf, 64 * 4);
        assert_eq!(raster_buf, vector_buf);
        assert!(vector_buf.iter().any(|&b| b != 0), "wet grid must paint");
    }

    const TEST_LAT: f64 = 52.52;
    const TEST_LON: f64 = 13.405;

    fn at(min: i64) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339("2026-11-23T13:00:00+01:00").unwrap()
            + chrono::Duration::minutes(min)
    }

    fn test_frame(min: i64, value: i16) -> (String, RadarGrid) {
        let (cf, rf) = full_pixel(TEST_LAT, TEST_LON);
        let (c, r) = (cf.round() as i32, rf.round() as i32);
        let grid = RadarGrid {
            values: vec![value; 9], width: 3, height: 3,
            top: r - 1, left: c - 1,
        };
        (at(min).to_rfc3339(), grid)
    }

    /// The production path without the HTTP fetch: frames → samples → episode.
    fn nowcast_of(
        frames: &[(String, RadarGrid)],
        lat: f64,
        lon: f64,
        now: DateTime<Utc>,
    ) -> Option<Nowcast> {
        nowcast_from_samples(samples_from_frames(frames, lat, lon)?, now)
    }

    #[test]
    fn nowcast_starts_and_ends() {
        let frames = vec![
            test_frame(20, 0), test_frame(25, 0), test_frame(30, 0),
            test_frame(35, 2), test_frame(40, 9), test_frame(45, 1),
        ];
        let nc = nowcast_of(&frames, TEST_LAT, TEST_LON, at(30).with_timezone(&Utc));
        assert_eq!(nc, Some(Nowcast::Starting {
            starts_in_min: 5,
            ends_at: Some(at(45)),
        }));
    }

    #[test]
    fn nowcast_already_raining() {
        let frames = vec![
            test_frame(20, 4), test_frame(25, 3), test_frame(30, 2),
            test_frame(35, 1), test_frame(40, 0),
        ];
        let nc = nowcast_of(&frames, TEST_LAT, TEST_LON, at(30).with_timezone(&Utc));
        assert_eq!(nc, Some(Nowcast::Raining { ends_at: Some(at(35)) }));
    }

    #[test]
    fn nowcast_dry_and_coverage() {        let short = vec![test_frame(25, 0), test_frame(30, 1), test_frame(35, 0)];
        assert_eq!(nowcast_of(&short, TEST_LAT, TEST_LON, at(30).with_timezone(&Utc)), None);

        let covered: Vec<_> = (30..=145).step_by(5).map(|min| test_frame(min, 0)).collect();
        let nc = nowcast_of(&covered, TEST_LAT, TEST_LON, at(30).with_timezone(&Utc));
        assert_eq!(nc, Some(Nowcast::Dry));
        let mut gapped = covered.clone();
        gapped.remove(12);
        assert_eq!(nowcast_of(&gapped, TEST_LAT, TEST_LON, at(30).with_timezone(&Utc)), None);

        // Real Bright Sky answers end at "newest run + 2 h", and the run is
        // 4-9 minutes old: 9 minutes after minute 25 the last frame is 145.
        let live: Vec<_> = (25..=145).step_by(5).map(|min| test_frame(min, 0)).collect();
        let late = at(34).with_timezone(&Utc);
        assert_eq!(nowcast_of(&live, TEST_LAT, TEST_LON, late), Some(Nowcast::Dry));
        // Too little forecast is still not "dry for two hours".
        let short_run: Vec<_> = (25..=125).step_by(5).map(|min| test_frame(min, 0)).collect();
        assert_eq!(nowcast_of(&short_run, TEST_LAT, TEST_LON, late), None);

        // A wet frame older than 15 minutes is not current weather.
        let stale = vec![test_frame(0, 4), test_frame(150, 4)];
        assert_eq!(nowcast_of(&stale, TEST_LAT, TEST_LON, at(30).with_timezone(&Utc)), None);

        // Test grid is around Berlin; the origin is outside it.
        assert_eq!(nowcast_of(&covered, 0.0, 0.0, at(30).with_timezone(&Utc)), None);
        // No frame at or before "now".
        assert_eq!(nowcast_of(&covered[2..], TEST_LAT, TEST_LON, at(30).with_timezone(&Utc)), None);
        // Out-of-coverage 404 yields an empty RadarResponse without bbox.
        let empty = crate::api::RadarResponse { radar: Vec::new(), bbox: None };
        assert!(decode_all(&empty).unwrap().is_empty());
    }

    #[test]
    fn nowcast_accepts_quarter_hour_steps() {
        let quarter: Vec<_> = (30..=150).step_by(15).map(|min| test_frame(min, 0)).collect();
        assert_eq!(nowcast_of(&quarter, TEST_LAT, TEST_LON, at(30).with_timezone(&Utc)), Some(Nowcast::Dry));
        let mut gapped = quarter.clone();
        gapped.remove(4);
        assert_eq!(nowcast_of(&gapped, TEST_LAT, TEST_LON, at(30).with_timezone(&Utc)), None);
    }

    #[test]
    fn decode_all_caps_frame_count_and_total_cells() {
        let fixture: crate::api::RadarResponse =
            serde_json::from_str(include_str!("../../../../tests/fixtures/radar_small.json")).unwrap();
        let frame = fixture.radar[0].clone();
        let too_many = crate::api::RadarResponse {
            radar: (0..=MAX_FRAMES).map(|i| crate::api::RadarFrame {
                timestamp: format!("2026-11-23T13:{i:02}:00+01:00"),
                ..frame.clone()
            }).collect(),
            bbox: fixture.bbox.clone(),
        };
        assert!(matches!(decode_all(&too_many), Err(error) if error.contains("too many")));

        let bbox = [0, 0, 1999, 1999];
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut enc, &vec![0u8; 2000 * 2000 * 2]).unwrap();
        let payload = base64::engine::general_purpose::STANDARD.encode(enc.finish().unwrap());
        let big = crate::api::RadarFrame {
            timestamp: "2026-11-23T13:00:00+01:00".into(),
            precipitation_5: payload,
        };
        // 17 frames × 4M cells = 68M cells, past the 64M total cap.
        let too_large = crate::api::RadarResponse {
            radar: vec![big; 17],
            bbox: Some(bbox.to_vec()),
        };
        assert!(matches!(decode_all(&too_large), Err(error) if error.contains("too large")));
    }

    #[test]
    fn rain_rates_convert_units_and_drop_stale_samples() {
        let now = at(30).with_timezone(&Utc);
        let samples = vec![
            test_frame(25, 0), test_frame(30, 10), test_frame(35, 20), test_frame(40, 3),
        ].into_iter().map(|(ts, grid)| {
            let t = crate::api::parse_ts(&ts).unwrap();
            (t, grid.sample(TEST_LAT, TEST_LON).unwrap())
        }).collect::<Vec<_>>();
        let rates = rain_rates_from_samples(&samples, now);
        assert_eq!(rates.len(), 3, "current and future samples only");
        assert!((rates[0].1 - 1.2).abs() < 1e-9);
        assert!((rates[1].1 - 2.4).abs() < 1e-9);
        assert_eq!(rates[0].0, at(30));

        // Older than 15 minutes: stale feed yields no high-resolution series.
        let later = at(60).with_timezone(&Utc);
        assert!(rain_rates_from_samples(&samples, later).is_empty());
        // Exactly 15 minutes is still fresh; one second beyond is stale.
        let boundary = vec![(at(30), 10), (at(50), 20)];
        let now15 = at(45).with_timezone(&Utc);
        assert_eq!(rain_rates_from_samples(&boundary, now15).len(), 2);
        assert!(rain_rates_from_samples(&boundary, now15 + Duration::seconds(1)).is_empty());
        // No sample at or before now yet.
        assert!(rain_rates_from_samples(&samples[1..], at(20).with_timezone(&Utc)).is_empty());
        assert!(rain_rates_from_samples(&[], now).is_empty());
        // A single sample (or one beyond the lead-in horizon) cannot form a series.
        assert!(rain_rates_from_samples(&[(at(30), 10)], at(30).with_timezone(&Utc)).is_empty());
        let far_future = vec![(at(30), 10), (at(30) + Duration::minutes(126), 20)];
        assert!(rain_rates_from_samples(&far_future, at(30).with_timezone(&Utc)).is_empty());
        // Two fresh samples entirely in the past cannot form a forecast series.
        let past_only = vec![(at(25), 5), (at(30), 10)];
        assert!(rain_rates_from_samples(&past_only, at(32).with_timezone(&Utc)).is_empty());
        // Duplicate timestamps would make the lead-in span collapse to one millisecond.
        let duplicate = vec![(at(30), 10), (at(30), 20)];
        assert!(rain_rates_from_samples(&duplicate, at(30).with_timezone(&Utc)).is_empty());
    }

    #[test]
    fn frames_samples_cover_the_coordinate() {
        let frames = vec![test_frame(30, 4), test_frame(25, 2)];
        let samples = samples_from_frames(&frames, TEST_LAT, TEST_LON).expect("samples");
        assert_eq!(samples.len(), 2);
        assert_eq!(samples[0].1, 2, "sorted oldest first");
        assert_eq!(samples[1].1, 4);
        assert!(samples_from_frames(&frames, 0.0, 0.0).is_none());
    }

    #[test]
    fn samples_from_response_applies_the_same_caps() {
        let fixture: crate::api::RadarResponse =
            serde_json::from_str(include_str!("../../../../tests/fixtures/radar_small.json")).unwrap();
        let frame = fixture.radar[0].clone();
        let now = crate::api::parse_ts("2026-11-23T13:00:00+01:00").unwrap().with_timezone(&Utc);
        let too_many = crate::api::RadarResponse {
            radar: (0..=MAX_FRAMES).map(|i| crate::api::RadarFrame {
                timestamp: format!("2026-11-23T13:{i:02}:00+01:00"),
                ..frame.clone()
            }).collect(),
            bbox: fixture.bbox.clone(),
        };
        assert!(samples_from_response(&too_many, 52.52, 13.405, now).is_none());

        let bbox = [0, 0, 1999, 1999];
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut enc, &vec![0u8; 2000 * 2000 * 2]).unwrap();
        let payload = base64::engine::general_purpose::STANDARD.encode(enc.finish().unwrap());
        let big = crate::api::RadarFrame {
            timestamp: "2026-11-23T13:00:00+01:00".into(),
            precipitation_5: payload,
        };
        let too_large = crate::api::RadarResponse {
            radar: vec![big; 17],
            bbox: Some(bbox.to_vec()),
        };
        assert!(samples_from_response(&too_large, 52.52, 13.405, now).is_none());
    }

    #[test]
    fn berlin_rain_pixel_lands_at_mercator_centre() {
        let (cf, rf) = full_pixel(52.52, 13.405);
        let (c, r) = (cf.round() as i32, rf.round() as i32);
        let mut values = vec![0i16; 9];
        values[4] = 50;
        let grid = RadarGrid { values, width: 3, height: 3, top: r - 1, left: c - 1 };
        let img = render_mercator_rgba(&grid, 64).expect("rendered");
        assert!(img.width <= 64 && img.height <= 64 && img.width > 0);
        assert!(img.south < 52.52 && 52.52 < img.north, "lat in bbox: {:?}", (img.south, img.north));
        assert!(img.west < 13.405 && 13.405 < img.east);
        let cx = (img.width / 2) as usize;
        let cy = (img.height / 2) as usize;
        let off = (cy * img.width as usize + cx) * 4;
        assert_eq!(&img.rgba[off..off + 4], &color_rgba_for(50), "centre pixel");
        let corner = &img.rgba[0..4];
        assert_eq!(corner, &[0, 0, 0, 0], "dry corner stays transparent");
    }

    #[test]
    fn mercator_render_keeps_north_west_orientation() {
        let (cf, rf) = full_pixel(52.52, 13.405);
        let (c, r) = (cf.round() as i32, rf.round() as i32);
        let mut values = vec![0i16; 25];
        values[0] = 50; // row 0, col 0 = north-west cell
        let grid = RadarGrid { values, width: 5, height: 5, top: r - 2, left: c - 2 };
        let img = render_mercator_rgba(&grid, 64).expect("rendered");
        let mut wet = Vec::new();
        for py in 0..img.height as usize {
            for px in 0..img.width as usize {
                let off = (py * img.width as usize + px) * 4;
                if img.rgba[off + 3] != 0 { wet.push((px, py)); }
            }
        }
        assert!(!wet.is_empty(), "the wet cell must paint");
        let (cx, cy) = (img.width as usize / 2, img.height as usize / 2);
        assert!(
            wet.iter().all(|&(px, py)| px < cx && py < cy),
            "north-west cell must paint the upper-left: {wet:?}"
        );
    }

    #[test]
    fn png_overlay_samples_are_mercator_aware() {
        // Live GeoMet frame (radar over Toronto) frozen as a fixture.
        let bytes = include_bytes!("../../../../tests/fixtures/eccc_radar_frame.png");
        let (north, south, west, east) = mercator_m_bbox_to_latlon(
            -9_113_296.287742589, 5_135_478.077861387, -8_560_453.987542279, 5_688_320.378061695,
        );
        let img = overlay_from_png(bytes, north, south, west, east, true).expect("decoded PNG");
        assert_eq!(overlay_is_wet(&img, 43.64949, -79.37815), Some(true), "rain pixel");
        assert_eq!(overlay_is_wet(&img, 43.40334, -80.08623), Some(false), "transparent pixel");
        assert_eq!(overlay_is_wet(&img, 40.0, -79.0), None, "outside the crop");
    }

    #[test]
    fn overlay_is_wet_reads_the_northern_row_above_the_centre() {
        // Wet band only in the top (northern) rows: a point north of centre
        // must hit it, a point south of centre must stay dry (regression for
        // the flipped Y axis, which mirrored the sampling row).
        let mut rgba = vec![0u8; 100 * 100 * 4];
        for py in 0..10 {
            for px in 0..100 {
                rgba[(py * 100 + px) * 4 + 3] = 255;
            }
        }
        let img = RadarOverlayImage {
            width: 100, height: 100, north: 50.0, south: 40.0, west: 0.0, east: 10.0, rgba,
        };
        assert_eq!(overlay_is_wet(&img, 49.5, 5.0), Some(true), "north band");
        assert_eq!(overlay_is_wet(&img, 40.5, 5.0), Some(false), "south dry");
        assert_eq!(overlay_is_wet(&img, 60.0, 5.0), None, "outside");
    }

    #[test]
    fn crop_overlay_around_centres_on_point_and_caps_size() {
        let mut rgba = vec![0u8; 200 * 200 * 4];
        // Wet 2x2 block where (45°, 5°) lands in Mercator space (the exact
        // centre sits on a pixel boundary, so cover both neighbours).
        for py in 104..=105 {
            for px in 99..=100 {
                rgba[(py * 200 + px) * 4 + 3] = 255;
            }
        }
        let img = RadarOverlayImage {
            width: 200, height: 200, north: 50.0, south: 40.0, west: 0.0, east: 10.0, rgba,
        };
        let cropped = crop_overlay_around(&img, 45.0, 5.0, 20_000.0, 50).expect("crop");
        assert!(cropped.width.max(cropped.height) <= 50, "{}x{}", cropped.width, cropped.height);
        assert!(cropped.south < 45.0 && 45.0 < cropped.north, "{:?}", (cropped.south, cropped.north));
        assert!(cropped.west < 5.0 && 5.0 < cropped.east);
        assert_eq!(overlay_is_wet(&cropped, 45.0, 5.0), Some(true), "centre pixel survives");
        assert!(crop_overlay_around(&img, 60.0, 5.0, 20_000.0, 50).is_none());
        // A radius covering the whole overlay keeps the bounds (downscaled).
        let whole = crop_overlay_around(&img, 45.0, 5.0, 5_000_000.0, 200).expect("whole");
        assert_eq!((whole.width, whole.height), (200, 200));
    }

    #[test]
    fn response_samples_skip_frames_older_than_fifteen_minutes() {
        let resp: crate::api::RadarResponse =
            serde_json::from_str(include_str!("../../../../tests/fixtures/radar_small.json")).unwrap();
        let first = crate::api::parse_ts(&resp.radar[0].timestamp).unwrap();
        let now = first.with_timezone(&Utc) + Duration::minutes(30);
        let samples = samples_from_response(&resp, 52.52, 13.405, now).expect("samples");
        assert!(!samples.is_empty());
        let cutoff = first + Duration::minutes(15);
        assert!(samples.iter().all(|(ts, _)| *ts >= cutoff));
    }

    #[test]
    fn decodes_png_fixtures() {
        let (w, h, rgba) = decode_png_rgba(include_bytes!("../../../../tests/fixtures/png_rgba.png")).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(&rgba[0..4], &[255, 0, 0, 255]);
        assert_eq!(&rgba[4..8], &[0, 255, 0, 0]);
        assert_eq!(&rgba[8..12], &[0, 0, 255, 128]);
        let (w, h, rgba) = decode_png_rgba(include_bytes!("../../../../tests/fixtures/png_rgb_sub.png")).unwrap();
        assert_eq!((w, h), (2, 1));
        assert_eq!(&rgba[0..4], &[10, 20, 30, 255]);
        assert_eq!(&rgba[4..8], &[15, 25, 35, 255], "Sub filter must accumulate");
        let (_w, _h, rgba) = decode_png_rgba(include_bytes!("../../../../tests/fixtures/png_palette.png")).unwrap();
        assert_eq!(&rgba[0..4], &[255, 0, 0, 255]);
        assert_eq!(&rgba[4..8], &[0, 255, 0, 255]);
        assert!(decode_png_rgba(b"not a png").is_err());
        assert!(decode_png_rgba(&include_bytes!("../../../../tests/fixtures/png_rgba.png")[..20]).is_err());
        // A remote 100k x 100k header must be rejected before inflating.
        let mut huge = include_bytes!("../../../../tests/fixtures/png_rgba.png").to_vec();
        huge[16..20].copy_from_slice(&100_000u32.to_be_bytes());
        huge[20..24].copy_from_slice(&100_000u32.to_be_bytes());
        assert!(decode_png_rgba(&huge).is_err());
    }

    #[test]
    fn decodes_up_average_and_paeth_png_filters() {
        use std::io::Write;
        fn encode_png(rows: &[Vec<u8>], channels: usize, filters: &[u8]) -> Vec<u8> {
            let stride = rows[0].len();
            let mut raw = Vec::new();
            for (y, row) in rows.iter().enumerate() {
                let filter = filters[y];
                raw.push(filter);
                for x in 0..stride {
                    let a: i32 = if x >= channels { row[x - channels] as i32 } else { 0 };
                    let b: i32 = if y > 0 { rows[y - 1][x] as i32 } else { 0 };
                    let c: i32 = if x >= channels && y > 0 { rows[y - 1][x - channels] as i32 } else { 0 };
                    let pred: i32 = match filter {
                        0 => 0,
                        1 => a,
                        2 => b,
                        3 => (a + b) / 2,
                        4 => {
                            let p = a + b - c;
                            let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
                            if pa <= pb && pa <= pc { a } else if pb <= pc { b } else { c }
                        }
                        _ => 0,
                    };
                    raw.push(row[x].wrapping_sub(pred as u8));
                }
            }
            let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            z.write_all(&raw).unwrap();
            let idat = z.finish().unwrap();
            let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
            let mut chunk = |kind: &[u8; 4], data: &[u8]| {
                png.extend_from_slice(&(data.len() as u32).to_be_bytes());
                png.extend_from_slice(kind);
                png.extend_from_slice(data);
                png.extend_from_slice(&[0, 0, 0, 0]); // decoder ignores CRC
            };
            let mut ihdr = Vec::new();
            ihdr.extend_from_slice(&(rows[0].len() as u32 / channels as u32).to_be_bytes());
            ihdr.extend_from_slice(&(rows.len() as u32).to_be_bytes());
            ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
            chunk(b"IHDR", &ihdr);
            chunk(b"IDAT", &idat);
            chunk(b"IEND", &[]);
            png
        }
        let row = |seed: u8| -> Vec<u8> {
            (0..16).map(|i| seed.wrapping_mul(17).wrapping_add(i as u8 * 13)).collect()
        };
        let rows = vec![row(1), row(2), row(3), row(4)];
        let png = encode_png(&rows, 4, &[0, 2, 3, 4]);
        let (w, h, rgba) = decode_png_rgba(&png).expect("filters 2/3/4 decode");
        assert_eq!((w, h), (4, 4));
        let expected: Vec<u8> = rows.concat();
        assert_eq!(rgba, expected);
    }

    #[test]
    fn decodes_subbyte_palette_pngs_and_rejects_16bit_or_interlaced() {
        use std::io::Write;
        #[allow(clippy::too_many_arguments)]
        fn make_png(w: u32, h: u32, bd: u8, ct: u8, interlace: u8, plte: &[u8], trns: &[u8], rows: &[Vec<u8>]) -> Vec<u8> {
            let mut raw = Vec::new();
            for row in rows {
                raw.push(0);
                raw.extend_from_slice(row);
            }
            let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            z.write_all(&raw).unwrap();
            let idat = z.finish().unwrap();
            let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
            let mut chunk = |kind: &[u8; 4], data: &[u8]| {
                png.extend_from_slice(&(data.len() as u32).to_be_bytes());
                png.extend_from_slice(kind);
                png.extend_from_slice(data);
                png.extend_from_slice(&[0, 0, 0, 0]);
            };
            let mut ihdr = Vec::new();
            ihdr.extend_from_slice(&w.to_be_bytes());
            ihdr.extend_from_slice(&h.to_be_bytes());
            ihdr.extend_from_slice(&[bd, ct, 0, 0, interlace]);
            chunk(b"IHDR", &ihdr);
            if !plte.is_empty() { chunk(b"PLTE", plte); }
            if !trns.is_empty() { chunk(b"tRNS", trns); }
            chunk(b"IDAT", &idat);
            chunk(b"IEND", &[]);
            png
        }
        // 1-bit palette (MSB-first): 1, 0, 1, 1 -> 0b1011_0000
        let p1 = make_png(4, 1, 1, 3, 0, &[10, 20, 30, 40, 50, 60], &[0, 255], &[vec![0b1011_0000]]);
        let (_, _, rgba1) = decode_png_rgba(&p1).expect("1-bit palette");
        assert_eq!(&rgba1[0..4], &[40, 50, 60, 255]);
        assert_eq!(&rgba1[4..8], &[10, 20, 30, 0]);
        assert_eq!(&rgba1[8..12], &[40, 50, 60, 255]);
        assert_eq!(&rgba1[12..16], &[40, 50, 60, 255]);
        // 2-bit palette (MSB-first): 3, 2, 1, 0 -> 0b11_10_01_00
        let pal = &[0, 0, 0, 1, 1, 1, 2, 2, 2, 3, 3, 3];
        let p2 = make_png(4, 1, 2, 3, 0, pal, &[0, 128, 200, 255], &[vec![0b11_10_01_00]]);
        let (_, _, rgba2) = decode_png_rgba(&p2).expect("2-bit palette");
        assert_eq!(&rgba2[0..4], &[3, 3, 3, 255]);
        assert_eq!(&rgba2[4..8], &[2, 2, 2, 200]);
        assert_eq!(&rgba2[8..12], &[1, 1, 1, 128]);
        assert_eq!(&rgba2[12..16], &[0, 0, 0, 0]);
        // 4-bit palette (MSB-first): 2, 1, 3 -> [0x21, 0x30]
        let p4 = make_png(3, 1, 4, 3, 0, pal, &[0, 255, 255, 255], &[vec![0x21, 0x30]]);
        let (_, _, rgba4) = decode_png_rgba(&p4).expect("4-bit palette");
        assert_eq!(&rgba4[0..4], &[2, 2, 2, 255]);
        assert_eq!(&rgba4[4..8], &[1, 1, 1, 255]);
        assert_eq!(&rgba4[8..12], &[3, 3, 3, 255]);
        // 4-bit greyscale (MSB-first): 0, 8, 15 -> [0x08, 0xF0]; sample >= 2
        // used to overflow u8 in `sample * 255`.
        let g4 = make_png(3, 1, 4, 0, 0, &[], &[], &[vec![0x08, 0xF0]]);
        let (_, _, rgba_g4) = decode_png_rgba(&g4).expect("4-bit greyscale");
        assert_eq!(&rgba_g4[0..4], &[0, 0, 0, 255]);
        assert_eq!(&rgba_g4[4..8], &[136, 136, 136, 255]);
        assert_eq!(&rgba_g4[8..12], &[255, 255, 255, 255]);
        // 16-bit and interlaced PNGs stay rejected.
        let p16 = make_png(1, 1, 16, 6, 0, &[], &[], &[vec![0; 8]]);
        assert!(decode_png_rgba(&p16).is_err(), "16-bit rejected");
        let pi = make_png(1, 1, 8, 6, 1, &[], &[], &[vec![0; 4]]);
        assert!(decode_png_rgba(&pi).is_err(), "interlaced rejected");
    }

    #[test]
    fn tm_roundtrip_stockholm() {
        let (x, y) = tm_forward(59.3293, 18.0686);
        // Stockholm in SWEREF99 TM is around E 674k, N 6585k.
        assert!((x - 674_000.0).abs() < 5_000.0, "E={x}");
        assert!((y - 6_580_743.0).abs() < 5_000.0, "N={y}");
        let (lat, lon) = tm_inverse(x, y);
        assert!((lat - 59.3293).abs() < 1e-6, "lat={lat}");
        assert!((lon - 18.0686).abs() < 1e-6, "lon={lon}");
        let (lat2, lon2) = tm_inverse(SMHI_RADAR_E0 + 100_000.0, SMHI_RADAR_N0 + 100_000.0);
        assert!(lat2 > 54.5 && lat2 < 56.0 && lon2 > 10.0 && lon2 < 13.0, "{lat2},{lon2}");
    }

    #[test]
    fn smhi_reprojection_drops_black_logo_and_mask() {
        // All-black source like the SMHI logo/background; the blue block is rain.
        let mut rgba = vec![0u8; 4 * 4 * 4];
        for chunk in rgba.as_chunks_mut::<4>().0 {
            chunk.copy_from_slice(&[0, 0, 0, 255]);
        }
        for y in 0..2 {
            for x in 0..2 {
                let i = (y * 4 + x) * 4;
                rgba[i..i + 4].copy_from_slice(&[0, 90, 255, 255]);
            }
        }
        let img = smhi_tm_to_mercator(&rgba, 4, 4, 64).expect("reprojected");
        assert!(
            img.rgba.as_chunks::<4>().0.iter().any(|p| *p == color_rgba_for(10)),
            "blue rain must survive in the shared palette"
        );
        assert!(
            !img.rgba.as_chunks::<4>().0.iter().any(|p| p[0] == 0 && p[1] == 0 && p[2] == 0 && p[3] > 0),
            "black logo/background must be transparent"
        );
    }

    #[test]
    fn smhi_palette_maps_onto_the_shared_scale() {
        assert_eq!(smhi_palette_rgba(181, 181, 181), Some(color_rgba_for(1)));
        assert_eq!(smhi_palette_rgba(0, 170, 255), Some(color_rgba_for(1)));
        assert_eq!(smhi_palette_rgba(0, 90, 255), Some(color_rgba_for(10)));
        assert_eq!(smhi_palette_rgba(0, 128, 0), Some(color_rgba_for(30)));
        assert_eq!(smhi_palette_rgba(10, 218, 10), Some(color_rgba_for(60)));
        assert_eq!(smhi_palette_rgba(255, 246, 15), Some(color_rgba_for(60)));
        assert_eq!(smhi_palette_rgba(255, 120, 0), Some(color_rgba_for(100)));
        assert_eq!(smhi_palette_rgba(215, 0, 0), Some(color_rgba_for(200)));
        assert_eq!(smhi_palette_rgba(1, 2, 3), None);
    }

    #[test]
    fn provider_png_alpha_is_capped_like_dwd() {
        let img = overlay_from_png(
            include_bytes!("../../../../tests/fixtures/png_rgba.png"),
            60.0, 40.0, 5.0, 15.0, true,
        ).expect("overlay");
        assert_eq!(img.rgba[3], 191, "fully opaque rain becomes 75 %");
        assert_eq!(img.rgba[7], 0, "transparent stays transparent");
        // 128 * 191 / 255 = 95
        assert_eq!(img.rgba[11], 95);
    }

    #[test]
    fn overlay_paint_blends_neighbours() {
        let overlay = RadarOverlayImage {
            width: 2,
            height: 1,
            north: 85.0511287798,
            south: -85.0511287798,
            west: -180.0,
            east: 180.0,
            rgba: vec![255, 0, 0, 255, 0, 0, 255, 255],
        };
        let mut buf = vec![0u8; 2 * 4];
        paint_overlay_argb32(&overlay, &mut buf, 8, 2, 1, 0.0, 0.0, 0.0, 0.0, 256.0);
        for pixel in buf.as_chunks::<4>().0 {
            let v = u32::from_ne_bytes(*pixel);
            let (a, r, b) = (v >> 24, (v >> 16) & 0xff, v & 0xff);
            assert!(a > 0, "pixel must be painted: {v:08x}");
            assert!(r > 0 && b > 0, "expect a red/blue blend: {v:08x}");
        }
    }

    #[test]
    fn smhi_reprojection_keeps_orientation() {
        // 4x4 TM image, NW quadrant red: must land upper-left in Mercator.
        let mut rgba = vec![0u8; 4 * 4 * 4];
        for y in 0..2 {
            for x in 0..2 {
                let i = (y * 4 + x) * 4;
                rgba[i..i + 4].copy_from_slice(&[255, 0, 0, 255]);
            }
        }
        let img = smhi_tm_to_mercator(&rgba, 4, 4, 64).expect("reprojected");
        assert!(img.width > 0 && img.height > 0);
        assert!(img.south < 59.3 && 59.3 < img.north, "Stockholm lat inside {:?}", (img.south, img.north));
        assert!(img.west < 18.07 && 18.07 < img.east, "Stockholm lon inside {:?}", (img.west, img.east));
        let mut wet = Vec::new();
        for py in 0..img.height as usize {
            for px in 0..img.width as usize {
                let i = (py * img.width as usize + px) * 4;
                if img.rgba[i + 3] != 0 { wet.push((px, py)); }
            }
        }
        assert!(!wet.is_empty(), "red quadrant must paint somewhere");
        let (cx, cy) = (img.width as usize / 2, img.height as usize / 2);
        // TM north-half maps below the Mercator midline (lat 62 < mid-lat ~64),
        // so only the west-half + upper-two-thirds bounds are asserted.
        assert!(
            wet.iter().all(|&(px, py)| px < cx && py < cy * 5 / 4),
            "NW source cell must paint upper-left area"
        );
        assert!(wet.contains(&(0, 0)), "top-left corner must be wet");
        assert!(!wet.contains(&(img.width as usize - 1, img.height as usize - 1)), "bottom-right must be dry");
    }

    #[test]
    fn overlay_paint_and_downscale() {
        let (w, h, rgba) = (2u32, 2u32, vec![255u8, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255]);
        let (nw, nh, small) = downscale_rgba(&rgba, w, h, 1);
        assert_eq!((nw, nh), (1, 1));
        assert_eq!(&small[0..4], &[255, 0, 0, 255]);
        let overlay = RadarOverlayImage {
            width: 1, height: 1, north: 60.0, south: 59.0, west: 17.0, east: 19.0,
            rgba: vec![255, 0, 0, 255],
        };
        let mut buf = vec![0u8; 16 * 16 * 4];
        paint_overlay_argb32(&overlay, &mut buf, 16 * 4, 16, 16, 59.5, 18.0, 1.0, 0.0, 256.0);
        let center = (8 * 16 + 8) * 4;
        assert_ne!(&buf[center..center + 4], &[0, 0, 0, 0], "centre must paint Stockholm");
        let corner = 0;
        assert_eq!(&buf[corner..corner + 4], &[0, 0, 0, 0], "corner stays transparent");
    }

    #[test]
    fn mercator_m_bbox_roundtrip() {
        const R: f64 = 6378137.0;
        let cases: [(f64, f64); 4] =
            [(40.713, -74.006), (0.0, 0.0), (49.28, -123.12), (52.52, 13.405)];
        for (lat, lon) in cases {
            let x = lon.to_radians() * R;
            let y = R * (lat.to_radians().tan() + 1.0 / lat.to_radians().cos()).ln();
            let half = 150_000.0;
            let (north, south, west, east) =
                mercator_m_bbox_to_latlon(x - half, y - half, x + half, y + half);
            assert!(south < lat && lat < north, "{lat},{lon}: {south}..{north}");
            assert!(west < lon && lon < east, "{lat},{lon}: {west}..{east}");
            assert!(east - west > 0.5 && east - west < 10.0, "width {}", east - west);
        }
    }

    #[test]
    fn meteoswiss_lv95_to_mercator_covers_switzerland_and_paints_palette() {
        let values = vec![2.5f64; 710 * 640];
        let expected = color_rgba_for((2.5f64 / 0.12).round().clamp(1.0, i16::MAX as f64) as i16);
        let img = meteoswiss_lv95_to_mercator(&values, 710, 640, 256, |rate| {
            (rate > 0.0).then(|| {
                color_rgba_for((rate / 0.12).round().clamp(1.0, i16::MAX as f64) as i16)
            })
        })
        .expect("overlay");
        assert!(img.width > 0 && img.height > 0 && img.width <= 256 && img.height <= 256);
        assert!(img.south < 47.3769 && 47.3769 < img.north, "{}..{}", img.south, img.north);
        assert!(img.west < 8.5417 && 8.5417 < img.east, "{}..{}", img.west, img.east);
        let mut painted = 0usize;
        for pixel in img.rgba.as_chunks::<4>().0 {
            if pixel[3] != 0 {
                painted += 1;
                assert_eq!(pixel, &expected);
            }
        }
        assert!(painted > 0, "positive rain must paint pixels");
    }

    #[test]
    fn meteoswiss_lv95_to_mercator_keeps_zero_and_nan_transparent() {
        let zero = vec![0.0f64; 710 * 640];
        let zero_img = meteoswiss_lv95_to_mercator(&zero, 710, 640, 64, |rate| {
            (rate > 0.0).then(|| color_rgba_for(1))
        })
        .expect("zero overlay");
        assert!(zero_img.rgba.iter().all(|&b| b == 0));

        let nan = vec![f64::NAN; 710 * 640];
        let nan_img = meteoswiss_lv95_to_mercator(&nan, 710, 640, 64, |_| Some([255, 0, 0, 255]))
            .expect("nan overlay");
        assert!(nan_img.rgba.iter().all(|&b| b == 0));
    }

    #[test]
    fn lv95_wgs84_roundtrip_matches_switzerland() {
        for (lat, lon) in [(46.9480, 7.4474), (47.3769, 8.5417), (46.2044, 6.1432)] {
            let (e, n) = crate::provider::projection::wgs84_to_lv95(lat, lon);
            let (lat2, lon2) = crate::provider::projection::lv95_to_wgs84(e, n);
            assert!((lat2 - lat).abs() < 0.002, "{lat} -> {lat2}");
            assert!((lon2 - lon).abs() < 0.002, "{lon} -> {lon2}");
        }
    }
