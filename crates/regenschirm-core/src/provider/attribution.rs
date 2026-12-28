//! Licence attributions for providers and the sources actually used.
//!
//! Two views:
//! - `attribution(id)` returns the mandatory base credits for a provider
//!   (static licence notices, e.g. CC BY 4.0);
//! - `active_attribution(id, used)` returns the credits for the currently
//!   shown place and live state, so the UI never names a source that was not
//!   used. Frontends fill `UsedSources` from their loaded state.
//!
//! Rules:
//! - Open-Meteo is credited once when any Open-Meteo-backed feature was
//!   used: air/pressure extras, fallback weather, horizon extension,
//!   provider-by-design hourly data, confidence band or climate normals;
//! - MeteoAlarm is credited only for providers that route alerts through it
//!   and only when alerts were actually loaded;
//! - map credits (OpenFreeMap/OpenMapTiles/OSM) follow effective map
//!   visibility: `caps.has_map()` normally, but for Open-Meteo only
//!   `used.map`, because its map exists only when MeteoAlarm carried polygons;
//! - when adding a provider, add its base credit here and a branch in
//!   `active_attribution` if it has provider-specific extra sources.

use super::{capabilities, ProviderId};

/// Mandatory base licence attributions for a provider (CC BY where required).
/// `active_attribution` refines this list with what was actually used.
pub fn attribution(id: ProviderId) -> Vec<(&'static str, &'static str)> {
    match id {
        ProviderId::Dwd => vec![
            ("Deutscher Wetterdienst (DWD) via Bright Sky", "https://brightsky.dev"),
            ("BBK / NINA (warnung.bund.de)", "https://warnung.bund.de"),
        ],
        ProviderId::OpenMeteo => vec![("Open-Meteo (CC BY 4.0)", "https://open-meteo.com")],
        ProviderId::GeoSphere => vec![("GeoSphere Austria (CC BY 4.0)", "https://data.hub.geosphere.at")],
        ProviderId::Smhi => vec![("SMHI (CC BY 4.0)", "https://opendata.smhi.se")],
        ProviderId::Nws => vec![("NOAA / National Weather Service", "https://api.weather.gov")],
        ProviderId::Eccc => vec![("Environment and Climate Change Canada", "https://api.weather.gc.ca")],
        ProviderId::MetNo => vec![("MET Norway (CC BY 4.0)", "https://api.met.no")],
        ProviderId::Dmi => vec![("DMI (CC BY 4.0)", "https://opendataapi.dmi.dk")],
        ProviderId::Fmi => vec![("FMI (CC BY 4.0)", "https://opendata.fmi.fi")],
        ProviderId::MeteoSwiss => vec![("MeteoSwiss Open Data", "https://www.meteoswiss.admin.ch")],
        ProviderId::MetEireann => vec![("Met Éireann Open Data", "https://www.met.ie")],
        ProviderId::Imgw => vec![("IMGW-PIB (open data)", "https://danepubliczne.imgw.pl")],
        ProviderId::Lhmt => vec![("LHMT / Meteo.lt (CC BY-SA 4.0)", "https://www.meteo.lt")],
        ProviderId::MeteoLux => vec![("MeteoLux / ANA (CC0)", "https://metapi.ana.lu")],
        ProviderId::Hko => vec![("Hong Kong Observatory (DATA.GOV.HK)", "https://data.gov.hk")],
        ProviderId::Nea => vec![("NEA / MSS (Singapore Open Data Licence)", "https://data.gov.sg")],
        ProviderId::Chmi => vec![("ČHMÚ (CC BY 4.0)", "https://opendata.chmi.cz")],
        ProviderId::Dhmz => vec![("DHMZ (Open Licence Croatia)", "https://meteo.hr")],
        ProviderId::Arso => vec![("ARSO (CC BY 4.0)", "https://meteo.arso.gov.si")],
        ProviderId::Imo => vec![("Veðurstofa Íslands / IMO (CC BY 4.0)", "https://www.vedur.is")],
        ProviderId::Rmi => vec![("RMI / KMI Belgium (CC BY 4.0)", "https://opendata.meteo.be")],
        ProviderId::Ilmateenistus => vec![(
            "Estonian Environment Agency (CC BY 4.0)",
            "https://www.ilmateenistus.ee",
        )],
        ProviderId::Anm => vec![(
            "Administrația Națională de Meteorologie (CC BY 4.0)",
            "https://www.meteoromania.ro",
        )],
        ProviderId::Dpc => vec![(
            "Protezione Civile — Radar-DPC (CC BY-SA 4.0)",
            "https://radar.protezionecivile.it",
        )],
        ProviderId::Jma => vec![(
            "Japan Meteorological Agency (JMA)",
            "https://www.jma.go.jp",
        )],
        ProviderId::HungaroMet => vec![(
            "Hungarian Meteorological Service (HungaroMet) (CC BY 4.0)",
            "https://odp.met.hu",
        )],
        ProviderId::Knmi => vec![("KNMI (CC BY 4.0)", "https://www.knmi.nl")],
        ProviderId::Ipma => vec![(
            "IPMA (Portugal, non-commercial attribution)",
            "https://api.ipma.pt",
        )],
        ProviderId::Lvgmc => vec![("LVĢMC / data.gov.lv (CC0-1.0)", "https://data.gov.lv")],
        ProviderId::Bmkg => vec![("BMKG (Data Terbuka)", "https://data.bmkg.go.id")],
        ProviderId::Ims => vec![(
            "Israel Meteorological Service (IMS)",
            "https://ims.gov.il/en/termOfuse",
        )],
    }
}

/// Optional data sources that are actually loaded for the current place.
/// Frontends fill this from their live state so the attribution list never
/// names a source that was not used (e.g. Open-Meteo on a pure NWS place).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UsedSources {
    /// Open-Meteo air-quality data (CAMS) was loaded; also selects the
    /// "Open-Meteo / CAMS" credit label.
    pub air: bool,
    /// Open-Meteo regional MSL-pressure field was loaded.
    pub pressure: bool,
    /// Sun times were loaded. They are computed locally in `sun.rs`, so this
    /// flag currently adds no third-party credit.
    pub sun: bool,
    /// Alerts were loaded; gates extra alert source credits (MeteoAlarm,
    /// VMA, BBK/NINA).
    pub alerts: bool,
    /// The civil-protection alert feed failed; suppresses the civil credit
    /// even when `alerts` is set.
    pub civil_failed: bool,
    /// The place name came from Nominatim reverse geocoding.
    pub nominatim: bool,
    /// The initial position came from ipwho.is.
    pub ip_location: bool,
    /// Current weather or forecast came from Open-Meteo because the national
    /// provider failed.
    pub fallback: bool,
    /// The map section is actually on screen (frontends set this from the
    /// effective visibility; warning-only places have no map without polygons).
    pub map: bool,
    /// Days after the national horizon came from the opt-in Open-Meteo
    /// extension.
    pub horizon_extend: bool,
    /// The river-level tile is showing a river gauge (PEGELONLINE, IMGW,
    /// NOAA NWPS or the UK/French flood services).
    pub flood: bool,
    /// DWD SWSMOS road-weather points are shown.
    pub road_weather: bool,
    /// Attribution pair for the flood service that produced the shown river
    /// gauge (None when no gauge is shown).
    pub flood_source: Option<(&'static str, &'static str)>,
    /// Attribution pair for a national CAP v1.2 warning feed used instead of
    /// MeteoAlarm at this place (None for MeteoAlarm places or no alerts).
    pub alert_source: Option<(&'static str, &'static str)>,
    /// The forecast came from Open-Meteo (MeteoSwiss hourly chart, all IMGW
    /// forecasts).
    pub hourly_open_meteo: bool,
    /// NOAA SWPC aurora data was loaded.
    pub aurora: bool,
    /// The opt-in ensemble confidence band came from Open-Meteo.
    pub confidence: bool,
    /// The 1991–2020 climate normals came from the Open-Meteo archive.
    pub climate: bool,
    /// A pollen report was loaded for the active place.
    pub pollen: bool,
    /// That pollen report came from the Open-Meteo / CAMS fallback.
    pub pollen_open_meteo: bool,
}

/// Attribution for a national CAP v1.2 warning feed at `(lat, lon)`, or None
/// where warnings use MeteoAlarm or no warning feed exists.
pub fn alert_attribution_for(lat: f64, lon: f64) -> Option<(&'static str, &'static str)> {
    let iso = crate::provider::geo::country_code(lat, lon)?;
    super::cap_feed::attribution_for_iso(iso)
}

/// Shared Open-Meteo credit pair; `with_cams` labels air-quality data.
fn open_meteo_attribution(with_cams: bool) -> (&'static str, &'static str) {
    if with_cams {
        ("Open-Meteo / CAMS (CC BY 4.0)", "https://open-meteo.com")
    } else {
        ("Open-Meteo (CC BY 4.0)", "https://open-meteo.com")
    }
}

/// Attribution list for the currently shown place. `None` means no location
/// yet, which yields an empty list instead of a misleading DWD default.
/// The provider's own credit comes first, followed by extra data sources,
/// map credits and geocoding credits in that order.
pub fn active_attribution(
    id: Option<ProviderId>,
    used: UsedSources,
) -> Vec<(&'static str, &'static str)> {
    let Some(id) = id else { return Vec::new() };
    let caps = capabilities(id);
    let mut out = Vec::new();
    match id {
        ProviderId::Dwd => {
            out.push(("Deutscher Wetterdienst (DWD) via Bright Sky", "https://brightsky.dev"));
            // UV, pollen, bioweather, forest-fire danger and the text report
            // all come from DWD Open Data; storm cells and warning polygons
            // from the DWD GeoServer.
            out.push(("DWD Open Data", "https://opendata.dwd.de"));
            out.push(("DWD GeoServer", "https://maps.dwd.de"));
            if used.road_weather {
                out.push((crate::road_weather::ATTRIBUTION, "https://opendata.dwd.de/weather/local_forecasts/swsmos/"));
            }
            if used.alerts && !used.civil_failed {
                out.push(("BBK / NINA (warnung.bund.de)", "https://warnung.bund.de"));
            }
        }
        ProviderId::Smhi => {
            out.push(("SMHI (CC BY 4.0)", "https://opendata.smhi.se"));
            if used.pollen && !used.pollen_open_meteo {
                out.push((
                    "Pollenrapporten / NRM (CC BY-SA 4.0)",
                    "https://api.pollenrapporten.se",
                ));
            }
            if used.alerts && !used.civil_failed {
                out.push(("Sveriges Radio / Krisinformation (VMA)", "https://vmaapi.sr.se"));
            }
        }
        ProviderId::Dmi => {
            out.push(("DMI (CC BY 4.0)", "https://opendataapi.dmi.dk"));
            if used.alerts {
                out.push(("MeteoAlarm (CC BY 4.0)", "https://meteoalarm.org"));
            }
        }
        ProviderId::MeteoSwiss => {
            out.push(("MeteoSwiss Open Data", "https://www.meteoswiss.admin.ch"));
            if used.alerts {
                out.push(("MeteoAlarm (CC BY 4.0)", "https://meteoalarm.org"));
            }
        }
        ProviderId::MetEireann => {
            out.push(("Met Éireann Open Data", "https://www.met.ie"));
        }
        ProviderId::Lhmt => {
            out.push(("LHMT / Meteo.lt (CC BY-SA 4.0)", "https://www.meteo.lt"));
            if used.alerts {
                out.push(("MeteoAlarm (CC BY 4.0)", "https://meteoalarm.org"));
            }
        }
        ProviderId::MeteoLux => {
            out.push(("MeteoLux / ANA (CC0)", "https://metapi.ana.lu"));
            if used.alerts {
                out.push(("MeteoAlarm (CC BY 4.0)", "https://meteoalarm.org"));
            }
        }
        ProviderId::Chmi => {
            out.push(("ČHMÚ (CC BY 4.0)", "https://opendata.chmi.cz"));
            if used.alerts {
                out.push(("MeteoAlarm (CC BY 4.0)", "https://meteoalarm.org"));
            }
        }
        ProviderId::Dhmz => {
            out.push(("DHMZ (Open Licence Croatia)", "https://meteo.hr"));
            if used.alerts {
                out.push(("MeteoAlarm (CC BY 4.0)", "https://meteoalarm.org"));
            }
        }
        ProviderId::Arso => {
            out.push(("ARSO (CC BY 4.0)", "https://meteo.arso.gov.si"));
            if used.alerts {
                out.push(("MeteoAlarm (CC BY 4.0)", "https://meteoalarm.org"));
            }
        }
        ProviderId::Imo => {
            out.push(("Veðurstofa Íslands / IMO (CC BY 4.0)", "https://www.vedur.is"));
        }
        ProviderId::Rmi => {
            out.push(("RMI / KMI Belgium (CC BY 4.0)", "https://opendata.meteo.be"));
            if used.alerts {
                out.push(("MeteoAlarm (CC BY 4.0)", "https://meteoalarm.org"));
            }
        }
        ProviderId::Ilmateenistus => {
            out.push((
                "Estonian Environment Agency (CC BY 4.0)",
                "https://www.ilmateenistus.ee",
            ));
            if used.alerts {
                out.push(("MeteoAlarm (CC BY 4.0)", "https://meteoalarm.org"));
            }
        }
        ProviderId::Anm => {
            out.push((
                "Administrația Națională de Meteorologie (CC BY 4.0)",
                "https://www.meteoromania.ro",
            ));
            if used.alerts {
                out.push(("MeteoAlarm (CC BY 4.0)", "https://meteoalarm.org"));
            }
        }
        ProviderId::Dpc => {
            out.push((
                "Protezione Civile — Radar-DPC (CC BY-SA 4.0)",
                "https://radar.protezionecivile.it",
            ));
            out.push(("Servizio Meteo AM", "https://www.meteoam.it/it/condizioni-utilizzo"));
            if used.alerts {
                out.push(("MeteoAlarm (CC BY 4.0)", "https://meteoalarm.org"));
            }
        }
        ProviderId::Lvgmc => {
            out.push(("LVĢMC / data.gov.lv (CC0-1.0)", "https://data.gov.lv"));
            if used.alerts {
                out.push(("MeteoAlarm (CC BY 4.0)", "https://meteoalarm.org"));
            }
        }
        ProviderId::Ipma => {
            out.push((
                "IPMA (Portugal, non-commercial attribution)",
                "https://api.ipma.pt",
            ));
            if used.alerts {
                out.push(("MeteoAlarm (CC BY 4.0)", "https://meteoalarm.org"));
            }
        }
        ProviderId::Ims => {
            out.push((
                "Israel Meteorological Service (IMS)",
                "https://ims.gov.il/en/termOfuse",
            ));
            if used.alerts {
                out.push(("MeteoAlarm (CC BY 4.0)", "https://meteoalarm.org"));
            }
        }
        ProviderId::HungaroMet => {
            out.push((
                "Hungarian Meteorological Service (HungaroMet) (CC BY 4.0)",
                "https://odp.met.hu",
            ));
            if used.alerts {
                out.push(("MeteoAlarm (CC BY 4.0)", "https://meteoalarm.org"));
            }
        }
        ProviderId::Knmi => {
            out.push(("KNMI (CC BY 4.0)", "https://www.knmi.nl"));
            if used.alerts {
                out.push(("MeteoAlarm (CC BY 4.0)", "https://meteoalarm.org"));
            }
        }
        ProviderId::OpenMeteo => {
            out.push(open_meteo_attribution(used.air || used.pollen_open_meteo));
            if used.alerts {
                if let Some((name, url)) = used.alert_source {
                    out.push((name, url));
                } else {
                    out.push(("MeteoAlarm (CC BY 4.0)", "https://meteoalarm.org"));
                }
            }
        }
        other => out.extend(attribution(other)),
    }
    if id != ProviderId::OpenMeteo
        && (used.air
            || used.pressure
            || used.fallback
            || used.horizon_extend
            || used.hourly_open_meteo
            || used.confidence
            || used.climate
            || used.pollen_open_meteo)
    {
        out.push(open_meteo_attribution(used.air || used.pollen_open_meteo));
    }
    if used.aurora {
        out.push(("NOAA SWPC (public domain)", "https://www.swpc.noaa.gov"));
    }
    if used.flood {
        if let Some((name, url)) = used.flood_source {
            out.push((name, url));
        } else if id == ProviderId::Dwd {
            // Fallback for callers that only set the flood flag.
            out.push(("PEGELONLINE (WSV, DL-DE-Zero-2.0)", "https://www.pegelonline.wsv.de"));
        }
    }
    // Open-Meteo places only get a map when MeteoAlarm carried polygons; the
    // other providers' maps exist whenever their capabilities say so.
    let map_used = match id {
        ProviderId::OpenMeteo => used.map,
        _ => caps.has_map(),
    };
    if map_used {
        out.push(("OpenFreeMap", "https://openfreemap.org"));
        out.push(("© OpenMapTiles", "https://openmaptiles.org"));
        out.push(("Data from OpenStreetMap", "https://www.openstreetmap.org/copyright"));
    }
    if used.nominatim {
        out.push((
            "OpenStreetMap contributors (Nominatim)",
            "https://www.openstreetmap.org/copyright",
        ));
    }
    if used.ip_location {
        out.push(("ipwho.is", "https://ipwho.is"));
    }
    out
}
