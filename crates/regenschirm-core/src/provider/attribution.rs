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
    id.spec().base_credits.to_vec()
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
    /// An Avalanche Canada bulletin was loaded.
    pub avalanche_canada: bool,
    /// An NVE / Varsom avalanche or landslide bulletin was loaded.
    pub avalanche_nve: bool,
    /// The Norwegian landslide bulletin used the Kartverket municipality lookup.
    pub avalanche_kartverket: bool,
    /// Attribution pair for a structured Alpine CAAML bulletin.
    pub avalanche_alpine_source: Option<(&'static str, &'static str)>,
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
    let spec = id.spec();
    let mut out = Vec::new();
    if id == ProviderId::OpenMeteo {
        out.push(open_meteo_attribution(used.air || used.pollen_open_meteo));
    } else if let Some(credits) = spec.active_credits {
        out.extend_from_slice(credits);
    } else {
        out.extend_from_slice(spec.base_credits);
    }
    if let Some((name, url)) = spec
        .pollen_credit
        .filter(|_| used.pollen && !used.pollen_open_meteo)
    {
        out.push((name, url));
    }
    if used.alerts {
        if let Some((name, url)) = used.alert_source.filter(|_| id == ProviderId::OpenMeteo) {
            out.push((name, url));
        } else {
            if let Some((name, url)) = spec.civil_credit.filter(|_| !used.civil_failed) {
                out.push((name, url));
            }
            if spec.uses_meteoalarm_credit() || id == ProviderId::OpenMeteo {
                out.push(("MeteoAlarm (CC BY 4.0)", "https://meteoalarm.org"));
            }
        }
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
    if used.avalanche_canada {
        out.push(("Avalanche Canada", "https://avalanche.ca"));
    }
    if used.avalanche_nve {
        out.push(("NVE / Varsom (NLOD)", "https://www.varsom.no"));
    }
    if used.avalanche_kartverket {
        out.push(("Kartverket (CC BY 4.0)", "https://www.kartverket.no"));
    }
    if let Some((name, url)) = used.avalanche_alpine_source {
        out.push((name, url));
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
