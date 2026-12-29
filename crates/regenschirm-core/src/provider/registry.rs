//! Central provider metadata: identity, ISO routing, timezone rule,
//! attribution and source labels.
//!
//! Each provider module exports its own `SPEC`; the `define_providers!` macro
//! below registers them in `ProviderId` order so lookups stay a single array
//! index.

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
    /// Adds the MeteoAlarm credit when `used.alerts`.
    pub uses_meteoalarm_credit: bool,
    /// Current/hourly forecast is Open-Meteo by design, not a fallback.
    pub current_open_meteo_by_design: bool,
    /// Override for `viewmodel::source_text_for_sources`.
    pub metric_source_name: Option<&'static str>,
    /// Exact history source label; `None` means `"Open-Meteo"`.
    pub history_source_label: Option<&'static str>,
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
            uses_meteoalarm_credit: false,
            current_open_meteo_by_design: false,
            metric_source_name: None,
            history_source_label: None,
        }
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
    let id = super::resolve(lat, lon);
    if id == ProviderId::Dwd {
        return crate::i18n::tr("DWD via Bright Sky");
    }
    id.spec()
        .history_source_label
        .unwrap_or("Open-Meteo")
        .to_string()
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
}
