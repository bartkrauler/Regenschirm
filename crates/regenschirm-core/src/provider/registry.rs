//! Central provider metadata: identity, ISO routing, timezone rule,
//! attribution and source labels.
//!
//! Each provider module exports its own `SPEC`; the `define_providers!` macro
//! below registers them in `ProviderId` order so lookups stay a single array
//! index.

use crate::api::{AlertsResponse, ApiResult, CurrentResponse, WeatherResponse};
use crate::avalanche::AvalancheReport;
use crate::biowetter::BiowetterReport;
use crate::cache::Cache;
use crate::fire_danger::FireDangerReport;
use crate::pollen::PollenReport;
use crate::radar::{Nowcast, RadarFrames};
use crate::report::DwdReport;
use crate::storms::StormData;
use crate::uv::OfficialUvReport;
use crate::warning_map::WarningMap;
use chrono::{DateTime, FixedOffset, Utc};

/// Wall-clock offset rule for a provider's UTC timestamps.
#[derive(Clone, Copy)]
pub(crate) enum TzRule {
    /// Timestamps already carry the location's offset; `local_offset` is UTC.
    ProviderOwned,
    /// Fixed minutes east of UTC, no DST.
    Fixed(i32),
    /// Standard minutes east of UTC plus EU DST.
    EuDst(i32),
    /// Israel standard time (UTC+2) plus Israeli DST.
    IsraelDst,
    /// Provider-specific longitude/latitude rule.
    Custom(fn(f64, f64, DateTime<Utc>) -> FixedOffset),
}

#[derive(Clone, Copy)]
pub(crate) enum HorizonExtend {
    None,
    /// Merge days after the national horizon from Open-Meteo (GeoSphere, DMI, BMKG).
    MergeOpenMeteo,
    /// Provider-specific horizon extension (ARSO).
    Custom(fn(WeatherResponse, f64, f64) -> WeatherResponse),
}

#[derive(Clone, Copy)]
pub(crate) enum CurrentHandler {
    /// Open-Meteo supplies current conditions directly, without a fallback.
    OpenMeteoByDesign,
    /// National current conditions with the Open-Meteo fallback.
    Native(fn(f64, f64) -> ApiResult<CurrentResponse>),
    /// DWD Bright Sky current conditions (`DWD_TZ`) with fallback.
    Dwd,
}

#[derive(Clone, Copy)]
pub(crate) enum WeatherHandler {
    /// National hourly/daily forecast with fallback and horizon extension.
    Native(fn(f64, f64) -> ApiResult<WeatherResponse>),
    /// Open-Meteo hourly forecast by design; no second fallback.
    OpenMeteoByDesign,
    /// Open-Meteo hourly forecast merged with national daily rows.
    OpenMeteoHourlyByDesign(fn(f64, f64) -> ApiResult<WeatherResponse>),
    /// DWD Bright Sky forecast window with fallback.
    Dwd,
    /// MeteoSwiss cache-backed forecast with fallback.
    MeteoSwiss,
}

#[derive(Clone, Copy)]
pub(crate) enum HistoryHandler {
    None,
    /// National history with Open-Meteo archive fallback on error.
    Native(fn(f64, f64, &str) -> ApiResult<Option<WeatherResponse>>),
    /// Open-Meteo archive by design; no second fallback.
    OpenMeteoByDesign,
    /// DWD Bright Sky full date-window history with fallback.
    Dwd,
    /// MeteoSwiss cache-backed station history with fallback.
    MeteoSwiss,
}

#[derive(Clone, Copy)]
pub(crate) enum AlertsHandler {
    None,
    /// Pure MeteoAlarm country feed.
    MeteoAlarm,
    /// MeteoAlarm feed whose static capability baseline stays off (DMI).
    MeteoAlarmDynamic,
    /// National alerts merged with MeteoAlarm warnings (MeteoLux, Ilmateenistus).
    NativePlusMeteoAlarm(fn(f64, f64) -> ApiResult<AlertsResponse>),
    /// National CAP feed with country-feed caching (BMKG).
    CapFeed,
    /// Open-Meteo fallback: CAP feed when present, otherwise MeteoAlarm.
    GlobalFallback,
    /// National alert feed.
    Native(fn(f64, f64) -> ApiResult<AlertsResponse>),
    /// DWD weather alerts plus civil protection (`DWD_TZ`).
    Dwd,
}

#[derive(Clone, Copy)]
pub(crate) enum WarningMapHandler {
    Coords(fn(f64, f64) -> ApiResult<WarningMap>),
    WithNow(fn(f64, f64, DateTime<Utc>) -> ApiResult<WarningMap>),
}

type WidgetRadarFn =
    fn(f64, f64, DateTime<Utc>, crate::radar::WidgetRadarRequest) -> ApiResult<RadarFrames>;
type CoverageWidgetRadarFn =
    fn(f64, f64, &str, DateTime<Utc>, crate::radar::WidgetRadarRequest) -> ApiResult<RadarFrames>;
type CoverageRainNowcastFn = fn(f64, f64, DateTime<Utc>, &str) -> ApiResult<Option<Nowcast>>;
type StormFn = fn(f64, f64, DateTime<Utc>) -> ApiResult<StormData>;
type OfficialUvFn = fn(f64, f64) -> ApiResult<Option<OfficialUvReport>>;
type AirQualityFn = fn(f64, f64) -> ApiResult<crate::air::AirResponse>;
type PollenFn = fn(f64, f64) -> ApiResult<Option<PollenReport>>;
type BiowetterFn = fn(f64, f64) -> ApiResult<Option<BiowetterReport>>;

#[derive(Clone, Copy)]
pub(crate) enum RadarHandler {
    None,
    /// DWD compresses radar frames in the client; the widget fetch errors.
    DwdBrightSky,
    /// National radar frames; `None` widget reuses `frames`.
    National {
        frames: fn(f64, f64) -> ApiResult<RadarFrames>,
        widget: Option<WidgetRadarFn>,
    },
    /// Coverage-sized radar frames.
    Coverage {
        frames: fn(f64, f64, &str) -> ApiResult<RadarFrames>,
        widget: CoverageWidgetRadarFn,
    },
}

#[derive(Clone, Copy)]
pub(crate) enum RainNowcastHandler {
    None,
    Dwd,
    Simple(fn(f64, f64, DateTime<Utc>) -> ApiResult<Option<Nowcast>>),
    WithCoverage(CoverageRainNowcastFn),
}

#[derive(Clone, Copy)]
pub(crate) enum FireDangerHandler {
    None,
    Simple(fn(f64, f64) -> ApiResult<Option<FireDangerReport>>),
    WithCache(fn(&Cache, f64, f64) -> ApiResult<Option<FireDangerReport>>),
}

#[derive(Clone, Copy)]
pub(crate) enum AvalancheHandler {
    None,
    Simple(fn(f64, f64) -> ApiResult<Option<AvalancheReport>>),
    WithCache(fn(&Cache, f64, f64) -> ApiResult<Option<AvalancheReport>>),
}

#[derive(Clone, Copy)]
pub(crate) enum ReportHandler {
    None,
    Simple(fn(f64, f64) -> ApiResult<Option<DwdReport>>),
    WithState(fn(f64, f64, Option<&str>) -> ApiResult<Option<DwdReport>>),
}

#[derive(Clone, Copy)]
pub(crate) enum FloodHandler {
    None,
    SharedFlood,
    /// Shared flood service with location-dependent static capability (Open-Meteo).
    SharedFloodDynamic,
    Custom(fn(f64, f64) -> ApiResult<Option<crate::flood::FloodReport>>),
}

#[derive(Clone, Copy)]
pub(crate) enum StationMarkersHandler {
    None,
    DwdBrightSky,
    National(fn() -> ApiResult<Vec<crate::stations::StationMarker>>),
    Bbox(fn(f64, f64, f64, f64) -> ApiResult<Vec<crate::stations::StationMarker>>),
}

/// Everything routing, attribution, time and UI labels need to know about one
/// provider.
pub(crate) struct ProviderSpec {
    pub id: ProviderId,
    pub key: &'static str,
    pub display_name: &'static str,
    pub iso_codes: &'static [&'static str],
    pub tz: TzRule,
    pub base_credits: &'static [(&'static str, &'static str)],
    /// When `Some`, replaces `base_credits` at the start of `active_attribution`.
    pub active_credits: Option<&'static [(&'static str, &'static str)]>,
    /// Added when `used.alerts && !used.civil_failed`.
    pub civil_credit: Option<(&'static str, &'static str)>,
    /// Added when `used.pollen && !used.pollen_open_meteo`.
    pub pollen_credit: Option<(&'static str, &'static str)>,
    /// Override for `viewmodel::source_text_for_sources`.
    pub metric_source_name: Option<&'static str>,
    /// Exact history source label; `None` means `"Open-Meteo"`.
    pub history_source_label: Option<&'static str>,
    pub forecast_days: u8,
    pub civil_alerts: bool,
    pub map_layers: bool,
    pub road_weather: bool,
    pub precip_type_radar: bool,
    pub wind_particles: bool,
    pub horizon_extend: HorizonExtend,
    pub current: CurrentHandler,
    pub weather: WeatherHandler,
    pub history: HistoryHandler,
    pub alerts: AlertsHandler,
    pub warning_map: Option<WarningMapHandler>,
    pub radar: RadarHandler,
    pub rain_nowcast: RainNowcastHandler,
    pub storms: Option<(StormFn, StormFn)>,
    pub official_uv: Option<OfficialUvFn>,
    pub air_quality: Option<AirQualityFn>,
    pub pollen: Option<PollenFn>,
    pub pollen_fallback_on_err: bool,
    pub biowetter: Option<BiowetterFn>,
    pub fire_danger: FireDangerHandler,
    pub avalanche: AvalancheHandler,
    pub report: ReportHandler,
    pub flood: FloodHandler,
    pub station_markers: StationMarkersHandler,
}

impl ProviderSpec {
    pub(crate) const fn new(
        id: ProviderId,
        key: &'static str,
        display_name: &'static str,
    ) -> Self {
        Self {
            id,
            key,
            display_name,
            iso_codes: &[],
            tz: TzRule::Fixed(0),
            base_credits: &[],
            active_credits: None,
            civil_credit: None,
            pollen_credit: None,
            metric_source_name: None,
            history_source_label: None,
            forecast_days: 0,
            civil_alerts: false,
            map_layers: false,
            road_weather: false,
            precip_type_radar: false,
            wind_particles: false,
            horizon_extend: HorizonExtend::None,
            current: CurrentHandler::OpenMeteoByDesign,
            weather: WeatherHandler::OpenMeteoByDesign,
            history: HistoryHandler::None,
            alerts: AlertsHandler::None,
            warning_map: None,
            radar: RadarHandler::None,
            rain_nowcast: RainNowcastHandler::None,
            storms: None,
            official_uv: None,
            air_quality: None,
            pollen: None,
            pollen_fallback_on_err: false,
            biowetter: None,
            fire_danger: FireDangerHandler::None,
            avalanche: AvalancheHandler::None,
            report: ReportHandler::None,
            flood: FloodHandler::None,
            station_markers: StationMarkersHandler::None,
        }
    }

    pub(crate) fn has_station(&self) -> bool {
        !matches!(self.station_markers, StationMarkersHandler::None)
    }

    pub(crate) fn uses_meteoalarm_credit(&self) -> bool {
        matches!(
            self.alerts,
            AlertsHandler::MeteoAlarm
                | AlertsHandler::NativePlusMeteoAlarm(_)
                | AlertsHandler::MeteoAlarmDynamic
        )
    }

    pub(crate) fn current_open_meteo_by_design(&self) -> bool {
        matches!(self.current, CurrentHandler::OpenMeteoByDesign)
    }
}

macro_rules! define_providers {
    ($($variant:ident => $module:ident;)+) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum ProviderId {
            $($variant),+
        }

        const SPECS: &[ProviderSpec] = &[
            $(super::$module::SPEC),+
        ];

        impl ProviderId {
            pub const ALL: &'static [ProviderId] = &[
                $(ProviderId::$variant),+
            ];

            pub(crate) fn spec(self) -> &'static ProviderSpec {
                let spec = &SPECS[self as usize];
                debug_assert_eq!(spec.id, self);
                spec
            }

            /// Stable lowercase key used in tests and the resolution grid hash.
            pub fn as_key(self) -> &'static str {
                self.spec().key
            }

            /// Human-readable service name shown in source labels and credits.
            pub fn display_name(self) -> &'static str {
                self.spec().display_name
            }
        }
    };
}

define_providers! {
    Dwd => dwd;
    GeoSphere => geosphere;
    Smhi => smhi;
    Nws => nws;
    Eccc => eccc;
    MetNo => metno;
    Dmi => dmi;
    Fmi => fmi;
    MeteoSwiss => meteoswiss;
    MetEireann => met_eireann;
    Imgw => imgw;
    Lhmt => lhmt;
    MeteoLux => meteolux;
    Hko => hko;
    Nea => nea;
    Chmi => chmi;
    Dhmz => dhmz;
    Arso => arso;
    Imo => imo;
    Rmi => rmi;
    Ilmateenistus => ilmateenistus;
    Anm => anm;
    Dpc => dpc;
    Jma => jma;
    HungaroMet => hungaromet;
    Knmi => knmi;
    Ipma => ipma;
    Lvgmc => lvgmc;
    Bmkg => bmkg;
    Ims => ims;
    OpenMeteo => open_meteo;
}

/// Route an ISO 3166-1 alpha-2 code to its national provider, or the global
/// Open-Meteo fallback.
pub(crate) fn provider_for_iso(code: &str) -> ProviderId {
    ProviderId::ALL
        .iter()
        .find(|id| id.spec().iso_codes.contains(&code))
        .copied()
        .unwrap_or(ProviderId::OpenMeteo)
}

/// Data source label for the history view at a coordinate.
pub fn history_source_label(lat: f64, lon: f64, fallback: bool) -> String {
    if fallback {
        return "Open-Meteo".to_string();
    }
    let label = super::resolve(lat, lon)
        .spec()
        .history_source_label
        .unwrap_or("Open-Meteo");
    crate::i18n::tr(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn specs_match_their_provider_ids() {
        for &id in ProviderId::ALL {
            assert_eq!(id.spec().id, id);
        }
    }

    #[test]
    fn keys_and_display_names_are_non_empty_and_unique() {
        let mut keys = HashSet::new();
        let mut names = HashSet::new();
        for &id in ProviderId::ALL {
            let spec = id.spec();
            assert!(!spec.key.is_empty(), "{id:?} has an empty key");
            assert!(!spec.display_name.is_empty(), "{id:?} has an empty display name");
            assert!(keys.insert(spec.key), "duplicate key {}", spec.key);
            assert!(names.insert(spec.display_name), "duplicate name {}", spec.display_name);
        }
    }

    #[test]
    fn iso_codes_are_unique_and_route_back() {
        let mut seen = HashSet::new();
        for &id in ProviderId::ALL {
            for &code in id.spec().iso_codes {
                assert!(seen.insert(code), "ISO code {code} claimed more than once");
                assert_eq!(provider_for_iso(code), id, "{code}");
            }
        }
        assert_eq!(provider_for_iso("ZZ"), ProviderId::OpenMeteo);
    }

    #[test]
    fn every_provider_has_a_base_credit() {
        for &id in ProviderId::ALL {
            assert!(!id.spec().base_credits.is_empty(), "{id:?} has no base credit");
        }
    }

    #[test]
    fn every_provider_has_a_forecast_horizon() {
        for &id in ProviderId::ALL {
            assert!(id.spec().forecast_days > 0, "{id:?} has no forecast days");
        }
    }

    #[test]
    fn native_warning_map_only_with_native_alerts() {
        for &id in ProviderId::ALL {
            let spec = id.spec();
            if spec.warning_map.is_some() {
                assert!(
                    matches!(spec.alerts, AlertsHandler::Native(_)),
                    "{id:?} has a native warning map without native alerts"
                );
            }
        }
    }

    #[test]
    fn open_meteo_hourly_providers_have_no_horizon_extension() {
        for &id in ProviderId::ALL {
            let spec = id.spec();
            if matches!(
                spec.weather,
                WeatherHandler::OpenMeteoByDesign | WeatherHandler::OpenMeteoHourlyByDesign(_)
            ) {
                assert!(
                    matches!(spec.horizon_extend, HorizonExtend::None),
                    "{id:?} cannot extend an Open-Meteo hourly forecast"
                );
            }
        }
    }

    #[test]
    fn native_history_providers_have_source_labels() {
        for &id in ProviderId::ALL {
            let spec = id.spec();
            assert_eq!(
                spec.history_source_label.is_some(),
                matches!(
                    spec.history,
                    HistoryHandler::Native(_) | HistoryHandler::Dwd | HistoryHandler::MeteoSwiss
                ),
                "{id:?}"
            );
        }
    }

    #[test]
    fn history_source_label_handles_native_open_meteo_and_fallback() {
        assert_eq!(history_source_label(52.52, 13.405, false), "DWD via Bright Sky");
        assert_eq!(history_source_label(48.2082, 16.3738, false), "GeoSphere Austria");
        assert_eq!(history_source_label(49.6116, 6.1319, false), "Open-Meteo");
        assert_eq!(history_source_label(48.8566, 2.3522, false), "Open-Meteo");
        assert_eq!(history_source_label(59.91, 10.75, false), "Open-Meteo");
        assert!(crate::provider::capabilities(ProviderId::MetNo).history);
        assert_eq!(history_source_label(52.52, 13.405, true), "Open-Meteo");
    }
}
