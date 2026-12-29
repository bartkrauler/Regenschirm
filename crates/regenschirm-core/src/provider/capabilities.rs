//! Per-provider feature matrix: which Regenschirm features each provider
//! can honestly serve.
//!
//! Gating rule: frontends gate fetches and UI on `Capabilities` (normally
//! `capabilities_for(lat, lon)`) instead of probing by calling a facade and
//! guessing from missing data. A flag may only be true when the matching
//! `fetch.rs` branch and provider module actually implement it; `false`
//! means the feature is hidden, not merely degraded.
//!
//! `capabilities(id)` is the static baseline per provider.
//! `capabilities_for(lat, lon)` resolves the provider and adds
//! place-dependent overrides:
//! - MeteoAlarm warnings/warning_map for DMI and the Open-Meteo fallback,
//!   only where a country feed exists (the feed is European and national
//!   coverage varies, e.g. Denmark yes, Greenland no);
//! - Open-Meteo flood gauges in Great Britain and France, served by the
//!   national Environment Agency / Vigicrues services.
//!
//! Keep this matrix in sync with `fetch.rs` routing and `attribution.rs`;
//! `provider/tests.rs` asserts the key provider combinations.

use super::{cap_feed, geo, meteoalarm, resolve, ProviderId};

/// Feature flags for one provider at one location.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// Current conditions come from a provider station network.
    pub station: bool,
    /// National daily horizon in days (0 = no daily forecast).
    pub forecast_days: u8,
    /// Radar animation frames are available for the map.
    pub radar: bool,
    /// Short-term precipitation nowcast is available.
    pub rain_nowcast: bool,
    /// Official warnings are available (national feed or MeteoAlarm).
    pub warnings: bool,
    /// Warning areas/polygons can be drawn on the map.
    pub warning_map: bool,
    /// Civil-protection alerts (e.g. BBK/NINA, SMHI VMA) are merged in.
    pub civil_alerts: bool,
    /// Thunderstorm/lightning data is available via the storms facade.
    pub storms: bool,
    /// Lightning/storm data can be drawn on the map even without radar.
    pub lightning_map: bool,
    /// Historical data for past dates is available.
    pub history: bool,
    /// Regional or national text forecast report is available.
    pub report: bool,
    /// Official pollen report is available.
    pub pollen: bool,
    /// Official bioweather report is available.
    pub biowetter: bool,
    /// Official forest-fire danger index is available.
    pub fire_danger: bool,
    /// The provider's WMS serves raster map layers as PNG (DWD satellite).
    pub map_layers: bool,
    /// River-gauge flood context is available via the flood facade.
    pub flood: bool,
    /// DWD SWSMOS road-weather point forecasts are available.
    pub road_weather: bool,
    /// DWD HymecNG precipitation-type composite is available for past/current radar.
    pub precip_type_radar: bool,
    /// DWD WCS 10 m wind grid is available for animated wind-flow particles.
    pub wind_particles: bool,
    /// The outlook can optionally be extended to 10 days from Open-Meteo
    /// (short national horizons: Austria, Denmark and Slovenia).
    pub horizon_extend: bool,
}

// All features off: safe baseline for tests and new providers.
impl Default for Capabilities {
    fn default() -> Self {
        Self {
            station: false,
            forecast_days: 0,
            radar: false,
            rain_nowcast: false,
            warnings: false,
            warning_map: false,
            civil_alerts: false,
            storms: false,
            lightning_map: false,
            history: false,
            report: false,
            pollen: false,
            biowetter: false,
            fire_danger: false,
            map_layers: false,
            flood: false,
            road_weather: false,
            precip_type_radar: false,
            wind_particles: false,
            horizon_extend: false,
        }
    }
}

impl Capabilities {
    /// The map section carries any layer: radar frames, warning polygons or
    /// lightning. Frontends gate the whole map section on this.
    pub fn has_map(self) -> bool {
        self.radar || self.warning_map || self.lightning_map || self.map_layers || self.station || self.road_weather
    }
}

/// Capabilities at a coordinate: static provider baseline plus the
/// place-dependent MeteoAlarm and flood overrides described in the module
/// header.
pub fn capabilities_for(lat: f64, lon: f64) -> Capabilities {
    let id = resolve(lat, lon);
    let mut caps = capabilities(id);
    // MeteoAlarm / national CAP feeds fill the warning gap only where that
    // country has a feed (Denmark yes, Greenland no; the Open-Meteo fallback
    // uses MeteoAlarm in Europe and ClimWeb/ONM CAP feeds in 25 African countries).
    if matches!(id, ProviderId::Dmi | ProviderId::OpenMeteo) {
        let iso = geo::country_code(lat, lon);
        let has_meteoalarm = iso.and_then(meteoalarm::feed_slug).is_some();
        let has_cap = id == ProviderId::OpenMeteo && iso.is_some_and(cap_feed::has_feed);
        let has_feed = has_meteoalarm || has_cap;
        caps.warnings = has_feed;
        caps.warning_map = has_feed;
    }
    // River gauges: Environment Agency in Great Britain and Vigicrues/Hub'Eau
    // in France (both use the Open-Meteo fallback).
    if id == ProviderId::OpenMeteo
        && matches!(geo::country_code(lat, lon), Some("GB") | Some("FR"))
    {
        caps.flood = true;
    }
    // Pollen fallback: Open-Meteo / CAMS covers Europe where no national
    // pollen service exists.
    if !caps.pollen && crate::pollen::is_europe_pollen_point(lat, lon) {
        caps.pollen = true;
    }
    caps
}

/// Static baseline capabilities of one provider, before the location
/// overrides in `capabilities_for`. Every `true` must correspond to a
/// working implementation reachable by the frontends (directly or through
/// `fetch.rs`).
pub fn capabilities(id: ProviderId) -> Capabilities {
    match id {
        ProviderId::Dwd => Capabilities {
            station: true, forecast_days: 10, radar: true,
            rain_nowcast: true, warnings: true,
            warning_map: true, civil_alerts: true, storms: true,
            lightning_map: true,
            history: true, report: true, pollen: true, biowetter: true,
            fire_danger: true, map_layers: true, flood: true, road_weather: true, precip_type_radar: true, wind_particles: true, horizon_extend: false,
        },
        ProviderId::OpenMeteo => Capabilities {
            station: false, forecast_days: 10, radar: false,
            rain_nowcast: false, warnings: false,
            warning_map: false, civil_alerts: false, storms: false,
            lightning_map: false,
            history: true, report: false, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::GeoSphere => Capabilities {
            station: true, forecast_days: 3, radar: false,
            rain_nowcast: true, warnings: true,
            warning_map: true, civil_alerts: false, storms: false,
            lightning_map: false,
            history: true, report: false, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: true,
        },
        ProviderId::Smhi => Capabilities {
            station: true, forecast_days: 10, radar: true,
            rain_nowcast: false, warnings: true,
            warning_map: true, civil_alerts: true, storms: false,
            lightning_map: false,
            history: false, report: false, pollen: true, biowetter: false,
            fire_danger: true, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::Nws => Capabilities {
            station: true, forecast_days: 7, radar: true,
            rain_nowcast: false, warnings: true,
            warning_map: true, civil_alerts: true, storms: false,
            lightning_map: false,
            history: true, report: true, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: true, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::Eccc => Capabilities {
            station: true, forecast_days: 7, radar: true,
            rain_nowcast: true, warnings: true,
            warning_map: true, civil_alerts: false, storms: false,
            lightning_map: false,
            history: true, report: true, pollen: false, biowetter: false,
            fire_danger: false, map_layers: true, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::MetNo => Capabilities {
            station: false, forecast_days: 9, radar: false,
            rain_nowcast: true, warnings: true,
            warning_map: true, civil_alerts: false, storms: false,
            lightning_map: false,
            history: false, report: false, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::Dmi => Capabilities {
            station: true, forecast_days: 3, radar: false,
            rain_nowcast: false, warnings: false,
            warning_map: false, civil_alerts: false, storms: true,
            lightning_map: true,
            history: true, report: false, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: true,
        },
        ProviderId::Fmi => Capabilities {
            station: true, forecast_days: 10, radar: false,
            rain_nowcast: false, warnings: true,
            warning_map: true, civil_alerts: false, storms: true,
            lightning_map: true,
            history: true, report: false, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::MeteoSwiss => Capabilities {
            station: true, forecast_days: 9, radar: false,
            rain_nowcast: false, warnings: true,
            warning_map: true, civil_alerts: false, storms: false,
            lightning_map: false,
            history: true, report: false, pollen: true, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::MetEireann => Capabilities {
            station: true, forecast_days: 10, radar: false,
            rain_nowcast: false, warnings: true,
            warning_map: true, civil_alerts: false, storms: false,
            lightning_map: false,
            history: false, report: true, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::Imgw => Capabilities {
            station: true, forecast_days: 10, radar: false,
            rain_nowcast: false, warnings: true,
            warning_map: false, civil_alerts: false, storms: false,
            lightning_map: false,
            history: false, report: false, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: true, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::Lhmt => Capabilities {
            station: true, forecast_days: 7, radar: false,
            rain_nowcast: false, warnings: true,
            warning_map: true, civil_alerts: false, storms: false,
            lightning_map: false,
            history: true, report: false, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::MeteoLux => Capabilities {
            station: true, forecast_days: 5, radar: false,
            rain_nowcast: false, warnings: true,
            warning_map: true, civil_alerts: false, storms: false,
            lightning_map: false,
            history: false, report: true, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::Hko => Capabilities {
            station: true, forecast_days: 9, radar: false,
            rain_nowcast: false, warnings: true,
            warning_map: false, civil_alerts: false, storms: false,
            lightning_map: false,
            history: true, report: true, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::Nea => Capabilities {
            station: true, forecast_days: 10, radar: true,
            rain_nowcast: true, warnings: false,
            warning_map: false, civil_alerts: false, storms: false,
            lightning_map: false,
            history: true, report: false, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::Chmi => Capabilities {
            station: true, forecast_days: 10, radar: true,
            rain_nowcast: true, warnings: true,
            warning_map: true, civil_alerts: false, storms: false,
            lightning_map: false,
            history: true, report: true, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::Dhmz => Capabilities {
            station: true, forecast_days: 7, radar: false,
            rain_nowcast: false, warnings: true,
            warning_map: true, civil_alerts: false, storms: false,
            lightning_map: false,
            history: false, report: false, pollen: false, biowetter: true,
            fire_danger: true, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::Arso => Capabilities {
            station: true, forecast_days: 5, radar: true,
            rain_nowcast: false, warnings: true,
            warning_map: true, civil_alerts: false, storms: false,
            lightning_map: false,
            history: false, report: true, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: true,
        },
        ProviderId::Imo => Capabilities {
            station: true, forecast_days: 10, radar: false,
            rain_nowcast: false, warnings: true,
            warning_map: true, civil_alerts: false, storms: false,
            lightning_map: false,
            history: true, report: false, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::Rmi => Capabilities {
            station: true, forecast_days: 10, radar: false,
            rain_nowcast: false, warnings: true,
            warning_map: true, civil_alerts: false, storms: false,
            lightning_map: false,
            history: true, report: false, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::Ilmateenistus => Capabilities {
            station: true, forecast_days: 10, radar: true,
            rain_nowcast: true, warnings: true,
            warning_map: true, civil_alerts: false, storms: false,
            lightning_map: false,
            history: false, report: true, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::Anm => Capabilities {
            station: true, forecast_days: 10, radar: false,
            rain_nowcast: false, warnings: true,
            warning_map: true, civil_alerts: false, storms: false,
            lightning_map: false,
            history: false, report: false, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::Dpc => Capabilities {
            station: true, forecast_days: 5, radar: true,
            rain_nowcast: false, warnings: true,
            warning_map: true, civil_alerts: false, storms: false,
            lightning_map: false,
            history: true, report: false, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::Jma => Capabilities {
            station: true, forecast_days: 8, radar: true,
            rain_nowcast: true, warnings: true,
            warning_map: false, civil_alerts: false, storms: false,
            lightning_map: false,
            history: true, report: true, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::HungaroMet => Capabilities {
            station: false, forecast_days: 10, radar: true,
            rain_nowcast: false, warnings: true,
            warning_map: true, civil_alerts: false, storms: false,
            lightning_map: false,
            history: true, report: false, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::Knmi => Capabilities {
            station: false, forecast_days: 10, radar: true,
            rain_nowcast: false, warnings: true,
            warning_map: true, civil_alerts: false, storms: false,
            lightning_map: false,
            history: true, report: false, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::Ipma => Capabilities {
            station: true, forecast_days: 10, radar: false,
            rain_nowcast: false, warnings: true,
            warning_map: true, civil_alerts: false, storms: false,
            lightning_map: false,
            history: true, report: false, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::Lvgmc => Capabilities {
            station: true, forecast_days: 8, radar: false,
            rain_nowcast: false, warnings: true,
            warning_map: true, civil_alerts: false, storms: false,
            lightning_map: false,
            history: true, report: false, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
        ProviderId::Bmkg => Capabilities {
            station: false, forecast_days: 3, radar: false,
            rain_nowcast: false, warnings: true,
            warning_map: true, civil_alerts: false, storms: false,
            lightning_map: false,
            history: true, report: false, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: true,
        },
        ProviderId::Ims => Capabilities {
            station: false, forecast_days: 7, radar: false,
            rain_nowcast: false, warnings: true,
            warning_map: true, civil_alerts: false, storms: false,
            lightning_map: false,
            history: true, report: false, pollen: false, biowetter: false,
            fire_danger: false, map_layers: false, flood: false, road_weather: false, precip_type_radar: false, wind_particles: false, horizon_extend: false,
        },
    }
}
