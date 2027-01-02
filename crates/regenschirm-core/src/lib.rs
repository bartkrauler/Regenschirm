//! Core, platform-free logic shared by the Linux, Android and Wear OS apps.
//!
//! Modules cover data clients and parsers for weather and hazard services
//! (`api`, `nina`, `alerts`, `air`, `aurora`, `biowetter`, `fire_danger`,
//! `flood`, `history`, `pollen`, `pressure`, `radar`, `report`, `storms`,
//! `sun`, `uv`, `warning_map`), provider routing (`provider`), shared
//! persistence and state (`cache`, `ttl`, `settings`, `i18n`, `location`),
//! and pure view/format logic (`daily`, `compare`, `confidence`, `climate`,
//! `map_layers`, `tone`, `units`, `viewmodel`, `notifications`). Frontends
//! pass in a `Cache`, `AppSettings` and `Units` snapshot; nothing here touches
//! UI toolkits.
mod advisory_data;
pub mod air;
pub mod alerts;
pub mod api;
pub mod aurora;
pub mod avalanche;
mod avalanche_caaml;
pub mod climate;
pub mod compare;
pub mod confidence;
pub mod biowetter;
pub mod cache;
pub mod daily;
mod eaws_regions;
pub mod external_advisories;
pub mod fire_danger;
pub mod flood;
pub(crate) mod geotiff;
pub mod history;
pub mod hymecng;
pub mod i18n;
pub mod location;
pub mod map_layers;
pub mod nina;
pub mod pollen;
pub mod precip_type;
pub mod pressure;
pub mod provider;
pub mod radar;
pub mod report;
pub mod road_weather;
pub mod stations;
pub mod storms;
pub mod sun;
pub mod units;
pub mod uv;
pub mod warning_map;
pub mod wind_field;
pub mod notifications;
pub mod settings;
pub mod tone;
pub mod ttl;
pub mod viewmodel;
