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

use super::registry::{
    AlertsHandler, AvalancheHandler, FireDangerHandler, FloodHandler, HistoryHandler, ProviderSpec,
    RadarHandler, RainNowcastHandler, ReportHandler,
};
use super::{cap_feed, geo, meteoalarm, resolve, ProviderId};

/// Feature flags for one provider at one location.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[derive(Default)]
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
    /// Official avalanche or landslide bulletin (or Alpine link) is available.
    pub avalanche: bool,
    /// The provider's WMS serves raster map layers as PNG (DWD satellite).
    pub map_layers: bool,
    /// River-gauge flood context is available via the flood facade.
    pub flood: bool,
    /// DWD SWSMOS road-weather point forecasts are available.
    pub road_weather: bool,
    /// Precipitation-type radar composite is available for past/current radar
    /// (DWD HymecNG, ECCC GeoMet, NOAA MRMS/OpenGeo).
    pub precip_type_radar: bool,
    /// DWD WCS 10 m wind grid is available for animated wind-flow particles.
    pub wind_particles: bool,
    /// The outlook can optionally be extended to 10 days from Open-Meteo
    /// (short national horizons: Austria, Denmark and Slovenia).
    pub horizon_extend: bool,
}

// All features off: safe baseline for tests and new providers.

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
    if matches!(
        id.spec().alerts,
        AlertsHandler::MeteoAlarmDynamic | AlertsHandler::GlobalFallback
    ) {
        let iso = geo::country_code(lat, lon);
        let has_meteoalarm = iso.and_then(meteoalarm::feed_slug).is_some();
        let has_cap = matches!(id.spec().alerts, AlertsHandler::GlobalFallback)
            && iso.is_some_and(cap_feed::has_feed);
        let has_feed = has_meteoalarm || has_cap;
        caps.warnings = has_feed;
        caps.warning_map = has_feed;
    }
    // River gauges: Environment Agency in Great Britain and Vigicrues/Hub'Eau
    // in France (both use the Open-Meteo fallback).
    if matches!(id.spec().flood, FloodHandler::SharedFloodDynamic)
        && matches!(geo::country_code(lat, lon), Some("GB") | Some("FR"))
    {
        caps.flood = true;
    }
    // Pollen fallback: Open-Meteo / CAMS covers Europe where no national
    // pollen service exists.
    if !caps.pollen && crate::pollen::is_europe_pollen_point(lat, lon) {
        caps.pollen = true;
    }
    // Alpine and US mountain avalanche regions are served as an offline
    // link-only tile.
    if crate::advisory_data::avalanche_service(lat, lon).is_some()
        || crate::external_advisories::in_us_avalanche_zone(lat, lon)
    {
        caps.avalanche = true;
    }
    caps
}

/// Static baseline capabilities of one provider, before the location
/// overrides in `capabilities_for`. Every `true` must correspond to a
/// working implementation reachable by the frontends (directly or through
/// `fetch.rs`).
pub fn capabilities(id: ProviderId) -> Capabilities {
    id.spec().capabilities()
}

impl ProviderSpec {
    pub(crate) fn capabilities(&self) -> Capabilities {
        let warnings = matches!(
            self.alerts,
            AlertsHandler::MeteoAlarm
                | AlertsHandler::NativePlusMeteoAlarm(_)
                | AlertsHandler::CapFeed
                | AlertsHandler::Native(_)
                | AlertsHandler::Dwd
        );
        let warning_map = match self.alerts {
            AlertsHandler::MeteoAlarm
            | AlertsHandler::NativePlusMeteoAlarm(_)
            | AlertsHandler::CapFeed
            | AlertsHandler::Dwd => true,
            AlertsHandler::Native(_) => self.warning_map.is_some(),
            AlertsHandler::None | AlertsHandler::MeteoAlarmDynamic | AlertsHandler::GlobalFallback => {
                false
            }
        };
        let storms = self.storms.is_some();
        Capabilities {
            station: self.has_station(),
            forecast_days: self.forecast_days,
            radar: !matches!(self.radar, RadarHandler::None),
            rain_nowcast: !matches!(self.rain_nowcast, RainNowcastHandler::None),
            warnings,
            warning_map,
            civil_alerts: self.civil_alerts,
            storms,
            lightning_map: storms,
            history: !matches!(self.history, HistoryHandler::None),
            report: !matches!(self.report, ReportHandler::None),
            pollen: self.pollen.is_some(),
            biowetter: self.biowetter.is_some(),
            fire_danger: !matches!(self.fire_danger, FireDangerHandler::None),
            avalanche: !matches!(self.avalanche, AvalancheHandler::None),
            map_layers: self.map_layers,
            flood: matches!(
                self.flood,
                FloodHandler::SharedFlood | FloodHandler::Custom(_)
            ),
            road_weather: self.road_weather,
            precip_type_radar: self.precip_type_radar,
            wind_particles: self.wind_particles,
            horizon_extend: !matches!(self.horizon_extend, super::registry::HorizonExtend::None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(caps: Capabilities) -> String {
        format!(
            "station={} days={} radar={} rain={} warn={} map={} civil={} storms={} lightning={} history={} report={} pollen={} bio={} fire={} av={} layers={} flood={} road={} precip={} wind={} horizon={}",
            caps.station, caps.forecast_days, caps.radar, caps.rain_nowcast, caps.warnings,
            caps.warning_map, caps.civil_alerts, caps.storms, caps.lightning_map, caps.history,
            caps.report, caps.pollen, caps.biowetter, caps.fire_danger, caps.avalanche, caps.map_layers,
            caps.flood, caps.road_weather, caps.precip_type_radar, caps.wind_particles,
            caps.horizon_extend
        )
    }

    #[test]
    fn static_capabilities_match_the_provider_matrix() {
        let expected = [
            "Dwd station=true days=10 radar=true rain=true warn=true map=true civil=true storms=true lightning=true history=true report=true pollen=true bio=true fire=true av=false layers=true flood=true road=true precip=true wind=true horizon=false",
            "GeoSphere station=true days=3 radar=false rain=true warn=true map=true civil=false storms=false lightning=false history=true report=false pollen=false bio=false fire=false av=false layers=false flood=false road=false precip=false wind=false horizon=true",
            "Smhi station=true days=10 radar=true rain=false warn=true map=true civil=true storms=false lightning=false history=false report=false pollen=true bio=false fire=true av=false layers=false flood=false road=false precip=false wind=false horizon=false",
            "Nws station=true days=7 radar=true rain=false warn=true map=true civil=true storms=false lightning=false history=true report=true pollen=false bio=false fire=true av=false layers=true flood=true road=false precip=true wind=false horizon=false",
            "Eccc station=true days=7 radar=true rain=true warn=true map=true civil=false storms=false lightning=false history=true report=true pollen=false bio=false fire=true av=true layers=true flood=true road=false precip=true wind=false horizon=false",
            "MetNo station=false days=9 radar=false rain=true warn=true map=true civil=false storms=false lightning=false history=true report=true pollen=false bio=false fire=false av=true layers=false flood=false road=false precip=false wind=false horizon=false",
            "Dmi station=true days=3 radar=false rain=false warn=false map=false civil=false storms=true lightning=true history=true report=false pollen=false bio=false fire=false av=false layers=false flood=false road=false precip=false wind=false horizon=true",
            "Fmi station=true days=10 radar=false rain=false warn=true map=true civil=false storms=true lightning=true history=true report=false pollen=false bio=false fire=false av=false layers=false flood=false road=false precip=false wind=false horizon=false",
            "MeteoSwiss station=true days=9 radar=false rain=false warn=true map=true civil=false storms=false lightning=false history=true report=false pollen=true bio=false fire=true av=false layers=false flood=true road=false precip=false wind=false horizon=false",
            "MetEireann station=true days=10 radar=false rain=false warn=true map=true civil=false storms=false lightning=false history=false report=true pollen=false bio=false fire=false av=false layers=false flood=false road=false precip=false wind=false horizon=false",
            "Imgw station=true days=10 radar=false rain=false warn=true map=false civil=false storms=false lightning=false history=false report=false pollen=false bio=false fire=false av=false layers=false flood=true road=false precip=false wind=false horizon=false",
            "Lhmt station=true days=7 radar=false rain=false warn=true map=true civil=false storms=false lightning=false history=true report=false pollen=false bio=false fire=false av=false layers=false flood=false road=false precip=false wind=false horizon=false",
            "MeteoLux station=true days=5 radar=false rain=false warn=true map=true civil=false storms=false lightning=false history=false report=true pollen=false bio=false fire=false av=false layers=false flood=false road=false precip=false wind=false horizon=false",
            "Hko station=true days=9 radar=false rain=false warn=true map=false civil=false storms=false lightning=false history=true report=true pollen=false bio=false fire=false av=false layers=false flood=false road=false precip=false wind=false horizon=false",
            "Nea station=true days=10 radar=true rain=true warn=false map=false civil=false storms=false lightning=false history=true report=false pollen=false bio=false fire=false av=false layers=false flood=false road=false precip=false wind=false horizon=false",
            "Chmi station=true days=10 radar=true rain=true warn=true map=true civil=false storms=false lightning=false history=true report=true pollen=false bio=false fire=false av=false layers=false flood=false road=false precip=false wind=false horizon=false",
            "Dhmz station=true days=7 radar=false rain=false warn=true map=true civil=false storms=false lightning=false history=false report=false pollen=false bio=true fire=true av=false layers=false flood=false road=false precip=false wind=false horizon=false",
            "Arso station=true days=5 radar=true rain=false warn=true map=true civil=false storms=false lightning=false history=false report=true pollen=false bio=false fire=false av=false layers=false flood=false road=false precip=false wind=false horizon=true",
            "Imo station=true days=10 radar=false rain=false warn=true map=true civil=false storms=false lightning=false history=true report=false pollen=false bio=false fire=false av=false layers=false flood=false road=false precip=false wind=false horizon=false",
            "Rmi station=true days=10 radar=false rain=false warn=true map=true civil=false storms=false lightning=false history=true report=false pollen=false bio=false fire=false av=false layers=false flood=false road=false precip=false wind=false horizon=false",
            "Ilmateenistus station=true days=10 radar=true rain=true warn=true map=true civil=false storms=false lightning=false history=false report=true pollen=false bio=false fire=false av=false layers=false flood=false road=false precip=false wind=false horizon=false",
            "Anm station=true days=10 radar=false rain=false warn=true map=true civil=false storms=false lightning=false history=false report=false pollen=false bio=false fire=false av=false layers=false flood=false road=false precip=false wind=false horizon=false",
            "Dpc station=true days=5 radar=true rain=false warn=true map=true civil=false storms=false lightning=false history=true report=false pollen=false bio=false fire=false av=false layers=false flood=false road=false precip=false wind=false horizon=false",
            "Jma station=true days=8 radar=true rain=true warn=true map=false civil=false storms=false lightning=false history=true report=true pollen=false bio=false fire=false av=false layers=true flood=false road=false precip=false wind=false horizon=false",
            "HungaroMet station=false days=10 radar=true rain=false warn=true map=true civil=false storms=false lightning=false history=true report=false pollen=false bio=false fire=false av=false layers=false flood=false road=false precip=false wind=false horizon=false",
            "Knmi station=false days=10 radar=true rain=false warn=true map=true civil=false storms=false lightning=false history=true report=false pollen=false bio=false fire=false av=false layers=false flood=false road=false precip=false wind=false horizon=false",
            "Ipma station=true days=10 radar=false rain=false warn=true map=true civil=false storms=false lightning=false history=true report=false pollen=false bio=false fire=false av=false layers=false flood=false road=false precip=false wind=false horizon=false",
            "Lvgmc station=true days=8 radar=false rain=false warn=true map=true civil=false storms=false lightning=false history=true report=false pollen=false bio=false fire=false av=false layers=false flood=false road=false precip=false wind=false horizon=false",
            "Bmkg station=false days=3 radar=false rain=false warn=true map=true civil=false storms=false lightning=false history=true report=false pollen=false bio=false fire=false av=false layers=false flood=false road=false precip=false wind=false horizon=true",
            "Ims station=false days=7 radar=false rain=false warn=true map=true civil=false storms=false lightning=false history=true report=false pollen=false bio=false fire=false av=false layers=false flood=false road=false precip=false wind=false horizon=false",
            "OpenMeteo station=false days=10 radar=false rain=false warn=false map=false civil=false storms=false lightning=false history=true report=false pollen=false bio=false fire=false av=false layers=false flood=false road=false precip=false wind=false horizon=false",
        ];
        assert_eq!(ProviderId::ALL.len(), expected.len());
        for (id, want) in ProviderId::ALL.iter().zip(expected) {
            assert_eq!(format!("{id:?} {}", line(capabilities(*id))), want, "{id:?}");
        }
    }

    #[test]
    fn avalanche_capability_covers_alpine_lowland_canada_and_norway() {
        assert!(capabilities_for(47.4917, 11.0955).avalanche); // Garmisch (Alpine)
        assert!(capabilities_for(46.0207, 7.7491).avalanche); // Zermatt (SLF)
        assert!(!capabilities_for(52.52, 13.405).avalanche); // Berlin (lowland)
        assert!(capabilities_for(43.6532, -79.3832).avalanche); // Toronto (provider baseline)
        assert!(capabilities_for(50.1163, -122.9574).avalanche); // Whistler
        assert!(capabilities_for(69.6492, 18.9553).avalanche); // Tromsø
        assert!(capabilities_for(39.6403, -106.3742).avalanche); // Vail
        assert!(!capabilities_for(39.0473, -95.6752).avalanche); // Topeka
        assert!(!capabilities(ProviderId::Nws).avalanche);
    }
}
