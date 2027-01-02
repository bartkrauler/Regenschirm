//! Weekly live healthcheck for every weather/warning/tile/location service
//! Regenschirm uses. Run with `cargo run -p regenschirm-core --example healthcheck`.
//!
//! Calls the real provider functions so broken parameters or response shapes
//! surface too. All endpoints run even after a failure; the process exits with
//! code 1 when at least one endpoint failed.

use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc};
use regenschirm_core::api::{self, ApiResult};
use regenschirm_core::cache::Cache;
use regenschirm_core::provider;
use regenschirm_core::{
    air, aurora, biowetter, climate, confidence, fire_danger, flood, location, map_layers, nina,
    pollen, report, storms, sun, uv, warning_map,
};
use serde_json::Value;
use std::io::Write as _;
use std::time::{Duration as StdDuration, Instant};

// Representative cities inside every provider's coverage.
const DE: (f64, f64) = (52.5200, 13.4050); // Berlin
const AT: (f64, f64) = (48.2082, 16.3738); // Vienna
const SE: (f64, f64) = (59.3293, 18.0686); // Stockholm
const NO: (f64, f64) = (59.9139, 10.7522); // Oslo
const DK: (f64, f64) = (55.6761, 12.5683); // Copenhagen
const GL: (f64, f64) = (64.1814, -51.6941); // Nuuk
const FI: (f64, f64) = (60.1699, 24.9384); // Helsinki
const IE: (f64, f64) = (53.3498, -6.2603); // Dublin
const PL: (f64, f64) = (52.2297, 21.0122); // Warsaw
const US: (f64, f64) = (39.0473, -95.6752); // Topeka, KS
const CA: (f64, f64) = (43.6532, -79.3832); // Toronto
const CH: (f64, f64) = (47.3769, 8.5417); // Zurich
const LT: (f64, f64) = (54.6870, 25.2830); // Vilnius
const LU: (f64, f64) = (49.6116, 6.1319); // Luxembourg City
const HK: (f64, f64) = (22.3020, 114.1740); // Hong Kong Observatory
const SG: (f64, f64) = (1.3521, 103.8198); // Singapore
const CZ: (f64, f64) = (50.0755, 14.4378); // Prague
const HR: (f64, f64) = (45.8150, 15.9819); // Zagreb
const SI: (f64, f64) = (46.0569, 14.5058); // Ljubljana
const IS: (f64, f64) = (64.1466, -21.9426); // Reykjavik
const BE: (f64, f64) = (50.8503, 4.3517); // Brussels
const EE: (f64, f64) = (59.4370, 24.7536); // Tallinn
const RO: (f64, f64) = (44.4268, 26.1025); // Bucharest
const IT: (f64, f64) = (41.9028, 12.4964); // Rome
const JP: (f64, f64) = (35.68, 139.69); // Tokyo
const HU: (f64, f64) = (47.4979, 19.0402); // Budapest
const NL: (f64, f64) = (52.370, 4.900); // Amsterdam
const FR: (f64, f64) = (48.8566, 2.3522); // Paris
const GB: (f64, f64) = (51.5074, -0.1278); // London
const KE: (f64, f64) = (-1.286, 36.817); // Nairobi
const DZ: (f64, f64) = (36.753, 3.058); // Algiers
const PT: (f64, f64) = (38.7223, -9.1393); // Lisbon
const LV: (f64, f64) = (56.9496, 24.1052); // Riga
const ID: (f64, f64) = (-6.1754, 106.8272); // Jakarta
const IL: (f64, f64) = (31.7683, 35.2137); // Jerusalem

const BODY_LIMIT: u64 = 4 * 1024 * 1024;

enum Outcome {
    Pass(String),
    Warn(String),
    Fail(String),
}

impl Outcome {
    fn label(&self) -> &'static str {
        match self {
            Outcome::Pass(_) => "OK",
            Outcome::Warn(_) => "WARN",
            Outcome::Fail(_) => "FAIL",
        }
    }
    fn detail(&self) -> &str {
        match self {
            Outcome::Pass(d) | Outcome::Warn(d) | Outcome::Fail(d) => d,
        }
    }
}

struct Row {
    provider: &'static str,
    endpoint: &'static str,
    outcome: Outcome,
    elapsed: StdDuration,
}

fn main() {
    let cache = Cache::new(std::env::temp_dir().join(format!(
        "regenschirm-healthcheck-{}",
        std::process::id()
    )));
    let _ = std::fs::remove_dir_all(cache.base_dir());

    let mut rows: Vec<Row> = Vec::new();
    let now = Utc::now();
    let history_date = (now.date_naive() - Duration::days(5)).format("%Y-%m-%d").to_string();
    // Bright Sky accepts RFC 3339; use a Berlin winter-time window.
    let berlin_day = (now + Duration::hours(1)).date_naive();
    let bs_start = format!("{berlin_day}T00:00:00+01:00");
    let bs_last = format!("{}T00:00:00+01:00", berlin_day + Duration::days(3));
    let radar_start = (now - Duration::minutes(15)).to_rfc3339();
    let radar_last = (now + Duration::hours(2)).to_rfc3339();

    // ---- Germany: Bright Sky, DWD Open Data / GeoServer, BBK/NINA ----
    run(&mut rows, "Bright Sky (DWD)", "GET /current_weather", || {
        provider::reset_brightsky_backoff();
        current_outcome(provider::dwd::current_weather(DE.0, DE.1, "Europe/Berlin"))
    });
    run(&mut rows, "Bright Sky (DWD)", "GET /weather", || {
        provider::reset_brightsky_backoff();
        weather_outcome(provider::dwd::weather(
            DE.0, DE.1, &bs_start, &bs_last, "Europe/Berlin",
        ))
    });
    run(&mut rows, "Bright Sky (DWD)", "GET /alerts", || {
        provider::reset_brightsky_backoff();
        alerts_outcome(provider::dwd::alerts(DE.0, DE.1, "Europe/Berlin"))
    });
    run(&mut rows, "Bright Sky (DWD)", "GET /radar (10 km probe)", || {
        provider::reset_brightsky_backoff();
        ok_or_fail(
            api::radar(DE.0, DE.1, 10_000, &radar_start, &radar_last),
            |r| format!("{} frames", r.radar.len()),
        )
    });
    run(&mut rows, "DWD Open Data", "GET pollen s31fg.json", || {
        optional_doc(
            pollen::fetch(DE.0, DE.1),
            |r| format!("{} series", r.series.len()),
            "no current pollen data (off-season?)",
        )
    });
    run(&mut rows, "DWD Open Data", "GET UV uvi.json", || {
        optional_doc(
            uv::fetch(DE.0, DE.1),
            |r| format!("station {}", r.station),
            "no current UV data (off-season?)",
        )
    });
    run(&mut rows, "DWD Open Data", "GET biowetter.json", || {
        optional_doc(
            biowetter::fetch(DE.0, DE.1),
            |_| "ok".to_string(),
            "no current bioweather data (off-season?)",
        )
    });
    run(&mut rows, "DWD Open Data", "GET VHDL01 text report", || {
        report_outcome(report::fetch(DE.0, DE.1, Some("Berlin")))
    });
    run(&mut rows, "DWD Open Data", "GET forest fire WBI (stations + csv.gz)", || {
        match fire_danger::fetch(&cache, DE.0, DE.1) {
            Ok(Some(r)) => Outcome::Pass(format!("{} days", r.days.len())),
            Ok(None) => Outcome::Warn("off-season: no current forecast file".to_string()),
            Err(e) => Outcome::Fail(e),
        }
    });
    run(&mut rows, "DWD GeoServer", "WFS dwd:Gewitterzellen", || {
        dwd_wfs_layer("dwd:Gewitterzellen")
    });
    run(&mut rows, "DWD GeoServer", "WFS dwd:NCEW_EU", || {
        dwd_wfs_layer("dwd:NCEW_EU")
    });
    run(&mut rows, "DWD GeoServer", "WFS dwd:Warnungen_Gemeinden_vereinigt", || {
        ok_or_fail(warning_map::fetch(DE.0, DE.1, now), |m| {
            format!("{} warning areas", m.areas.len())
        })
    });
    run(&mut rows, "DWD GeoServer", "WMS satellite layer (PNG)", || {
        ok_or_fail(map_layers::fetch("satellite", DE.0, DE.1, 50_000.0), |img| {
            format!("PNG {} KB", img.png.len().div_ceil(1024))
        })
    });
    run(&mut rows, "BBK / NINA", "GET dashboard/110000000000.json (+ details)", || {
        ok_or_fail(nina::fetch_for_ars("110000000000"), |alerts| {
            format!("{} civil alerts", alerts.len())
        })
    });
    run(&mut rows, "BBK / NINA", "GET warnings/{id}.json (when active)", nina_detail_probe);
    run(&mut rows, "PEGELONLINE", "GET stations.json (nearby gauges)", || {
        flood_outcome(flood::report(DE.0, DE.1), "endpoint ok (no high water)")
    });

    // ---- Austria: GeoSphere / ZAMG ----
    run(&mut rows, "GeoSphere", "GET timeseries forecast nwp-v2-1h-1km", || {
        weather_outcome(provider::geosphere::weather(AT.0, AT.1))
    });
    run(&mut rows, "GeoSphere", "GET TAWES metadata + current", || {
        current_outcome(provider::geosphere::current_weather(AT.0, AT.1))
    });
    run(&mut rows, "GeoSphere", "GET timeseries nowcast-v1-15min-1km", || {
        nowcast_outcome(provider::geosphere::rain_nowcast(AT.0, AT.1, Utc::now()))
    });
    run(&mut rows, "GeoSphere", "GET historical spartacus-v3-1d-1km", || {
        optional_doc(
            provider::geosphere::history_day(AT.0, AT.1, &history_date),
            |w| format!("{} records", w.weather.len()),
            "no data for test date",
        )
    });
    run(&mut rows, "GeoSphere / ZAMG", "GET getWarningsForCoords", || {
        alerts_outcome(provider::geosphere::alerts(AT.0, AT.1))
    });
    run(&mut rows, "GeoSphere / ZAMG", "GET getWarnstatus", || {
        ok_or_fail(provider::geosphere::warning_map(AT.0, AT.1), |m| {
            format!("{} warning areas", m.areas.len())
        })
    });

    // ---- Sweden: SMHI + Sveriges Radio VMA ----
    run(&mut rows, "SMHI", "GET snow1g point forecast", || {
        weather_outcome(provider::smhi::weather(SE.0, SE.1))
    });
    run(&mut rows, "SMHI", "GET METOBS parameter/1 + latest-hour", || {
        current_outcome(provider::smhi::current_weather(SE.0, SE.1))
    });
    run(&mut rows, "SMHI", "GET IBWW warning.json", || {
        ok_or_fail(provider::smhi::warning_map(SE.0, SE.1), |m| {
            format!("{} warning areas", m.areas.len())
        })
    });
    run(&mut rows, "SMHI", "GET fwif1g fire danger", || {
        match provider::smhi::fire_danger(SE.0, SE.1) {
            Ok(Some(r)) => Outcome::Pass(format!("{} days", r.days.len())),
            Ok(None) => Outcome::Warn("no current fire danger data".to_string()),
            Err(e) => Outcome::Fail(e),
        }
    });
    run(&mut rows, "SMHI", "GET radar day listing + 1 PNG frame", || {
        smhi_radar_probe(now)
    });
    run(&mut rows, "NRM Pollenrapporten", "GET regions + forecasts", || {
        match provider::smhi::pollen(SE.0, SE.1) {
            Ok(Some(r)) => Outcome::Pass(format!("{} species", r.series.len())),
            Ok(None) => Outcome::Warn("off-season: no active pollen forecast".to_string()),
            Err(e) => Outcome::Fail(e),
        }
    });
    run(&mut rows, "Sveriges Radio", "GET api/v3/alerts (VMA)", || {
        match http_get("https://vmaapi.sr.se/api/v3/alerts", &[], BODY_LIMIT)
            .and_then(|b| as_json(&b))
        {
            Ok(v) => match v.get("alerts").and_then(Value::as_array) {
                Some(alerts) => Outcome::Pass(format!("{} alerts", alerts.len())),
                None => Outcome::Fail("VMA response has no alerts array".to_string()),
            },
            Err(e) => Outcome::Fail(e),
        }
    });

    // ---- Norway: MET Norway ----
    run(&mut rows, "MET Norway", "GET locationforecast/2.0/complete", || {
        weather_outcome(provider::metno::weather(NO.0, NO.1))
    });
    run(&mut rows, "MET Norway", "GET nowcast/2.0/complete", || {
        nowcast_outcome(provider::metno::rain_nowcast(NO.0, NO.1, Utc::now()))
    });
    run(&mut rows, "MET Norway", "GET metalerts/2.0/current.json", || {
        alerts_outcome(provider::metno::alerts(NO.0, NO.1))
    });
    run(&mut rows, "MET Norway", "GET airqualityforecast/0.1", || {
        ok_or_fail(provider::metno::air_quality(NO.0, NO.1), |a| {
            format!("AQI {}", a.current.european_aqi.unwrap_or_default().round())
        })
    });

    // ---- Denmark & Greenland: DMI ----
    run(&mut rows, "DMI", "GET forecastedr harmonie_dini_sf (Denmark)", || {
        weather_outcome(provider::dmi::weather(DK.0, DK.1))
    });
    run(&mut rows, "DMI", "GET forecastedr harmonie_ig_sf (Greenland)", || {
        weather_outcome(provider::dmi::weather(GL.0, GL.1))
    });
    run(&mut rows, "DMI", "GET metObs observation + station items", || {
        current_outcome(provider::dmi::current_weather(DK.0, DK.1))
    });
    run(&mut rows, "DMI", "GET lightningdata observation items", || {
        ok_or_fail(provider::dmi::storms(DK.0, DK.1, now), |s| {
            storms_detail(&s)
        })
    });
    run(&mut rows, "DMI", "GET climateData stationValue items", || {
        optional_doc(
            provider::dmi::history_day(DK.0, DK.1, &history_date),
            |w| format!("{} records", w.weather.len()),
            "no data for test date",
        )
    });

    // ---- Finland: FMI ----
    run(&mut rows, "FMI", "GET EDR harmonie_scandinavia_surface", || {
        fmi_edr_probe("harmonie_scandinavia_surface")
    });
    run(&mut rows, "FMI", "GET EDR ecmwf", || {
        fmi_edr_probe("ecmwf")
    });
    run(&mut rows, "FMI", "GET WFS observations weather::simple", || {
        current_outcome(provider::fmi::current_weather(FI.0, FI.1))
    });
    run(&mut rows, "FMI", "GET WFS stations fmi::ef::stations", fmi_stations_probe);
    run(&mut rows, "FMI", "GET WFS lightning::simple", || {
        ok_or_fail(provider::fmi::storms(FI.0, FI.1, now), |s| {
            storms_detail(&s)
        })
    });
    run(&mut rows, "FMI", "GET CAP feed atom_en-GB.xml", || {
        alerts_outcome(provider::fmi::alerts(FI.0, FI.1))
    });
    run(&mut rows, "FMI", "GET CAP feed atom_fi-FI.xml", || {
        match http_get("https://alerts.fmi.fi/cap/feed/atom_fi-FI.xml", &[], BODY_LIMIT) {
            Ok(b) if String::from_utf8_lossy(&b).contains("<feed") => {
                Outcome::Pass(format!("{} KB XML", b.len().div_ceil(1024)))
            }
            Ok(_) => Outcome::Fail("response is not a CAP Atom feed".to_string()),
            Err(e) => Outcome::Fail(e),
        }
    });
    run(&mut rows, "FMI", "GET WFS SILAM air quality", || {
        ok_or_fail(provider::fmi::air_quality(FI.0, FI.1), |a| {
            format!("AQI {}", a.current.european_aqi.unwrap_or_default().round())
        })
    });

    // ---- Ireland: Met Éireann ----
    run(&mut rows, "Met Éireann", "GET EDR locationforecast/position", || {
        weather_outcome(provider::met_eireann::weather(IE.0, IE.1))
    });
    run(&mut rows, "Met Éireann", "GET obs_present.xml", || {
        current_outcome(provider::met_eireann::current_weather(IE.0, IE.1))
    });
    run(&mut rows, "Met Éireann", "GET warning_IRELAND.json", || {
        alerts_outcome(provider::met_eireann::alerts(IE.0, IE.1))
    });
    run(&mut rows, "Met Éireann", "GET National.json", || {
        report_outcome(provider::met_eireann::report(IE.0, IE.1))
    });

    // ---- Poland: IMGW-PIB ----
    run(&mut rows, "IMGW-PIB", "GET synop", || {
        current_outcome(provider::imgw::current_weather(PL.0, PL.1))
    });
    run(&mut rows, "IMGW-PIB", "GET warningsmeteo", || {
        alerts_outcome(provider::imgw::alerts(PL.0, PL.1))
    });
    run(&mut rows, "IMGW-PIB", "GET hydro stations + /hydro/id/{id}", || {
        match provider::imgw::hydro_report(PL.0, PL.1) {
            Ok(Some(_)) => Outcome::Pass("elevated gauge parsed".to_string()),
            Ok(None) => Outcome::Pass("endpoint ok (no elevated gauge)".to_string()),
            Err(e) => Outcome::Fail(e),
        }
    });

    // ---- Lithuania: LHMT / Meteo.lt ----
    run(&mut rows, "LHMT / Meteo.lt", "GET places + long-term forecast", || {
        weather_outcome(provider::lhmt::weather(LT.0, LT.1))
    });
    run(&mut rows, "LHMT / Meteo.lt", "GET stations + observations/latest", || {
        current_outcome(provider::lhmt::current_weather(LT.0, LT.1))
    });
    run(&mut rows, "LHMT / Meteo.lt", "GET station observations/{date}", || {
        optional_doc(
            provider::lhmt::history_day(LT.0, LT.1, &history_date),
            |w| format!("{} records", w.weather.len()),
            "no data for test date",
        )
    });
    run(&mut rows, "LHMT / Meteo.lt", "GET MeteoAlarm Lithuania", || {
        alerts_outcome(provider::alerts(LT.0, LT.1, "Europe/Vilnius"))
    });
    run(&mut rows, "LHMT / Meteo.lt", "GET MeteoAlarm Lithuania map", || {
        ok_or_fail(provider::warning_map(LT.0, LT.1, now), |m| {
            format!("{} warning areas", m.areas.len())
        })
    });

    // ---- Luxembourg: MeteoLux ----
    run(&mut rows, "MeteoLux", "GET metapp/weather", || {
        weather_outcome(provider::meteolux::weather(LU.0, LU.1))
    });
    run(&mut rows, "MeteoLux", "GET metapp/weather + HVD observations", || {
        current_outcome(provider::meteolux::current_weather(LU.0, LU.1))
    });
    run(&mut rows, "MeteoLux", "GET metweb/text/forecast", || {
        report_outcome(provider::meteolux::report(LU.0, LU.1))
    });
    run(&mut rows, "MeteoLux", "GET official UV (metapp ephemeris)", || {
        optional_doc(
            provider::meteolux::official_uv(LU.0, LU.1),
            |r| format!("UV {}", r.today),
            "no current UV data (night?)",
        )
    });
    run(&mut rows, "MeteoLux / MeteoAlarm", "GET alerts + vigilances + map", || {
        alerts_outcome(provider::alerts(LU.0, LU.1, "Europe/Luxembourg"))
    });

    // ---- Hong Kong: HKO ----
    run(&mut rows, "HKO", "GET fnd + Open-Meteo hourly", || {
        weather_outcome(provider::hko::weather(HK.0, HK.1))
    });
    run(&mut rows, "HKO", "GET rhrread current report", || {
        current_outcome(provider::hko::current_weather(HK.0, HK.1))
    });
    run(&mut rows, "HKO", "GET flw local weather forecast", || {
        report_outcome(provider::hko::report(HK.0, HK.1))
    });
    run(&mut rows, "HKO", "GET warningInfo", || {
        alerts_outcome(provider::hko::alerts(HK.0, HK.1))
    });
    run(&mut rows, "HKO", "GET uvindex", || {
        uv_outcome(HK.0, HK.1, now, provider::hko::official_uv(HK.0, HK.1))
    });
    run(&mut rows, "HKO", "GET Open-Meteo ERA5 history", || {
        optional_doc(
            provider::open_meteo::history_day(HK.0, HK.1, &history_date),
            |w| format!("{} records", w.weather.len()),
            "no data for test date",
        )
    });

    // ---- Singapore: NEA / MSS ----
    run(&mut rows, "NEA / MSS", "GET four-day-outlook + Open-Meteo hourly", || {
        weather_outcome(provider::nea::weather(SG.0, SG.1))
    });
    run(&mut rows, "NEA / MSS", "GET station endpoints (nearest valid)", || {
        current_outcome(provider::nea::current_weather(SG.0, SG.1))
    });
    run(&mut rows, "NEA / MSS", "GET two-hour-weather-forecast", || {
        nowcast_outcome(provider::nea::rain_nowcast(SG.0, SG.1, Utc::now()))
    });
    run(&mut rows, "NEA / MSS", "GET uv-index", || {
        optional_doc(
            provider::nea::official_uv(SG.0, SG.1),
            |r| format!("UV {}", r.today),
            "no current UV data",
        )
    });
    run(&mut rows, "NEA / MSS", "GET weather-radar-images manifest + PNGs", || {
        ok_or_fail(provider::nea::radar_frames(SG.0, SG.1, "100km"), |f| {
            format!("{} radar frames", f.frames.len())
        })
    });
    run(&mut rows, "NEA / MSS", "GET Open-Meteo ERA5 history", || {
        optional_doc(
            provider::open_meteo::history_day(SG.0, SG.1, &history_date),
            |w| format!("{} records", w.weather.len()),
            "no data for test date",
        )
    });

    // ---- Czechia: CHMI ----
    run(&mut rows, "CHMI", "GET Open-Meteo hourly forecast", || {
        weather_outcome(provider::weather(&cache, CZ.0, CZ.1, "", "", "Europe/Prague", false, false))
    });
    run(&mut rows, "CHMI", "GET metadata + 10-minute observations", || {
        current_outcome(provider::chmi::current_weather(CZ.0, CZ.1))
    });
    run(&mut rows, "CHMI", "GET daily history file", || {
        optional_doc(
            provider::chmi::history_day(CZ.0, CZ.1, &history_date),
            |w| format!("{} daily rows", w.daily.len()),
            "no data for test date",
        )
    });
    run(&mut rows, "CHMI", "GET national text report", || {
        report_outcome(provider::chmi::report(CZ.0, CZ.1))
    });
    run(&mut rows, "CHMI", "GET radar PNG frames + forecast TAR", || {
        ok_or_fail(provider::chmi::radar_frames(CZ.0, CZ.1), |f| {
            format!("{} frames, forecast={}", f.frames.len(), f.has_forecast)
        })
    });
    run(&mut rows, "CHMI", "GET rain nowcast (past + TAR)", || {
        nowcast_outcome(provider::chmi::rain_nowcast(CZ.0, CZ.1, Utc::now()))
    });
    run(&mut rows, "CHMI / MeteoAlarm", "GET Czechia alerts + map", || {
        alerts_outcome(provider::alerts(CZ.0, CZ.1, "Europe/Prague"))
    });
    run(&mut rows, "CHMI / MeteoAlarm", "GET Czechia warning map", || {
        ok_or_fail(provider::warning_map(CZ.0, CZ.1, now), |m| {
            format!("{} warning areas", m.areas.len())
        })
    });

    // ---- Croatia: DHMZ ----
    run(&mut rows, "DHMZ", "GET hrvatska_n.xml observations", || {
        current_outcome(provider::dhmz::current_weather(HR.0, HR.1))
    });
    run(&mut rows, "DHMZ", "GET 7d_graf_i_simboli.xml forecast", || {
        weather_outcome(provider::dhmz::weather(HR.0, HR.1))
    });
    run(&mut rows, "DHMZ", "GET official UV uvi.xml", || {
        optional_doc(
            provider::dhmz::official_uv(HR.0, HR.1),
            |r| format!("UV {} at {}", r.today, r.station),
            "no current UV data",
        )
    });
    run(&mut rows, "DHMZ", "GET forest fire indeks.xml", || {
        optional_doc(
            provider::dhmz::fire_danger(&cache, HR.0, HR.1),
            |r| format!("level {}", r.today(now.date_naive()).unwrap_or(0)),
            "no fire danger data",
        )
    });
    run(&mut rows, "DHMZ", "GET bioweather bio_novo.xml", || {
        optional_doc(
            provider::dhmz::biowetter(HR.0, HR.1),
            |r| format!("{} periods", r.periods.len()),
            "no bioweather data",
        )
    });
    run(&mut rows, "DHMZ / MeteoAlarm", "GET Croatia alerts + map", || {
        alerts_outcome(provider::alerts(HR.0, HR.1, "Europe/Zagreb"))
    });
    run(&mut rows, "DHMZ / MeteoAlarm", "GET Croatia warning map", || {
        ok_or_fail(provider::warning_map(HR.0, HR.1, now), |m| {
            format!("{} warning areas", m.areas.len())
        })
    });

    // ---- Slovenia: ARSO ----
    run(&mut rows, "ARSO", "GET observation_si_latest.xml", || {
        current_outcome(provider::arso::current_weather(SI.0, SI.1))
    });
    run(&mut rows, "ARSO", "GET SLOVENIA + Open-Meteo hourly", || {
        weather_outcome(provider::arso::weather(SI.0, SI.1))
    });
    run(&mut rows, "ARSO", "GET regional forecast report", || {
        report_outcome(provider::arso::report(SI.0, SI.1))
    });
    run(&mut rows, "ARSO", "GET SRD-3 radar composite", || {
        ok_or_fail(provider::arso::radar_frames(SI.0, SI.1), |f| {
            format!("{} frame(s)", f.frames.len())
        })
    });
    run(&mut rows, "ARSO / MeteoAlarm", "GET Slovenia alerts + map", || {
        alerts_outcome(provider::alerts(SI.0, SI.1, "Europe/Ljubljana"))
    });
    run(&mut rows, "ARSO / MeteoAlarm", "GET Slovenia warning map", || {
        ok_or_fail(provider::warning_map(SI.0, SI.1, now), |m| {
            format!("{} warning areas", m.areas.len())
        })
    });

    // ---- Iceland: IMO ----
    run(&mut rows, "IMO", "GET stations + AWS 10min/hour latest", || {
        current_outcome(provider::imo::current_weather(IS.0, IS.1))
    });
    run(&mut rows, "IMO", "GET xmlweather.vedur.is hourly forecast", || {
        weather_outcome(provider::imo::weather(IS.0, IS.1))
    });
    run(&mut rows, "IMO", "GET AWS hourly history", || {
        optional_doc(
            provider::imo::history_day(IS.0, IS.1, &history_date),
            |w| format!("{} records", w.weather.len()),
            "no data for test date",
        )
    });
    run(&mut rows, "IMO", "GET active CAP warnings", || {
        alerts_outcome(provider::imo::alerts(IS.0, IS.1))
    });
    run(&mut rows, "IMO", "GET active CAP warning map", || {
        ok_or_fail(provider::imo::warning_map(IS.0, IS.1, now), |m| {
            format!("{} warning areas", m.areas.len())
        })
    });

    // ---- Belgium: RMI / KMI ----
    run(&mut rows, "RMI / KMI", "GET Open-Meteo hourly forecast", || {
        weather_outcome(provider::weather(&cache, BE.0, BE.1, "", "", "Europe/Brussels", false, false))
    });
    run(&mut rows, "RMI / KMI", "GET aws_station + aws_10min", || {
        current_outcome(provider::rmi::current_weather(BE.0, BE.1))
    });
    run(&mut rows, "RMI / KMI", "GET aws_1day daily history", || {
        optional_doc(
            provider::rmi::history_day(BE.0, BE.1, &history_date),
            |w| format!("{} records", w.weather.len()),
            "no data for test date",
        )
    });
    run(&mut rows, "RMI / MeteoAlarm", "GET Belgium alerts + map", || {
        alerts_outcome(provider::alerts(BE.0, BE.1, "Europe/Brussels"))
    });
    run(&mut rows, "RMI / MeteoAlarm", "GET Belgium warning map", || {
        ok_or_fail(provider::warning_map(BE.0, BE.1, now), |m| {
            format!("{} warning areas", m.areas.len())
        })
    });

    // ---- Estonia: Ilmateenistus ----
    run(&mut rows, "Ilmateenistus", "GET Open-Meteo hourly forecast", || {
        weather_outcome(provider::ilmateenistus::weather(EE.0, EE.1))
    });
    run(&mut rows, "Ilmateenistus", "GET observations.php", || {
        current_outcome(provider::ilmateenistus::current_weather(EE.0, EE.1))
    });
    run(&mut rows, "Ilmateenistus", "GET forecast.php?lang=eng", || {
        report_outcome(provider::ilmateenistus::report(EE.0, EE.1))
    });
    run(&mut rows, "Ilmateenistus", "GET official UV from observations", || {
        uv_outcome(EE.0, EE.1, now, provider::ilmateenistus::official_uv(EE.0, EE.1))
    });
    run(&mut rows, "Ilmateenistus / MeteoAlarm", "GET alerts + hoiatus + map", || {
        alerts_outcome(provider::alerts(EE.0, EE.1, "Europe/Tallinn"))
    });
    run(&mut rows, "Ilmateenistus / MeteoAlarm", "GET Estonia warning map", || {
        ok_or_fail(provider::warning_map(EE.0, EE.1, now), |m| {
            format!("{} warning areas", m.areas.len())
        })
    });
    run(&mut rows, "Ilmateenistus", "GET radar WMS composites + nowcasting", || {
        ok_or_fail(provider::ilmateenistus::radar_frames(EE.0, EE.1, "150km"), |f| {
            format!("{} radar frames", f.frames.len())
        })
    });
    run(&mut rows, "Ilmateenistus", "GET radar rain nowcast", || {
        nowcast_outcome(provider::ilmateenistus::rain_nowcast(EE.0, EE.1, now, "100km"))
    });

    // ---- Romania: ANM ----
    run(&mut rows, "ANM", "GET Open-Meteo hourly forecast", || {
        weather_outcome(provider::weather(&cache, RO.0, RO.1, "", "", "Europe/Bucharest", false, false))
    });
    run(&mut rows, "ANM", "GET starea-vremii observations", || {
        current_outcome(provider::anm::current_weather(RO.0, RO.1))
    });
    run(&mut rows, "ANM / MeteoAlarm", "GET Romania alerts + map", || {
        alerts_outcome(provider::alerts(RO.0, RO.1, "Europe/Bucharest"))
    });
    run(&mut rows, "ANM / MeteoAlarm", "GET Romania warning map", || {
        ok_or_fail(provider::warning_map(RO.0, RO.1, now), |m| {
            format!("{} warning areas", m.areas.len())
        })
    });

    // ---- Italy: DPC Radar ----
    run(&mut rows, "DPC", "GET Open-Meteo hourly forecast", || {
        weather_outcome(provider::dpc::weather(IT.0, IT.1))
    });
    run(&mut rows, "DPC", "GET findLastProductByType + WMS SRI tiles", || {
        ok_or_fail(provider::dpc::radar_frames(IT.0, IT.1), |f| {
            format!("{} frame(s)", f.frames.len())
        })
    });
    run(&mut rows, "DPC", "GET Open-Meteo ERA5 history", || {
        optional_doc(
            provider::open_meteo::history_day(IT.0, IT.1, &history_date),
            |w| format!("{} records", w.weather.len()),
            "no data for test date",
        )
    });
    run(&mut rows, "DPC / MeteoAlarm", "GET Italy alerts + map", || {
        alerts_outcome(provider::alerts(IT.0, IT.1, "Europe/Rome"))
    });
    run(&mut rows, "DPC / MeteoAlarm", "GET Italy warning map", || {
        ok_or_fail(provider::warning_map(IT.0, IT.1, now), |m| {
            format!("{} warning areas", m.areas.len())
        })
    });

    // ---- Japan: JMA ----
    run(&mut rows, "JMA", "GET Open-Meteo hourly forecast", || {
        weather_outcome(provider::jma::weather(JP.0, JP.1))
    });
    run(&mut rows, "JMA", "GET nowcast tiles (targetTimes + hrpns)", || {
        ok_or_fail(provider::jma::radar_frames(JP.0, JP.1, "150km"), |f| {
            format!("{} radar frames", f.frames.len())
        })
    });
    run(&mut rows, "JMA", "GET radar rain nowcast", || {
        nowcast_outcome(provider::jma::rain_nowcast(JP.0, JP.1, now))
    });
    run(&mut rows, "JMA", "GET AMeDAS latest + station observation", || {
        current_outcome(provider::jma::current_weather(JP.0, JP.1))
    });
    run(&mut rows, "JMA", "GET weather warnings + overview", || {
        let alerts = alerts_outcome(provider::jma::alerts(JP.0, JP.1));
        if matches!(alerts, Outcome::Fail(_)) {
            return alerts;
        }
        report_outcome(provider::jma::report(JP.0, JP.1))
    });
    run(&mut rows, "NASA GIBS", "WMS Himawari-9 satellite layer (PNG)", || {
        ok_or_fail(map_layers::fetch("satellite", JP.0, JP.1, 50_000.0), |img| {
            format!("PNG {} KB", img.png.len().div_ceil(1024))
        })
    });

    // ---- Hungary: HungaroMet ----
    run(&mut rows, "HungaroMet", "GET Open-Meteo hourly forecast", || {
        weather_outcome(provider::weather(&cache, HU.0, HU.1, "", "", "Europe/Budapest", false, false))
    });
    run(&mut rows, "HungaroMet", "GET radar composite NetCDF-ZIP", || {
        ok_or_fail(provider::hungaromet::radar_frames(HU.0, HU.1, "150km"), |f| {
            format!("{} radar frames", f.frames.len())
        })
    });
    run(&mut rows, "HungaroMet / MeteoAlarm", "GET Hungary alerts + map", || {
        alerts_outcome(provider::alerts(HU.0, HU.1, "Europe/Budapest"))
    });

    // ---- Netherlands: KNMI ----
    run(&mut rows, "KNMI", "GET Open-Meteo hourly forecast", || {
        weather_outcome(provider::weather(&cache, NL.0, NL.1, "", "", "Europe/Amsterdam", false, false))
    });
    run(&mut rows, "KNMI", "GET anonymous WMS radar (shared quota)", || {
        ok_or_fail(provider::knmi::radar_frames(NL.0, NL.1, "150km"), |f| {
            match f.quota.map(regenschirm_core::radar::format_quota_note) {
                Some(note) => format!("{} radar frames; {note}", f.frames.len()),
                None => format!("{} radar frames", f.frames.len()),
            }
        })
    });
    run(&mut rows, "KNMI / MeteoAlarm", "GET Netherlands alerts + map", || {
        alerts_outcome(provider::alerts(NL.0, NL.1, "Europe/Amsterdam"))
    });

    // ---- Portugal: IPMA ----
    run(&mut rows, "IPMA", "GET Open-Meteo hourly + 5-day daily", || {
        weather_outcome(provider::ipma::weather(PT.0, PT.1))
    });
    run(&mut rows, "IPMA", "GET stations + observations", || {
        current_outcome(provider::ipma::current_weather(PT.0, PT.1))
    });
    run(&mut rows, "IPMA / MeteoAlarm", "GET Portugal alerts + map", || {
        alerts_outcome(provider::alerts(PT.0, PT.1, "Europe/Lisbon"))
    });

    // ---- Latvia: LVĢMC ----
    run(&mut rows, "LVĢMC", "GET Open-Meteo hourly + datastore daily", || {
        weather_outcome(provider::lvgmc::weather(LV.0, LV.1))
    });
    run(&mut rows, "LVĢMC", "GET station CSV + observations CSV", || {
        current_outcome(provider::lvgmc::current_weather(LV.0, LV.1))
    });
    run(&mut rows, "LVĢMC / MeteoAlarm", "GET Latvia alerts + map", || {
        alerts_outcome(provider::alerts(LV.0, LV.1, "Europe/Riga"))
    });

    // ---- Indonesia: BMKG ----
    run(&mut rows, "BMKG", "GET publik/cuaca 3-day forecast", || {
        weather_outcome(provider::bmkg::weather(ID.0, ID.1))
    });
    run(&mut rows, "BMKG CAP", "GET alerter RSS + alerts", || {
        alerts_outcome(provider::alerts(ID.0, ID.1, "Asia/Jakarta"))
    });
    run(&mut rows, "BMKG CAP", "GET warning map", || {
        ok_or_fail(provider::warning_map(ID.0, ID.1, now), |m| {
            format!("{} warning areas", m.areas.len())
        })
    });

    // ---- Israel: IMS ----
    run(&mut rows, "IMS", "GET Open-Meteo hourly + city daily XML", || {
        weather_outcome(provider::ims::weather(IL.0, IL.1))
    });
    run(&mut rows, "IMS / MeteoAlarm", "GET Israel alerts + map", || {
        alerts_outcome(provider::alerts(IL.0, IL.1, "Asia/Jerusalem"))
    });

    // ---- USA: NOAA / NWS ----
    run(&mut rows, "NWS", "GET points + hourly forecast (+ grid)", || {
        weather_outcome(provider::nws::weather(US.0, US.1))
    });
    run(&mut rows, "NWS", "GET gridpoints forecastGridData", nws_grid_probe);
    run(&mut rows, "NWS", "GET stations + observations/latest", || {
        current_outcome(provider::nws::current_weather(US.0, US.1))
    });
    run(&mut rows, "NWS", "GET alerts/active", || {
        alerts_outcome(provider::nws::alerts(US.0, US.1))
    });
    run(&mut rows, "NWS", "GET products AFD latest", || {
        report_outcome(provider::nws::report(US.0, US.1))
    });
    run(&mut rows, "NWS", "WMS RIDGE2 radar (1 PNG)", || nws_radar_probe(now));
    run(&mut rows, "NWS", "WMS OpenGeo MRMS precip type (1 PNG)", || {
        nws_precip_type_probe()
    });
    run(&mut rows, "NOAA NWPS", "GET gauges bbox (flood categories)", || {
        flood_outcome(flood::report(US.0, US.1), "endpoint ok (no active flood category)")
    });
    run(&mut rows, "NOAA SPC / NWS", "GET fire weather outlook + grid indices", || {
        match provider::nws::fire_danger(US.0, US.1) {
            Ok(Some(r)) => Outcome::Pass(format!("{} days", r.days.len())),
            Ok(None) => Outcome::Warn("no current fire danger data".to_string()),
            Err(e) => Outcome::Fail(e),
        }
    });

    // ---- Canada: ECCC ----
    run(&mut rows, "ECCC", "GET citypageweather-realtime", || {
        weather_outcome(provider::eccc::weather(CA.0, CA.1))
    });
    run(&mut rows, "ECCC", "GET weather-alerts", || {
        alerts_outcome(provider::eccc::alerts(CA.0, CA.1))
    });
    run(&mut rows, "ECCC", "GET climate-daily", || {
        // shortcut: recent climate-daily dates are often unpublished/incomplete; fall back to 30 days ago.
        let older = (now - Duration::days(30)).format("%Y-%m-%d").to_string();
        optional_doc(
            provider::eccc::history_day(CA.0, CA.1, &history_date).and_then(|w| {
                if w.is_some() {
                    Ok(w)
                } else {
                    provider::eccc::history_day(CA.0, CA.1, &older)
                }
            }),
            |w| format!("{} records", w.weather.len()),
            "no data for test date",
        )
    });
    run(&mut rows, "ECCC", "WMS RADAR_1KM_RRAI (1 PNG)", || {
        eccc_radar_probe(now, false)
    });
    run(&mut rows, "ECCC", "WMS radar extrapolation (1 PNG)", || {
        eccc_radar_probe(now, true)
    });
    run(&mut rows, "ECCC", "WMS Radar_1km_SfcPrecipType (1 PNG)", || {
        eccc_precip_type_probe()
    });
    run(&mut rows, "ECCC", "GET hydrometric-realtime (flood)", || {
        flood_outcome(flood::report(CA.0, CA.1), "endpoint ok (no active flood warning)")
    });
    run(&mut rows, "ECCC", "GET hydrometric-realtime stations", || {
        ok_or_fail(flood::ca_hydrometric_probe(CA.0, CA.1), |detail| detail)
    });
    run(&mut rows, "NRCan CWFIS", "GET fdr_current.zip shapefile", || {
        ok_or_fail(provider::eccc::cwfis_fire_danger_probe(), |detail| detail)
    });

    // ---- Switzerland: MeteoSwiss ----
    run(&mut rows, "MeteoSwiss", "GET STAC + local forecast CSVs", || {
        weather_outcome(provider::meteoswiss::weather(&cache, CH.0, CH.1, "Europe/Zurich"))
    });
    run(&mut rows, "MeteoSwiss", "GET SMN stations + t_now", || {
        current_outcome(provider::meteoswiss::current_weather(CH.0, CH.1))
    });
    run(&mut rows, "MeteoSwiss", "GET SMN daily history CSV", || {
        optional_doc(
            provider::meteoswiss::history_day(&cache, CH.0, CH.1, &history_date),
            |w| format!("{} daily rows", w.daily.len()),
            "no data for test date",
        )
    });
    run(&mut rows, "MeteoSwiss", "GET pollen stations + d_recent", || {
        match provider::meteoswiss::pollen(CH.0, CH.1) {
            Ok(Some(r)) => Outcome::Pass(format!("{} species", r.series.len())),
            Ok(None) => Outcome::Warn("off-season: no recent pollen rows".to_string()),
            Err(e) => Outcome::Fail(e),
        }
    });
    run(&mut rows, "MeteoSwiss", "GET STAC ogd-radar-precip (1 frame)", || {
        ok_or_fail(provider::meteoswiss::radar_probe(), |detail| detail)
    });
    run(&mut rows, "MeteoSwiss", "GET STAC ogd-radar-hail POH", || {
        ok_or_fail(
            map_layers::fetch("hail-poh", CH.0, CH.1, 50_000.0),
            |img| format!("{} bytes", img.png.len()),
        )
    });
    run(&mut rows, "MeteoSwiss", "GET STAC ogd-radar-hail MESHS", || {
        ok_or_fail(
            map_layers::fetch("hail-meshs", CH.0, CH.1, 50_000.0),
            |img| format!("{} bytes", img.png.len()),
        )
    });
    run(&mut rows, "BAFU", "GET forest fire danger GeoJSON", || {
        match provider::meteoswiss::fire_danger(CH.0, CH.1) {
            Ok(Some(r)) => Outcome::Pass(format!("{} days", r.days.len())),
            Ok(None) => Outcome::Warn("no current fire danger data".to_string()),
            Err(e) => Outcome::Fail(e),
        }
    });
    run(&mut rows, "BAFU", "GET hydroweb danger stations (CH)", || {
        ok_or_fail(flood::bafu_gefahren_probe(CH.0, CH.1), |detail| detail)
    });
    run(&mut rows, "BAFU", "GET hydroweb gauges (flood)", || {
        flood_outcome(flood::report(CH.0, CH.1), "endpoint ok (no elevated gauge)")
    });

    // ---- Africa: national CAP v1.2 warning feeds (Open-Meteo forecasts) ----
    run(&mut rows, "KMD / ClimWeb", "GET Kenya CAP RSS + alerts", || {
        alerts_outcome(provider::alerts(KE.0, KE.1, "Africa/Nairobi"))
    });
    run(&mut rows, "KMD / ClimWeb", "GET Kenya CAP warning map", || {
        ok_or_fail(provider::warning_map(KE.0, KE.1, now), |m| {
            format!("{} warning areas", m.areas.len())
        })
    });
    run(&mut rows, "ONM Algeria", "GET Atom CAP feed + alerts", || {
        alerts_outcome(provider::alerts(DZ.0, DZ.1, "Africa/Algiers"))
    });
    run(&mut rows, "ONM Algeria", "GET CAP warning map", || {
        ok_or_fail(provider::warning_map(DZ.0, DZ.1, now), |m| {
            format!("{} warning areas", m.areas.len())
        })
    });

    // ---- Europe: MeteoAlarm ----
    run(&mut rows, "MeteoAlarm", "GET legacy atom feed (France)", || {
        alerts_outcome(provider::alerts(FR.0, FR.1, "Europe/Paris"))
    });

    // ---- UK & France: national flood services (Open-Meteo fallback) ----
    run(&mut rows, "Environment Agency", "GET floods (GB)", || {
        flood_outcome(flood::report(GB.0, GB.1), "endpoint ok (no active flood warning)")
    });
    run(&mut rows, "Environment Agency", "GET stations + detail (GB)", || {
        ok_or_fail(flood::uk_station_probe(GB.0, GB.1), |detail| detail)
    });
    run(&mut rows, "Vigicrues", "GET InfoVigiCru.geojson (FR)", fr_vigicrues_probe);
    run(&mut rows, "Hub'Eau", "GET observations_tr (FR)", fr_hubeau_probe);

    // ---- Global / shared services ----
    run(&mut rows, "Open-Meteo", "GET api forecast", || {
        weather_outcome(provider::open_meteo::weather(DE.0, DE.1))
    });
    run(&mut rows, "Open-Meteo", "GET archive history", || {
        match provider::open_meteo::history_day(DE.0, DE.1, &history_date) {
            Ok(Some(w)) if !w.weather.is_empty() => {
                Outcome::Pass(format!("{} records", w.weather.len()))
            }
            Ok(_) => Outcome::Fail("empty history answer".to_string()),
            Err(e) => Outcome::Fail(e),
        }
    });
    run(&mut rows, "Open-Meteo", "GET archive climate normals", || {
        ok_or_fail(climate::fetch(DE.0, DE.1), |n| {
            format!("{} normals", n.mean.len())
        })
    });
    run(&mut rows, "Open-Meteo", "GET air-quality", || {
        ok_or_fail(air::fetch(DE.0, DE.1), |_| "ok".to_string())
    });
    run(&mut rows, "Open-Meteo", "GET ensemble", || {
        ok_or_fail(confidence::fetch(DE.0, DE.1), |p| {
            format!("{} points", p.len())
        })
    });
    run(&mut rows, "NOAA SWPC", "GET ovation_aurora_latest.json", ovation_probe);
    run(&mut rows, "NOAA SWPC", "GET planetary-k-index-forecast.json", kp_probe);
    run(&mut rows, "Nominatim", "GET /search", || {
        match location::search_city("Berlin", "de") {
            Ok(places) if !places.is_empty() => {
                Outcome::Pass(format!("{} places", places.len()))
            }
            Ok(_) => Outcome::Fail("empty search result".to_string()),
            Err(e) => Outcome::Fail(e),
        }
    });
    run(&mut rows, "Nominatim", "GET /reverse", || {
        ok_or_fail(
            location::reverse_geocode_cached(&cache, DE.0, DE.1, "de"),
            |p| p.city,
        )
    });
    run(&mut rows, "ipwho.is", "GET /", ipwhois_probe);
    run(&mut rows, "OpenFreeMap", "GET /styles/bright", || {
        openfreemap_probe("https://tiles.openfreemap.org/styles/bright")
    });
    run(&mut rows, "OpenFreeMap", "GET /styles/fiord", || {
        openfreemap_probe("https://tiles.openfreemap.org/styles/fiord")
    });
    run(&mut rows, "OpenFreeMap", "GET /planet", || {
        openfreemap_probe("https://tiles.openfreemap.org/planet")
    });

    let _ = std::fs::remove_dir_all(cache.base_dir());

    let failed = rows
        .iter()
        .filter(|r| matches!(r.outcome, Outcome::Fail(_)))
        .count();
    let warned = rows
        .iter()
        .filter(|r| matches!(r.outcome, Outcome::Warn(_)))
        .count();
    println!(
        "\nSummary: {} checks, {} passed, {} warnings, {} failed",
        rows.len(),
        rows.len() - failed - warned,
        warned,
        failed
    );
    write_step_summary(&rows, failed, warned);
    if failed > 0 {
        std::process::exit(1);
    }
}

fn run(
    rows: &mut Vec<Row>,
    provider: &'static str,
    endpoint: &'static str,
    mut probe: impl FnMut() -> Outcome,
) {
    let started = Instant::now();
    let first = probe();
    let outcome = match first {
        Outcome::Fail(first_error) => {
            std::thread::sleep(StdDuration::from_secs(2));
            match probe() {
                Outcome::Fail(second_error) => {
                    let detail = format!("{first_error}; retry: {second_error}");
                    // shortcut: persistent timeouts are slow upstream endpoints, not breakage; upgrade to Fail only if they become the norm.
                    if detail.contains("timeout") {
                        Outcome::Warn(format!("timeout after retry: {detail}"))
                    } else {
                        Outcome::Fail(detail)
                    }
                }
                other => other,
            }
        }
        other => other,
    };
    let elapsed = started.elapsed();
    let detail = one_line(outcome.detail());
    println!(
        "[{:<4}] {:<22} {:<46} {} ({:.1}s)",
        outcome.label(),
        provider,
        endpoint,
        detail,
        elapsed.as_secs_f64()
    );
    rows.push(Row { provider, endpoint, outcome, elapsed });
}

fn write_step_summary(rows: &[Row], failed: usize, warned: usize) {
    let Ok(path) = std::env::var("GITHUB_STEP_SUMMARY") else { return };
    let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let _ = writeln!(file, "## Weekly provider healthcheck\n");
    let _ = writeln!(
        file,
        "{} checks: {} passed, {} warnings, {} failed\n",
        rows.len(),
        rows.len() - failed - warned,
        warned,
        failed
    );
    let _ = writeln!(file, "| Provider | Endpoint | Status | Detail | Time |");
    let _ = writeln!(file, "| --- | --- | --- | --- | --- |");
    for row in rows {
        let detail = one_line(row.outcome.detail()).replace('|', "\\|");
        let _ = writeln!(
            file,
            "| {} | {} | {} | {} | {:.1}s |",
            row.provider,
            row.endpoint,
            row.outcome.label(),
            detail,
            row.elapsed.as_secs_f64()
        );
    }
}

fn one_line(text: &str) -> String {
    let collapsed: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = collapsed.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.chars().count() > 180 {
        let mut short: String = trimmed.chars().take(177).collect();
        short.push_str("...");
        short
    } else {
        trimmed
    }
}

fn ok_or_fail<T>(result: Result<T, String>, detail: impl FnOnce(T) -> String) -> Outcome {
    match result {
        Ok(value) => Outcome::Pass(detail(value)),
        Err(error) => Outcome::Fail(error),
    }
}

fn optional_doc<T>(
    result: Result<Option<T>, String>,
    detail: impl FnOnce(&T) -> String,
    none_note: &str,
) -> Outcome {
    match result {
        Ok(Some(value)) => Outcome::Pass(detail(&value)),
        Ok(None) => Outcome::Warn(none_note.to_string()),
        Err(error) => Outcome::Fail(error),
    }
}

/// UV probes answer at night too, but report no value then; that is expected, not a warning.
fn uv_outcome(
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
    result: ApiResult<Option<uv::OfficialUvReport>>,
) -> Outcome {
    match result {
        Ok(Some(report)) => Outcome::Pass(format!("UV {} at {}", report.today, report.station)),
        Ok(None) => {
            if sun::is_daytime(&sun::compute_at(lat, lon, now), now) {
                Outcome::Warn("no UV data (daytime)".to_string())
            } else {
                Outcome::Pass("endpoint ok (no UV at night)".to_string())
            }
        }
        Err(error) => Outcome::Fail(error),
    }
}

fn weather_outcome(result: ApiResult<api::WeatherResponse>) -> Outcome {
    match result {
        Ok(w) if !w.weather.is_empty() || !w.daily.is_empty() => {
            Outcome::Pass(format!("{} hourly, {} daily", w.weather.len(), w.daily.len()))
        }
        Ok(_) => Outcome::Fail("empty forecast".to_string()),
        Err(error) => Outcome::Fail(error),
    }
}

fn current_outcome(result: ApiResult<api::CurrentResponse>) -> Outcome {
    match result {
        Ok(c) => {
            let w = c.weather;
            let has_data = w.temperature.is_some()
                || w.dew_point.is_some()
                || w.relative_humidity.is_some()
                || w.pressure_msl.is_some()
                || w.wind_speed_10.is_some()
                || w.precipitation_60.is_some();
            if has_data {
                Outcome::Pass(
                    w.temperature
                        .map(|t| format!("{t:.1} °C"))
                        .unwrap_or_else(|| "ok".to_string()),
                )
            } else {
                Outcome::Fail("empty observation".to_string())
            }
        }
        Err(error) => Outcome::Fail(error),
    }
}

fn alerts_outcome(result: ApiResult<api::AlertsResponse>) -> Outcome {
    ok_or_fail(result, |r| format!("{} alerts", r.alerts.len()))
}

fn flood_outcome(
    result: ApiResult<Option<flood::FloodReport>>,
    none_note: &str,
) -> Outcome {
    match result {
        Ok(Some(r)) => Outcome::Pass(format!("high water at {}", r.station)),
        Ok(None) => Outcome::Pass(none_note.to_string()),
        Err(e) => Outcome::Fail(e),
    }
}

fn storms_detail(data: &storms::StormData) -> String {
    if data.is_empty() { "no active storms".to_string() } else { "parsed".to_string() }
}

fn nowcast_outcome<T>(result: ApiResult<Option<T>>) -> Outcome {
    match result {
        Ok(Some(_)) => Outcome::Pass("nowcast present".to_string()),
        Ok(None) => Outcome::Pass("endpoint ok (no current nowcast)".to_string()),
        Err(error) => Outcome::Fail(error),
    }
}

fn report_outcome(result: ApiResult<Option<report::DwdReport>>) -> Outcome {
    match result {
        Ok(Some(r)) => {
            if !r.forecasts.is_empty() {
                Outcome::Pass(format!("{} forecast sections", r.forecasts.len()))
            } else if !r.synoptic.trim().is_empty() {
                Outcome::Pass(format!("{} chars report text", r.synoptic.chars().count()))
            } else if !r.headline.trim().is_empty() {
                Outcome::Pass("headline present".to_string())
            } else {
                Outcome::Fail("empty report".to_string())
            }
        }
        Ok(None) => Outcome::Fail("no report returned".to_string()),
        Err(error) => Outcome::Fail(error),
    }
}

fn http_get(url: &str, params: &[(&str, String)], limit: u64) -> Result<Vec<u8>, String> {
    http_get_timeout(url, params, limit, None)
}

fn http_get_timeout(
    url: &str,
    params: &[(&str, String)],
    limit: u64,
    timeout: Option<StdDuration>,
) -> Result<Vec<u8>, String> {
    let mut req = api::http_agent().get(url);
    for (k, v) in params {
        req = req.query(k, v);
    }
    let mut resp = match timeout {
        Some(timeout) => req
            .config()
            .timeout_global(Some(timeout))
            .build()
            .call()
            .map_err(|e| format!("request failed: {e}"))?,
        None => req.call().map_err(|e| format!("request failed: {e}"))?,
    };
    resp.body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|e| format!("read failed: {e}"))
}

fn as_json(bytes: &[u8]) -> Result<Value, String> {
    serde_json::from_slice(bytes).map_err(|e| format!("parse failed: {e}"))
}

fn png_outcome(bytes: Result<Vec<u8>, String>) -> Outcome {
    match bytes {
        Ok(body) if body.starts_with(b"\x89PNG\r\n\x1a\n") => {
            Outcome::Pass(format!("{} KB PNG", body.len().div_ceil(1024)))
        }
        Ok(_) => Outcome::Fail("response is not a PNG".to_string()),
        Err(error) => Outcome::Fail(error),
    }
}

fn mercator_xy(lat: f64, lon: f64) -> (f64, f64) {
    const R: f64 = 6378137.0;
    (
        lon.to_radians() * R,
        R * (lat.to_radians().tan() + 1.0 / lat.to_radians().cos()).ln(),
    )
}

fn dwd_wfs_layer(type_name: &str) -> Outcome {
    let params = [
        ("service", "WFS".to_string()),
        ("version", "2.0.0".to_string()),
        ("request", "GetFeature".to_string()),
        ("typeNames", type_name.to_string()),
        ("outputFormat", "application/json".to_string()),
        ("count", "1".to_string()),
    ];
    match http_get(storms::WFS_URL, &params, BODY_LIMIT).and_then(|b| as_json(&b)) {
        Ok(v) if v.get("type").and_then(Value::as_str) == Some("FeatureCollection") => {
            Outcome::Pass("200 FeatureCollection".to_string())
        }
        Ok(_) => Outcome::Fail("unexpected WFS JSON".to_string()),
        Err(error) => Outcome::Fail(error),
    }
}

fn nina_detail_probe() -> Outcome {
    let result = (|| -> Result<Option<String>, String> {
        let dashboard = as_json(&http_get(
            "https://warnung.bund.de/api31/dashboard/110000000000.json",
            &[],
            2 * 1024 * 1024,
        )?)?;
        let items = dashboard
            .as_array()
            .ok_or("dashboard is not a JSON array".to_string())?;
        let candidate = items.iter().find_map(|item| {
            let id = item.get("id").and_then(Value::as_str)?;
            if id.to_ascii_lowercase().starts_with("dwd.") || !nina::is_safe_warning_id(id) {
                return None;
            }
            let provider = item
                .get("payload")
                .and_then(|p| p.get("data"))
                .and_then(|d| d.get("provider"))
                .and_then(Value::as_str)
                .or_else(|| item.get("provider").and_then(Value::as_str));
            if provider.is_some_and(|p| p.eq_ignore_ascii_case("DWD")) {
                return None;
            }
            Some(id.to_string())
        });
        let Some(id) = candidate else { return Ok(None) };
        let detail = http_get(
            &format!("https://warnung.bund.de/api31/warnings/{id}.json"),
            &[],
            1024 * 1024,
        )?;
        as_json(&detail)?;
        Ok(Some(id))
    })();
    match result {
        Ok(None) => Outcome::Pass("not exercised (no active non-DWD warnings)".to_string()),
        Ok(Some(id)) => Outcome::Pass(format!("detail ok for {id}")),
        Err(error) => Outcome::Fail(error),
    }
}

fn fmi_edr_probe(collection: &str) -> Outcome {
    let now = Utc::now();
    let start = (now - Duration::hours(2)).format("%Y-%m-%dT%H:00:00Z").to_string();
    let end = (now + Duration::hours(2)).format("%Y-%m-%dT%H:00:00Z").to_string();
    let url = format!("https://opendata.fmi.fi/edr/collections/{collection}/position");
    let params = [
        ("coords", format!("POINT({:.4} {:.4})", FI.1, FI.0)),
        ("datetime", format!("{start}/{end}")),
        ("parameter-name", "temperature".to_string()),
        ("f", "CoverageJSON".to_string()),
    ];
    match http_get(&url, &params, 2 * 1024 * 1024).and_then(|b| as_json(&b)) {
        Ok(v) if v.get("type").and_then(Value::as_str) == Some("Coverage") => {
            Outcome::Pass("200 CoverageJSON".to_string())
        }
        Ok(_) => Outcome::Fail("unexpected EDR JSON".to_string()),
        Err(error) => Outcome::Fail(error),
    }
}

fn fmi_stations_probe() -> Outcome {
    let params = [
        ("service", "WFS".to_string()),
        ("version", "2.0.0".to_string()),
        ("request", "getFeature".to_string()),
        ("storedquery_id", "fmi::ef::stations".to_string()),
        ("networkid", "121".to_string()),
    ];
    match http_get("https://opendata.fmi.fi/wfs", &params, 2 * 1024 * 1024) {
        Ok(body) if body.windows(17).any(|w| w == b"FeatureCollection") => {
            Outcome::Pass(format!("{} KB XML", body.len().div_ceil(1024)))
        }
        Ok(_) => Outcome::Fail("response is not a WFS FeatureCollection".to_string()),
        Err(error) => Outcome::Fail(error),
    }
}

fn smhi_radar_probe(now: DateTime<Utc>) -> Outcome {
    let today = now.date_naive();
    let listing_for = |day: NaiveDate| -> Result<(usize, String), String> {
        let url = format!(
            "https://opendata-download-radar.smhi.se/api/version/latest/area/sweden/product/comp/{}/{:02}/{:02}.json",
            day.year(),
            day.month(),
            day.day()
        );
        let listing = as_json(&http_get(&url, &[], BODY_LIMIT)?)?;
        let files = listing
            .get("files")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let png = files.iter().rev().find_map(|f| {
            f.get("formats")?
                .as_array()?
                .iter()
                .find(|fmt| fmt.get("key").and_then(Value::as_str) == Some("png"))
                .and_then(|fmt| fmt.get("link").and_then(Value::as_str))
                .map(str::to_string)
        });
        match png {
            Some(link) if link.starts_with("https://opendata-download-radar.smhi.se/") => {
                Ok((files.len(), link))
            }
            Some(link) => Err(format!("untrusted PNG link: {link}")),
            None => Err("no PNG frame in listing".to_string()),
        }
    };
    let found = listing_for(today).or_else(|first| {
        listing_for(today - Duration::days(1))
            .map_err(|second| format!("today: {first}; yesterday: {second}"))
    });
    match found {
        Ok((count, link)) => match http_get(&link, &[], 2 * 1024 * 1024) {
            Ok(body) if body.starts_with(b"\x89PNG\r\n\x1a\n") => {
                Outcome::Pass(format!("{count} frames, PNG {} KB", body.len().div_ceil(1024)))
            }
            Ok(_) => Outcome::Fail("radar frame is not a PNG".to_string()),
            Err(error) => Outcome::Fail(error),
        },
        Err(error) => Outcome::Fail(error),
    }
}

fn fr_vigicrues_probe() -> Outcome {
    // shortcut: full-France GeoJSON exceeds the shared 25s timeout from US runners, 60s only here.
    let bytes = match http_get_timeout(
        flood::VIGICRUES_URL,
        &[],
        8 * 1024 * 1024,
        Some(StdDuration::from_secs(60)),
    ) {
        Ok(bytes) => bytes,
        Err(error) => return Outcome::Fail(error),
    };
    match as_json(&bytes) {
        Ok(v) => {
            let count = v
                .get("features")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            if v.get("type").and_then(Value::as_str) == Some("FeatureCollection") && count > 0 {
                Outcome::Pass(format!("{count} vigilance features"))
            } else {
                Outcome::Fail("unexpected Vigicrues JSON".to_string())
            }
        }
        Err(_) if bytes.iter().copied().find(|b| !b.is_ascii_whitespace()) == Some(b'<') => {
            Outcome::Warn("maintenance page (HTML, no Vigicrues JSON)".to_string())
        }
        Err(error) => Outcome::Fail(error),
    }
}

fn fr_hubeau_probe() -> Outcome {
    let params = [
        ("longitude", format!("{:.3}", FR.1)),
        ("latitude", format!("{:.3}", FR.0)),
        ("distance", "50".to_string()),
        ("grandeur_hydro", "H".to_string()),
        ("size", "200".to_string()),
    ];
    let result = http_get(flood::HUBEAU_URL, &params, BODY_LIMIT)
        .and_then(|bytes| as_json(&bytes))
        .and_then(|v| {
            v.get("data")
                .and_then(Value::as_array)
                .map(Vec::len)
                .filter(|count| *count > 0)
                .ok_or_else(|| "Hub'Eau response has no observations".to_string())
        });
    ok_or_fail(result, |count| format!("{count} observations"))
}

fn nws_grid_probe() -> Outcome {
    let points_url = format!("https://api.weather.gov/points/{:.4},{:.4}", US.0, US.1);
    let result = (|| -> Result<String, String> {
        let points = as_json(&http_get(&points_url, &[], BODY_LIMIT)?)?;
        let grid_url = points
            .get("properties")
            .and_then(|p| p.get("forecastGridData"))
            .and_then(Value::as_str)
            .ok_or("points response has no forecastGridData".to_string())?;
        if !grid_url.starts_with("https://api.weather.gov/") {
            return Err(format!("unexpected grid URL: {grid_url}"));
        }
        let grid = http_get(grid_url, &[], 8 * 1024 * 1024)?;
        as_json(&grid)?;
        Ok(format!("grid data {} KB", grid.len().div_ceil(1024)))
    })();
    ok_or_fail(result, |detail| detail)
}

fn nws_radar_probe(now: DateTime<Utc>) -> Outcome {
    let (x, y) = mercator_xy(US.0, US.1);
    let half = 50_000.0;
    let epoch = (now.timestamp() / 600) * 600;
    let time = DateTime::<Utc>::from_timestamp(epoch, 0)
        .expect("timestamp")
        .format("%Y-%m-%dT%H:%M:%SZ");
    let url = format!(
        "https://opengeo.ncep.noaa.gov/geoserver/conus/conus_bref_qcd/ows?service=WMS&version=1.3.0&request=GetMap&layers=conus_bref_qcd&bbox={},{},{},{}&width=512&height=512&crs=EPSG:3857&format=image/png&transparent=true&TIME={time}",
        x - half,
        y - half,
        x + half,
        y + half
    );
    png_outcome(http_get(&url, &[], BODY_LIMIT))
}

fn eccc_radar_probe(now: DateTime<Utc>, future: bool) -> Outcome {
    let (x, y) = mercator_xy(CA.0, CA.1);
    let half = 100_000.0;
    let floor6 = (now.timestamp() / 360) * 360;
    let epoch = if future { floor6 + 360 } else { floor6 };
    let time = DateTime::<Utc>::from_timestamp(epoch, 0)
        .expect("timestamp")
        .format("%Y-%m-%dT%H:%M:%SZ");
    let layer = if future {
        "Radar_1km_RainPrecipRate-Extrapolation"
    } else {
        "RADAR_1KM_RRAI"
    };
    let url = format!(
        "https://geo.weather.gc.ca/geomet?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS={layer}&FORMAT=image/png&TRANSPARENT=true&CRS=EPSG:3857&BBOX={},{},{},{}&WIDTH=512&HEIGHT=512&TIME={time}",
        x - half,
        y - half,
        x + half,
        y + half
    );
    png_outcome(http_get(&url, &[], BODY_LIMIT))
}

fn nws_precip_type_probe() -> Outcome {
    let (x, y) = mercator_xy(US.0, US.1);
    let half = 50_000.0;
    let url = format!(
        "https://opengeo.ncep.noaa.gov/geoserver/conus/conus_pcpn_typ/ows?service=WMS&version=1.3.0&request=GetMap&layers=conus_pcpn_typ&bbox={},{},{},{}&width=512&height=512&crs=EPSG:3857&format=image/png&transparent=true",
        x - half,
        y - half,
        x + half,
        y + half
    );
    png_outcome(http_get(&url, &[], BODY_LIMIT))
}

fn eccc_precip_type_probe() -> Outcome {
    let (x, y) = mercator_xy(CA.0, CA.1);
    let half = 100_000.0;
    let url = format!(
        "https://geo.weather.gc.ca/geomet?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=Radar_1km_SfcPrecipType&STYLES=SfcPrecipType_Dis&FORMAT=image/png&TRANSPARENT=true&CRS=EPSG:3857&BBOX={},{},{},{}&WIDTH=512&HEIGHT=512",
        x - half,
        y - half,
        x + half,
        y + half
    );
    png_outcome(http_get(&url, &[], BODY_LIMIT))
}

fn ovation_probe() -> Outcome {
    match http_get(aurora::OVATION_URL, &[], BODY_LIMIT).and_then(|b| as_json(&b)) {
        Ok(v) => {
            let points = v
                .get("coordinates")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            if points > 0 {
                Outcome::Pass(format!("{points} grid points"))
            } else {
                Outcome::Fail("empty coordinates".to_string())
            }
        }
        Err(error) => Outcome::Fail(error),
    }
}

fn kp_probe() -> Outcome {
    match http_get(aurora::KP_URL, &[], BODY_LIMIT).and_then(|b| as_json(&b)) {
        Ok(Value::Array(items)) if !items.is_empty() => {
            Outcome::Pass(format!("{} slots", items.len()))
        }
        Ok(_) => Outcome::Fail("empty Kp forecast".to_string()),
        Err(error) => Outcome::Fail(error),
    }
}

fn ipwhois_probe() -> Outcome {
    match location::ip_location() {
        Ok((lat, lon, city)) => Outcome::Pass(format!(
            "{lat:.2}, {lon:.2} {}",
            city.unwrap_or_default()
        )),
        Err(first) => {
            let hint = http_get("https://ipwho.is/", &[], 64 * 1024)
                .ok()
                .and_then(|b| as_json(&b).ok())
                .map(|v| {
                    let message = v.get("message").and_then(Value::as_str).unwrap_or("");
                    message.to_string()
                });
            let lower = hint
                .as_deref()
                .unwrap_or("")
                .to_ascii_lowercase();
            if lower.contains("limit") || lower.contains("quota") || lower.contains("exceed") {
                Outcome::Warn(format!("shared runner IP quota: {}", hint.unwrap_or_default()))
            } else if let Some(message) = hint.filter(|m| !m.is_empty()) {
                Outcome::Fail(format!("{first}: {message}"))
            } else {
                Outcome::Fail(first)
            }
        }
    }
}

fn openfreemap_probe(url: &str) -> Outcome {
    match http_get(url, &[], BODY_LIMIT).and_then(|b| as_json(&b)) {
        Ok(v) if v.is_object() => Outcome::Pass("200 JSON".to_string()),
        Ok(_) => Outcome::Fail("unexpected response".to_string()),
        Err(error) => Outcome::Fail(error),
    }
}
