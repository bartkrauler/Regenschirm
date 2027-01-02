//! Shared provider-infrastructure tests: routing/capabilities, attribution,
//! response merging, local-time handling and the HTTP body cache.

use super::fetch::{
    MarkFallback, mark_open_meteo_hourly, merge_horizon_extension, with_open_meteo_fallback,
};
use super::http_cache::{prune_body_cache, CachedBody, MAX_BODY_CACHE_ENTRIES};
use super::time::dwd_day_window;
use super::*;
use crate::api::{CurrentResponse, WeatherResponse};
use std::collections::HashMap;
use std::time::{Duration as StdDuration, Instant};


#[test]
fn open_meteo_hourly_is_flagged_only_for_national_providers() {
    let response = || WeatherResponse {
        weather: Vec::new(),
        fallback: false,
        days4_10_open_meteo: false,
        daily: Vec::new(),
        hourly_open_meteo: false,
        confidence: Vec::new(),
        confidence_open_meteo: false,
    };
    for id in [ProviderId::Chmi, ProviderId::Imgw, ProviderId::Anm, ProviderId::Knmi, ProviderId::Rmi, ProviderId::HungaroMet] {
        assert!(mark_open_meteo_hourly(id, response()).hourly_open_meteo, "{id:?}");
    }
    assert!(!mark_open_meteo_hourly(ProviderId::OpenMeteo, response()).hourly_open_meteo);
}

#[test]
fn wms_box_keeps_the_ground_radius_far_north() {
    // 150 km radius = 300 km diameter ≈ 2.7 degrees of latitude, at the
    // equator and at 60°N alike (Mercator metres stretch with latitude).
    for lat in [0.0, 60.0] {
        let (_, _, _, _, north, south, _, _) = wms_mercator_box(lat, 10.0, 150_000.0);
        let span = north - south;
        assert!((span - 2.695).abs() < 0.02, "lat {lat}: {span}");
    }
}

#[test]
fn widget_radar_limit_keeps_only_selected_frames() {
    use crate::radar::WidgetRadarRequest;
    let start = chrono::DateTime::parse_from_rfc3339("2026-11-22T23:00:00+01:00").unwrap();
    let timestamps: Vec<String> = (0..12)
        .map(|i| (start + chrono::Duration::minutes(5 * i)).to_rfc3339())
        .collect();
    let now = chrono::DateTime::parse_from_rfc3339("2026-11-22T23:12:00+01:00")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let items: Vec<usize> = (0..12).collect();
    let req6 = WidgetRadarRequest::new(0, 120, 6);
    // Live frame + earlier fallback past frames + evenly spaced future picks.
    assert_eq!(
        limit_radar_frames(items.clone(), &timestamps, now, Some(req6), 1),
        vec![1, 2, 4, 6, 7, 9, 11],
    );
    assert_eq!(
        limit_radar_frames(items.clone(), &timestamps, now, Some(req6), 3),
        vec![0, 1, 2, 4, 6, 7, 9, 11],
    );
    assert_eq!(
        limit_radar_frames(items.clone(), &timestamps, now, Some(WidgetRadarRequest::new(0, 0, 1)), 1),
        vec![1, 2],
    );
    assert_eq!(limit_radar_frames(items.clone(), &timestamps, now, None, 1), items);

    // All candidates in the future: never fetch or show forecast-only data.
    let future: Vec<String> = timestamps[3..].to_vec();
    assert!(limit_radar_frames(items[3..].to_vec(), &future, now, Some(req6), 3).is_empty());
}

#[test]
fn widget_radar_finalize_uses_fallback_and_requires_current_frame() {
    use crate::radar::{RadarFrameData, RadarFrames, RadarOverlayImage, WidgetRadarRequest};
    let now = chrono::DateTime::parse_from_rfc3339("2026-11-22T22:12:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let frame = |ts: &str| (
        ts.to_string(),
        RadarFrameData::Overlay(RadarOverlayImage {
            width: 1, height: 1, north: 1.0, south: 0.0, west: 0.0, east: 1.0,
            rgba: Vec::new(),
        }),
    );
    let radar = |timestamps: &[&str], has_forecast: bool| RadarFrames {
        frames: timestamps.iter().map(|ts| frame(ts)).collect(),
        has_forecast,
        quota: None,
    };
    let default_req = WidgetRadarRequest::default();

    // Current frame missing: the fallback past frame becomes the current frame.
    let fallback = finalize_widget_frames(
        radar(&["2026-11-22T23:05:00+01:00", "2026-11-22T23:25:00+01:00"], true),
        now,
        default_req,
    );
    assert_eq!(
        fallback.timestamps(),
        vec!["2026-11-22T23:05:00+01:00", "2026-11-22T23:25:00+01:00"],
    );
    assert!(fallback.has_forecast);

    // Multi-slot publication lag: only the oldest fallback past frame survived.
    let lagged = finalize_widget_frames(
        radar(&["2026-11-22T23:00:00+01:00", "2026-11-22T23:25:00+01:00"], true),
        now,
        default_req,
    );
    assert_eq!(lagged.timestamps()[0], "2026-11-22T23:00:00+01:00");
    assert!(lagged.has_forecast);

    // Only forecast frames delivered: nothing is shown as "now".
    let forecast_only = finalize_widget_frames(
        radar(&["2026-11-22T23:25:00+01:00"], true), now, default_req,
    );
    assert!(forecast_only.frames.is_empty());
    assert!(!forecast_only.has_forecast);

    // Past-only delivery with multiple frames animates them and clears forecast flag.
    let past_only = finalize_widget_frames(
        radar(
            &[
                "2026-11-22T22:50:00+01:00",
                "2026-11-22T23:00:00+01:00",
                "2026-11-22T23:10:00+01:00",
            ],
            true,
        ),
        now,
        default_req,
    );
    assert_eq!(past_only.frames.len(), 3);
    assert!(!past_only.has_forecast);
}

#[test]
fn widget_radar_frames_rejects_dwd() {
    let err = match widget_radar_frames(
        52.52,
        13.405,
        "100km",
        crate::radar::WidgetRadarRequest::default(),
    ) {
        Err(err) => err,
        Ok(_) => panic!("DWD widget radar must error instead of returning empty"),
    };
    assert!(err.contains("DWD"), "{err}");
}

#[test]
fn active_attribution_follows_the_place_and_used_sources() {
    let names = |list: Vec<(&'static str, &'static str)>| {
        list.into_iter().map(|(name, _)| name).collect::<Vec<_>>()
    };
    assert!(active_attribution(None, UsedSources::default()).is_empty());

    // New York: NWS only, no DWD or German extras.
    let nws = names(active_attribution(
        Some(ProviderId::Nws),
        UsedSources { air: true, sun: true, alerts: true, ..UsedSources::default() },
    ));
    assert!(nws.iter().any(|n| n.contains("National Weather Service")), "{nws:?}");
    assert!(!nws.iter().any(|n| n.contains("DWD")), "{nws:?}");
    assert!(nws.iter().any(|n| n.contains("Open-Meteo")), "{nws:?}");
    assert!(!nws.iter().any(|n| n.contains("sunrise-sunset")), "{nws:?}");
    // NWS places have the radar map, so the map credits belong here.
    assert!(nws.iter().any(|n| n.contains("OpenFreeMap")), "map sources: {nws:?}");

    let nws_only = names(active_attribution(Some(ProviderId::Nws), UsedSources::default()));
    assert_eq!(
        nws_only,
        vec![
            "NOAA / National Weather Service",
            "OpenFreeMap",
            "© OpenMapTiles",
            "Data from OpenStreetMap",
        ]
    );

    // Stockholm: SMHI plus VMA when civil warnings were actually loaded.
    let smhi = names(active_attribution(
        Some(ProviderId::Smhi),
        UsedSources { alerts: true, ..UsedSources::default() },
    ));
    assert!(smhi.iter().any(|n| n.contains("SMHI")), "{smhi:?}");
    assert!(smhi.iter().any(|n| n.contains("VMA")), "{smhi:?}");
    assert!(!smhi.iter().any(|n| n.contains("DWD")), "{smhi:?}");

    // Germany: DWD first, no duplicated Open-Meteo entries.
    let dwd = names(active_attribution(
        Some(ProviderId::Dwd),
        UsedSources { air: true, pressure: true, alerts: true, ..UsedSources::default() },
    ));
    assert!(dwd.first().is_some_and(|n| n.contains("DWD")), "{dwd:?}");
    assert_eq!(
        dwd.iter().filter(|n| n.contains("Open-Meteo")).count(),
        1,
        "{dwd:?}",
    );

    // Austria has no radar but warning polygons, so it gets the map and
    // its OpenFreeMap/OpenMapTiles/OpenStreetMap credits.
    let at = names(active_attribution(Some(ProviderId::GeoSphere), UsedSources::default()));
    assert_eq!(
        at,
        vec![
            "GeoSphere Austria (CC BY 4.0)",
            "OpenFreeMap",
            "© OpenMapTiles",
            "Data from OpenStreetMap",
        ]
    );

    // Open-Meteo fallback lists itself once, not twice.
    let om = names(active_attribution(
        Some(ProviderId::OpenMeteo),
        UsedSources { air: true, pressure: true, ..UsedSources::default() },
    ));
    assert_eq!(om.iter().filter(|n| n.contains("Open-Meteo")).count(), 1, "{om:?}");

    // A DWD place served through the Open-Meteo fallback credits Open-Meteo
    // even when air quality and pressure were not loaded.
    let fallback = names(active_attribution(
        Some(ProviderId::Dwd),
        UsedSources { fallback: true, ..UsedSources::default() },
    ));
    assert_eq!(
        fallback.iter().filter(|n| n.contains("Open-Meteo")).count(),
        1,
        "{fallback:?}",
    );
}

#[test]
fn open_meteo_fallback_marks_only_fallback_answers() {
    let answer = || WeatherResponse { weather: Vec::new(), fallback: false, days4_10_open_meteo: false, daily: Vec::new(), hourly_open_meteo: false, confidence: Vec::new(), confidence_open_meteo: false, };
    let real = || {
        let mut a = answer();
        a.weather.push(crate::api::WeatherRecord {
            timestamp: "2026-12-13T06:00:00+00:00".into(),
            temperature: Some(1.0), precipitation: None, precipitation_probability: None,
            relative_humidity: None, condition: None, icon: None, solar: None, sunshine: None,
            wind_speed: None, wind_direction: None, wind_gust_speed: None,
        });
        a
    };

    let primary = with_open_meteo_fallback::<WeatherResponse>(Ok(real()), || panic!("primary answer must not fall back"))
        .expect("primary answer");
    assert!(!primary.fallback);

    let mut calls = 0;
    let fallback = with_open_meteo_fallback::<WeatherResponse>(Err("HTTP 502".into()), || {
        calls += 1;
        Ok(real())
    })
    .expect("fallback answer");
    assert!(fallback.fallback);
    assert_eq!(calls, 1);

    // A 200 with a changed shape parses to an empty answer: fall back too.
    let mut calls = 0;
    let empty = with_open_meteo_fallback::<WeatherResponse>(Ok(answer()), || {
        calls += 1;
        Ok(real())
    })
    .expect("fallback answer for empty primary");
    assert!(empty.fallback);
    assert_eq!(calls, 1);

    let empty_current = CurrentResponse {
        weather: serde_json::from_str(r#"{"timestamp":""}"#).unwrap(),
        sources: Vec::new(),
        fallback: false,
    };
    assert!(empty_current.is_empty_answer());

    // Both providers down: keep both errors for the offline handling.
    let error = with_open_meteo_fallback::<WeatherResponse>(Err("HTTP 502".into()), || Err("offline".into()))
        .expect_err("both failed");
    assert!(error.contains("502") && error.contains("offline"), "{error}");
}

#[test]
fn dew_point_uses_the_magnus_formula_and_rejects_bad_input() {
    let d = dew_point_c(Some(20.0), Some(50.0)).expect("dew point");
    assert!((d - 9.26).abs() < 0.05, "{d}");
    assert_eq!(dew_point_c(Some(20.0), Some(0.0)), None);
    assert_eq!(dew_point_c(None, Some(50.0)), None);
    assert_eq!(dew_point_c(Some(f64::NAN), Some(50.0)), None);
}

#[test]
fn map_ordered_keeps_order_with_limited_workers() {
    let items: Vec<usize> = (0..20).collect();
    let out = map_ordered(&items, 4, |i| i * 2);
    assert_eq!(out, items.iter().map(|i| i * 2).collect::<Vec<_>>());
}

#[test]
fn map_ordered_propagates_thread_language_without_mutating_global() {
    let before = crate::i18n::lang();
    let langs = crate::i18n::with_lang(crate::i18n::Lang::Fr, || {
        map_ordered(&[0, 1, 2, 3], 3, |_| crate::i18n::lang())
    });
    assert!(langs.iter().all(|lang| *lang == crate::i18n::Lang::Fr));
    assert_eq!(crate::i18n::lang(), before);
}

#[test]
fn provider_urls_and_ids_are_restricted() {
    // Provider-supplied URLs/ids are interpolated into requests; reject other
    // hosts, schemes, traversal and backslash tricks (or unsafe path ids).
    assert!(trusted_provider_url(BASE_NWS, "https://api.weather.gov/gridpoints/OKX/1,2"));
    assert!(!trusted_provider_url(BASE_NWS, "https://evil.example/gridpoints"));
    assert!(!trusted_provider_url(BASE_NWS, "http://api.weather.gov/gridpoints"));
    assert!(!trusted_provider_url(BASE_NWS, "https://api.weather.gov/../secret"));
    assert!(!trusted_provider_url(BASE_NWS, "https://api.weather.gov/\\evil"));
    assert!(valid_path_id("OKX"));
    assert!(valid_path_id("12345"));
    assert!(!valid_path_id(""));
    assert!(!valid_path_id(".."));
    assert!(!valid_path_id("OKX/../x"));
}

#[test]
fn dwd_window_uses_berlin_midnight_year_round() {
    let summer = crate::api::parse_ts("2026-07-15T10:00:00Z").unwrap().with_timezone(&Utc);
    let (start, end) = dwd_day_window(summer);
    assert_eq!(start, "2026-07-15T00:00:00+02:00");
    assert_eq!(end, "2026-07-25T00:00:00+02:00");
    let winter = crate::api::parse_ts("2026-01-15T10:00:00Z").unwrap().with_timezone(&Utc);
    let (start, _) = dwd_day_window(winter);
    assert_eq!(start, "2026-01-15T00:00:00+01:00");
    // Autumn changeover day: local midnight is still CEST (+02:00) even
    // after the clocks went back earlier that morning.
    let changeover = crate::api::parse_ts("2026-10-25T10:00:00Z").unwrap().with_timezone(&Utc);
    let (start, _) = dwd_day_window(changeover);
    assert_eq!(start, "2026-10-25T00:00:00+02:00");
}

const BASE_NWS: &str = "https://api.weather.gov";

#[test]
fn body_cache_prunes_by_own_ttl_and_evicts_one_oldest() {
    let now = Instant::now();
    let entry = |secs_ago: u64, ttl_secs: u64| CachedBody {
        at: now - StdDuration::from_secs(secs_ago),
        ttl: StdDuration::from_secs(ttl_secs),
        bytes: Vec::new(),
        missing: false,
    };
    let mut map: HashMap<String, CachedBody> = HashMap::new();
    // One short-TTL entry already expired, one long-TTL entry of the same age that is still fresh.
    map.insert("expired-short".into(), entry(120, 60));
    map.insert("still-fresh".into(), entry(120, 300));
    for i in 0..(MAX_BODY_CACHE_ENTRIES - 2) {
        map.insert(format!("radar-{i}"), entry(10 + i as u64, 600));
    }
    prune_body_cache(&mut map, 0);
    assert!(!map.contains_key("expired-short"));
    assert!(map.contains_key("still-fresh"));
    assert_eq!(map.len(), MAX_BODY_CACHE_ENTRIES - 1);

    // Full of fresh entries: the oldest entry is evicted to make room.
    let mut map: HashMap<String, CachedBody> = HashMap::new();
    for i in 0..MAX_BODY_CACHE_ENTRIES {
        map.insert(format!("radar-{i}"), entry(10 + i as u64, 600));
    }
    prune_body_cache(&mut map, 0);
    assert_eq!(map.len(), MAX_BODY_CACHE_ENTRIES - 1);
    assert!(!map.contains_key(&format!("radar-{}", MAX_BODY_CACHE_ENTRIES - 1)));
    assert!(map.contains_key("radar-0"));
}

#[test]
fn dwd_caps_differ_from_fallback() {
    let d = capabilities(ProviderId::Dwd);
    assert!(d.radar && d.warnings && d.pollen && d.storms);
    assert_eq!(d.forecast_days, 10);
    let o = capabilities(ProviderId::OpenMeteo);
    assert!(!o.radar && !o.warnings && !o.station && !o.pollen);
    assert!(o.history);
    assert_eq!(o.forecast_days, 10);
    // DWD-only satellite layer and German PEGELONLINE gauges are not offered in Sweden.
    let se = capabilities(ProviderId::Smhi);
    assert!(se.radar && se.fire_danger);
    assert!(!se.map_layers && !se.flood);
}

fn record(ts: &str, temperature: f64) -> crate::api::WeatherRecord {
    crate::api::WeatherRecord {
        timestamp: ts.into(), temperature: Some(temperature), precipitation: None,
        precipitation_probability: None, relative_humidity: None, condition: None,
        icon: None, solar: None, sunshine: None, wind_speed: None, wind_direction: None,
        wind_gust_speed: None,
    }
}

#[test]
fn horizon_extension_keeps_national_days_and_appends_open_meteo() {
    let primary = WeatherResponse {
        weather: vec![
            record("2026-12-14T12:00:00+01:00", 1.0),
            record("2026-12-16T12:00:00+01:00", 3.0),
        ],
        fallback: false,
        days4_10_open_meteo: false, daily: Vec::new(), hourly_open_meteo: false, confidence: Vec::new(), confidence_open_meteo: false,
    };
    let extension = WeatherResponse {
        weather: vec![
            record("2026-12-15T00:00:00+01:00", 9.0),
            record("2026-12-16T18:00:00+01:00", 8.0),
            record("2026-12-17T00:00:00+01:00", 7.0),
            record("2026-12-18T00:00:00+01:00", 6.0),
        ],
        fallback: false,
        days4_10_open_meteo: false, daily: Vec::new(), hourly_open_meteo: false, confidence: Vec::new(), confidence_open_meteo: false,
    };
    let merged = merge_horizon_extension(primary, Ok(extension));
    assert!(merged.days4_10_open_meteo);
    let dates: Vec<&str> = merged.weather.iter().map(|r| &r.timestamp[..10]).collect();
    // Open-Meteo records up to the last national day are dropped: no day
    // is duplicated, the national tail day stays national.
    assert_eq!(dates, vec!["2026-12-14", "2026-12-16", "2026-12-17", "2026-12-18"]);

    // A failed extension fetch leaves the national forecast untouched.
    let national = WeatherResponse {
        weather: vec![record("2026-12-14T12:00:00+01:00", 1.0)],
        fallback: false,
        days4_10_open_meteo: false, daily: Vec::new(), hourly_open_meteo: false, confidence: Vec::new(), confidence_open_meteo: false,
    };
    let untouched = merge_horizon_extension(national, Err("offline".into()));
    assert!(!untouched.days4_10_open_meteo);
    assert_eq!(untouched.weather.len(), 1);
}

#[test]
fn dwd_serves_the_optional_map_and_flood_layers() {
    let dwd = capabilities_for(52.52, 13.405);
    assert!(dwd.map_layers && dwd.flood);
    let austria = capabilities_for(48.2, 16.37);
    assert!(!austria.map_layers && !austria.flood);
}

#[test]
fn only_short_horizon_providers_offer_the_extension() {
    assert!(capabilities(ProviderId::GeoSphere).horizon_extend);
    assert!(capabilities(ProviderId::Dmi).horizon_extend);
    assert!(capabilities(ProviderId::Arso).horizon_extend);
    assert!(!capabilities(ProviderId::Dwd).horizon_extend);
    assert!(!capabilities(ProviderId::Smhi).horizon_extend);
    assert!(!capabilities(ProviderId::OpenMeteo).horizon_extend);
}

#[test]
fn horizon_extension_credits_open_meteo() {
    let names = |list: Vec<(&'static str, &'static str)>| {
        list.into_iter().map(|(name, _)| name).collect::<Vec<_>>()
    };
    let extended = names(active_attribution(
        Some(ProviderId::GeoSphere),
        UsedSources { horizon_extend: true, ..UsedSources::default() },
    ));
    assert!(extended.iter().any(|n| n.contains("Open-Meteo")), "{extended:?}");
    let plain = names(active_attribution(Some(ProviderId::GeoSphere), UsedSources::default()));
    assert!(!plain.iter().any(|n| n.contains("Open-Meteo")), "{plain:?}");
}

#[test]
fn cross_provider_extras_are_credited_only_when_used() {
    let names = |list: Vec<(&'static str, &'static str)>| {
        list.into_iter().map(|(name, _)| name).collect::<Vec<_>>()
    };
    let plain = names(active_attribution(
        Some(ProviderId::Dwd),
        UsedSources::default(),
    ));
    assert!(!plain.iter().any(|n| n.contains("NOAA SWPC")), "{plain:?}");
    let extra = names(active_attribution(
        Some(ProviderId::Dwd),
        UsedSources { aurora: true, confidence: true, climate: true, ..UsedSources::default() },
    ));
    assert!(extra.iter().any(|n| n.contains("NOAA SWPC")), "{extra:?}");
    assert_eq!(extra.iter().filter(|n| n.contains("Open-Meteo")).count(), 1, "{extra:?}");
    let open = names(active_attribution(
        Some(ProviderId::OpenMeteo),
        UsedSources { aurora: true, ..UsedSources::default() },
    ));
    assert!(open.iter().any(|n| n.contains("NOAA SWPC")), "{open:?}");
    assert_eq!(
        open.iter().filter(|n| n.contains("Open-Meteo")).count(),
        1,
        "Open-Meteo must not be credited twice: {open:?}",
    );
}

#[test]
fn warning_region_changes_follow_borders_but_ignore_drift() {
    // Tiny GPS drift stays in the same warning region; the other pairs cross
    // a regional boundary and must trigger a warning refresh.
    assert!(!warning_region_changed(41.90280, 12.49640, 41.90286, 12.49640));
    assert!(warning_region_changed(42.612, 11.734, 42.614, 11.726));
    assert!(warning_region_changed(47.663, 9.175, 47.646, 9.178));
}

#[test]
fn ireland_and_poland_capabilities_and_attribution() {
    let ie = capabilities_for(53.349, -6.260);
    assert!(ie.station && ie.warnings && ie.warning_map && ie.report && ie.pollen);
    assert!(!ie.radar && !ie.rain_nowcast && !ie.flood && !ie.history);
    let pl = capabilities_for(52.230, 21.011);
    assert!(pl.station && pl.warnings && pl.flood);
    assert!(!pl.warning_map && !pl.report && !pl.history && !pl.radar);
    // Northern Ireland is not Met Éireann: Open-Meteo fallback + UK feed.
    assert_eq!(resolve(54.997, -7.309), ProviderId::OpenMeteo);
    assert_eq!(geo::country_code(54.997, -7.309), Some("GB"));
    assert_eq!(meteoalarm::feed_slug("GB"), Some("united-kingdom"));
    assert_eq!(geo::country_code(53.349, -6.260), Some("IE"));
    assert_eq!(geo::country_code(52.230, 21.011), Some("PL"));
    let names = |list: Vec<(&'static str, &'static str)>| {
        list.into_iter().map(|(name, _)| name).collect::<Vec<_>>()
    };
    let ie_credit = names(active_attribution(
        Some(ProviderId::MetEireann),
        UsedSources { alerts: true, ..UsedSources::default() },
    ));
    assert!(ie_credit.iter().any(|n| n.contains("Met Éireann")), "{ie_credit:?}");
    assert!(!ie_credit.iter().any(|n| n.contains("MeteoAlarm")), "{ie_credit:?}");
    let ie_plain = names(active_attribution(Some(ProviderId::MetEireann), UsedSources::default()));
    assert!(!ie_plain.iter().any(|n| n.contains("MeteoAlarm")), "{ie_plain:?}");
    let pl_credit = names(active_attribution(
        Some(ProviderId::Imgw),
        UsedSources { hourly_open_meteo: true, confidence: true, flood: true, ..UsedSources::default() },
    ));
    assert!(pl_credit.iter().any(|n| n.contains("IMGW-PIB")), "{pl_credit:?}");
    assert!(pl_credit.iter().any(|n| n.contains("Open-Meteo")), "{pl_credit:?}");
    assert!(!pl_credit.iter().any(|n| n.contains("PEGELONLINE")), "{pl_credit:?}");
    let de_flood = names(active_attribution(
        Some(ProviderId::Dwd),
        UsedSources { flood: true, ..UsedSources::default() },
    ));
    assert!(de_flood.iter().any(|n| n.contains("PEGELONLINE")), "{de_flood:?}");
    let pl_no_flood = names(active_attribution(Some(ProviderId::Imgw), UsedSources::default()));
    assert!(!pl_no_flood.iter().any(|n| n.contains("Open-Meteo")), "{pl_no_flood:?}");
}

#[test]
fn phase2_provider_capabilities_and_attribution() {
    // Phase tests pin routing, capability flags and attribution per onboarding
    // batch (phase2: LHMT, MeteoLux, HKO, NEA; phase3: CHMI, DHMZ, ARSO, IMO;
    // phase4: RMI, Ilmateenistus, ANM, DPC).
    let lt = capabilities_for(54.687, 25.283);
    assert_eq!(resolve(54.687, 25.283), ProviderId::Lhmt);
    assert!(lt.station && lt.history && lt.warnings && lt.warning_map);
    assert!(!lt.report && !lt.flood);
    let names = |id, used| -> Vec<String> {
        active_attribution(Some(id), used).into_iter().map(|(n, _)| n.to_string()).collect()
    };
    let lt_names = names(ProviderId::Lhmt, UsedSources { alerts: true, ..UsedSources::default() });
    assert!(lt_names.iter().any(|n| n.contains("LHMT / Meteo.lt")), "{lt_names:?}");
    assert!(lt_names.iter().any(|n| n.contains("MeteoAlarm")), "{lt_names:?}");

    let lu = capabilities_for(49.6116, 6.1319);
    assert_eq!(resolve(49.6116, 6.1319), ProviderId::MeteoLux);
    assert!(lu.station && lu.report && lu.warnings && lu.warning_map);
    assert!(!lu.history);
    let lu_names = names(ProviderId::MeteoLux, UsedSources { alerts: true, ..UsedSources::default() });
    assert!(lu_names.iter().any(|n| n.contains("MeteoLux / ANA")), "{lu_names:?}");
    assert!(lu_names.iter().any(|n| n.contains("MeteoAlarm")), "{lu_names:?}");

    let hk = capabilities_for(22.302, 114.174);
    assert_eq!(resolve(22.302, 114.174), ProviderId::Hko);
    assert!(hk.station && hk.report && hk.warnings && hk.history);
    assert!(!hk.warning_map && !hk.rain_nowcast);
    let hk_names = names(ProviderId::Hko, UsedSources { hourly_open_meteo: true, ..UsedSources::default() });
    assert!(hk_names.iter().any(|n| n.contains("Hong Kong Observatory")), "{hk_names:?}");
    assert!(hk_names.iter().any(|n| n.contains("Open-Meteo")), "{hk_names:?}");

    let sg = capabilities_for(1.3521, 103.8198);
    assert_eq!(resolve(1.3521, 103.8198), ProviderId::Nea);
    assert!(sg.station && sg.radar && sg.rain_nowcast && sg.history);
    assert!(!sg.warnings && !sg.warning_map);
    let sg_names = names(ProviderId::Nea, UsedSources { hourly_open_meteo: true, ..UsedSources::default() });
    assert!(sg_names.iter().any(|n| n.contains("NEA / MSS (Singapore Open Data Licence)")), "{sg_names:?}");
    assert!(sg_names.iter().any(|n| n.contains("Open-Meteo")), "{sg_names:?}");
}

#[test]
fn phase3_provider_capabilities_and_attribution() {
    let cz = capabilities_for(50.0755, 14.4378);
    assert_eq!(resolve(50.0755, 14.4378), ProviderId::Chmi);
    assert!(cz.station && cz.radar && cz.rain_nowcast && cz.warnings && cz.warning_map);
    assert!(cz.history && cz.report && cz.pollen);
    assert!(!cz.biowetter && !cz.fire_danger && !cz.flood);

    let hr = capabilities_for(45.815, 15.9819);
    assert_eq!(resolve(45.815, 15.9819), ProviderId::Dhmz);
    assert!(hr.station && hr.warnings && hr.warning_map && hr.biowetter && hr.fire_danger);
    assert!(!hr.history && !hr.report && !hr.radar);
    assert_eq!(hr.forecast_days, 7);

    let si = capabilities_for(46.0569, 14.5058);
    assert_eq!(resolve(46.0569, 14.5058), ProviderId::Arso);
    assert!(si.station && si.radar && si.warnings && si.warning_map && si.report);
    assert!(!si.rain_nowcast && !si.history && si.horizon_extend);
    assert_eq!(si.forecast_days, 5);

    let is = capabilities_for(64.1466, -21.9426);
    assert_eq!(resolve(64.1466, -21.9426), ProviderId::Imo);
    assert!(is.station && is.warnings && is.warning_map && is.history);
    assert!(!is.radar && !is.rain_nowcast && !is.report && is.forecast_days == 10);

    let names = |id, used| -> Vec<String> {
        active_attribution(Some(id), used).into_iter().map(|(n, _)| n.to_string()).collect()
    };
    let cz_names = names(
        ProviderId::Chmi,
        UsedSources { alerts: true, hourly_open_meteo: true, ..UsedSources::default() },
    );
    assert!(cz_names.iter().any(|n| n.contains("ČHMÚ")), "{cz_names:?}");
    assert!(cz_names.iter().any(|n| n.contains("MeteoAlarm")), "{cz_names:?}");
    assert!(cz_names.iter().any(|n| n.contains("Open-Meteo")), "{cz_names:?}");
    let hr_names = names(ProviderId::Dhmz, UsedSources { alerts: true, ..UsedSources::default() });
    assert!(hr_names.iter().any(|n| n.contains("DHMZ")), "{hr_names:?}");
    assert!(hr_names.iter().any(|n| n.contains("MeteoAlarm")), "{hr_names:?}");
    let si_names = names(
        ProviderId::Arso,
        UsedSources { alerts: true, hourly_open_meteo: true, ..UsedSources::default() },
    );
    assert!(si_names.iter().any(|n| n.contains("ARSO")), "{si_names:?}");
    assert!(si_names.iter().any(|n| n.contains("MeteoAlarm")), "{si_names:?}");
    assert!(si_names.iter().any(|n| n.contains("Open-Meteo")), "{si_names:?}");
    let is_names = names(ProviderId::Imo, UsedSources { alerts: true, ..UsedSources::default() });
    assert!(is_names.iter().any(|n| n.contains("IMO")), "{is_names:?}");
    assert!(!is_names.iter().any(|n| n.contains("MeteoAlarm")), "{is_names:?}");

    let winter = crate::api::parse_ts("2026-01-15T12:00:00Z").unwrap().with_timezone(&Utc);
    let summer = crate::api::parse_ts("2026-07-15T12:00:00Z").unwrap().with_timezone(&Utc);
    assert_eq!(local_offset(ProviderId::Chmi, 50.0, 14.4, winter).local_minus_utc(), 3600);
    assert_eq!(local_offset(ProviderId::Chmi, 50.0, 14.4, summer).local_minus_utc(), 7200);
    assert_eq!(local_offset(ProviderId::Dhmz, 45.8, 15.9, winter).local_minus_utc(), 3600);
    assert_eq!(local_offset(ProviderId::Dhmz, 45.8, 15.9, summer).local_minus_utc(), 7200);
    assert_eq!(local_offset(ProviderId::Arso, 46.0, 14.5, winter).local_minus_utc(), 3600);
    assert_eq!(local_offset(ProviderId::Arso, 46.0, 14.5, summer).local_minus_utc(), 7200);
    assert_eq!(local_offset(ProviderId::Imo, 64.1, -21.9, winter).local_minus_utc(), 0);
    assert_eq!(local_offset(ProviderId::Imo, 64.1, -21.9, summer).local_minus_utc(), 0);
}

#[test]
fn phase4_provider_capabilities_and_attribution() {
    let be = capabilities_for(50.8503, 4.3517);
    assert_eq!(resolve(50.8503, 4.3517), ProviderId::Rmi);
    assert!(be.station && be.warnings && be.warning_map && be.history);
    assert!(!be.report && !be.radar && be.forecast_days == 10);

    let ee = capabilities_for(59.437, 24.754);
    assert_eq!(resolve(59.437, 24.754), ProviderId::Ilmateenistus);
    assert!(ee.station && ee.radar && ee.rain_nowcast && ee.warnings && ee.warning_map && ee.report);
    assert!(!ee.history && ee.forecast_days == 10);
    assert!(!capabilities_for(50.8503, 4.3517).radar, "Belgium stays radar-deferred");

    let ro = capabilities_for(44.4268, 26.1025);
    assert_eq!(resolve(44.4268, 26.1025), ProviderId::Anm);
    assert!(ro.station && ro.warnings && ro.warning_map);
    assert!(!ro.history && !ro.report && ro.forecast_days == 10);

    let it = capabilities_for(41.9028, 12.4964);
    assert_eq!(resolve(41.9028, 12.4964), ProviderId::Dpc);
    assert!(it.station && it.radar && it.warnings && it.warning_map && it.history);
    assert_eq!(it.forecast_days, 5);

    let pt = capabilities_for(38.7223, -9.1393);
    assert_eq!(resolve(38.7223, -9.1393), ProviderId::Ipma);
    assert!(pt.station && pt.warnings && pt.warning_map && pt.history);
    assert_eq!(pt.forecast_days, 10);

    let lv = capabilities_for(56.9496, 24.1052);
    assert_eq!(resolve(56.9496, 24.1052), ProviderId::Lvgmc);
    assert!(lv.station && lv.warnings && lv.warning_map && lv.history);
    assert_eq!(lv.forecast_days, 8);

    let id = capabilities_for(-6.2, 106.8);
    assert_eq!(resolve(-6.2, 106.8), ProviderId::Bmkg);
    assert!(id.warnings && id.warning_map && id.history && id.horizon_extend);
    assert_eq!(id.forecast_days, 3);

    let il = capabilities_for(31.768, 35.214);
    assert_eq!(resolve(31.768, 35.214), ProviderId::Ims);
    assert!(il.warnings && il.warning_map && il.history);
    assert_eq!(il.forecast_days, 7);

    let names = |id, used| -> Vec<String> {
        active_attribution(Some(id), used).into_iter().map(|(n, _)| n.to_string()).collect()
    };
    let be_names = names(ProviderId::Rmi, UsedSources { alerts: true, hourly_open_meteo: true, ..UsedSources::default() });
    assert!(be_names.iter().any(|n| n.contains("RMI / KMI Belgium")), "{be_names:?}");
    assert!(be_names.iter().any(|n| n.contains("MeteoAlarm")), "{be_names:?}");
    assert!(be_names.iter().any(|n| n.contains("Open-Meteo")), "{be_names:?}");
    let ee_names = names(ProviderId::Ilmateenistus, UsedSources { alerts: true, hourly_open_meteo: true, ..UsedSources::default() });
    assert!(ee_names.iter().any(|n| n.contains("Estonian Environment Agency")), "{ee_names:?}");
    assert!(ee_names.iter().any(|n| n.contains("MeteoAlarm")), "{ee_names:?}");
    assert!(ee_names.iter().any(|n| n.contains("Open-Meteo")), "{ee_names:?}");
    let ro_names = names(ProviderId::Anm, UsedSources { alerts: true, hourly_open_meteo: true, ..UsedSources::default() });
    assert!(ro_names.iter().any(|n| n.contains("Administrația Națională de Meteorologie")), "{ro_names:?}");
    assert!(ro_names.iter().any(|n| n.contains("MeteoAlarm")), "{ro_names:?}");
    let it_names = names(ProviderId::Dpc, UsedSources { alerts: true, hourly_open_meteo: true, ..UsedSources::default() });
    assert!(it_names.iter().any(|n| n.contains("Radar-DPC")), "{it_names:?}");
    assert!(it_names.iter().any(|n| n.contains("MeteoAlarm")), "{it_names:?}");
    assert!(it_names.iter().any(|n| n.contains("OpenFreeMap")), "{it_names:?}");
    let pt_names = names(ProviderId::Ipma, UsedSources { alerts: true, ..UsedSources::default() });
    assert!(pt_names.iter().any(|n| n.contains("IPMA")), "{pt_names:?}");
    assert!(pt_names.iter().any(|n| n.contains("MeteoAlarm")), "{pt_names:?}");
    let id_names = names(ProviderId::Bmkg, UsedSources { alerts: true, ..UsedSources::default() });
    assert!(id_names.iter().any(|n| n.contains("BMKG")), "{id_names:?}");
    let se_pollen = names(ProviderId::Smhi, UsedSources { pollen: true, ..UsedSources::default() });
    assert!(se_pollen.iter().any(|n| n.contains("Pollenrapporten")), "{se_pollen:?}");
    assert!(!se_pollen.iter().any(|n| n.contains("Open-Meteo")), "{se_pollen:?}");
    let se_fallback = names(ProviderId::Smhi, UsedSources { pollen: true, pollen_open_meteo: true, ..UsedSources::default() });
    assert!(se_fallback.iter().any(|n| n.contains("Open-Meteo")), "{se_fallback:?}");
    assert!(!se_fallback.iter().any(|n| n.contains("Pollenrapporten")), "{se_fallback:?}");
    let at_pollen = names(ProviderId::GeoSphere, UsedSources { pollen: true, pollen_open_meteo: true, ..UsedSources::default() });
    assert!(at_pollen.iter().any(|n| n.contains("Open-Meteo / CAMS")), "{at_pollen:?}");

    let winter = crate::api::parse_ts("2026-01-15T12:00:00Z").unwrap().with_timezone(&Utc);
    let summer = crate::api::parse_ts("2026-07-15T12:00:00Z").unwrap().with_timezone(&Utc);
    assert_eq!(local_offset(ProviderId::Nws, 13.444, 144.794, winter).local_minus_utc(), 10 * 3600);
    assert_eq!(local_offset(ProviderId::Nws, 52.0, 172.0, winter).local_minus_utc(), -10 * 3600);
    assert_eq!(local_offset(ProviderId::Nws, 52.0, 172.0, summer).local_minus_utc(), -9 * 3600);
    assert_eq!(local_offset(ProviderId::Nws, 18.338, -64.894, winter).local_minus_utc(), -4 * 3600);
    assert_eq!(local_offset(ProviderId::Bmkg, -6.2, 106.8, winter).local_minus_utc(), 7 * 3600);
    assert_eq!(local_offset(ProviderId::Bmkg, -3.3186, 114.5944, winter).local_minus_utc(), 8 * 3600);
    assert_eq!(local_offset(ProviderId::Bmkg, -8.6705, 115.2126, winter).local_minus_utc(), 8 * 3600);
    assert_eq!(local_offset(ProviderId::Bmkg, -2.5916, 140.6690, winter).local_minus_utc(), 9 * 3600);
    let il_before_spring = crate::api::parse_ts("2026-03-26T23:59:59Z").unwrap().with_timezone(&Utc);
    let il_spring = crate::api::parse_ts("2026-03-27T00:00:00Z").unwrap().with_timezone(&Utc);
    assert_eq!(local_offset(ProviderId::Ims, 31.768, 35.214, il_before_spring).local_minus_utc(), 2 * 3600);
    assert_eq!(local_offset(ProviderId::Ims, 31.768, 35.214, il_spring).local_minus_utc(), 3 * 3600);
    let il_before_end = crate::api::parse_ts("2026-10-24T22:59:59Z").unwrap().with_timezone(&Utc);
    let il_end = crate::api::parse_ts("2026-10-24T23:00:00Z").unwrap().with_timezone(&Utc);
    assert_eq!(local_offset(ProviderId::Ims, 31.768, 35.214, il_before_end).local_minus_utc(), 3 * 3600);
    assert_eq!(local_offset(ProviderId::Ims, 31.768, 35.214, il_end).local_minus_utc(), 2 * 3600);
    assert_eq!(place_offset(31.768, 35.214, il_before_end).local_minus_utc(), 3 * 3600);
    assert_eq!(place_offset(31.768, 35.214, il_end).local_minus_utc(), 2 * 3600);
    assert_eq!(local_offset(ProviderId::Rmi, 50.85, 4.35, winter).local_minus_utc(), 3600);
    assert_eq!(local_offset(ProviderId::Rmi, 50.85, 4.35, summer).local_minus_utc(), 7200);
    assert_eq!(local_offset(ProviderId::Ilmateenistus, 59.4, 24.7, winter).local_minus_utc(), 7200);
    assert_eq!(local_offset(ProviderId::Ilmateenistus, 59.4, 24.7, summer).local_minus_utc(), 10800);
    assert_eq!(local_offset(ProviderId::Anm, 44.4, 26.1, winter).local_minus_utc(), 7200);
    assert_eq!(local_offset(ProviderId::Anm, 44.4, 26.1, summer).local_minus_utc(), 10800);
    assert_eq!(local_offset(ProviderId::Dpc, 41.9, 12.5, winter).local_minus_utc(), 3600);
    assert_eq!(local_offset(ProviderId::Dpc, 41.9, 12.5, summer).local_minus_utc(), 7200);
}

#[test]
#[ignore = "network: live Met Éireann and IMGW endpoints"]
fn live_met_eireann_and_imgw() {
    let ie = met_eireann::weather(53.27, -9.04).expect("ie forecast");
    assert!(ie.weather.len() >= 48, "ie hours: {}", ie.weather.len());
    assert!(ie.weather.iter().any(|r| r.precipitation.is_some()));
    let ie_cur = met_eireann::current_weather(53.27, -9.04).expect("ie current");
    assert!(ie_cur.weather.temperature.is_some());
    let ie_report = met_eireann::report(53.27, -9.04).expect("ie report");
    assert!(ie_report.is_some_and(|r| !r.forecasts.is_empty()));
    let _ = met_eireann::alerts(53.27, -9.04).expect("ie alerts");
    let cache = crate::cache::Cache::new(std::env::temp_dir().join("regenschirm-imgw-live"));
    let pl = crate::provider::weather(&cache, 52.23, 21.01, "", "", "Europe/Warsaw", false, false)
        .expect("pl forecast");
    assert!(pl.hourly_open_meteo && pl.weather.len() >= 48, "pl hours: {}", pl.weather.len());
    let pl_cur = imgw::current_weather(52.23, 21.01).expect("pl current");
    assert!(pl_cur.weather.temperature.is_some());
    assert!(pl_cur.sources[0].station_name.is_some());
    let _ = imgw::alerts(52.23, 21.01).expect("pl alerts");
    let _ = imgw::hydro_report(52.23, 21.01).expect("pl hydro");
}

#[test]
fn swiss_places_get_meteoswiss_with_meteoalarm_and_open_meteo_hourly() {
    let caps = capabilities_for(47.377, 8.542);
    assert!(caps.station && caps.warnings && caps.warning_map && caps.history && caps.pollen);
    assert_eq!(caps.forecast_days, 9);
    assert!(!caps.radar && !caps.biowetter && !caps.map_layers);
    let names = |list: Vec<(&'static str, &'static str)>| {
        list.into_iter().map(|(name, _)| name).collect::<Vec<_>>()
    };
    let credit = names(active_attribution(
        Some(ProviderId::MeteoSwiss),
        UsedSources { alerts: true, hourly_open_meteo: true, confidence: true, ..UsedSources::default() },
    ));
    assert!(credit.iter().any(|n| n.contains("MeteoSwiss")), "{credit:?}");
    assert!(credit.iter().any(|n| n.contains("MeteoAlarm")), "{credit:?}");
    assert!(credit.iter().any(|n| n.contains("Open-Meteo")), "{credit:?}");
    let plain = names(active_attribution(Some(ProviderId::MeteoSwiss), UsedSources::default()));
    assert!(!plain.iter().any(|n| n.contains("MeteoAlarm")), "{plain:?}");
    assert!(!plain.iter().any(|n| n.contains("Open-Meteo")), "{plain:?}");
}

#[test]
fn flood_credits_pegelonline_only_when_the_tile_is_shown() {
    let names = |list: Vec<(&'static str, &'static str)>| {
        list.into_iter().map(|(name, _)| name).collect::<Vec<_>>()
    };
    let with_flood = names(active_attribution(
        Some(ProviderId::Dwd),
        UsedSources { flood: true, ..UsedSources::default() },
    ));
    assert!(with_flood.iter().any(|n| n.contains("PEGELONLINE")), "{with_flood:?}");
    let without = names(active_attribution(Some(ProviderId::Dwd), UsedSources::default()));
    assert!(!without.iter().any(|n| n.contains("PEGELONLINE")), "{without:?}");
}

#[test]
fn meteoalarm_fills_warnings_only_where_a_feed_exists() {
    let dk = capabilities_for(55.676, 12.568);
    assert!(dk.warnings && dk.warning_map, "Denmark uses the MeteoAlarm feed");
    let gl = capabilities_for(64.181, -51.694);
    assert!(!gl.warnings && !gl.warning_map, "Greenland has no MeteoAlarm feed");
    assert!(gl.lightning_map, "the lightning map stays");
    let paris = capabilities_for(48.857, 2.352);
    assert!(paris.warnings && paris.warning_map, "Paris uses the MeteoAlarm feed");
    let tokyo = capabilities_for(35.680, 139.690);
    assert!(tokyo.warnings && !tokyo.warning_map, "Japan uses JMA list warnings (no MeteoAlarm)");
    assert!(tokyo.station && tokyo.report && tokyo.radar && tokyo.rain_nowcast && tokyo.has_map(), "Tokyo shows JMA data");
    let budapest = capabilities_for(47.498, 19.040);
    assert!(budapest.warnings && budapest.warning_map && budapest.radar, "Hungary: MeteoAlarm + HungaroMet radar");
    let amsterdam = capabilities_for(52.370, 4.900);
    assert!(amsterdam.warnings && amsterdam.warning_map && amsterdam.radar, "Netherlands: MeteoAlarm + KNMI radar");
}

#[test]
fn meteoalarm_credits_follow_loaded_alerts() {
    let names = |list: Vec<(&'static str, &'static str)>| {
        list.into_iter().map(|(name, _)| name).collect::<Vec<_>>()
    };
    let dk = names(active_attribution(
        Some(ProviderId::Dmi),
        UsedSources { alerts: true, ..UsedSources::default() },
    ));
    assert!(dk.iter().any(|n| n.contains("MeteoAlarm")), "{dk:?}");
    let dk_dry = names(active_attribution(Some(ProviderId::Dmi), UsedSources::default()));
    assert!(!dk_dry.iter().any(|n| n.contains("MeteoAlarm")), "{dk_dry:?}");
    let paris = names(active_attribution(
        Some(ProviderId::OpenMeteo),
        UsedSources { alerts: true, ..UsedSources::default() },
    ));
    assert!(paris.iter().any(|n| n.contains("MeteoAlarm")), "{paris:?}");
    // Most members publish no polygons: alerts without a visible map must
    // not credit the map tiles.
    assert!(!paris.iter().any(|n| n.contains("OpenFreeMap")), "{paris:?}");
    let paris_map = names(active_attribution(
        Some(ProviderId::OpenMeteo),
        UsedSources { alerts: true, map: true, ..UsedSources::default() },
    ));
    assert!(paris_map.iter().any(|n| n.contains("OpenFreeMap")), "{paris_map:?}");
    let tokyo = names(active_attribution(Some(ProviderId::OpenMeteo), UsedSources::default()));
    assert!(!tokyo.iter().any(|n| n.contains("OpenFreeMap")), "{tokyo:?}");
}

#[test]
fn map_section_follows_any_map_layer_not_only_radar() {
    // Radar dominates, as before.
    assert!(capabilities(ProviderId::Dwd).has_map());
    assert!(capabilities(ProviderId::Smhi).has_map());
    assert!(capabilities(ProviderId::Nws).has_map());
    assert!(capabilities(ProviderId::Eccc).has_map());
    // No radar, but warning polygons and/or lightning.
    let at = capabilities(ProviderId::GeoSphere);
    assert!(!at.radar && at.warning_map && at.has_map());
    let no = capabilities(ProviderId::MetNo);
    assert!(!no.radar && no.warning_map && no.has_map());
    let dk = capabilities(ProviderId::Dmi);
    assert!(!dk.radar && !dk.warning_map && dk.lightning_map && dk.has_map());
    let fi = capabilities(ProviderId::Fmi);
    assert!(!fi.radar && fi.warning_map && fi.lightning_map && fi.has_map());
    // No map layer at all: the section stays hidden.
    let om = capabilities(ProviderId::OpenMeteo);
    assert!(!om.has_map());
}

#[test]
fn radar_frame_stamps_use_the_provider_wall_clock() {
    assert_eq!(
        to_local_rfc3339("2026-12-13T15:25:00+00:00", ProviderId::Smhi, 59.33, 18.07),
        "2026-12-13T16:25:00+01:00"
    );
    assert_eq!(
        to_local_rfc3339("2026-06-13T15:25:00+00:00", ProviderId::Smhi, 59.33, 18.07),
        "2026-06-13T17:25:00+02:00"
    );
}

#[test]
fn local_offsets_follow_winter_and_summer() {
    let winter = crate::api::parse_ts("2026-01-15T12:00:00Z").unwrap().with_timezone(&Utc);
    let summer = crate::api::parse_ts("2026-07-15T12:00:00Z").unwrap().with_timezone(&Utc);
    let offset = |id, lat, lon, at| local_offset(id, lat, lon, at).local_minus_utc() / 3600;
    assert_eq!(offset(ProviderId::GeoSphere, 48.2, 16.4, winter), 1);
    assert_eq!(offset(ProviderId::GeoSphere, 48.2, 16.4, summer), 2);
    assert_eq!(offset(ProviderId::Smhi, 59.3, 18.1, winter), 1);
    assert_eq!(offset(ProviderId::Smhi, 59.3, 18.1, summer), 2);
    assert_eq!(offset(ProviderId::MetNo, 59.9, 10.8, winter), 1);
    assert_eq!(offset(ProviderId::MetNo, 59.9, 10.8, summer), 2);
    assert_eq!(offset(ProviderId::Fmi, 60.2, 24.9, winter), 2);
    assert_eq!(offset(ProviderId::Fmi, 60.2, 24.9, summer), 3);
    assert_eq!(offset(ProviderId::Dmi, 55.7, 12.6, winter), 1);
    assert_eq!(offset(ProviderId::Dmi, 55.7, 12.6, summer), 2);
    // Greenland follows EU/NA DST (Nuuk -2/-1); Hawaii has no DST; Alaska does.
    assert_eq!(offset(ProviderId::Dmi, 64.2, -51.7, winter), -2);
    assert_eq!(offset(ProviderId::Dmi, 64.2, -51.7, summer), -1);
    assert_eq!(offset(ProviderId::Eccc, 43.7, -79.4, winter), -5);
    assert_eq!(offset(ProviderId::Eccc, 43.7, -79.4, summer), -4);
    assert_eq!(offset(ProviderId::Eccc, 49.3, -123.1, winter), -8);
    assert_eq!(offset(ProviderId::Eccc, 49.3, -123.1, summer), -7);
    assert_eq!(offset(ProviderId::Nws, 40.7, -74.0, winter), -5);
    assert_eq!(offset(ProviderId::Nws, 40.7, -74.0, summer), -4);
    assert_eq!(offset(ProviderId::Nws, 21.3, -157.9, winter), -10);
    assert_eq!(offset(ProviderId::Nws, 21.3, -157.9, summer), -10);
    assert_eq!(offset(ProviderId::Nws, 61.2, -149.9, winter), -9);
    assert_eq!(offset(ProviderId::Nws, 61.2, -149.9, summer), -8);
    assert_eq!(offset(ProviderId::Lhmt, 54.7, 25.3, winter), 2);
    assert_eq!(offset(ProviderId::Lhmt, 54.7, 25.3, summer), 3);
    assert_eq!(offset(ProviderId::MeteoLux, 49.6, 6.1, winter), 1);
    assert_eq!(offset(ProviderId::MeteoLux, 49.6, 6.1, summer), 2);
    assert_eq!(offset(ProviderId::Hko, 22.3, 114.2, winter), 8);
    assert_eq!(offset(ProviderId::Nea, 1.35, 103.8, summer), 8);
}

#[test]
fn local_date_uses_place_offset_not_utc_fallback() {
    use chrono::NaiveDate;
    let late = crate::api::parse_ts("2026-12-17T23:30:00Z").unwrap().with_timezone(&Utc);
    // Paris is UTC+1 in winter, so 23:30 UTC is already 18 December.
    assert_eq!(
        local_date(48.8566, 2.3522, late),
        NaiveDate::from_ymd_opt(2026, 12, 18).unwrap()
    );
    assert_eq!(
        local_date(52.52, 13.405, late),
        NaiveDate::from_ymd_opt(2026, 12, 18).unwrap()
    );
}

#[test]
fn eu_dst_switches_at_the_last_sunday_march() {
    let before = crate::api::parse_ts("2026-03-29T00:59:00Z").unwrap().with_timezone(&Utc);
    let after = crate::api::parse_ts("2026-03-29T01:00:00Z").unwrap().with_timezone(&Utc);
    assert_eq!(local_offset(ProviderId::GeoSphere, 48.2, 16.4, before).local_minus_utc(), 3600);
    assert_eq!(local_offset(ProviderId::GeoSphere, 48.2, 16.4, after).local_minus_utc(), 7200);
}

#[test]
fn timestamps_without_seconds_get_local_wall_time() {
    assert_eq!(
        to_local_rfc3339("2026-12-13T13:00+00:00", ProviderId::GeoSphere, 48.2, 16.4),
        "2026-12-13T14:00:00+01:00"
    );
    assert_eq!(
        to_local_rfc3339("2026-12-13T13:00:00Z", ProviderId::Fmi, 60.2, 24.9),
        "2026-12-13T15:00:00+02:00"
    );
    let off = local_date_offset(ProviderId::Fmi, 60.2, 24.9, "2026-12-13");
    assert_eq!(local_stamp("2026-12-13", 12, off), "2026-12-13T12:00:00+02:00");
}

#[test]
fn body_cache_dedupes_identical_requests() {        use std::io::{Read, Write};
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                if stream.read(&mut byte).unwrap_or(0) == 0 { break; }
                head.push(byte[0]);
            }
            let req = String::from_utf8_lossy(&head);
            let reply: &[u8] = if req.starts_with("GET /dry ") {
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            } else {
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
            };
            let _ = stream.write_all(reply);
        }
    });
    let url = format!("{base}/");
    let dry_url = format!("{base}/dry");
    let ttl = std::time::Duration::from_secs(60);
    assert_eq!(cached_get_bytes(&url, &[], 1024, ttl).unwrap(), b"ok");
    // Same URL and params: served from memory, no second request.
    assert_eq!(cached_get_bytes(&url, &[], 1024, ttl).unwrap(), b"ok");
    // Different params: a new request reaches the server.
    assert_eq!(cached_get_bytes(&url, &[("q", "1".to_string())], 1024, ttl).unwrap(), b"ok");
    // Optional GET caches HTTP 404 so dry tiles are fetched only once.
    assert_eq!(super::http_cache::cached_get_bytes_optional(&dry_url, &[], 1024, ttl).unwrap(), None);
    assert_eq!(super::http_cache::cached_get_bytes_optional(&dry_url, &[], 1024, ttl).unwrap(), None);
    server.join().unwrap();
}

#[test]
fn african_cap_feeds_supply_warnings_and_attribution() {
    for (lat, lon, iso, label_fragment) in [
        (-1.286, 36.817, "KE", "Kenya Meteorological Department"),
        (5.603, -0.187, "GH", "Ghana Meteorological Agency"),
        (36.753, 3.058, "DZ", "ONM Algeria"),
        (12.134, 15.055, "TD", "ANAM Tchad"),
        (-4.619, 55.451, "SC", "Seychelles Meteorological Authority"),
        (-15.387, 28.323, "ZM", "Zambia Meteorological Department"),
        (9.641, -13.578, "GN", "Guinée"),
        (-3.382, 29.362, "BI", "Institut Géographique du Burundi"),
    ] {
        assert_eq!(resolve(lat, lon), ProviderId::OpenMeteo, "{iso}");
        assert_eq!(geo::country_code(lat, lon), Some(iso));
        let caps = capabilities_for(lat, lon);
        assert!(caps.warnings && caps.warning_map && caps.has_map(), "{iso}");
        assert!(!caps.radar && !caps.station && caps.history, "{iso}");
        let attribution = alert_attribution_for(lat, lon).expect("cap attribution");
        assert!(attribution.0.contains(label_fragment), "{}", attribution.0);
        let names: Vec<String> = active_attribution(
            Some(ProviderId::OpenMeteo),
            UsedSources {
                alerts: true,
                alert_source: alert_attribution_for(lat, lon),
                ..UsedSources::default()
            },
        )
        .into_iter()
        .map(|(n, _)| n.to_string())
        .collect();
        assert!(names.iter().any(|n| n.contains(label_fragment)), "{names:?}");
        assert!(!names.iter().any(|n| n.contains("MeteoAlarm")), "{names:?}");
        let default_names: Vec<String> = active_attribution(
            Some(ProviderId::OpenMeteo),
            UsedSources { alerts: true, ..UsedSources::default() },
        )
        .into_iter()
        .map(|(n, _)| n.to_string())
        .collect();
        assert!(default_names.iter().any(|n| n.contains("MeteoAlarm")), "{default_names:?}");
    }
    assert!(alert_attribution_for(48.857, 2.352).is_none(), "Paris uses MeteoAlarm");
    assert!(capabilities_for(48.857, 2.352).warnings);
    assert!(capabilities_for(35.680, 139.690).warnings, "Tokyo uses JMA warnings");
    assert!(!capabilities_for(64.181, -51.694).warnings, "Greenland has no feed");

    let winter = crate::api::parse_ts("2026-01-15T12:00:00Z").unwrap().with_timezone(&Utc);
    assert_eq!(place_offset(-1.286, 36.817, winter).local_minus_utc(), 3 * 3600);
    assert_eq!(place_offset(36.753, 3.058, winter).local_minus_utc(), 3600);
    assert_eq!(place_offset(9.641, -13.578, winter).local_minus_utc(), 0);
    assert_eq!(place_offset(-4.619, 55.451, winter).local_minus_utc(), 4 * 3600);
    assert_eq!(place_offset(-11.702, 43.255, winter).local_minus_utc(), 3 * 3600);
    assert_eq!(place_offset(-4.325, 15.322, winter).local_minus_utc(), 3600);
    assert_eq!(place_offset(-11.66, 27.48, winter).local_minus_utc(), 2 * 3600);
}

#[test]
fn daily_tail_fills_missing_days_from_hourly_records() {
    let rec = |ts: &str, temp: f64| crate::api::WeatherRecord {
        timestamp: ts.into(),
        temperature: Some(temp),
        precipitation: None,
        precipitation_probability: None,
        relative_humidity: None,
        condition: None,
        icon: None,
        solar: None,
        sunshine: None,
        wind_speed: None,
        wind_direction: None,
        wind_gust_speed: None,
    };
    let records = vec![
        rec("2026-12-21T12:00:00+01:00", 5.0),
        rec("2026-12-22T12:00:00+01:00", 7.0),
        rec("2026-12-23T12:00:00+01:00", 3.0),
    ];
    let daily = vec![crate::api::DailyForecast {
        date: "2026-12-21".into(),
        tmin: Some(1.0),
        tmax: Some(6.0),
        precipitation: None,
        precipitation_q10: None,
        precipitation_q90: None,
        sunshine_min: None,
        condition: None,
        icon: None,
    }];
    let (merged, added) = append_aggregated_daily_tail(daily, &records, 3);
    assert!(added);
    assert_eq!(merged.len(), 3);
    assert_eq!(merged[1].date, "2026-12-22");
    assert_eq!(merged[1].tmax, Some(7.0));
    assert_eq!(merged[2].date, "2026-12-23");
    assert_eq!(merged[2].tmax, Some(3.0));
    let (capped, added) = append_aggregated_daily_tail(merged, &records, 2);
    assert!(!added);
    assert_eq!(capped.len(), 3);
}

#[test]
fn numbers_sent_as_text_must_be_finite() {
    assert_eq!(finite_f64(" 12.5 "), Some(12.5));
    assert_eq!(finite_f64("-3"), Some(-3.0));
    // `str::parse` accepts all of these.
    for text in ["NaN", "nan", "inf", "-Infinity", "1e999"] {
        assert_eq!(finite_f64(text), None, "{text}");
    }
    assert_eq!(finite_f64(""), None);
    assert_eq!(finite_f64("n/a"), None);
}

#[test]
fn station_cache_ttl_and_concurrency_guard() {
    assert_eq!(STATION_SUCCESS_TTL, StdDuration::from_secs(24 * 3600));
    assert_eq!(STATION_FAILURE_BACKOFF, StdDuration::from_secs(60));
    assert!(station_cache_fresh(true, StdDuration::from_secs(23 * 3600)));
    assert!(!station_cache_fresh(true, StdDuration::from_secs(24 * 3600)));
    assert!(station_cache_fresh(false, StdDuration::from_secs(59)));
    assert!(!station_cache_fresh(false, StdDuration::from_secs(60)));

    let t0 = Instant::now();
    let later = t0 + StdDuration::from_secs(5);
    // A failure must not replace a success stored at or after it started.
    assert!(!station_cache_store_ok(false, t0, Some((later, true))));
    assert!(!station_cache_store_ok(false, t0, Some((t0, true))));
    // An older success can be replaced by a failure.
    assert!(station_cache_store_ok(false, later, Some((t0, true))));
    // A failure entry or a new success can always be stored.
    assert!(station_cache_store_ok(false, t0, Some((later, false))));
    assert!(station_cache_store_ok(true, t0, Some((later, true))));
}

#[test]
fn road_weather_capability_covers_dwd_and_fmi() {
    assert!(capabilities(ProviderId::Dwd).road_weather);
    assert!(capabilities_for(52.52, 13.405).road_weather);
    assert!(capabilities(ProviderId::Fmi).road_weather);
    assert!(capabilities_for(60.1699, 24.9384).road_weather);
    assert!(!capabilities_for(48.8566, 2.3522).road_weather);
    assert!(!capabilities(ProviderId::OpenMeteo).road_weather);
    assert!(!capabilities(ProviderId::Smhi).road_weather);
}

#[test]
fn precip_type_radar_capability_covers_dwd_eccc_and_nws() {
    for (id, (lat, lon)) in [
        (ProviderId::Dwd, (52.52, 13.405)),
        (ProviderId::Eccc, (43.65, -79.38)),
        (ProviderId::Nws, (40.71, -74.0)),
    ] {
        assert!(capabilities(id).precip_type_radar, "{id:?}");
        assert!(capabilities_for(lat, lon).precip_type_radar, "{id:?}");
    }
    for id in [ProviderId::OpenMeteo, ProviderId::MeteoSwiss, ProviderId::Smhi] {
        assert!(!capabilities(id).precip_type_radar, "{id:?}");
    }
    assert!(!capabilities_for(48.8566, 2.3522).precip_type_radar);
}

#[test]
fn wind_particles_capability_covers_dwd_and_eccc() {
    for (id, (lat, lon)) in [
        (ProviderId::Dwd, (52.52, 13.405)),
        (ProviderId::Eccc, (43.65, -79.38)),
    ] {
        assert!(capabilities(id).wind_particles, "{id:?}");
        assert!(capabilities_for(lat, lon).wind_particles, "{id:?}");
    }
    for id in [ProviderId::OpenMeteo, ProviderId::MeteoSwiss, ProviderId::Smhi] {
        assert!(!capabilities(id).wind_particles, "{id:?}");
    }
    assert!(!capabilities_for(48.8566, 2.3522).wind_particles);
    assert!(!capabilities_for(82.5018, -62.3481).wind_particles);
}

#[test]
fn national_timezone_rules_cover_arizona_saskatchewan_yukon_greenland_and_azores() {
    let winter = crate::api::parse_ts("2026-01-15T12:00:00Z").unwrap().with_timezone(&Utc);
    let summer = crate::api::parse_ts("2026-07-15T12:00:00Z").unwrap().with_timezone(&Utc);
    let hours = |id, lat, lon, at| local_offset(id, lat, lon, at).local_minus_utc() / 3600;

    // Arizona stays on MST; the Navajo Nation corner observes MDT.
    assert_eq!(hours(ProviderId::Nws, 33.4484, -112.0740, winter), -7);
    assert_eq!(hours(ProviderId::Nws, 33.4484, -112.0740, summer), -7);
    assert_eq!(hours(ProviderId::Nws, 32.2226, -110.9747, summer), -7);
    assert_eq!(hours(ProviderId::Nws, 35.6806, -109.0526, winter), -7);
    assert_eq!(hours(ProviderId::Nws, 35.6806, -109.0526, summer), -6);

    // Saskatchewan and Yukon have no DST.
    for (lat, lon) in [(50.4452, -104.6189), (52.1332, -106.6700)] {
        assert_eq!(hours(ProviderId::Eccc, lat, lon, winter), -6);
        assert_eq!(hours(ProviderId::Eccc, lat, lon, summer), -6);
    }
    assert_eq!(hours(ProviderId::Eccc, 60.7212, -135.0568, winter), -7);
    assert_eq!(hours(ProviderId::Eccc, 60.7212, -135.0568, summer), -7);

    // Greenland: Nuuk/Scoresbysund EU DST, Danmarkshavn UTC+0, Thule NA DST.
    for (lat, lon) in [(64.1814, -51.6941), (70.4850, -21.9700)] {
        assert_eq!(hours(ProviderId::Dmi, lat, lon, winter), -2);
        assert_eq!(hours(ProviderId::Dmi, lat, lon, summer), -1);
    }
    assert_eq!(hours(ProviderId::Dmi, 76.7710, -18.6690, winter), 0);
    assert_eq!(hours(ProviderId::Dmi, 76.7710, -18.6690, summer), 0);
    assert_eq!(hours(ProviderId::Dmi, 76.5310, -68.7030, winter), -4);
    assert_eq!(hours(ProviderId::Dmi, 76.5310, -68.7030, summer), -3);
    assert_eq!(hours(ProviderId::Dmi, 62.0079, -6.7900, winter), 0);
    assert_eq!(hours(ProviderId::Dmi, 62.0079, -6.7900, summer), 1);

    // Azores (including Santa Maria at 25.09°W) UTC-1/UTC+0; Madeira and Lisbon WET/WEST.
    for (lat, lon) in [(37.7412, -25.6756), (36.9740, -25.0960)] {
        assert_eq!(hours(ProviderId::Ipma, lat, lon, winter), -1);
        assert_eq!(hours(ProviderId::Ipma, lat, lon, summer), 0);
    }
    assert_eq!(hours(ProviderId::Ipma, 32.6505, -16.9082, winter), 0);
    assert_eq!(hours(ProviderId::Ipma, 32.6505, -16.9082, summer), 1);
    assert_eq!(hours(ProviderId::Ipma, 38.7223, -9.1393, winter), 0);
    assert_eq!(hours(ProviderId::Ipma, 38.7223, -9.1393, summer), 1);
}

#[test]
fn offline_global_zones_cover_major_open_meteo_regions() {
    let jan = crate::api::parse_ts("2026-01-15T12:00:00Z").unwrap().with_timezone(&Utc);
    let jul = crate::api::parse_ts("2026-07-15T12:00:00Z").unwrap().with_timezone(&Utc);
    let secs = |lat, lon, at| place_offset(lat, lon, at).local_minus_utc();
    let min = |m| m * 60;

    assert_eq!(secs(28.6139, 77.2090, jan), min(330)); // New Delhi
    assert_eq!(secs(19.0760, 72.8777, jan), min(330)); // Mumbai
    assert_eq!(secs(12.9716, 77.5946, jan), min(330)); // Bengaluru
    assert_eq!(secs(22.5726, 88.3639, jan), min(330)); // Kolkata
    assert_eq!(secs(6.9271, 79.8612, jan), min(330)); // Colombo
    assert_eq!(secs(27.7172, 85.3240, jan), min(345)); // Kathmandu
    assert_eq!(secs(23.8103, 90.4125, jan), min(360)); // Dhaka
    assert_eq!(secs(16.8409, 96.1735, jan), min(360)); // Yangon (lon fallback)
    assert_eq!(secs(35.6892, 51.3890, jan), min(180)); // Tehran (lon fallback)
    assert_eq!(secs(34.5553, 69.2075, jan), min(300)); // Kabul (lon fallback)
    assert_eq!(secs(24.8607, 67.0011, jan), min(300)); // Karachi
    assert_eq!(secs(31.5204, 74.3587, jan), min(300)); // Lahore
    assert_eq!(secs(26.2389, 73.0243, jan), min(330)); // Jodhpur (India)
    assert_eq!(secs(31.5497, 74.3436, jan), min(300)); // Lahore
    assert_eq!(secs(43.8256, 87.6168, jul), min(480)); // Urumqi
    assert_eq!(secs(39.9042, 116.4074, jul), min(480)); // Beijing
    assert_eq!(secs(37.5665, 126.9780, jul), min(540)); // Seoul
    assert_eq!(secs(41.0082, 28.9784, jan), min(180)); // Istanbul
    assert_eq!(secs(39.9334, 32.8597, jul), min(180)); // Ankara
    assert_eq!(secs(-33.8688, 151.2093, jan), min(660)); // Sydney summer
    assert_eq!(secs(-33.8688, 151.2093, jul), min(600)); // Sydney winter
    assert_eq!(secs(-34.9285, 138.6007, jan), min(630)); // Adelaide summer
    assert_eq!(secs(-34.9285, 138.6007, jul), min(570)); // Adelaide winter
    assert_eq!(secs(-27.4698, 153.0251, jan), min(600)); // Brisbane
    assert_eq!(secs(-27.4698, 153.0251, jul), min(600));
    assert_eq!(secs(-12.4634, 130.8456, jul), min(570)); // Darwin
    assert_eq!(secs(-31.9523, 115.8613, jul), min(480)); // Perth
    assert_eq!(secs(-36.8485, 174.7633, jan), min(780)); // Auckland summer
    assert_eq!(secs(-36.8485, 174.7633, jul), min(720)); // Auckland winter
    assert_eq!(secs(-34.6037, -58.3816, jan), min(-180)); // Buenos Aires
    assert_eq!(secs(-34.6037, -58.3816, jul), min(-180));
    assert_eq!(secs(-23.5505, -46.6333, jan), min(-180)); // São Paulo

    // Neighbouring cities must not be pulled into the wrong regional rule.
    assert_eq!(secs(13.7563, 100.5018, jan), min(420)); // Bangkok
    assert_eq!(secs(25.2048, 55.2708, jan), min(240)); // Dubai
    assert_eq!(secs(25.2854, 51.5310, jan), min(180)); // Doha
    assert_eq!(secs(29.3759, 47.9774, jan), min(180)); // Kuwait City
    assert_eq!(secs(33.3152, 44.3661, jan), min(180)); // Baghdad
    assert_eq!(secs(21.0285, 105.8542, jan), min(420)); // Hanoi
    assert_eq!(secs(43.2389, 76.8897, jan), min(300)); // Almaty
    assert_eq!(secs(43.1198, 131.8869, jan), min(600)); // Vladivostok
    assert_eq!(secs(26.8467, 80.9462, jan), min(330)); // Lucknow
    assert_eq!(secs(29.6500, 91.1700, jan), min(480)); // Lhasa
    assert_eq!(secs(31.6300, 74.8700, jan), min(330)); // Amritsar
    assert_eq!(secs(30.7333, 76.7794, jan), min(330)); // Chandigarh
    assert_eq!(secs(-33.4489, -70.6693, jan), min(-300)); // Santiago
}

#[test]
fn observed_open_meteo_offset_is_reused_only_nearby() {
    let at = crate::api::parse_ts("2026-01-15T12:00:00Z").unwrap().with_timezone(&Utc);
    // Chatham Islands: +12:45, outside the offline region table.
    let (lat, lon) = (-43.95, -176.55);
    assert_eq!(place_offset(lat, lon, at).local_minus_utc(), -12 * 3600);
    super::time::record_observed_offset_at(lat, lon, 12 * 3600 + 45 * 60, at);
    assert_eq!(place_offset(lat, lon, at).local_minus_utc(), 12 * 3600 + 45 * 60);
    let near = at + chrono::Duration::days(14);
    assert_eq!(
        place_offset(lat, lon, near).local_minus_utc(),
        12 * 3600 + 45 * 60,
        "within ±15 days the observed offset wins"
    );
    let far = at + chrono::Duration::days(16);
    assert_eq!(
        place_offset(lat, lon, far).local_minus_utc(),
        -12 * 3600,
        "outside ±15 days another season's DST must not leak"
    );

    // Out-of-range offsets are ignored.
    let (bad_lat, bad_lon) = (-44.10, -176.60);
    super::time::record_observed_offset_at(bad_lat, bad_lon, 20 * 3600, at);
    assert_eq!(place_offset(bad_lat, bad_lon, at).local_minus_utc(), -12 * 3600);
}

#[test]
fn observed_offset_does_not_override_australian_dst_switch() {
    let winter_obs = crate::api::parse_ts("2026-10-03T12:00:00Z").unwrap().with_timezone(&Utc);
    let after_dst = crate::api::parse_ts("2026-10-04T12:00:00Z").unwrap().with_timezone(&Utc);
    let (lat, lon) = (-33.8688, 151.2093); // Sydney
    super::time::record_observed_offset_at(lat, lon, 10 * 3600, winter_obs);
    assert_eq!(place_offset(lat, lon, winter_obs).local_minus_utc(), 10 * 3600);
    assert_eq!(
        place_offset(lat, lon, after_dst).local_minus_utc(),
        11 * 3600,
        "Australian DST rule must win over a stale observed standard offset"
    );
}

#[test]
fn observed_offset_does_not_override_european_dst_rules() {
    let winter_obs = crate::api::parse_ts("2026-03-27T12:00:00Z").unwrap().with_timezone(&Utc);
    let after_dst = crate::api::parse_ts("2026-03-29T12:00:00Z").unwrap().with_timezone(&Utc);
    let (lat, lon) = (48.8566, 2.3522); // Paris
    super::time::record_observed_offset_at(lat, lon, 3600, winter_obs);
    assert_eq!(place_offset(lat, lon, winter_obs).local_minus_utc(), 3600);
    assert_eq!(
        place_offset(lat, lon, after_dst).local_minus_utc(),
        7200,
        "EU DST rule must win over a stale observed winter offset"
    );
}
