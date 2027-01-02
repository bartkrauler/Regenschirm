use super::formatting::{
    capitalize_first, cloud_cover_key, precipitation_key, sunshine_key, visibility_key,
};
use super::*;
use crate::air::AqiLevel;
use crate::api::{self, AlertsResponse, WeatherRecord};
use crate::daily::PrecipKind;
use crate::i18n::{tr, tr_fmt};
use crate::radar::Nowcast;
use crate::settings::AppSettings;
use crate::storms::StormNowcast;
use crate::units::Units;
use chrono::{DateTime, FixedOffset, NaiveDate};

    fn record() -> WeatherRecord {
        WeatherRecord {
            timestamp: "2026-11-30T14:00:00+01:00".to_string(),
            temperature: Some(7.0),
            precipitation: Some(0.4),
            precipitation_probability: Some(65.0),
            relative_humidity: Some(80.0),
            condition: Some("rain".into()),
            icon: None,
            solar: None,
            sunshine: None,
            wind_speed: Some(18.0),
            wind_direction: Some(270.0),
            wind_gust_speed: Some(32.0),
        }
    }

    fn test_units() -> Units {
        Units {
            temp: crate::units::TempUnit::C,
            wind: crate::units::WindUnit::Kmh,
            pressure: crate::units::PressureUnit::Hpa,
            precip: crate::units::PrecipUnit::Mm,
            vis: crate::units::VisUnit::M,
            comma: false,
            clock_12h: false,
        }
    }

    #[test]
    fn hour_summary_shows_all_available_data() {
        let text = hour_summary(&record(), &test_units());
        assert!(text.contains("14:00"), "{text}");
        assert!(text.contains("7.0 °C"), "{text}");
        assert!(text.contains("0.4 mm"), "{text}");
        assert!(text.contains("65 %"), "{text}");
        assert!(text.contains("W 18.0 km/h"), "{text}");
        assert!(text.contains("32.0 km/h"), "{text}");
    }

    fn record_at(timestamp: &str) -> WeatherRecord {
        WeatherRecord { timestamp: timestamp.to_string(), ..record() }
    }

    #[test]
    fn the_chart_starts_at_the_current_hour() {
        let day: Vec<_> = (0..24)
            .map(|h| record_at(&format!("2026-12-02T{h:02}:00:00+01:00")))
            .collect();
        let now = api::parse_ts("2026-12-02T14:35:00+01:00").unwrap();
        let shown = next_48(&day, now);
        assert_eq!(shown.len(), 10);
        assert_eq!(shown[0].timestamp, "2026-12-02T14:00:00+01:00");
        assert_eq!(shown[9].timestamp, "2026-12-02T23:00:00+01:00");

        // Exactly on the hour the current hour is still shown.
        let on_the_hour = api::parse_ts("2026-12-02T14:00:00+01:00").unwrap();
        assert_eq!(next_48(&day, on_the_hour)[0].timestamp, "2026-12-02T14:00:00+01:00");
    }

    #[test]
    fn the_chart_shows_at_most_48_hours_and_keeps_unreadable_records() {
        let start = api::parse_ts("2026-12-02T00:00:00+01:00").unwrap();
        let mut records: Vec<_> = (0..72)
            .map(|h| record_at(&(start + chrono::Duration::hours(h)).to_rfc3339()))
            .collect();
        records.insert(30, record_at("not a date"));
        let shown = next_48(&records, start);
        assert_eq!(shown.len(), 48);
        assert!(shown.iter().any(|r| r.timestamp == "not a date"));
    }

    #[test]
    fn the_chart_stops_after_48_hours_for_six_hourly_records() {
        let start = api::parse_ts("2026-12-18T06:00:00+01:00").unwrap();
        let records: Vec<_> = (0..23)
            .map(|step| record_at(&(start + chrono::Duration::hours(step * 6)).to_rfc3339()))
            .collect();
        let now = api::parse_ts("2026-12-18T08:00:00+01:00").unwrap();
        let shown = next_48(&records, now);
        assert_eq!(shown.len(), 8);
        let end = api::parse_ts("2026-12-20T08:00:00+01:00").unwrap();
        assert!(shown.iter().all(|r| api::parse_ts(&r.timestamp).unwrap() < end));
    }

    #[test]
    fn fire_danger_description_matches_provider() {
        use crate::provider::ProviderId;
        let dhmz = super::description_for(MetricKind::FireDanger, Some(ProviderId::Dhmz));
        assert!(dhmz.contains("DHMZ"), "{dhmz}");
        assert!(!dhmz.contains("DWD"), "{dhmz}");

        let cases = [
            (ProviderId::MeteoSwiss, "FOEN (BAFU)", "FOEN / BAFU"),
            (ProviderId::Eccc, "Natural Resources Canada (CWFIS)", "NRCan CWFIS"),
            (ProviderId::Nws, "NOAA SPC", "NOAA SPC / NWS"),
        ];
        for (id, needle, source) in cases {
            let desc = super::description_for(MetricKind::FireDanger, Some(id));
            assert!(desc.contains(needle), "{id:?}: {desc}");
            assert!(!desc.contains("DWD"), "{id:?}: {desc}");
            assert_eq!(super::source_text_for(MetricKind::FireDanger, false, Some(id)), source);
        }
    }

    #[test]
    fn hour_summary_keeps_the_probability_without_an_amount() {
        let mut record = record();
        record.precipitation = None;
        let text = hour_summary(&record, &test_units());
        assert!(text.contains("65 %"), "{text}");
    }

    #[test]
    fn hour_summary_labels_snow_and_hail() {
        let mut record = record();
        record.condition = Some("snow".into());
        let text = hour_summary(&record, &test_units());
        assert!(text.contains("0.4 mm Snow"), "{text}");
    }

    #[test]
    fn monotone_tangents_do_not_overshoot() {
        let xs = [0.0, 1.0, 2.0];
        let rising = [0.0, 1.0, 2.0];
        assert_eq!(monotone_tangents(&xs, &rising), vec![1.0, 1.0, 1.0]);

        let peak = [0.0, 4.0, 0.0];
        let m = monotone_tangents(&xs, &peak);
        assert_eq!(m[1], 0.0, "a peak must stay flat, not swing past it");

        let plateau = [2.0, 2.0, 2.0];
        assert_eq!(monotone_tangents(&xs, &plateau), vec![0.0, 0.0, 0.0]);

        let curb = [0.0, 1.0, 1.0];
        let m = monotone_tangents(&xs, &curb);
        assert!(m.iter().all(|v| v.is_finite()));
        assert!(m.iter().all(|v| *v >= 0.0));
    }

    #[test]
    fn monotone_tangents_tolerate_duplicate_x_values() {
        let xs = [0.0, 0.0, 1.0];
        let ys = [0.0, 1.0, 2.0];
        let m = monotone_tangents(&xs, &ys);
        assert!(m.iter().all(|v| v.is_finite()), "{m:?}");
    }


    #[test]
    fn briefing_priority_civil_then_weather_then_report() {
        use crate::api::AlertSource;
        use chrono::Utc;
        let mut civil: crate::api::Alert =
            serde_json::from_str::<AlertsResponse>(include_str!("../../../../tests/fixtures/alerts.json")).unwrap()
                .alerts
                .remove(0);
        civil.source = AlertSource::Nina;
        civil.severity = Some("moderate".into());
        civil.expires = None;
        civil.is_cancel = false;
        civil.external_id = Some("nina-test".into());
        let resp = AlertsResponse { alerts: vec![civil], location: None, civil_failed: false, civil_fetched_at: None };
        let storm = StormNowcast::Approaching { starts_in_min: 10, ends_at: None };
        let units = test_units();
        let now = Utc::now();

        let civil_briefing = briefing(&BriefingInputs {
            alerts: Some(&resp),
            storm: Some(&storm),
            rain: None,
            gust_kmh: None,
            uv_index: None,
            pollen: None,
            pollen_filter: &[],
            aqi: None,
            report_headline: Some("DWD-Lage"),
            now,
            units: &units,
        })
        .unwrap();
        assert_eq!(civil_briefing.level, BriefingLevel::CivilAlert);
        assert_eq!(civil_briefing.target, BriefingTarget::Alerts);
        assert!(civil_briefing.text.starts_with("NINA:"), "{}", civil_briefing.text);

        let rain = Nowcast::Starting { starts_in_min: 10, ends_at: None };
        let rain_briefing = briefing(&BriefingInputs {
            alerts: None,
            storm: None,
            rain: Some(&rain),
            gust_kmh: None,
            uv_index: Some(7.0),
            pollen: None,
            pollen_filter: &[],
            aqi: Some(70.0),
            report_headline: Some("DWD-Lage"),
            now,
            units: &units,
        })
        .unwrap();
        assert_eq!(rain_briefing.target, BriefingTarget::Precipitation);
        assert_eq!(rain_briefing.level, BriefingLevel::Info);

        let calm = briefing(&BriefingInputs {
            alerts: None,
            storm: None,
            rain: Some(&Nowcast::Dry),
            gust_kmh: Some(10.0),
            uv_index: Some(1.0),
            pollen: None,
            pollen_filter: &[],
            aqi: Some(10.0),
            report_headline: Some("DWD-Lage"),
            now,
            units: &units,
        })
        .unwrap();
        assert_eq!(calm.target, BriefingTarget::Report);
        assert_eq!(calm.level, BriefingLevel::Calm);
        assert_eq!(calm.text, "DWD-Lage");

        let gust = briefing(&BriefingInputs {
            alerts: None,
            storm: None,
            rain: None,
            gust_kmh: Some(55.0),
            uv_index: Some(7.0),
            pollen: None,
            pollen_filter: &[],
            aqi: None,
            report_headline: Some("DWD-Lage"),
            now,
            units: &units,
        })
        .unwrap();
        assert_eq!(gust.target, BriefingTarget::Metric(MetricKind::Wind));
        assert_eq!(gust.level, BriefingLevel::Info);
    }

    #[test]
    fn metric_kind_keys_round_trip() {
        assert_eq!(MetricKind::ALL.len(), 17);
        assert!(MetricKind::Avalanche.note().is_some());
        for kind in MetricKind::ALL {
            assert_eq!(MetricKind::from_key(kind.as_key()), Some(kind));
        }
        assert_eq!(MetricKind::Wind.group(), 0);
        assert_eq!(MetricKind::Moon.group(), 1);
        assert_eq!(MetricKind::UvIndex.group(), 2);
        assert_eq!(MetricKind::Pollen.group(), 3);
        assert!(MetricKind::FireDanger.note().is_some());
        assert!(MetricKind::Wind.note().is_none());
        assert_eq!(MetricKind::ALL[0].title(), "Wind");
    }

    #[test]
    fn weekday_and_condition_text() {
        use chrono::Datelike;
        let d = NaiveDate::from_ymd_opt(2026, 11, 23).unwrap();
        assert_eq!(weekday_short(d.weekday()), "Mon");
        assert_eq!(condition_text(Some("rain")), "Rain");
        assert_eq!(condition_text(None), "Unknown");
    }

    #[test]
    fn detail_model_only_includes_sections_for_its_own_kind() {
        let air = crate::air::AirCurrent {
            european_aqi: Some(25.0),
            pm2_5: Some(8.0),
            pm10: Some(15.0),
            ozone: None,
            nitrogen_dioxide: None,
            uv_index: Some(1.0),
            aqhi: None,
            aqhi_station: None,
        };
        let input = MetricInputs {
            value: "18.0 km/h".into(),
            aurora: None,
            gusts: Some(30.0),
            dew_point: Some(5.0),
            sun: None,
            air: Some(&air),
            air_source: Some("open-meteo"),
            pressure: None,
            pollen: None,
            solar_wm2: None,
            dwd_uv: None,
            uv_peak_time: Some("13:00"),
            biowetter: None,
            fire_danger: None,
            flood: None,
            avalanche: None,
            provider: None,
        };
        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let u = test_units();
        let settings = AppSettings::default();
        let wind = metric_detail_model(MetricKind::Wind, &input, &u, &settings, today, 12);
        assert!(wind.pollutants.is_empty());
        assert!(!wind.current_rows.iter().any(|(l, _)| l == "Peak today"));
        let aqi = metric_detail_model(MetricKind::AirQuality, &input, &u, &settings, today, 12);
        assert_eq!(aqi.pollutants.len(), 2);
        assert!(!scale_bands(MetricKind::Pressure, &u).is_empty());
        assert!(!scale_bands(MetricKind::Visibility, &u).is_empty());
    }

    #[test]
    fn visibility_and_cloud_labels_are_translated() {
        use crate::i18n::{tr_lang, Lang};
        let de = |key: &str| capitalize_first(&tr_lang(Lang::De, key));
        assert_eq!(visibility_key(20_000.0), "excellent visibility");
        assert_eq!(visibility_key(5_000.0), "good visibility");
        assert_eq!(visibility_key(2_000.0), "limited visibility");
        assert_eq!(visibility_key(500.0), "poor visibility");
        assert_eq!(cloud_cover_key(5.0), "almost cloudless");
        assert_eq!(cloud_cover_key(30.0), "mostly clear");
        assert_eq!(cloud_cover_key(50.0), "partly cloudy");
        assert_eq!(cloud_cover_key(70.0), "mostly cloudy");
        assert_eq!(cloud_cover_key(95.0), "completely overcast");
        assert_eq!(de(visibility_key(20_000.0)), "Sehr gute Sicht");
        assert_eq!(de(visibility_key(2_000.0)), "Eingeschränkte Sicht");
        assert_eq!(de(cloud_cover_key(50.0)), "Teilweise bewölkt");
        assert_eq!(de(cloud_cover_key(95.0)), "Vollständig bedeckt");
    }

    #[test]
    fn precipitation_and_sunshine_labels() {
        use crate::i18n::{tr_lang, Lang};
        let de = |key: &str| capitalize_first(&tr_lang(Lang::De, key));
        assert_eq!(precipitation_key(0.0), "dry");
        assert_eq!(precipitation_key(0.2), "light precipitation");
        assert_eq!(precipitation_key(1.0), "moderate precipitation");
        assert_eq!(precipitation_key(5.0), "heavy precipitation");
        assert_eq!(de(precipitation_key(0.0)), "Trocken");
        assert_eq!(de(precipitation_key(5.0)), "Starker Niederschlag");
        assert_eq!(sunshine_key(0.0), "no sunshine");
        assert_eq!(sunshine_key(10.0), "little sunshine");
        assert_eq!(sunshine_key(30.0), "some sunshine");
        assert_eq!(sunshine_key(50.0), "much sunshine");
        assert_eq!(de(sunshine_key(30.0)), "Etwas Sonnenschein");
        assert_eq!(de(sunshine_key(50.0)), "Viel Sonnenschein");
    }

    #[test]
    fn visibility_clarity_is_monotonic_and_bounded() {
        assert_eq!(visibility_clarity(-5.0), 0.0);
        assert_eq!(visibility_clarity(0.0), 0.0);
        assert_eq!(visibility_clarity(25_000.0), 1.0);
        assert_eq!(visibility_clarity(100_000.0), 1.0);
        let mid = visibility_clarity(4_000.0);
        assert!((0.45..0.55).contains(&mid), "{mid}");
        assert!(visibility_clarity(1_000.0) < mid);
        assert!(visibility_clarity(10_000.0) > mid);
    }

    #[test]
    fn source_text_credits_national_providers() {
        use crate::provider::ProviderId;
        let pressure = source_text_for(MetricKind::Pressure, false, Some(ProviderId::GeoSphere));
        assert!(pressure.contains("GeoSphere Austria"), "{pressure}");
        assert!(pressure.contains("Open-Meteo"), "{pressure}");
        assert_eq!(
            source_text_for(MetricKind::Pressure, false, Some(ProviderId::OpenMeteo)),
            tr("Open-Meteo; regional analysis: Open-Meteo")
        );
        let uv = source_text_for(MetricKind::UvIndex, true, Some(ProviderId::Eccc));
        assert!(uv.contains("Environment and Climate Change Canada"), "{uv}");
        assert!(uv.contains("Open-Meteo"), "{uv}");
        assert_eq!(
            source_text_for(MetricKind::UvIndex, false, Some(ProviderId::Eccc)),
            "Open-Meteo (CAMS)"
        );
        assert_eq!(
            source_text_for(MetricKind::Wind, false, Some(ProviderId::Smhi)),
            "SMHI"
        );
        // DPC now pairs Radar-DPC with Servizio Meteo AM observations/forecasts.
        assert_eq!(
            source_text_for(MetricKind::Wind, false, Some(ProviderId::Dpc)),
            "Servizio Meteo AM"
        );
        assert_eq!(
            source_text_for(MetricKind::Pressure, false, Some(ProviderId::Dpc)),
            tr("Servizio Meteo AM; regional analysis: Open-Meteo")
        );
        assert_eq!(
            source_text_for_sources(
                MetricKind::AirQuality,
                false,
                Some(ProviderId::Fmi),
                Some("fmi"),
                None,
            ),
            "FMI (SILAM)"
        );
        assert_eq!(
            source_text_for_sources(
                MetricKind::AirQuality,
                false,
                Some(ProviderId::MetNo),
                Some("metno"),
                None,
            ),
            "MET Norway"
        );
        assert_eq!(
            source_text_for_sources(
                MetricKind::Pollen,
                false,
                Some(ProviderId::Smhi),
                None,
                Some("pollenrapporten"),
            ),
            "Pollenrapporten (NRM)"
        );
        assert_eq!(
            source_text_for_sources(
                MetricKind::Pollen,
                false,
                Some(ProviderId::GeoSphere),
                None,
                Some("open-meteo"),
            ),
            "Open-Meteo (CAMS)"
        );
        assert!(source_text_for(MetricKind::Pressure, false, Some(ProviderId::Dwd))
            .contains("DWD via Bright Sky"));
        let jma_pressure = source_text_for(MetricKind::Pressure, false, Some(ProviderId::Jma));
        assert!(jma_pressure.contains("Japan Meteorological Agency"), "{jma_pressure}");
        assert!(jma_pressure.contains("regional analysis: Open-Meteo"), "{jma_pressure}");
    }

    #[test]
    fn flood_metadata_credits_swiss_and_canadian_services() {
        use crate::provider::ProviderId;
        let open = description_for(MetricKind::Flood, Some(ProviderId::OpenMeteo));
        let open_know = good_to_know_for(MetricKind::Flood, Some(ProviderId::OpenMeteo));
        for (provider, source) in [
            (ProviderId::MeteoSwiss, "FOEN / BAFU Hydrodata"),
            (ProviderId::Eccc, "Environment and Climate Change Canada"),
        ] {
            assert_eq!(source_text_for(MetricKind::Flood, false, Some(provider)), source);
            let description = description_for(MetricKind::Flood, Some(provider));
            let know = good_to_know_for(MetricKind::Flood, Some(provider));
            assert_eq!(description, open);
            assert_eq!(know, open_know);
            assert!(!description.contains("PEGELONLINE"));
            assert!(!know.contains("mean high-water"));
        }
    }

    #[test]
    fn flood_metadata_credits_syke_for_finland() {
        use crate::provider::ProviderId;
        assert_eq!(source_text_for(MetricKind::Flood, false, Some(ProviderId::Fmi)), "Syke");
        let description = description_for(MetricKind::Flood, Some(ProviderId::Fmi));
        let know = good_to_know_for(MetricKind::Flood, Some(ProviderId::Fmi));
        assert_eq!(description, description_for(MetricKind::Flood, Some(ProviderId::OpenMeteo)));
        assert_eq!(know, good_to_know_for(MetricKind::Flood, Some(ProviderId::OpenMeteo)));
        assert!(!description.contains("PEGELONLINE"));
    }

    #[test]
    fn hourly_overview_hides_missing_data() {
        let u = test_units();
        assert_eq!(hourly_overview(&[], false, &u), "");
        assert_eq!(hourly_overview(&[], true, &u), "");
        let empty = WeatherRecord {
            timestamp: "2026-12-13T06:00:00+00:00".into(), temperature: None,
            precipitation: None, precipitation_probability: None, relative_humidity: None,
            condition: None, icon: None, solar: None, sunshine: None,
            wind_speed: None, wind_direction: None, wind_gust_speed: None,
        };
        assert_eq!(hourly_overview(std::slice::from_ref(&empty), false, &u), "");
        assert_eq!(hourly_overview(&[empty], true, &u), "");
    }

    #[test]
    fn nowcast_short_labels_use_minutes_not_clock_times() {
        assert_eq!(nowcast_short(Some(&Nowcast::Dry)), None);
        assert_eq!(
            nowcast_short(Some(&Nowcast::Starting { starts_in_min: 20, ends_at: None })),
            Some("20 min".to_string()),
        );
        assert_eq!(
            nowcast_short(Some(&Nowcast::Starting { starts_in_min: 4, ends_at: None })),
            Some(tr("now")),
        );
        assert_eq!(
            nowcast_short(Some(&Nowcast::Raining { ends_at: None })),
            Some(tr("now")),
        );
        assert_eq!(
            storm_nowcast_short(Some(&StormNowcast::Approaching { starts_in_min: 35, ends_at: None })),
            Some("35 min".to_string()),
        );
        assert_eq!(
            storm_nowcast_short(Some(&StormNowcast::Active { ends_at: None })),
            Some(tr("now")),
        );
        assert_eq!(storm_nowcast_short(None), None);
    }

    fn precip_record(
        timestamp: String,
        precipitation: Option<f64>,
        condition: Option<&str>,
    ) -> WeatherRecord {
        WeatherRecord {
            timestamp,
            temperature: Some(10.0),
            precipitation,
            precipitation_probability: Some(50.0),
            relative_humidity: None,
            condition: condition.map(str::to_string),
            icon: None,
            solar: None,
            sunshine: None,
            wind_speed: None,
            wind_direction: None,
            wind_gust_speed: None,
        }
    }

    fn hourly_precip_records(start: DateTime<FixedOffset>, amount: f64) -> Vec<WeatherRecord> {
        (0..48)
            .map(|hour| {
                let ts = start + chrono::Duration::hours(hour);
                precip_record(ts.to_rfc3339(), Some(amount), Some("rain"))
            })
            .collect()
    }

    #[test]
    fn precip_chart_uses_fresh_radar_lead_in_then_hourly_points() {
        let u = test_units();
        let now = DateTime::parse_from_rfc3339("2026-12-23T14:12:00+01:00").unwrap();
        let start = DateTime::parse_from_rfc3339("2026-12-23T14:00:00+01:00").unwrap();
        let records = hourly_precip_records(start, 0.2);
        // 25 samples from 14:05 to 16:05; the first one is before "now".
        let samples: Vec<(DateTime<FixedOffset>, i16)> = (0..25)
            .map(|i| {
                let ts = DateTime::parse_from_rfc3339("2026-12-23T14:05:00+01:00").unwrap()
                    + chrono::Duration::minutes(i * 5);
                let value = if i == 3 { 50 } else { 0 }; // 6.0 mm/h at 14:20
                (ts, value)
            })
            .collect();
        let chart = precip_chart(&records, Some(&samples), now, &u);
        assert!(chart.has_high_res);
        let lead: Vec<&PrecipPoint> = chart.points.iter().filter(|p| p.high_res).collect();
        assert_eq!(lead.len(), 24, "current 14:10 through 16:05 in 5-minute steps");
        assert!((lead[0].x - 0.5).abs() < 1e-9);
        assert!((lead.last().unwrap().x - 3.5).abs() < 1e-9);
        assert!(lead.iter().all(|p| p.kind == PrecipKind::Rain));
        let peak = chart.points.iter().find(|p| p.high_res && p.mm_per_hour > 0.0).unwrap();
        assert!((peak.mm_per_hour - 6.0).abs() < 1e-9);
        assert!((peak.y - 1.0).abs() < 1e-9);
        assert!(peak.scrub_text.contains("6.0 mm/h"), "{}", peak.scrub_text);

        let hourly: Vec<&PrecipPoint> = chart.points.iter().filter(|p| !p.high_res).collect();
        assert_eq!(hourly.len(), 45, "hours at or before the lead-in end are not duplicated");
        assert!(hourly[0].timestamp.starts_with("2026-12-23T17:00:00+01:00"));
        assert!(hourly[0].x > PRECIP_LEAD_IN_COLUMNS);
        assert!(hourly.windows(2).all(|w| w[1].x - w[0].x > 0.99));
        assert!(hourly[0].scrub_text.contains("50 %"), "{}", hourly[0].scrub_text);
        assert_eq!(chart.probabilities.len(), 45);
        assert!(chart.probabilities.iter().all(|p| p.text == "50 %"));
        assert!((chart.probabilities[0].x - hourly[0].x).abs() < 1e-9);
        assert_eq!(chart.probabilities[0].timestamp.as_str(), hourly[0].timestamp.as_str());
        assert_eq!(chart.bands.len(), 3);
        assert_eq!(chart.ticks.len(), 3, "extra top tick for > 2 mm/h peak");
        assert!((chart.bands[0].upper_y - (0.5_f64 / 6.0).sqrt()).abs() < 1e-9);
        assert_eq!(chart.bands[0].lower_y, 0.0);
        assert_eq!(chart.bands[2].upper_y, 1.0);
        assert!(chart.summary.contains("6.0 mm/h"), "{}", chart.summary);
        assert!(chart.columns > 48.0);
        assert!(chart.now_x > 0.5 && chart.now_x < 3.5);
    }

    #[test]
    fn precip_chart_keeps_forecast_hour_at_radar_lead_in_end() {
        let u = test_units();
        let now = DateTime::parse_from_rfc3339("2026-12-23T14:12:00+01:00").unwrap();
        let start = DateTime::parse_from_rfc3339("2026-12-23T14:00:00+01:00").unwrap();
        let records = hourly_precip_records(start, 0.2);
        // The last fresh sample lands exactly on the 16:00 forecast hour.
        let samples: Vec<(DateTime<FixedOffset>, i16)> = (0..25)
            .map(|i| (
                DateTime::parse_from_rfc3339("2026-12-23T14:00:00+01:00").unwrap()
                    + chrono::Duration::minutes(i * 5),
                0,
            ))
            .collect();
        let chart = precip_chart(&records, Some(&samples), now, &u);
        assert!(chart.has_high_res);
        // The boundary hour belongs to the radar lead-in, so no hourly point.
        assert!(!chart
            .points
            .iter()
            .any(|p| !p.high_res && p.timestamp.starts_with("2026-12-23T16:00:00+01:00")));
        // ...but it must not vanish from the chart either.
        let boundary = chart
            .probabilities
            .iter()
            .find(|p| p.timestamp == "2026-12-23T16:00:00+01:00")
            .expect("hour at the lead-in end keeps its probability column");
        assert!((boundary.x - PRECIP_LEAD_IN_COLUMNS).abs() < 1e-9);
        assert!(chart
            .selections
            .iter()
            .any(|s| (s.x - PRECIP_LEAD_IN_COLUMNS).abs() < 1e-9 && s.point_index.is_none()));
    }

    #[test]
    fn precip_chart_falls_back_to_hourly_when_radar_is_stale() {
        let u = test_units();
        let now = DateTime::parse_from_rfc3339("2026-12-23T14:30:00+01:00").unwrap();
        let start = DateTime::parse_from_rfc3339("2026-12-23T14:00:00+01:00").unwrap();
        let records = hourly_precip_records(start, 0.4);
        let stale = vec![(
            DateTime::parse_from_rfc3339("2026-12-23T14:05:00+01:00").unwrap(),
            10,
        )];
        let chart = precip_chart(&records, Some(&stale), now, &u);
        assert!(!chart.has_high_res);
        assert_eq!(chart.points.len(), 48);
        assert!(chart.points.iter().all(|p| !p.high_res));
        assert!((chart.points[0].x - 0.5).abs() < 1e-9);
        assert!((chart.points[1].x - 1.5).abs() < 1e-9);
        assert_eq!(chart.probabilities.len(), 48);
        assert!((chart.probabilities[0].x - 0.5).abs() < 1e-9);
        assert_eq!(chart.columns, 48.0);
        assert!((chart.now_x - 1.0).abs() < 1e-9);
        assert_eq!(chart.ticks.len(), 2);

        let without_radar = precip_chart(&records, None, now, &u);
        assert_eq!(without_radar, chart);
    }

    #[test]
    fn precip_chart_shows_probability_only_forecasts_and_keeps_them_in_width() {
        let u = test_units();
        let now = DateTime::parse_from_rfc3339("2026-12-23T14:30:00+01:00").unwrap();
        let start = DateTime::parse_from_rfc3339("2026-12-23T14:00:00+01:00").unwrap();
        let mut records = hourly_precip_records(start, 0.0);
        for record in &mut records {
            record.precipitation = None;
        }
        let chart = precip_chart(&records, None, now, &u);
        assert!(chart.points.is_empty());
        assert_eq!(chart.probabilities.len(), 48);
        assert_eq!(chart.probabilities[0].probability, 50.0);
        assert_eq!(chart.probabilities[0].timestamp, "2026-12-23T14:00:00+01:00");
        assert_eq!(chart.probabilities[0].axis_text, "14:00");
        assert!(chart.probabilities[0].scrub_text.contains("50 %"), "{}", chart.probabilities[0].scrub_text);
        assert!(chart.summary.contains("Peak rain probability 50 %"), "{}", chart.summary);
        assert_eq!(chart.selections.len(), 48);
        assert!(chart.selections.iter().all(|s| s.point_index.is_none()));
        assert_eq!(chart.columns, 48.0);

        let now = DateTime::parse_from_rfc3339("2026-12-23T14:12:00+01:00").unwrap();
        let samples = vec![
            (DateTime::parse_from_rfc3339("2026-12-23T14:10:00+01:00").unwrap(), 0),
            (DateTime::parse_from_rfc3339("2026-12-23T14:15:00+01:00").unwrap(), 0),
        ];
        let high_res = precip_chart(&records, Some(&samples), now, &u);
        assert!(high_res.points.iter().all(|p| p.high_res));
        let last = high_res.probabilities.last().unwrap();
        assert!(
            high_res.columns >= last.x + 0.5 - 1e-9,
            "columns {} must include trailing probability at {}",
            high_res.columns,
            last.x,
        );
    }

    #[test]
    fn precip_chart_keeps_dry_days_calm_and_uses_kind_colors() {
        let u = test_units();
        let now = DateTime::parse_from_rfc3339("2026-12-23T14:00:00+01:00").unwrap();
        let start = DateTime::parse_from_rfc3339("2026-12-23T14:00:00+01:00").unwrap();
        let dry = precip_chart(&hourly_precip_records(start, 0.0), None, now, &u);
        assert_eq!(dry.summary, "Dry");
        assert_eq!(dry.points.len(), 48);
        assert!(dry.points.iter().all(|p| p.y == 0.0), "dry baseline stays at zero");
        assert!(dry.points[0].scrub_text.contains("0.0 mm/h"), "{}", dry.points[0].scrub_text);
        assert!(!dry.points[0].scrub_text.contains("Rain"), "{}", dry.points[0].scrub_text);
        assert_eq!(dry.bands.len(), 3);

        let mut snow = precip_record("2026-12-23T14:00:00+01:00".into(), Some(1.0), Some("snow"));
        snow.icon = Some("snow".into());
        let chart = precip_chart(&[snow], None, now, &u);
        assert_eq!(chart.points[0].kind, PrecipKind::Snow);
        assert_eq!(chart.points[0].kind_label, "Snow");
        assert!(chart.points[0].scrub_text.contains("Snow"), "{}", chart.points[0].scrub_text);
        assert!(chart.summary.contains("Snow"), "{}", chart.summary);

        let missing = precip_record("2026-12-23T14:00:00+01:00".into(), None, None);
        let empty = precip_chart(&[missing], None, now, &u);
        assert!(empty.points.is_empty());
        assert_eq!(empty.summary, "Peak rain probability 50 %");
    }

    #[test]
    fn precip_chart_only_uses_weekday_axis_label_at_exact_midnight() {
        use chrono::Datelike;
        let u = test_units();
        let now = DateTime::parse_from_rfc3339("2026-12-24T00:02:00+01:00").unwrap();
        let sample = |ts: &str, value: i16| {
            (DateTime::parse_from_rfc3339(ts).unwrap(), value)
        };
        let samples = vec![
            sample("2026-12-23T23:55:00+01:00", 0),
            sample("2026-12-24T00:00:00+01:00", 10),
            sample("2026-12-24T00:05:00+01:00", 20),
            sample("2026-12-24T00:30:00+01:00", 5),
        ];
        let chart = precip_chart(&[], Some(&samples), now, &u);
        assert!(!chart.points.is_empty());
        let midnight = chart.points.iter()
            .find(|p| p.timestamp.starts_with("2026-12-24T00:00:00"))
            .expect("midnight sample");
        assert_eq!(
            midnight.axis_text,
            weekday_short(NaiveDate::from_ymd_opt(2026, 12, 24).unwrap().weekday()),
        );
        let half = chart.points.iter()
            .find(|p| p.timestamp.starts_with("2026-12-24T00:30:00"))
            .expect("00:30 sample");
        assert_eq!(half.axis_text, "00:30");
    }

    #[test]
    fn uv_and_aqi_bands_cover_each_other_without_overlap() {
        let u = test_units();
        let uv: Vec<String> = scale_bands(MetricKind::UvIndex, &u).into_iter().map(|b| b.range).collect();
        assert_eq!(uv, vec!["< 3", "3 – < 6", "6 – < 8", "8 – < 11", "≥ 11"]);
        let aqi: Vec<String> = scale_bands(MetricKind::AirQuality, &u).into_iter().map(|b| b.range).collect();
        assert_eq!(aqi, vec!["≤ 20", "> 20 – ≤ 40", "> 40 – ≤ 60", "> 60 – ≤ 80", "> 80 – ≤ 100", "> 100"]);
        // Each classifier boundary agrees with the band's own label.
        assert_eq!(crate::air::UvLevel::from_index(6.0), crate::air::UvLevel::High);
        assert_eq!(AqiLevel::from_aqi(20.0), AqiLevel::Good);
        assert_eq!(AqiLevel::from_aqi(100.0), AqiLevel::VeryPoor);
        assert_eq!(AqiLevel::from_aqi(100.1), AqiLevel::ExtremelyPoor);
    }

    #[test]
    fn avalanche_detail_model_handles_detailed_landslide_only_and_link() {
        use crate::avalanche::{
            AvalancheDay, AvalancheProblem, AvalancheReport, AvalancheSection, AvalancheSource,
            DetailedAvalancheReport, LandslideSection,
        };
        let today = NaiveDate::from_ymd_opt(2027, 1, 2).unwrap();
        let u = test_units();
        let settings = AppSettings::default();
        let make_input = |avalanche| MetricInputs {
            value: "3 · Considerable".into(),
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
            avalanche,
            provider: Some(crate::provider::ProviderId::Eccc),
        };
        let detailed = AvalancheReport::Detailed(DetailedAvalancheReport {
            avalanche: Some(AvalancheSection {
                region: "Sea-to-Sky".into(),
                level: 3,
                summary: "Summary".into(),
                elevations: vec![("Alpine".into(), 3)],
                problems: vec![AvalancheProblem {
                    name: "Storm Slab".into(),
                    comment: "Wind slabs.".into(),
                    elevations: vec!["Alpine".into()],
                    aspects: "N, NE".into(),
                    likelihood: "Possible".into(),
                    size: "Small - Large".into(),
                }],
                outlook: vec![AvalancheDay { date: "2027-01-03".into(), level: 2 }],
                advices: vec!["Be careful.".into()],
                bulletin_url: "https://avalanche.ca/x".into(),
            }),
            landslide: Some(LandslideSection {
                level: 2,
                danger_type: "Debris flows".into(),
                headline: "Yellow warning".into(),
                warning_text: "Heavy rain.".into(),
                advice_text: String::new(),
                consequence_text: String::new(),
                outlook: vec![AvalancheDay { date: "2027-01-03".into(), level: 3 }],
                bulletin_url: "https://varsom.no/x".into(),
            }),
            source: AvalancheSource::Norway,
            used_kartverket: true,
        });
        let m = metric_detail_model(MetricKind::Avalanche, &make_input(Some(&detailed)), &u, &settings, today, 12);
        assert_eq!(m.title, "Avalanche");
        assert_eq!(m.scale_bands.len(), 5);
        assert_eq!(m.avalanche_elevations, vec![("Alpine".to_string(), "3 · Considerable".to_string())]);
        assert_eq!(m.avalanche_problems[0].0, "Storm Slab");
        assert!(m.avalanche_problems[0].1.contains("N, NE"));
        assert!(m.avalanche_problems[0].1.contains("Wind slabs."));
        assert_eq!(m.avalanche_outlook[0].1, "2 · Moderate");
        assert_eq!(m.avalanche_summary, "Summary");
        assert_eq!(m.avalanche_advices, vec!["Be careful.".to_string()]);
        assert_eq!(m.landslide_headline, "Yellow warning");
        assert!(m.landslide_details.iter().any(|(l, _)| l == &tr("Danger type")));
        assert_eq!(m.external_url.as_deref(), Some("https://avalanche.ca/x"));
        assert_eq!(m.source, "NVE / Varsom · Kartverket");

        let landslide_only = AvalancheReport::Detailed(DetailedAvalancheReport {
            avalanche: None,
            landslide: Some(LandslideSection {
                level: 3,
                danger_type: "Debris flows".into(),
                headline: "Orange warning".into(),
                warning_text: String::new(),
                advice_text: String::new(),
                consequence_text: String::new(),
                outlook: Vec::new(),
                bulletin_url: "https://varsom.no/y".into(),
            }),
            source: AvalancheSource::Norway,
            used_kartverket: false,
        });
        let m = metric_detail_model(MetricKind::Avalanche, &make_input(Some(&landslide_only)), &u, &settings, today, 12);
        assert_eq!(m.title, "Landslide");
        assert_eq!(m.scale_bands.len(), 4);
        assert_eq!(m.source, "NVE / Varsom");

        let link = AvalancheReport::LinkOnly {
            service_name: "SLF".into(),
            url: "https://www.slf.ch/".into(),
        };
        let m = metric_detail_model(MetricKind::Avalanche, &make_input(Some(&link)), &u, &settings, today, 12);
        assert_eq!(m.external_url.as_deref(), Some("https://www.slf.ch/"));
        assert_eq!(m.source, "SLF");
    }

    #[test]
    fn aqhi_detail_model_uses_eccc_source_station_and_scale() {
        use crate::provider::ProviderId;
        let air = crate::air::AirCurrent {
            european_aqi: Some(15.0),
            pm2_5: None,
            pm10: None,
            ozone: None,
            nitrogen_dioxide: None,
            uv_index: None,
            aqhi: Some(2.34),
            aqhi_station: Some("Toronto".into()),
        };
        let input = MetricInputs {
            value: "AQHI 2 · Low".into(),
            aurora: None,
            gusts: None,
            dew_point: None,
            sun: None,
            air: Some(&air),
            air_source: Some("eccc"),
            pressure: None,
            pollen: None,
            solar_wm2: None,
            dwd_uv: None,
            uv_peak_time: None,
            biowetter: None,
            fire_danger: None,
            flood: None,
            avalanche: None,
            provider: Some(ProviderId::Eccc),
        };
        let today = NaiveDate::from_ymd_opt(2027, 1, 2).unwrap();
        let u = test_units();
        let settings = AppSettings::default();
        let m = metric_detail_model(MetricKind::AirQuality, &input, &u, &settings, today, 12);
        assert_eq!(m.source, "Environment and Climate Change Canada (AQHI)");
        assert!(m.description.contains("Air Quality Health Index"), "{}", m.description);
        assert_eq!(
            m.current_rows,
            vec![
                (tr("Current value"), "AQHI 2 · Low".to_string()),
                (tr("Station"), "Toronto".to_string()),
            ]
        );
        let ranges: Vec<_> = m.scale_bands.iter().map(|b| b.range.as_str()).collect();
        assert_eq!(ranges, vec!["1–3", "4–6", "7–10", "10+"]);
        assert_eq!(m.scale_bands[0].meaning, tr("Low"));
        assert_eq!(m.scale_bands[3].meaning, tr("Very high"));

        let fallback_air = crate::air::AirCurrent {
            european_aqi: Some(25.0),
            pm2_5: None,
            pm10: None,
            ozone: None,
            nitrogen_dioxide: None,
            uv_index: None,
            aqhi: None,
            aqhi_station: None,
        };
        let fallback_input = MetricInputs {
            value: "25 · Fair".into(),
            air: Some(&fallback_air),
            air_source: Some("open-meteo"),
            ..input
        };
        let fallback = metric_detail_model(MetricKind::AirQuality, &fallback_input, &u, &settings, today, 12);
        assert_eq!(fallback.description, description(MetricKind::AirQuality));
        assert_eq!(fallback.scale_bands.len(), 6);
        assert_eq!(fallback.scale_bands[0].range, "≤ 20");
        assert!(!fallback.current_rows.iter().any(|(label, _)| label == &tr("Station")));
    }

    #[test]
    fn fire_danger_detail_includes_nearby_hotspots() {
        use crate::fire_danger::{FireDangerDay, FireDangerReport, NearbyWildfires};
        let report = FireDangerReport {
            station_name: "NRCan CWFIS".into(),
            distance_km: 0.0,
            issued_date: "2027-01-02".into(),
            days: vec![FireDangerDay { date: "2027-01-02".into(), level: 4 }],
            grassland: None,
            nearby_fires: Some(NearbyWildfires {
                count: 3,
                nearest_km: 12.4,
                radius_km: 100,
            }),
        };
        let input = MetricInputs {
            value: "4 · High".into(),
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
            fire_danger: Some(&report),
            flood: None,
            avalanche: None,
            provider: Some(crate::provider::ProviderId::Eccc),
        };
        let today = NaiveDate::from_ymd_opt(2027, 1, 2).unwrap();
        let u = test_units();
        let settings = AppSettings::default();
        let m = metric_detail_model(MetricKind::FireDanger, &input, &u, &settings, today, 12);
        let expected = tr_fmt(
            "{count} within {radius} km (nearest {dist} km)",
            &[
                ("count", "3"),
                ("radius", "100"),
                ("dist", &u.number(12.4, 0)),
            ],
        );
        assert!(m.current_rows.iter().any(|(label, value)| {
            label == &tr("Active wildfire hotspots") && value == &expected
        }), "{:?}", m.current_rows);
    }

    #[test]
    fn fire_danger_detail_rows_filter_and_label_glfi() {
        use crate::fire_danger::{FireDangerDay, FireDangerReport};
        let grass = FireDangerReport {
            station_name: "Berlin".into(),
            distance_km: 3.0,
            issued_date: "2026-07-10".into(),
            days: vec![
                FireDangerDay { date: "2026-07-10".into(), level: 4 },
                FireDangerDay { date: "2026-07-11".into(), level: 2 },
            ],
            grassland: None,
            nearby_fires: None,
        };
        let mixed = FireDangerReport {
            station_name: "Berlin".into(),
            distance_km: 5.0,
            issued_date: "2026-07-10".into(),
            days: vec![
                FireDangerDay { date: "2026-07-10".into(), level: 2 },
                FireDangerDay { date: "2026-07-11".into(), level: 3 },
            ],
            grassland: Some(Box::new(grass.clone())),
            nearby_fires: None,
        };
        let grass_only = FireDangerReport {
            station_name: "Berlin".into(),
            distance_km: 3.0,
            issued_date: "2026-07-10".into(),
            days: vec![],
            grassland: Some(Box::new(grass)),
            nearby_fires: None,
        };
        let today = NaiveDate::from_ymd_opt(2026, 7, 10).unwrap();
        let u = test_units();
        let settings = AppSettings::default();
        let make_input = |fire_danger| MetricInputs {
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
            fire_danger,
            flood: None,
            avalanche: None,
            provider: None,
        };
        let m = metric_detail_model(MetricKind::FireDanger, &make_input(Some(&mixed)), &u, &settings, today, 12);
        assert_eq!(m.fire_danger_days, vec![
            ("2026-07-11".to_string(), crate::fire_danger::level_label(3)),
            (format!("2026-07-10 · {}", tr("Grassland (GLFI)")), crate::fire_danger::level_label(4)),
        ]);
        let g = metric_detail_model(MetricKind::FireDanger, &make_input(Some(&grass_only)), &u, &settings, today, 12);
        assert_eq!(g.fire_danger_days, vec![
            (format!("2026-07-10 · {}", tr("Grassland (GLFI)")), crate::fire_danger::level_label(4)),
        ]);
    }
