//! Optional raster map layers from a provider WMS (DWD GeoServer, ECCC GeoMet,
//! NOAA nowCOAST, NWS NDFD, NASA GIBS for JMA Himawari-9). Only providers whose WMS serves finished PNGs
//! without an API key are exposed; the frontends draw the image georeferenced
//! over the map.
//!
//! Verified live endpoints:
//! - DWD (`maps.dwd.de/geoserver/dwd/wms`): satellite composite + ICON global
//!   temperature (`Icon_reg025_fd_sl_T2M`), wind barbs (`Icon_reg025_fd_sl_UV10M`),
//!   and 3-hourly precipitation (`Icon_reg025_fd_sl_TOTPREC03H`).
//! - ECCC (`geo.weather.gc.ca/geomet`): GOES-East / GOES-West DayVis-NightIR
//!   satellite composite alongside HRDPS continental temperature, wind, and
//!   precipitation (`HRDPS.CONTINENTAL_TT` / `_UU` / `_PR`, +48 h).
//! - NOAA nowCOAST (`nowcoast.noaa.gov/geoserver/observations/satellite/wms`):
//!   GOES / global longwave infrared satellite imagery.
//! - NWS NDFD (`digital.weather.gov/ndfd/wms`): temperature, wind barbs, and
//!   6-hourly QPF.
//! - JMA Himawari-9 via NASA GIBS (`gibs.earthdata.nasa.gov/wms/epsg3857/best/wms.cgi`):
//!   Band 13 clean infrared imagery (`Himawari_AHI_Band13_Clean_Infrared`).
//! - FMI (`openwms.fmi.fi`) only exposes radar layers in GetCapabilities, and
//!   KNMI shares an anonymous rate-limited quota endpoint, so neither is enabled here.

use crate::api::{get_bytes_url, get_bytes_url_timeout, parse_ts, ApiResult};
use crate::provider::ProviderId;
use chrono::{DateTime, Duration, FixedOffset, Timelike, Utc};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration as StdDuration, Instant as StdInstant};

/// What a raster map layer displays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapLayerKind {
    Satellite,
    Temperature,
    Wind,
    Precipitation,
}

/// How a layer's legend should be rendered by the frontends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapLayerLegendStyle {
    /// Stepped or continuous quantitative color scale (`stops` non-empty).
    ColorScale,
    /// Monochrome WMO wind barbs (calm circle, 5/10 kt barbs, 50 kt pennant).
    WindBarbs,
    /// Colored wind arrows whose speed buckets are listed in `stops`.
    WindArrows,
    /// Qualitative layer with no quantitative color stops (e.g. satellite RGB).
    Qualitative,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegendStop {
    pub color_hex: &'static str,
    /// Short tick label shown below this color band; empty for unlabeled bands.
    pub label: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapLayerLegend {
    pub style: MapLayerLegendStyle,
    /// Unit appended to the layer title and shown in the legend header.
    pub unit: &'static str,
    /// Translation key for the temporal reference of the layer.
    pub period_key: &'static str,
    /// Translation key explaining what the layer and its colors/symbols mean.
    pub description_key: &'static str,
    pub stops: &'static [LegendStop],
}

/// Format a legend tick label for the active locale (only decimal points
/// appear in the WMS-derived labels).
pub fn legend_label(label: &str, decimal_comma: bool) -> String {
    if decimal_comma {
        label.replace('.', ",")
    } else {
        label.to_string()
    }
}

/// One selectable raster overlay layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapLayer {
    pub id: &'static str,
    /// Translation key for the layer toggle.
    pub title_key: &'static str,
    pub attribution: &'static str,
    /// Semantic layer kind, used for icons and menu grouping.
    pub kind: MapLayerKind,
    /// Verified legend metadata (units and colors match the active WMS style).
    pub legend: MapLayerLegend,
    endpoint: &'static str,
    layer: &'static str,
    style: &'static str,
    /// Request `EPSG:3857` tiles instead of `EPSG:4326` for layers that need
    /// Mercator alignment (DWD wind barbs and wide-area satellites matching
    /// Mercator map/radar overlays).
    mercator_bbox: bool,
    /// Whether the layer accepts an ISO-8601 UTC `TIME` parameter.
    pub supports_time: bool,
    /// Forecast step interval in hours (0 for static layers).
    pub step_hours: u32,
    /// Maximum guaranteed forecast horizon from `now` in hours (accounts for
    /// run lag and shorter intermediate runs; 0 for static layers).
    pub max_hours: u32,
    /// After this many hours from `now`, switch to `coarse_step_hours` (0 = fixed step).
    coarse_after_hours: u32,
    coarse_step_hours: u32,
}

const DWD_BASE: &str = "https://maps.dwd.de/geoserver/dwd/wms";
const ECCC_BASE: &str = "https://geo.weather.gc.ca/geomet";
const GIBS_BASE: &str = "https://gibs.earthdata.nasa.gov/wms/epsg3857/best/wms.cgi";
const NOWCOAST_SAT_BASE: &str = "https://nowcoast.noaa.gov/geoserver/observations/satellite/wms";
const NDFD_BASE: &str = "https://digital.weather.gov/ndfd/wms";
const GEOSPHERE_INCA_BASE: &str = "https://dataset.api.hub.geosphere.at/v1/grid/forecast/nowcast-v1-15min-1km";
const GEOSPHERE_INCA_LAT_MIN: f64 = 45.55;
const GEOSPHERE_INCA_LAT_MAX: f64 = 49.43;
const GEOSPHERE_INCA_LON_MIN: f64 = 8.15;
const GEOSPHERE_INCA_LON_MAX: f64 = 17.69;
const GEOSPHERE_INCA_BODY_LIMIT: u64 = 8 * 1024 * 1024;
const BODY_LIMIT: u64 = 4 * 1024 * 1024;
const MAX_CAPABILITIES_SLOTS: usize = 512;
const CAPABILITIES_TTL: StdDuration = StdDuration::from_secs(15 * 60);
const CAPABILITIES_ERROR_TTL: StdDuration = StdDuration::from_secs(60);
const CAPABILITIES_TIMEOUT: StdDuration = StdDuration::from_secs(6);
const CAPABILITIES_BODY_LIMIT: u64 = 512 * 1024;

// DWD ICON T2M style `icon_reg025_fd_sl_t2m_wmc_isoarea` (GeoServer
// GetLegendGraphic JSON, 5 °C intervals).
const DWD_TEMP_STOPS: &[LegendStop] = &[
    LegendStop { color_hex: "#FFF7F3", label: "<-60" },
    LegendStop { color_hex: "#FDE0DD", label: "" },
    LegendStop { color_hex: "#FCC5C0", label: "" },
    LegendStop { color_hex: "#FA9FB5", label: "" },
    LegendStop { color_hex: "#F768A1", label: "" },
    LegendStop { color_hex: "#DD3497", label: "-40" },
    LegendStop { color_hex: "#AE017E", label: "" },
    LegendStop { color_hex: "#7A0177", label: "" },
    LegendStop { color_hex: "#680099", label: "" },
    LegendStop { color_hex: "#0570B0", label: "-20" },
    LegendStop { color_hex: "#74A9CF", label: "" },
    LegendStop { color_hex: "#BDC9E1", label: "" },
    LegendStop { color_hex: "#EDF8FB", label: "" },
    LegendStop { color_hex: "#C7E9B4", label: "0" },
    LegendStop { color_hex: "#FFFFB2", label: "" },
    LegendStop { color_hex: "#FED976", label: "" },
    LegendStop { color_hex: "#FEB24C", label: "" },
    LegendStop { color_hex: "#FD8D3C", label: "20" },
    LegendStop { color_hex: "#FC4E2A", label: "" },
    LegendStop { color_hex: "#E31A1C", label: "" },
    LegendStop { color_hex: "#B10026", label: "" },
    LegendStop { color_hex: "#4D0000", label: ">40" },
];

// DWD ICON 3 h precipitation style `icon_reg025_fd_sl_totprec03h_lawa`.
const DWD_PRECIP_STOPS: &[LegendStop] = &[
    LegendStop { color_hex: "#C0C0C0", label: "0.1" },
    LegendStop { color_hex: "#FEFEC0", label: "" },
    LegendStop { color_hex: "#FEFE5B", label: "5" },
    LegendStop { color_hex: "#CFF200", label: "" },
    LegendStop { color_hex: "#A0D625", label: "" },
    LegendStop { color_hex: "#36C969", label: "20" },
    LegendStop { color_hex: "#00D7D7", label: "" },
    LegendStop { color_hex: "#00A6DD", label: "" },
    LegendStop { color_hex: "#0000FE", label: "40" },
    LegendStop { color_hex: "#9730C2", label: "" },
    LegendStop { color_hex: "#D926C7", label: "" },
    LegendStop { color_hex: "#FE0000", label: "100" },
    LegendStop { color_hex: "#A00000", label: "" },
    LegendStop { color_hex: "#606060", label: ">=160" },
];

// ECCC HRDPS `TEMPERATURE-LINEAR` legend sample points (every 10 °C).
const ECCC_TEMP_STOPS: &[LegendStop] = &[
    LegendStop { color_hex: "#00007F", label: "-40" },
    LegendStop { color_hex: "#0000EC", label: "" },
    LegendStop { color_hex: "#008FFD", label: "-20" },
    LegendStop { color_hex: "#33FC86", label: "" },
    LegendStop { color_hex: "#B7FD46", label: "0" },
    LegendStop { color_hex: "#FDBD00", label: "" },
    LegendStop { color_hex: "#FD3200", label: "20" },
    LegendStop { color_hex: "#B60000", label: "" },
    LegendStop { color_hex: "#550000", label: "40" },
];

// ECCC HRDPS default `WINDARROW` 5 kt speed buckets.
const ECCC_WIND_STOPS: &[LegendStop] = &[
    LegendStop { color_hex: "#00007F", label: "0-5" },
    LegendStop { color_hex: "#0000CB", label: "" },
    LegendStop { color_hex: "#0028FE", label: "10-15" },
    LegendStop { color_hex: "#009BFE", label: "" },
    LegendStop { color_hex: "#0DFDF1", label: "20-25" },
    LegendStop { color_hex: "#6AFD94", label: "" },
    LegendStop { color_hex: "#C7FE37", label: "30-35" },
    LegendStop { color_hex: "#FED900", label: "" },
    LegendStop { color_hex: "#FE7D00", label: "40-45" },
    LegendStop { color_hex: "#FE2000", label: "" },
    LegendStop { color_hex: "#CB0000", label: "" },
    LegendStop { color_hex: "#7F0000", label: ">=55" },
];

// ECCC HRDPS `CAPA24-LINEAR` legend sample points.
const ECCC_PRECIP_STOPS: &[LegendStop] = &[
    LegendStop { color_hex: "#C2D9FE", label: "0.1" },
    LegendStop { color_hex: "#AED1FE", label: "" },
    LegendStop { color_hex: "#8EB8FE", label: "5" },
    LegendStop { color_hex: "#509AFB", label: "" },
    LegendStop { color_hex: "#1CB7E1", label: "20" },
    LegendStop { color_hex: "#26E4D6", label: "" },
    LegendStop { color_hex: "#35EDC7", label: "" },
    LegendStop { color_hex: "#61FE9C", label: "50" },
    LegendStop { color_hex: "#C7FE37", label: "" },
    LegendStop { color_hex: "#FEE700", label: "" },
    LegendStop { color_hex: "#FE7100", label: "80" },
    LegendStop { color_hex: "#F20D00", label: "" },
    LegendStop { color_hex: "#CB0000", label: "100" },
    LegendStop { color_hex: "#840000", label: "" },
    LegendStop { color_hex: "#000000", label: "150" },
];

// NASA GIBS colormap `Clean_Longwave_Infrared_Window_Band` (v1.3), sampled every 10 °C.
const JMA_IR_STOPS: &[LegendStop] = &[
    LegendStop { color_hex: "#8C0D87", label: "" },
    LegendStop { color_hex: "#E6E6E6", label: "-80" },
    LegendStop { color_hex: "#1A0000", label: "" },
    LegendStop { color_hex: "#FF1A00", label: "-60" },
    LegendStop { color_hex: "#E6FF00", label: "" },
    LegendStop { color_hex: "#00EA0A", label: "-40" },
    LegendStop { color_hex: "#00007D", label: "" },
    LegendStop { color_hex: "#00FFFF", label: "-20" },
    LegendStop { color_hex: "#AEAEAE", label: "" },
    LegendStop { color_hex: "#949494", label: "0" },
    LegendStop { color_hex: "#7A7A7A", label: "" },
    LegendStop { color_hex: "#606060", label: "20" },
    LegendStop { color_hex: "#464646", label: "" },
    LegendStop { color_hex: "#2C2C2C", label: "40" },
];

// NDFD digital.weather.gov metric temperature ramps (season=0, °C).
const NDFD_TEMP_STOPS: &[LegendStop] = &[
    LegendStop { color_hex: "#E1BEE1", label: "-20" },
    LegendStop { color_hex: "#EF8CEF", label: "" },
    LegendStop { color_hex: "#C55FC8", label: "-10" },
    LegendStop { color_hex: "#7528B2", label: "" },
    LegendStop { color_hex: "#2837A0", label: "0" },
    LegendStop { color_hex: "#05BDE6", label: "" },
    LegendStop { color_hex: "#01D786", label: "10" },
    LegendStop { color_hex: "#41C702", label: "" },
    LegendStop { color_hex: "#F5F003", label: "20" },
    LegendStop { color_hex: "#FEB400", label: "" },
    LegendStop { color_hex: "#E63402", label: "30" },
    LegendStop { color_hex: "#B91202", label: "" },
    LegendStop { color_hex: "#C55560", label: "40" },
];

const NDFD_ALASKA_TEMP_STOPS: &[LegendStop] = &[
    LegendStop { color_hex: "#E782E7", label: "-25" },
    LegendStop { color_hex: "#B656C4", label: "" },
    LegendStop { color_hex: "#631EAA", label: "" },
    LegendStop { color_hex: "#1E50B4", label: "-10" },
    LegendStop { color_hex: "#00C6F5", label: "" },
    LegendStop { color_hex: "#00CD46", label: "0" },
    LegendStop { color_hex: "#78D003", label: "" },
    LegendStop { color_hex: "#FFFF00", label: "10" },
    LegendStop { color_hex: "#FC8C00", label: "" },
    LegendStop { color_hex: "#DC2C02", label: "" },
    LegendStop { color_hex: "#AF0E02", label: "25" },
];

const NDFD_TROPICAL_TEMP_STOPS: &[LegendStop] = &[
    LegendStop { color_hex: "#FFC8FF", label: "10" },
    LegendStop { color_hex: "#DD78E1", label: "" },
    LegendStop { color_hex: "#A448BF", label: "15" },
    LegendStop { color_hex: "#5014A2", label: "" },
    LegendStop { color_hex: "#1464C3", label: "20" },
    LegendStop { color_hex: "#00D2E4", label: "" },
    LegendStop { color_hex: "#00C832", label: "25" },
    LegendStop { color_hex: "#78D003", label: "" },
    LegendStop { color_hex: "#FFFF00", label: "30" },
    LegendStop { color_hex: "#FC8C00", label: "" },
    LegendStop { color_hex: "#DC2C02", label: "35" },
    LegendStop { color_hex: "#A00C02", label: "38" },
];

// NDFD official digital.weather.gov metric 6 h QPF ramp (mm).
const NDFD_PRECIP_STOPS: &[LegendStop] = &[
    LegendStop { color_hex: "#6FFB2C", label: "10" },
    LegendStop { color_hex: "#4B8300", label: "30" },
    LegendStop { color_hex: "#F7F900", label: "50" },
    LegendStop { color_hex: "#FF6427", label: "70" },
    LegendStop { color_hex: "#C71717", label: "90" },
    LegendStop { color_hex: "#9F0303", label: "100" },
    LegendStop { color_hex: "#EFB0E1", label: "130" },
    LegendStop { color_hex: "#B268AA", label: "" },
    LegendStop { color_hex: "#630B65", label: "180" },
    LegendStop { color_hex: "#987BCD", label: "230" },
];

macro_rules! geosphere_ramp {
    ($stops:ident, $ramp:ident, [$(($value:expr, $hex:literal, $label:literal)),+ $(,)?]) => {
        const $stops: &[LegendStop] = &[
            $(LegendStop { color_hex: $hex, label: $label }),+
        ];
        const $ramp: &[(f64, &str)] = &[
            $(($value, $hex)),+
        ];
    };
}

// GeoSphere INCA 1 km ramps; legend stops and rasterizer thresholds share one
// table so the colors cannot drift apart.
geosphere_ramp!(GEOSPHERE_TEMP_STOPS, GEOSPHERE_TEMP_RAMP, [
    (-20.0, "#4B0082", "<-20"),
    (-15.0, "#1E40AF", ""),
    (-10.0, "#2563EB", "-10"),
    (-5.0, "#0EA5E9", ""),
    (0.0, "#22C55E", "0"),
    (5.0, "#A3E635", ""),
    (10.0, "#FDE047", "10"),
    (15.0, "#FBBF24", ""),
    (20.0, "#F97316", "20"),
    (25.0, "#EF4444", ""),
    (30.0, "#B91C1C", "30"),
    (35.0, "#7F1D1D", ">=35"),
]);

geosphere_ramp!(GEOSPHERE_WIND_STOPS, GEOSPHERE_WIND_RAMP, [
    (0.0, "#E0F2FE", "0"),
    (10.0, "#7DD3FC", ""),
    (20.0, "#38BDF8", "20"),
    (30.0, "#22C55E", ""),
    (40.0, "#A3E635", "40"),
    (50.0, "#FDE047", ""),
    (60.0, "#F59E0B", "60"),
    (70.0, "#F97316", ""),
    (80.0, "#EF4444", "80"),
    (90.0, "#B91C1C", ""),
    (100.0, "#7F1D1D", "100"),
    (110.0, "#4C0519", ">=110"),
]);

geosphere_ramp!(GEOSPHERE_PRECIP_STOPS, GEOSPHERE_PRECIP_RAMP, [
    (0.1, "#A7F3D0", "0.1"),
    (0.5, "#4ADE80", "0.5"),
    (1.0, "#FDE047", "1"),
    (2.0, "#FACC15", "2"),
    (5.0, "#FB923C", "5"),
    (10.0, "#EF4444", "10"),
    (20.0, "#A855F7", "20"),
    (40.0, "#7E22CE", ">=40"),
]);

const SATELLITE_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::Qualitative,
    unit: "",
    period_key: "3-hourly composite",
    description_key: "Day: visible clouds (RGB) · Night: infrared (IR)",
    stops: &[],
};

const DWD_TEMP_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::ColorScale,
    unit: "°C",
    period_key: "2 m air temperature",
    description_key: "Forecast air temperature at 2 m above ground",
    stops: DWD_TEMP_STOPS,
};

const WIND_BARBS_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::WindBarbs,
    unit: "kt",
    period_key: "10 m mean wind",
    description_key: "Wind barbs point into the wind: circle = calm (<3 kt), half barb = 5 kt (~9 km/h), full barb = 10 kt (~19 km/h), pennant = 50 kt (~93 km/h)",
    stops: &[],
};

const DWD_PRECIP_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::ColorScale,
    unit: "mm / 3 h",
    period_key: "3-hour precipitation total",
    description_key: "Forecast total precipitation over the preceding 3 hours (LAWA scale)",
    stops: DWD_PRECIP_STOPS,
};

const ECCC_TEMP_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::ColorScale,
    unit: "°C",
    period_key: "2 m air temperature",
    description_key: "Forecast air temperature at 2 m above ground",
    stops: ECCC_TEMP_STOPS,
};

const ECCC_WIND_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::WindArrows,
    unit: "kt",
    period_key: "10 m wind",
    description_key: "Arrows show wind direction and speed in knots (circle = 0 kt, 1 kt ≈ 1.85 km/h)",
    stops: ECCC_WIND_STOPS,
};

const ECCC_PRECIP_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::ColorScale,
    unit: "mm",
    period_key: "Accumulated since model run start",
    description_key: "Cumulative forecast precipitation since the start of the HRDPS model run",
    stops: ECCC_PRECIP_STOPS,
};

const JMA_SATELLITE_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::ColorScale,
    unit: "°C",
    period_key: "Latest available image",
    description_key: "Infrared clouds (IR) · day and night",
    stops: JMA_IR_STOPS,
};

const ECCC_SATELLITE_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::Qualitative,
    unit: "",
    period_key: "10-minute composite",
    description_key: "Day: visible clouds (RGB) · Night: infrared (IR)",
    stops: &[],
};

const NOWCOAST_GOES_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::Qualitative,
    unit: "",
    period_key: "5-minute composite",
    description_key: "Infrared clouds (IR) · day and night",
    stops: &[],
};

const NOWCOAST_GLOBAL_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::Qualitative,
    unit: "",
    period_key: "Hourly composite",
    description_key: "Infrared clouds (IR) · day and night",
    stops: &[],
};

const NDFD_TEMP_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::ColorScale,
    unit: "°C",
    period_key: "2 m air temperature",
    description_key: "Forecast air temperature at 2 m above ground",
    stops: NDFD_TEMP_STOPS,
};

const NDFD_ALASKA_TEMP_LEGEND: MapLayerLegend = MapLayerLegend {
    stops: NDFD_ALASKA_TEMP_STOPS,
    ..NDFD_TEMP_LEGEND
};

const NDFD_TROPICAL_TEMP_LEGEND: MapLayerLegend = MapLayerLegend {
    stops: NDFD_TROPICAL_TEMP_STOPS,
    ..NDFD_TEMP_LEGEND
};

const NDFD_PRECIP_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::ColorScale,
    unit: "mm / 6 h",
    period_key: "6-hour precipitation total",
    description_key: "Forecast total precipitation over the preceding 6 hours",
    stops: NDFD_PRECIP_STOPS,
};

const GEOSPHERE_TEMP_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::ColorScale,
    unit: "°C",
    period_key: "2 m air temperature",
    description_key: "Forecast air temperature at 2 m above ground",
    stops: GEOSPHERE_TEMP_STOPS,
};

const GEOSPHERE_WIND_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::ColorScale,
    unit: "km/h",
    period_key: "10 m wind",
    description_key: "Forecast 10 m wind speed",
    stops: GEOSPHERE_WIND_STOPS,
};

const GEOSPHERE_PRECIP_LEGEND: MapLayerLegend = MapLayerLegend {
    style: MapLayerLegendStyle::ColorScale,
    unit: "mm / 15 min",
    period_key: "15-minute precipitation total",
    description_key: "Forecast total precipitation over the preceding 15 minutes",
    stops: GEOSPHERE_PRECIP_STOPS,
};

pub const GEOSPHERE_TEMP: MapLayer = MapLayer {
    id: "model-temp",
    title_key: "Temperature (INCA)",
    attribution: "GeoSphere Austria (CC BY 4.0)",
    kind: MapLayerKind::Temperature,
    legend: GEOSPHERE_TEMP_LEGEND,
    endpoint: GEOSPHERE_INCA_BASE,
    layer: "t2m",
    style: "inca-temp",
    mercator_bbox: false,
    supports_time: true,
    step_hours: 1,
    max_hours: 3,
    coarse_after_hours: 0,
    coarse_step_hours: 0,
};

pub const GEOSPHERE_WIND: MapLayer = MapLayer {
    id: "model-wind",
    title_key: "Wind (INCA)",
    attribution: "GeoSphere Austria (CC BY 4.0)",
    kind: MapLayerKind::Wind,
    legend: GEOSPHERE_WIND_LEGEND,
    endpoint: GEOSPHERE_INCA_BASE,
    layer: "ff",
    style: "inca-wind",
    mercator_bbox: false,
    supports_time: true,
    step_hours: 1,
    max_hours: 3,
    coarse_after_hours: 0,
    coarse_step_hours: 0,
};

pub const GEOSPHERE_PRECIP: MapLayer = MapLayer {
    id: "model-precip",
    title_key: "Precipitation (INCA)",
    attribution: "GeoSphere Austria (CC BY 4.0)",
    kind: MapLayerKind::Precipitation,
    legend: GEOSPHERE_PRECIP_LEGEND,
    endpoint: GEOSPHERE_INCA_BASE,
    layer: "rr",
    style: "inca-precip",
    mercator_bbox: false,
    supports_time: true,
    step_hours: 1,
    max_hours: 3,
    coarse_after_hours: 0,
    coarse_step_hours: 0,
};

pub const SATELLITE: MapLayer = MapLayer {
    id: "satellite",
    title_key: "Satellite",
    attribution: "DWD GeoServer",
    kind: MapLayerKind::Satellite,
    legend: SATELLITE_LEGEND,
    endpoint: DWD_BASE,
    layer: "Satellite_meteosat_1km_euat_rgb_day_hrv_and_night_ir108_3h",
    style: "raster",
    mercator_bbox: false,
    supports_time: false,
    step_hours: 0,
    max_hours: 0,
    coarse_after_hours: 0,
    coarse_step_hours: 0,
};

// DWD ICON-global 06Z/18Z runs stop at +120 h (00Z/12Z reach +180 h) and
// switch from 1 h to 3 h steps after +78 h; subtract 10 h (6 h cycle + 4 h
// publish lag) so generated slots stay valid without fetching GetCapabilities.
pub const DWD_TEMP: MapLayer = MapLayer {
    id: "model-temp",
    title_key: "Temperature (ICON)",
    attribution: "DWD GeoServer",
    kind: MapLayerKind::Temperature,
    legend: DWD_TEMP_LEGEND,
    endpoint: DWD_BASE,
    layer: "Icon_reg025_fd_sl_T2M",
    style: "icon_reg025_fd_sl_t2m_wmc_isoarea",
    mercator_bbox: false,
    supports_time: true,
    step_hours: 1,
    max_hours: 110,
    coarse_after_hours: 68,
    coarse_step_hours: 3,
};

pub const DWD_WIND: MapLayer = MapLayer {
    id: "model-wind",
    title_key: "Wind (ICON)",
    attribution: "DWD GeoServer",
    kind: MapLayerKind::Wind,
    legend: WIND_BARBS_LEGEND,
    endpoint: DWD_BASE,
    layer: "Icon_reg025_fd_sl_UV10M",
    style: "icon_reg025_fd_sl_uv10m_wmc_windbarbs",
    mercator_bbox: true,
    supports_time: true,
    step_hours: 1,
    max_hours: 110,
    coarse_after_hours: 68,
    coarse_step_hours: 3,
};

pub const DWD_PRECIP: MapLayer = MapLayer {
    id: "model-precip",
    title_key: "Precipitation (ICON)",
    attribution: "DWD GeoServer",
    kind: MapLayerKind::Precipitation,
    legend: DWD_PRECIP_LEGEND,
    endpoint: DWD_BASE,
    layer: "Icon_reg025_fd_sl_TOTPREC03H",
    style: "icon_reg025_fd_sl_totprec03h_lawa",
    mercator_bbox: false,
    supports_time: true,
    step_hours: 3,
    max_hours: 110,
    coarse_after_hours: 0,
    coarse_step_hours: 0,
};

// ECCC GeoMet composites: GOES-East covers east of 105°W, GOES-West the west.
pub const ECCC_SATELLITE_EAST: MapLayer = MapLayer {
    id: "satellite",
    title_key: "Satellite",
    attribution: "ECCC GeoMet",
    kind: MapLayerKind::Satellite,
    legend: ECCC_SATELLITE_LEGEND,
    endpoint: ECCC_BASE,
    layer: "GOES-East_1km_DayVis-NightIR",
    style: "",
    mercator_bbox: true,
    supports_time: false,
    step_hours: 0,
    max_hours: 0,
    coarse_after_hours: 0,
    coarse_step_hours: 0,
};

pub const ECCC_SATELLITE_WEST: MapLayer = MapLayer {
    layer: "GOES-West_1km_DayVis-NightIR",
    ..ECCC_SATELLITE_EAST
};

// ECCC HRDPS runs reach +48 h; subtract 10 h (6 h cycle + 4 h publish lag).
pub const ECCC_TEMP: MapLayer = MapLayer {
    id: "model-temp",
    title_key: "Temperature (HRDPS)",
    attribution: "ECCC GeoMet",
    kind: MapLayerKind::Temperature,
    legend: ECCC_TEMP_LEGEND,
    endpoint: ECCC_BASE,
    layer: "HRDPS.CONTINENTAL_TT",
    style: "",
    mercator_bbox: false,
    supports_time: true,
    step_hours: 1,
    max_hours: 38,
    coarse_after_hours: 0,
    coarse_step_hours: 0,
};

pub const ECCC_WIND: MapLayer = MapLayer {
    id: "model-wind",
    title_key: "Wind (HRDPS)",
    attribution: "ECCC GeoMet",
    kind: MapLayerKind::Wind,
    legend: ECCC_WIND_LEGEND,
    endpoint: ECCC_BASE,
    layer: "HRDPS.CONTINENTAL_UU",
    style: "",
    mercator_bbox: false,
    supports_time: true,
    step_hours: 1,
    max_hours: 38,
    coarse_after_hours: 0,
    coarse_step_hours: 0,
};

pub const ECCC_PRECIP: MapLayer = MapLayer {
    id: "model-precip",
    title_key: "Precipitation (HRDPS)",
    attribution: "ECCC GeoMet",
    kind: MapLayerKind::Precipitation,
    legend: ECCC_PRECIP_LEGEND,
    endpoint: ECCC_BASE,
    layer: "HRDPS.CONTINENTAL_PR",
    style: "",
    mercator_bbox: false,
    supports_time: true,
    step_hours: 1,
    max_hours: 38,
    coarse_after_hours: 0,
    coarse_step_hours: 0,
};

pub const JMA_SATELLITE: MapLayer = MapLayer {
    id: "satellite",
    title_key: "Satellite",
    attribution: "JMA Himawari-9 / NASA GIBS",
    kind: MapLayerKind::Satellite,
    legend: JMA_SATELLITE_LEGEND,
    endpoint: GIBS_BASE,
    layer: "Himawari_AHI_Band13_Clean_Infrared",
    style: "",
    mercator_bbox: true,
    supports_time: false,
    step_hours: 0,
    max_hours: 0,
    coarse_after_hours: 0,
    coarse_step_hours: 0,
};

pub const NWS_SATELLITE_GOES: MapLayer = MapLayer {
    id: "satellite",
    title_key: "Satellite",
    attribution: "NOAA nowCOAST",
    kind: MapLayerKind::Satellite,
    legend: NOWCOAST_GOES_LEGEND,
    endpoint: NOWCOAST_SAT_BASE,
    layer: "goes_longwave_imagery",
    style: "",
    mercator_bbox: true,
    supports_time: false,
    step_hours: 0,
    max_hours: 0,
    coarse_after_hours: 0,
    coarse_step_hours: 0,
};

const JMA_LAYERS: [MapLayer; 1] = [JMA_SATELLITE];

pub const NWS_SATELLITE_GLOBAL: MapLayer = MapLayer {
    legend: NOWCOAST_GLOBAL_LEGEND,
    layer: "global_longwave_imagery_mosaic",
    ..NWS_SATELLITE_GOES
};

const fn ndfd_layer(
    layer: &'static str,
    kind: MapLayerKind,
    legend: MapLayerLegend,
    step_hours: u32,
    max_hours: u32,
    coarse_after_hours: u32,
    coarse_step_hours: u32,
) -> MapLayer {
    let (id, title_key) = match kind {
        MapLayerKind::Temperature => ("model-temp", "Temperature (NDFD)"),
        MapLayerKind::Wind => ("model-wind", "Wind (NDFD)"),
        MapLayerKind::Precipitation => ("model-precip", "Precipitation (NDFD)"),
        MapLayerKind::Satellite => ("satellite", "Satellite"),
    };
    MapLayer {
        id,
        title_key,
        attribution: "NOAA / NWS NDFD",
        kind,
        legend,
        endpoint: NDFD_BASE,
        layer,
        style: "",
        mercator_bbox: true,
        supports_time: true,
        step_hours,
        max_hours,
        coarse_after_hours,
        coarse_step_hours,
    }
}

const NWS_CONUS_LAYERS: [MapLayer; 4] = [
    NWS_SATELLITE_GOES,
    ndfd_layer("ndfd.conus.t", MapLayerKind::Temperature, NDFD_TEMP_LEGEND, 1, 54, 24, 3),
    ndfd_layer("ndfd.conus.windspd.gridbarbs", MapLayerKind::Wind, WIND_BARBS_LEGEND, 1, 54, 24, 3),
    ndfd_layer("ndfd.conus.qpf", MapLayerKind::Precipitation, NDFD_PRECIP_LEGEND, 6, 48, 0, 0),
];

const NWS_ALASKA_LAYERS: [MapLayer; 4] = [
    NWS_SATELLITE_GLOBAL,
    ndfd_layer("ndfd.alaska.t", MapLayerKind::Temperature, NDFD_ALASKA_TEMP_LEGEND, 3, 54, 0, 0),
    ndfd_layer("ndfd.alaska.windspd.gridbarbs", MapLayerKind::Wind, WIND_BARBS_LEGEND, 3, 54, 0, 0),
    ndfd_layer("ndfd.alaska.qpf", MapLayerKind::Precipitation, NDFD_PRECIP_LEGEND, 6, 48, 0, 0),
];

const NWS_HAWAII_LAYERS: [MapLayer; 4] = [
    NWS_SATELLITE_GOES,
    ndfd_layer("ndfd.hawaii.t", MapLayerKind::Temperature, NDFD_TEMP_LEGEND, 3, 54, 0, 0),
    ndfd_layer("ndfd.hawaii.windspd.gridbarbs", MapLayerKind::Wind, WIND_BARBS_LEGEND, 3, 54, 0, 0),
    ndfd_layer("ndfd.hawaii.qpf", MapLayerKind::Precipitation, NDFD_PRECIP_LEGEND, 6, 48, 0, 0),
];

const NWS_PUERTO_RICO_LAYERS: [MapLayer; 4] = [
    NWS_SATELLITE_GOES,
    ndfd_layer("ndfd.puertori.t", MapLayerKind::Temperature, NDFD_TROPICAL_TEMP_LEGEND, 6, 54, 0, 0),
    ndfd_layer("ndfd.puertori.windspd.gridbarbs", MapLayerKind::Wind, WIND_BARBS_LEGEND, 6, 54, 0, 0),
    ndfd_layer("ndfd.puertori.qpf", MapLayerKind::Precipitation, NDFD_PRECIP_LEGEND, 6, 48, 0, 0),
];

const NWS_GUAM_LAYERS: [MapLayer; 3] = [
    NWS_SATELLITE_GLOBAL,
    ndfd_layer("ndfd.guam.t", MapLayerKind::Temperature, NDFD_TROPICAL_TEMP_LEGEND, 3, 54, 0, 0),
    ndfd_layer("ndfd.guam.windspd.gridbarbs", MapLayerKind::Wind, WIND_BARBS_LEGEND, 3, 54, 0, 0),
];

fn nws_layers(lat: f64, lon: f64) -> &'static [MapLayer] {
    if lat < 25.0 && lon > 140.0 {
        &NWS_GUAM_LAYERS
    } else if lat > 51.0 && (lon < -130.0 || lon > 140.0) {
        &NWS_ALASKA_LAYERS
    } else if (18.0..=23.0).contains(&lat) && (-161.0..=-154.0).contains(&lon) {
        &NWS_HAWAII_LAYERS
    } else if lat < 20.0 && lon > -70.0 {
        &NWS_PUERTO_RICO_LAYERS
    } else {
        &NWS_CONUS_LAYERS
    }
}

const DWD_LAYERS: [MapLayer; 4] = [SATELLITE, DWD_TEMP, DWD_WIND, DWD_PRECIP];
const ECCC_LAYERS_EAST: [MapLayer; 4] = [ECCC_SATELLITE_EAST, ECCC_TEMP, ECCC_WIND, ECCC_PRECIP];
const ECCC_LAYERS_WEST: [MapLayer; 4] = [ECCC_SATELLITE_WEST, ECCC_TEMP, ECCC_WIND, ECCC_PRECIP];
const GEOSPHERE_LAYERS: [MapLayer; 3] = [GEOSPHERE_TEMP, GEOSPHERE_WIND, GEOSPHERE_PRECIP];

/// Layers the active provider can serve for this place.
pub fn layers(lat: f64, lon: f64) -> &'static [MapLayer] {
    match crate::provider::resolve(lat, lon) {
        ProviderId::Dwd => &DWD_LAYERS,
        // Midpoint between GOES-East 75°W and GOES-West 137°W; both cover
        // Alberta/Saskatchewan.
        ProviderId::Eccc => if lon < -105.0 { &ECCC_LAYERS_WEST } else { &ECCC_LAYERS_EAST },
        ProviderId::GeoSphere => &GEOSPHERE_LAYERS,
        ProviderId::Jma => &JMA_LAYERS,
        ProviderId::Nws => nws_layers(lat, lon),
        _ => &[],
    }
}

/// One step in a unified past (radar) -> future (WMS model) timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineSlot {
    pub timestamp: String,
    /// `false` for radar/nowcast frames, `true` for WMS forecast model steps.
    pub is_model: bool,
}

/// Forecast timestamps and optional model run time parsed from a WMS layer's
/// `GetCapabilities` response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerTimeCapabilities {
    pub times: Vec<DateTime<Utc>>,
    pub reference_time: Option<DateTime<Utc>>,
}

/// Index of the first forecast/model slot in a unified timeline.
pub fn first_model_index(slots: &[TimelineSlot]) -> Option<usize> {
    slots.iter().position(|slot| slot.is_model)
}

fn tag_boundary(byte: Option<&u8>) -> bool {
    matches!(byte, Some(b'>') | Some(b'/') | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r'))
}

fn layer_section_end(xml: &str, open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = open;
    while let Some(rel) = xml[i..].find('<') {
        let pos = i + rel;
        let rest = &xml[pos..];
        let bytes = rest.as_bytes();
        if rest.starts_with("<Layer") && tag_boundary(bytes.get(6)) {
            let tag_end = rest.find('>')?;
            if !rest[..tag_end].trim_end().ends_with('/') {
                depth += 1;
            }
            i = pos + tag_end + 1;
        } else if rest.starts_with("</Layer") && tag_boundary(bytes.get(7)) {
            let tag_end = rest.find('>')?;
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(pos + tag_end + 1);
            }
            i = pos + tag_end + 1;
        } else {
            i = pos + 1;
        }
    }
    None
}

fn find_layer_section<'a>(xml: &'a str, layer_name: &str) -> Option<&'a str> {
    let exact = format!(">{layer_name}</Name>");
    let namespaced = format!(":{layer_name}</Name>");
    let mut offset = 0;
    while offset < xml.len() {
        let rest = &xml[offset..];
        let next = [rest.find(&exact), rest.find(&namespaced)]
            .into_iter()
            .flatten()
            .min()?;
        let pos = offset + next;
        if let Some(open) = xml[..pos].rfind("<Layer")
            && tag_boundary(xml.as_bytes().get(open + 6))
            && let Some(end) = layer_section_end(xml, open)
            && pos < end
        {
            return Some(&xml[open..end]);
        }
        offset = pos + 1;
    }
    None
}

fn attr_value(tag: &str, attr: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let needle = attr.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        let rel = lower[i..].find(&needle)?;
        let start = i + rel;
        let before_ok = start == 0 || bytes[start - 1].is_ascii_whitespace();
        let mut j = start + needle.len();
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if before_ok && j < bytes.len() && bytes[j] == b'=' {
            j += 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                let quote = bytes[j] as char;
                let value_start = j + 1;
                if let Some(end_rel) = tag[value_start..].find(quote) {
                    return Some(tag[value_start..value_start + end_rel].to_string());
                }
            }
        }
        i = start + needle.len().max(1);
    }
    None
}

fn parse_iso_duration_secs(period: &str) -> Option<i64> {
    let rest = period.trim().strip_prefix('P')?;
    let (date_part, time_part) = match rest.split_once('T') {
        Some((date, time)) => (date, Some(time)),
        None => (rest, None),
    };
    let mut secs = 0i64;
    if !date_part.is_empty() {
        let digits = date_part.strip_suffix('D')?;
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let days: i64 = digits.parse().ok()?;
        secs = secs.checked_add(days.checked_mul(86_400)?)?;
    }
    if let Some(time) = time_part {
        if time.is_empty() {
            return None;
        }
        let bytes = time.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i == start || i >= bytes.len() {
                return None;
            }
            let value: i64 = time[start..i].parse().ok()?;
            let unit = bytes[i] as char;
            i += 1;
            let factor = match unit {
                'H' => 3600,
                'M' => 60,
                'S' => 1,
                _ => return None,
            };
            secs = secs.checked_add(value.checked_mul(factor)?)?;
        }
    }
    (secs > 0).then_some(secs)
}

fn parse_time_values(content: &str, times: &mut Vec<DateTime<Utc>>) {
    for entry in content.split(',') {
        if times.len() >= MAX_CAPABILITIES_SLOTS {
            break;
        }
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        if let Some(dt) = parse_ts(entry) {
            times.push(dt.with_timezone(&Utc));
            continue;
        }
        let parts: Vec<&str> = entry.split('/').map(str::trim).collect();
        if parts.len() != 3 {
            continue;
        }
        let (Some(start), Some(end)) = (parse_ts(parts[0]), parse_ts(parts[1])) else {
            continue;
        };
        let Some(step) = parse_iso_duration_secs(parts[2]).and_then(Duration::try_seconds) else {
            continue;
        };
        let start = start.with_timezone(&Utc);
        let end = end.with_timezone(&Utc);
        if end < start {
            continue;
        }
        let mut current = start;
        while current <= end && times.len() < MAX_CAPABILITIES_SLOTS {
            times.push(current);
            match current.checked_add_signed(step) {
                Some(next) => current = next,
                None => break,
            }
        }
    }
}

#[derive(Debug, Deserialize)]
struct GeosphereIncaMetadata {
    #[serde(default)]
    last_forecast_reftime: Option<String>,
    #[serde(default)]
    forecast_length: Option<i64>,
}

/// Parse the GeoSphere nowcast metadata JSON into 15-minute forecast slots.
fn parse_geosphere_inca_capabilities(body: &str) -> Option<LayerTimeCapabilities> {
    let meta: GeosphereIncaMetadata = serde_json::from_str(body).ok()?;
    let reference = parse_ts(meta.last_forecast_reftime.as_deref()?)?.with_timezone(&Utc);
    let length = meta.forecast_length.unwrap_or(13).clamp(1, 64);
    let times = (0..length)
        .map(|i| reference + Duration::minutes(15 * i))
        .collect();
    Some(LayerTimeCapabilities { times, reference_time: Some(reference) })
}

/// Parse the forecast `time` values and model `reference_time` for one layer
/// from a WMS `GetCapabilities` XML response.
pub fn parse_layer_time_capabilities(
    xml: &str,
    layer_name: &str,
) -> Option<LayerTimeCapabilities> {
    let section = find_layer_section(xml, layer_name)?;
    let lower = section.to_ascii_lowercase();
    let mut times = Vec::new();
    let mut reference_time = None;
    let mut search = 0;
    while search < lower.len() {
        let Some(rel) = lower[search..].find("<dimension") else {
            break;
        };
        let tag_start = search + rel;
        let Some(tag_end_rel) = section[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + tag_end_rel;
        let tag = &section[tag_start + "<dimension".len()..tag_end];
        if tag.trim_end().ends_with('/') {
            search = tag_end + 1;
            continue;
        }
        let name = attr_value(tag, "name");
        let Some(close_rel) = lower[tag_end..].find("</dimension>") else {
            break;
        };
        let content_start = tag_end + 1;
        let content_end = tag_end + close_rel;
        if let Some(name) = name.as_deref() {
            if name.eq_ignore_ascii_case("time") {
                parse_time_values(&section[content_start..content_end], &mut times);
            } else if name.eq_ignore_ascii_case("reference_time")
                && let Some(default) = attr_value(tag, "default")
                && let Some(parsed) = parse_ts(default.trim())
            {
                reference_time = Some(parsed.with_timezone(&Utc));
            }
        }
        search = content_end + "</dimension>".len();
    }
    if times.is_empty() {
        return None;
    }
    times.sort();
    times.dedup();
    Some(LayerTimeCapabilities { times, reference_time })
}

#[derive(Clone)]
struct CachedCapabilities {
    caps: Option<LayerTimeCapabilities>,
    fetched_at: StdInstant,
}

type CapabilitiesKey = (String, String);
static CAPABILITIES_CACHE: OnceLock<Mutex<HashMap<CapabilitiesKey, CachedCapabilities>>> =
    OnceLock::new();

fn capabilities_cache() -> &'static Mutex<HashMap<CapabilitiesKey, CachedCapabilities>> {
    CAPABILITIES_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn capabilities_cache_key(url: &str, layer_name: &str) -> CapabilitiesKey {
    (url.to_string(), layer_name.to_string())
}

fn capabilities_fresh(entry: &CachedCapabilities) -> bool {
    let ttl = if entry.caps.is_some() {
        CAPABILITIES_TTL
    } else {
        CAPABILITIES_ERROR_TTL
    };
    entry.fetched_at.elapsed() < ttl
}

fn capabilities_request(layer: &MapLayer) -> Option<(String, Vec<(&'static str, String)>)> {
    if !layer.supports_time {
        return None;
    }
    // GeoSphere INCA publishes one JSON metadata document for all parameters.
    if layer.endpoint == GEOSPHERE_INCA_BASE {
        return Some((format!("{GEOSPHERE_INCA_BASE}/metadata"), Vec::new()));
    }
    // NDFD serves a 1.7 MB monolithic WMS 1.1.1 XML with custom vtit and no per-layer endpoint.
    if layer.endpoint == NDFD_BASE {
        return None;
    }
    let params = vec![
        ("service", "WMS".to_string()),
        ("version", "1.3.0".to_string()),
        ("request", "GetCapabilities".to_string()),
    ];
    if layer.endpoint == ECCC_BASE {
        let mut params = params;
        params.push(("layer", layer.layer.to_string()));
        return Some((layer.endpoint.to_string(), params));
    }
    let base = layer.endpoint.strip_suffix("/wms")?;
    Some((format!("{base}/{}/wms", layer.layer), params))
}

fn capabilities_cache_name(layer: &MapLayer) -> &'static str {
    if layer.endpoint == GEOSPHERE_INCA_BASE {
        "nowcast"
    } else {
        layer.layer
    }
}

/// Fresh cached capabilities for a layer, if any; never hits the network.
pub fn cached_layer_time_capabilities(layer: &MapLayer) -> Option<LayerTimeCapabilities> {
    let (url, _) = capabilities_request(layer)?;
    let cache = capabilities_cache().lock().unwrap_or_else(|e| e.into_inner());
    let entry = cache.get(&capabilities_cache_key(&url, capabilities_cache_name(layer)))?;
    if capabilities_fresh(entry) {
        entry.caps.clone()
    } else {
        None
    }
}

/// Pre-populate the capabilities cache for a layer (used by offline tests).
pub fn cache_layer_time_capabilities(layer: &MapLayer, caps: LayerTimeCapabilities) {
    let Some((url, _)) = capabilities_request(layer) else {
        return;
    };
    let mut cache = capabilities_cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.insert(
        capabilities_cache_key(&url, capabilities_cache_name(layer)),
        CachedCapabilities {
            caps: Some(caps),
            fetched_at: StdInstant::now(),
        },
    );
}

/// Fetch and parse a layer's `GetCapabilities` time metadata, reusing fresh
/// results and short negative-cache entries for failed requests.
pub fn fetch_layer_time_capabilities(layer: &MapLayer) -> Option<LayerTimeCapabilities> {
    let (url, params) = capabilities_request(layer)?;
    fetch_layer_time_capabilities_from(&url, &params, capabilities_cache_name(layer))
}

fn store_capabilities_result(
    key: CapabilitiesKey,
    caps: Option<LayerTimeCapabilities>,
    started: StdInstant,
) -> Option<LayerTimeCapabilities> {
    let mut cache = capabilities_cache().lock().unwrap_or_else(|e| e.into_inner());
    if caps.is_none()
        && let Some(existing) = cache.get(&key)
        && existing.caps.is_some()
        && existing.fetched_at >= started
    {
        return existing.caps.clone();
    }
    cache.insert(
        key,
        CachedCapabilities {
            caps: caps.clone(),
            fetched_at: StdInstant::now(),
        },
    );
    caps
}

fn fetch_layer_time_capabilities_from(
    url: &str,
    params: &[(&str, String)],
    layer_name: &str,
) -> Option<LayerTimeCapabilities> {
    let key = capabilities_cache_key(url, layer_name);
    {
        let cache = capabilities_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = cache.get(&key)
            && capabilities_fresh(entry)
        {
            return entry.caps.clone();
        }
    }
    let started = StdInstant::now();
    let caps = get_bytes_url_timeout(url, params, CAPABILITIES_BODY_LIMIT, CAPABILITIES_TIMEOUT)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|body| {
            if url.starts_with(GEOSPHERE_INCA_BASE) {
                parse_geosphere_inca_capabilities(&body)
            } else {
                parse_layer_time_capabilities(&body, layer_name)
            }
        });
    store_capabilities_result(key, caps, started)
}

fn parsed_utc(timestamp: &str) -> Option<DateTime<Utc>> {
    parse_ts(timestamp).map(|ts| ts.with_timezone(&Utc))
}

/// True when two timestamps denote the same instant, or are identical raw
/// strings (so unparseable timestamps can still be matched verbatim).
pub fn same_instant(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (parse_ts(a), parse_ts(b)) {
        (Some(a), Some(b)) => a.with_timezone(&Utc) == b.with_timezone(&Utc),
        _ => false,
    }
}

fn now_frame_index_iter<'a>(
    timestamps: impl Iterator<Item = &'a str>,
    now: DateTime<Utc>,
) -> Option<usize> {
    let mut any = false;
    let mut best: Option<(usize, u64)> = None;
    for (index, timestamp) in timestamps.enumerate() {
        any = true;
        if let Some(ts) = parse_ts(timestamp) {
            let distance = ts.timestamp().abs_diff(now.timestamp());
            if best.is_none_or(|(_, best_distance)| distance < best_distance) {
                best = Some((index, distance));
            }
        }
    }
    if !any {
        None
    } else {
        Some(best.map_or(0, |(index, _)| index))
    }
}

/// Index of the timestamp closest to `now`, falling back to index 0 when no
/// timestamp parses; returns `None` for an empty slice.
pub fn now_frame_index(timestamps: &[String], now: DateTime<Utc>) -> Option<usize> {
    now_frame_index_iter(timestamps.iter().map(String::as_str), now)
}

/// Find a timeline slot matching `timestamp` by parsed UTC instant first, then
/// by exact raw string (for unparseable timestamps).
pub fn timeline_slot_index(slots: &[TimelineSlot], timestamp: &str) -> Option<usize> {
    if let Some(target) = parsed_utc(timestamp)
        && let Some(index) = slots.iter().position(|slot| {
            parsed_utc(&slot.timestamp) == Some(target)
        })
    {
        return Some(index);
    }
    slots.iter().position(|slot| slot.timestamp == timestamp)
}

/// Merge radar frames and forecast model slots into one sorted, deduplicated
/// timeline, dropping model slots at or before the newest radar frame.
pub fn merge_timeline_slots(
    radar_frames: &[String],
    model_slots: &[TimelineSlot],
) -> Vec<TimelineSlot> {
    let mut slots: Vec<TimelineSlot> = radar_frames
        .iter()
        .map(|timestamp| TimelineSlot {
            timestamp: timestamp.clone(),
            is_model: false,
        })
        .collect();
    let last_radar = slots
        .iter()
        .filter_map(|slot| parsed_utc(&slot.timestamp))
        .max();
    slots.extend(
        model_slots
            .iter()
            .filter(|slot| {
                slot.is_model
                    && match last_radar {
                        Some(last) => parsed_utc(&slot.timestamp)
                            .is_some_and(|instant| instant > last),
                        None => true,
                    }
            })
            .cloned(),
    );
    slots.sort_by(|a, b| {
        let a_epoch = parsed_utc(&a.timestamp)
            .map(|ts| ts.timestamp())
            .unwrap_or(i64::MIN);
        let b_epoch = parsed_utc(&b.timestamp)
            .map(|ts| ts.timestamp())
            .unwrap_or(i64::MIN);
        (a_epoch, &a.timestamp, a.is_model).cmp(&(b_epoch, &b.timestamp, b.is_model))
    });
    let mut seen_instants = HashSet::new();
    let mut seen_strings = HashSet::new();
    slots
        .into_iter()
        .filter(|slot| match parsed_utc(&slot.timestamp) {
            Some(instant) => seen_instants.insert(instant),
            None => seen_strings.insert(slot.timestamp.clone()),
        })
        .collect()
}

/// Pick the slot to show: jump to the first model slot, match the selected
/// timestamp (preferring the requested model/radar segment on a miss), or fall
/// back to the frame closest to `now`.
pub fn resolve_timeline_index(
    slots: &[TimelineSlot],
    selected_timestamp: Option<&str>,
    jump_to_first_model: bool,
    prefer_model: Option<bool>,
    now: DateTime<Utc>,
) -> Option<usize> {
    if slots.is_empty() {
        return None;
    }
    if jump_to_first_model
        && let Some(index) = slots.iter().position(|slot| slot.is_model)
    {
        return Some(index);
    }
    if let Some(selected) = selected_timestamp {
        if let Some(target) = parsed_utc(selected) {
            if let Some(index) = slots.iter().position(|slot| {
                parsed_utc(&slot.timestamp).is_some_and(|instant| instant == target)
            }) {
                return Some(index);
            }
            let target_epoch = target.timestamp();
            let matching: Vec<(usize, &TimelineSlot)> = slots
                .iter()
                .enumerate()
                .filter(|(_, slot)| {
                    prefer_model.is_none_or(|want| slot.is_model == want)
                })
                .collect();
            let pool = if matching.is_empty() {
                slots.iter().enumerate().collect()
            } else {
                matching
            };
            if let Some(index) = pool
                .into_iter()
                .filter_map(|(index, slot)| {
                    parsed_utc(&slot.timestamp).map(|ts| {
                        (index, ts.timestamp().abs_diff(target_epoch))
                    })
                })
                .min_by_key(|(_, distance)| *distance)
                .map(|(index, _)| index)
            {
                return Some(index);
            }
        } else if let Some(index) = slots
            .iter()
            .position(|slot| slot.timestamp == selected)
        {
            return Some(index);
        }
    }
    now_frame_index_iter(slots.iter().map(|s| s.timestamp.as_str()), now)
}

fn format_timestamp(ts: DateTime<Utc>, offset: FixedOffset) -> String {
    let local = ts.with_timezone(&offset);
    if offset.local_minus_utc() == 0 {
        local.format("%Y-%m-%dT%H:%M:%SZ").to_string()
    } else {
        local.format("%Y-%m-%dT%H:%M:%S%:z").to_string()
    }
}

/// Build a seamless timeline combining sorted/deduplicated past/nowcast radar
/// timestamps with future forecast slots snapped to `layer.step_hours`.
/// Model timestamps use the place's local offset at each forecast instant so
/// clock labels are right without radar data and across DST switches.
pub fn unified_timeline(
    radar_timestamps: &[String],
    layer: &MapLayer,
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> Vec<TimelineSlot> {
    unified_timeline_with_capabilities(radar_timestamps, layer, lat, lon, now, None)
}

/// Like [`unified_timeline`], but uses parsed WMS capabilities when provided
/// and falls back to the static horizon heuristic when they have no future
/// slots.
pub fn unified_timeline_with_capabilities(
    radar_timestamps: &[String],
    layer: &MapLayer,
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
    caps: Option<&LayerTimeCapabilities>,
) -> Vec<TimelineSlot> {
    let mut parsed: Vec<DateTime<FixedOffset>> = radar_timestamps
        .iter()
        .filter_map(|raw| parse_ts(raw))
        .collect();
    parsed.sort_by_key(|ts| ts.timestamp());
    parsed.dedup_by(|a, b| a.timestamp() == b.timestamp());

    let mut seen: HashSet<i64> = HashSet::new();
    let mut slots: Vec<TimelineSlot> = parsed
        .iter()
        .filter_map(|ts| {
            let utc = ts.with_timezone(&Utc);
            seen.insert(utc.timestamp()).then(|| TimelineSlot {
                timestamp: format_timestamp(
                    utc,
                    crate::provider::place_offset(lat, lon, utc),
                ),
                is_model: false,
            })
        })
        .collect();
    if !layer.supports_time || layer.step_hours == 0 || layer.max_hours == 0 {
        return slots;
    }
    let last_radar = parsed
        .last()
        .map(|ts| ts.with_timezone(&Utc))
        .unwrap_or(now);
    let cutoff = last_radar.max(now);

    if let Some(caps) = caps {
        let mut future: Vec<DateTime<Utc>> = caps
            .times
            .iter()
            .copied()
            .filter(|ts| *ts > cutoff)
            .collect();
        if layer.endpoint == DWD_BASE
            && let Some(ref_time) = caps.reference_time
        {
            let run_hours = match ref_time.hour() {
                0 | 12 => 180,
                _ => 120,
            };
            let run_end = ref_time + Duration::hours(run_hours);
            future.retain(|ts| *ts <= run_end);
            if layer.coarse_step_hours > layer.step_hours {
                let coarse_from = ref_time + Duration::hours(78);
                let coarse_secs = i64::from(layer.coarse_step_hours) * 3600;
                future.retain(|ts| {
                    *ts <= coarse_from
                        || (ts.timestamp() - ref_time.timestamp()) % coarse_secs == 0
                });
            }
        }
        future.sort();
        future.dedup();
        if !future.is_empty() {
            for ts in future {
                if seen.insert(ts.timestamp()) {
                    let offset = crate::provider::place_offset(lat, lon, ts);
                    slots.push(TimelineSlot {
                        timestamp: format_timestamp(ts, offset),
                        is_model: true,
                    });
                }
            }
            return slots;
        }
    }

    let step = layer.step_hours as i64;
    let base_hour = now
        .with_minute(0)
        .and_then(|t| t.with_second(0))
        .and_then(|t| t.with_nanosecond(0))
        .unwrap_or(now);
    let end = base_hour + Duration::hours(layer.max_hours as i64);
    let coarse_from = (layer.coarse_after_hours > 0 && layer.coarse_step_hours > layer.step_hours)
        .then(|| base_hour + Duration::hours(layer.coarse_after_hours as i64));

    let mut cursor = base_hour;
    while cursor.hour() as i64 % step != 0 {
        cursor += Duration::hours(1);
    }
    while cursor <= end {
        let active_step = match coarse_from {
            Some(threshold) if cursor >= threshold => layer.coarse_step_hours as i64,
            _ => step,
        }
        .max(1);
        if cursor.hour() as i64 % active_step != 0 {
            cursor += Duration::hours(1);
            continue;
        }
        if cursor > cutoff && seen.insert(cursor.timestamp()) {
            let offset = crate::provider::place_offset(lat, lon, cursor);
            slots.push(TimelineSlot {
                timestamp: format_timestamp(cursor, offset),
                is_model: true,
            });
        }
        cursor += Duration::hours(active_step);
    }
    slots
}

/// Live timeline that fetches and caches the layer's WMS capabilities first.
pub fn unified_timeline_live(
    radar_timestamps: &[String],
    layer: &MapLayer,
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> Vec<TimelineSlot> {
    let caps = fetch_layer_time_capabilities(layer);
    unified_timeline_with_capabilities(radar_timestamps, layer, lat, lon, now, caps.as_ref())
}

/// A fetched WMS image and its WGS84 bounds in degrees.
pub struct MapLayerImage {
    pub png: Vec<u8>,
    pub north: f64,
    pub south: f64,
    pub west: f64,
    pub east: f64,
}

fn request(layer: &MapLayer, bbox: &str, time_iso: Option<&str>) -> Vec<(&'static str, String)> {
    let crs = if layer.mercator_bbox { "EPSG:3857" } else { "EPSG:4326" };
    let mut params = vec![
        ("service", "WMS".to_string()),
        ("version", "1.3.0".to_string()),
        ("request", "GetMap".to_string()),
        ("layers", layer.layer.to_string()),
        ("styles", layer.style.to_string()),
        // WMS 1.3.0 takes lat/lon axis order for EPSG:4326 and x/y for EPSG:3857.
        ("crs", crs.to_string()),
        ("bbox", bbox.to_string()),
        ("width", "512".to_string()),
        ("height", "512".to_string()),
        ("format", "image/png".to_string()),
        ("transparent", "true".to_string()),
    ];
    if layer.supports_time
        && let Some(time) = time_iso.map(str::trim).filter(|s| !s.is_empty()) {
            // Timeline timestamps keep the location offset for display; WMS
            // TIME values stay in canonical UTC to avoid offset-format quirks.
            if layer.endpoint == NDFD_BASE {
                let vtit = parse_ts(time)
                    .map(|ts| ts.with_timezone(&Utc).format("%Y-%m-%dT%H:%M").to_string())
                    .unwrap_or_else(|| time.to_string());
                params.push(("vtit", vtit));
            } else {
                let canonical = parse_ts(time)
                    .map(|ts| ts.with_timezone(&Utc).format("%Y-%m-%dT%H:%M:%SZ").to_string())
                    .unwrap_or_else(|| time.to_string());
                params.push(("time", canonical));
            }
        }
    params
}

/// Model WMS images are 512 px; cap their coverage so wind barbs stay legible
/// even when the user's radar-coverage setting is 500 km. Static layers keep
/// the full radar radius so the satellite overlay aligns with the radar.
fn effective_radius_m(layer: &MapLayer, radar_radius_m: f64) -> f64 {
    if layer.endpoint == GEOSPHERE_INCA_BASE {
        radar_radius_m.clamp(5_000.0, 45_000.0)
    } else if layer.supports_time {
        radar_radius_m.clamp(1_000.0, 110_000.0)
    } else {
        radar_radius_m
    }
}

#[derive(Debug, Deserialize)]
struct GeosphereIncaGrid {
    #[serde(default)]
    timestamps: Vec<String>,
    #[serde(default)]
    features: Vec<GeosphereIncaFeature>,
}

#[derive(Debug, Deserialize)]
struct GeosphereIncaFeature {
    #[serde(default)]
    geometry: Option<GeosphereIncaGeometry>,
    #[serde(default)]
    properties: GeosphereIncaProps,
}

#[derive(Debug, Deserialize)]
struct GeosphereIncaGeometry {
    #[serde(default)]
    coordinates: Vec<f64>,
}

#[derive(Debug, Default, Deserialize)]
struct GeosphereIncaProps {
    #[serde(default)]
    parameters: HashMap<String, GeosphereIncaParam>,
}

#[derive(Debug, Deserialize)]
struct GeosphereIncaParam {
    #[serde(default)]
    data: Vec<Option<f64>>,
}

fn parse_geosphere_inca_grid(body: &str, layer_param: &str) -> ApiResult<Vec<(f64, f64, f64)>> {
    let resp: GeosphereIncaGrid = serde_json::from_str(body)
        .map_err(|e| format!("parse failed: {e}"))?;
    if resp.timestamps.is_empty() {
        return Err("GeoSphere INCA response had no timestamps".to_string());
    }
    let mut points = Vec::new();
    for feature in &resp.features {
        let Some(coords) = feature.geometry.as_ref().map(|g| g.coordinates.as_slice()) else {
            continue;
        };
        if coords.len() < 2 {
            continue;
        }
        let (lon, lat) = (coords[0], coords[1]);
        let Some(value) = feature
            .properties
            .parameters
            .get(layer_param)
            .and_then(|p| p.data.first())
            .copied()
            .flatten()
        else {
            continue;
        };
        if lon.is_finite() && lat.is_finite() && value.is_finite() {
            points.push((lon, lat, value));
        }
    }
    if points.is_empty() {
        return Err("GeoSphere INCA response had no finite grid points".to_string());
    }
    Ok(points)
}

fn geosphere_inca_bbox(lat: f64, lon: f64, radius_m: f64) -> ApiResult<(f64, f64, f64, f64)> {
    let (_, _, _, _, north, south, west, east) =
        crate::provider::wms_mercator_box(lat, lon, radius_m);
    let south = south.clamp(GEOSPHERE_INCA_LAT_MIN, GEOSPHERE_INCA_LAT_MAX);
    let north = north.clamp(GEOSPHERE_INCA_LAT_MIN, GEOSPHERE_INCA_LAT_MAX);
    let west = west.clamp(GEOSPHERE_INCA_LON_MIN, GEOSPHERE_INCA_LON_MAX);
    let east = east.clamp(GEOSPHERE_INCA_LON_MIN, GEOSPHERE_INCA_LON_MAX);
    if !north.is_finite()
        || !south.is_finite()
        || !west.is_finite()
        || !east.is_finite()
        || north <= south
        || east <= west
    {
        return Err("GeoSphere INCA bbox is outside the dataset coverage".to_string());
    }
    Ok((south, west, north, east))
}

fn geosphere_inca_slot(layer: &MapLayer, time_iso: Option<&str>) -> String {
    if let Some(ts) = time_iso.and_then(parse_ts) {
        return ts.with_timezone(&Utc).format("%Y-%m-%dT%H:%M").to_string();
    }
    let now = Utc::now();
    let target = fetch_layer_time_capabilities(layer)
        .and_then(|caps| {
            caps.times
                .into_iter()
                .min_by_key(|ts| ts.timestamp().abs_diff(now.timestamp()))
        })
        .unwrap_or_else(|| {
            DateTime::<Utc>::from_timestamp(now.timestamp().div_euclid(900) * 900, 0)
                .unwrap_or(now)
        });
    target.format("%Y-%m-%dT%H:%M").to_string()
}

fn inca_grid_dims(south: f64, west: f64, north: f64, east: f64) -> (u32, u32) {
    let mid_lat = (south + north) / 2.0;
    let nx = ((east - west) * 111.32 * mid_lat.to_radians().cos())
        .round()
        .clamp(16.0, 160.0) as u32;
    let ny = ((north - south) * 111.32).round().clamp(16.0, 160.0) as u32;
    (nx, ny)
}

fn hex_rgb(hex: &str) -> [u8; 3] {
    let bytes = hex.as_bytes();
    let channel = |start: usize| -> u8 {
        std::str::from_utf8(bytes.get(start..start + 2).unwrap_or(&[]))
            .ok()
            .and_then(|s| u8::from_str_radix(s, 16).ok())
            .unwrap_or(0)
    };
    [channel(1), channel(3), channel(5)]
}

fn ramp_color(ramp: &[(f64, &str)], value: f64, alpha: u8) -> [u8; 4] {
    let Some(&(first_value, first_hex)) = ramp.first() else {
        return [0, 0, 0, 0];
    };
    if value <= first_value {
        let [r, g, b] = hex_rgb(first_hex);
        return [r, g, b, alpha];
    }
    for pair in ramp.windows(2) {
        let (v0, h0) = pair[0];
        let (v1, h1) = pair[1];
        if value <= v1 {
            let t = if v1 > v0 { (value - v0) / (v1 - v0) } else { 0.0 };
            let c0 = hex_rgb(h0);
            let c1 = hex_rgb(h1);
            let mix = |a: u8, b: u8| -> u8 {
                (a as f64 + (b as f64 - a as f64) * t).round().clamp(0.0, 255.0) as u8
            };
            return [mix(c0[0], c1[0]), mix(c0[1], c1[1]), mix(c0[2], c1[2]), alpha];
        }
    }
    let (_, last_hex) = ramp[ramp.len() - 1];
    let [r, g, b] = hex_rgb(last_hex);
    [r, g, b, alpha]
}

fn inca_color(kind: MapLayerKind, value: f64) -> [u8; 4] {
    match kind {
        MapLayerKind::Temperature => ramp_color(GEOSPHERE_TEMP_RAMP, value, 185),
        // INCA `ff` is in m/s; the legend is in km/h.
        MapLayerKind::Wind => ramp_color(GEOSPHERE_WIND_RAMP, value * 3.6, 185),
        MapLayerKind::Precipitation => {
            if value < 0.05 {
                [0, 0, 0, 0]
            } else {
                ramp_color(GEOSPHERE_PRECIP_RAMP, value, 200)
            }
        }
        MapLayerKind::Satellite => [0, 0, 0, 0],
    }
}

fn rasterize_geosphere_inca(
    points: &[(f64, f64, f64)],
    south: f64,
    west: f64,
    north: f64,
    east: f64,
    kind: MapLayerKind,
) -> (u32, u32, Vec<u8>) {
    let (nx, ny) = inca_grid_dims(south, west, north, east);
    let (nx, ny) = (nx as usize, ny as usize);
    let mut sum = vec![0.0f64; nx * ny];
    let mut count = vec![0u32; nx * ny];
    for &(lon, lat, value) in points {
        if !lon.is_finite() || !lat.is_finite() || !value.is_finite() {
            continue;
        }
        let x = (((lon - west) / (east - west)) * nx as f64).floor() as isize;
        let y = (((north - lat) / (north - south)) * ny as f64).floor() as isize;
        let x = x.clamp(0, nx as isize - 1) as usize;
        let y = y.clamp(0, ny as isize - 1) as usize;
        let idx = y * nx + x;
        sum[idx] += value;
        count[idx] += 1;
    }
    let mut grid: Vec<Option<f64>> = (0..nx * ny)
        .map(|i| (count[i] > 0).then(|| sum[i] / count[i] as f64))
        .collect();
    // One pass fills rotation-seam gaps from already-filled 4-neighbors.
    let snapshot = grid.clone();
    for y in 0..ny {
        for x in 0..nx {
            let idx = y * nx + x;
            if snapshot[idx].is_some() {
                continue;
            }
            let mut total = 0.0;
            let mut neighbors = 0u32;
            for (dx, dy) in [(-1isize, 0isize), (1, 0), (0, -1), (0, 1)] {
                let sx = x as isize + dx;
                let sy = y as isize + dy;
                if sx < 0 || sy < 0 || sx >= nx as isize || sy >= ny as isize {
                    continue;
                }
                if let Some(v) = snapshot[sy as usize * nx + sx as usize] {
                    total += v;
                    neighbors += 1;
                }
            }
            if neighbors > 0 {
                grid[idx] = Some(total / neighbors as f64);
            }
        }
    }
    let mut rgba = Vec::with_capacity(nx * ny * 4);
    for cell in grid {
        rgba.extend_from_slice(&cell.map_or([0, 0, 0, 0], |v| inca_color(kind, v)));
    }
    (nx as u32, ny as u32, rgba)
}

fn fetch_geosphere_inca(
    layer: &MapLayer,
    lat: f64,
    lon: f64,
    radius_m: f64,
    time_iso: Option<&str>,
) -> ApiResult<MapLayerImage> {
    let radius_m = effective_radius_m(layer, radius_m);
    let (south, west, north, east) = geosphere_inca_bbox(lat, lon, radius_m)?;
    let stamp = geosphere_inca_slot(layer, time_iso);
    let bbox = format!("{south},{west},{north},{east}");
    let body = get_bytes_url(
        GEOSPHERE_INCA_BASE,
        &[
            ("bbox", bbox),
            ("parameters", layer.layer.to_string()),
            ("start", stamp.clone()),
            ("end", stamp),
            ("output_format", "geojson".to_string()),
        ],
        GEOSPHERE_INCA_BODY_LIMIT,
    )?;
    let text = String::from_utf8_lossy(&body);
    let points = parse_geosphere_inca_grid(&text, layer.layer)?;
    let (width, height, rgba) =
        rasterize_geosphere_inca(&points, south, west, north, east, layer.kind);
    let png = crate::radar::encode_png_rgba(width, height, &rgba)?;
    Ok(MapLayerImage { png, north, south, west, east })
}

/// Fetch one layer around the place at its default/latest time.
pub fn fetch(id: &str, lat: f64, lon: f64, radius_m: f64) -> ApiResult<MapLayerImage> {
    fetch_at(id, lat, lon, radius_m, None)
}

/// Fetch one layer around the place for an optional ISO-8601 UTC `TIME` slot.
/// `radius_m` matches the radar coverage so the image and radar overlay align;
/// timed model layers are capped to 110 km inside `fetch_at`.
pub fn fetch_at(
    id: &str,
    lat: f64,
    lon: f64,
    radius_m: f64,
    time_iso: Option<&str>,
) -> ApiResult<MapLayerImage> {
    let layer = layers(lat, lon)
        .iter()
        .find(|layer| layer.id == id)
        .ok_or_else(|| "map layer not available".to_string())?;
    if layer.endpoint == GEOSPHERE_INCA_BASE {
        return fetch_geosphere_inca(layer, lat, lon, radius_m, time_iso);
    }
    let radius_m = effective_radius_m(layer, radius_m);
    let (min_x, min_y, max_x, max_y, north, south, west, east) =
        crate::provider::wms_mercator_box(lat, lon, radius_m);
    let bbox = if layer.mercator_bbox {
        format!("{min_x},{min_y},{max_x},{max_y}")
    } else {
        format!("{south},{west},{north},{east}")
    };
    let png = get_bytes_url(layer.endpoint, &request(layer, &bbox, time_iso), BODY_LIMIT)?;
    if !png.starts_with(b"\x89PNG") {
        return Err("map layer response is not a PNG".to_string());
    }
    Ok(MapLayerImage { png, north, south, west, east })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layers_match_verified_wms_providers() {
        let dwd = layers(52.52, 13.405);
        assert!(dwd.iter().any(|l| l.id == "satellite"));
        assert!(dwd.iter().any(|l| l.id == "model-temp" && l.max_hours == 110));
        assert!(dwd.iter().any(|l| l.id == "model-wind" && l.max_hours == 110));
        assert!(dwd.iter().any(|l| l.id == "model-precip" && l.step_hours == 3 && l.max_hours == 110));

        let eccc = layers(43.65, -79.38);
        let east_sat = eccc.iter().find(|l| l.id == "satellite").expect("GOES-East satellite");
        assert_eq!(east_sat.layer, "GOES-East_1km_DayVis-NightIR");
        assert!(!east_sat.supports_time);
        assert!(eccc.iter().any(|l| l.id == "model-temp" && l.max_hours == 38));
        assert!(eccc.iter().any(|l| l.id == "model-wind" && l.max_hours == 38));
        assert!(eccc.iter().any(|l| l.id == "model-precip" && l.max_hours == 38));

        let jma = layers(35.68, 139.69);
        assert_eq!(jma, &[JMA_SATELLITE]);
        assert_eq!(jma[0].layer, "Himawari_AHI_Band13_Clean_Infrared");
        assert_eq!(jma[0].attribution, "JMA Himawari-9 / NASA GIBS");

        let west = layers(49.28, -123.12);
        let west_sat = west.iter().find(|l| l.id == "satellite").expect("GOES-West satellite");
        assert_eq!(west_sat.layer, "GOES-West_1km_DayVis-NightIR");
        assert!(!west_sat.supports_time);

        let sat_params = request(&ECCC_SATELLITE_EAST, "-9000000,5300000,-8700000,5600000", Some("2026-12-27T12:00:00Z"));
        let sat_get = |key: &str| sat_params.iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_str());
        assert_eq!(sat_get("crs"), Some("EPSG:3857"));
        assert_eq!(sat_get("layers"), Some("GOES-East_1km_DayVis-NightIR"));
        assert_eq!(sat_get("time"), None);

        let west_sat_params = request(&ECCC_SATELLITE_WEST, "-9000000,5300000,-8700000,5600000", None);
        let west_sat_get = |key: &str| west_sat_params.iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_str());
        assert_eq!(west_sat_get("crs"), Some("EPSG:3857"));
        assert_eq!(west_sat_get("layers"), Some("GOES-West_1km_DayVis-NightIR"));

        let himawari = request(
            &JMA_SATELLITE,
            "15400000,4100000,15700000,4400000",
            Some("2026-12-31T12:00:00Z"),
        );
        let get_h = |key: &str| himawari.iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_str());
        assert_eq!(get_h("crs"), Some("EPSG:3857"));
        assert_eq!(get_h("layers"), Some("Himawari_AHI_Band13_Clean_Infrared"));
        assert_eq!(get_h("time"), None);

        let nyc = layers(40.71, -74.0);
        assert_eq!(nyc.len(), 4);
        assert_eq!(nyc[0].layer, "goes_longwave_imagery");
        assert_eq!(nyc[1].layer, "ndfd.conus.t");
        assert_eq!(nyc[2].layer, "ndfd.conus.windspd.gridbarbs");
        assert_eq!(nyc[3].layer, "ndfd.conus.qpf");

        let anchorage = layers(61.22, -149.90);
        assert_eq!(anchorage.len(), 4);
        assert_eq!(anchorage[0].layer, "global_longwave_imagery_mosaic");
        assert_eq!(anchorage[1].layer, "ndfd.alaska.t");
        assert_eq!(anchorage[2].layer, "ndfd.alaska.windspd.gridbarbs");
        assert_eq!(anchorage[3].layer, "ndfd.alaska.qpf");

        let honolulu = layers(21.31, -157.86);
        assert_eq!(honolulu.len(), 4);
        assert_eq!(honolulu[0].layer, "goes_longwave_imagery");
        assert_eq!(honolulu[1].layer, "ndfd.hawaii.t");
        assert_eq!(honolulu[2].layer, "ndfd.hawaii.windspd.gridbarbs");
        assert_eq!(honolulu[3].layer, "ndfd.hawaii.qpf");

        let san_juan = layers(18.47, -66.11);
        assert_eq!(san_juan.len(), 4);
        assert_eq!(san_juan[0].layer, "goes_longwave_imagery");
        assert_eq!(san_juan[1].layer, "ndfd.puertori.t");
        assert_eq!(san_juan[2].layer, "ndfd.puertori.windspd.gridbarbs");
        assert_eq!(san_juan[3].layer, "ndfd.puertori.qpf");

        let guam = layers(13.44, 144.79);
        assert_eq!(guam.len(), 3);
        assert_eq!(guam[0].layer, "global_longwave_imagery_mosaic");
        assert_eq!(guam[1].layer, "ndfd.guam.t");
        assert_eq!(guam[2].layer, "ndfd.guam.windspd.gridbarbs");

        let at = layers(48.21, 16.37);
        assert_eq!(at.len(), 3);
        assert_eq!(at[0].layer, "t2m");
        assert_eq!(at[1].layer, "ff");
        assert_eq!(at[2].layer, "rr");
    }

    #[test]
    fn wms_request_uses_lat_lon_axis_order_and_optional_time() {
        let params = request(&SATELLITE, "51.1,11.2,53.8,15.6", Some("2026-12-27T12:00:00Z"));
        let get = |key: &str| params.iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_str());
        assert_eq!(get("version"), Some("1.3.0"));
        assert_eq!(get("request"), Some("GetMap"));
        assert_eq!(get("crs"), Some("EPSG:4326"));
        assert_eq!(get("bbox"), Some("51.1,11.2,53.8,15.6"));
        assert_eq!(get("format"), Some("image/png"));
        assert_eq!(get("layers"), Some(SATELLITE.layer));
        assert_eq!(get("time"), None, "static layer omits TIME");

        let timed = request(&DWD_TEMP, "51.1,11.2,53.8,15.6", Some("2026-12-27T12:00:00Z"));
        let get_t = |key: &str| timed.iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_str());
        assert_eq!(get_t("time"), Some("2026-12-27T12:00:00Z"));
        assert_eq!(get_t("styles"), Some("icon_reg025_fd_sl_t2m_wmc_isoarea"));

        let offset = request(&DWD_TEMP, "51.1,11.2,53.8,15.6", Some("2026-12-27T13:00:00+01:00"));
        assert_eq!(offset.iter().find(|(k, _)| *k == "time").map(|(_, v)| v.as_str()), Some("2026-12-27T12:00:00Z"));

        let wind = request(&DWD_WIND, "0,0,1,1", None);
        assert_eq!(wind.iter().find(|(k, _)| *k == "crs").map(|(_, v)| v.as_str()), Some("EPSG:3857"));
        let temp = request(&DWD_TEMP, "51.1,11.2,53.8,15.6", None);
        assert_eq!(temp.iter().find(|(k, _)| *k == "crs").map(|(_, v)| v.as_str()), Some("EPSG:4326"));
    }

    #[test]
    fn nws_layers_use_nowcoast_and_ndfd_requests() {
        let sat = request(&NWS_CONUS_LAYERS[0], "-9000000,5300000,-8700000,5600000", Some("2026-12-31T18:00:00Z"));
        let get_sat = |key: &str| sat.iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_str());
        assert_eq!(get_sat("crs"), Some("EPSG:3857"));
        assert_eq!(get_sat("layers"), Some("goes_longwave_imagery"));
        assert_eq!(get_sat("time"), None);
        assert_eq!(get_sat("vtit"), None);

        let alaska_sat = request(&NWS_ALASKA_LAYERS[0], "-9000000,5300000,-8700000,5600000", Some("2026-12-31T18:00:00Z"));
        let get_alaska_sat = |key: &str| alaska_sat.iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_str());
        assert_eq!(get_alaska_sat("crs"), Some("EPSG:3857"));
        assert_eq!(get_alaska_sat("layers"), Some("global_longwave_imagery_mosaic"));

        let temp = request(
            &NWS_CONUS_LAYERS[1],
            "40.0,-75.0,41.0,-74.0",
            Some("2026-12-31T13:00:00-05:00"),
        );
        let get_temp = |key: &str| temp.iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_str());
        assert_eq!(get_temp("crs"), Some("EPSG:3857"));
        assert_eq!(get_temp("layers"), Some("ndfd.conus.t"));
        assert_eq!(get_temp("vtit"), Some("2026-12-31T18:00"));
        assert_eq!(get_temp("time"), None);
        assert!(capabilities_request(&NWS_CONUS_LAYERS[1]).is_none());
    }

    #[test]
    fn ndfd_conus_temperature_timeline_switches_to_three_hour_steps() {
        let now = parse_ts("2026-12-31T10:15:00Z").unwrap().with_timezone(&Utc);
        let slots = unified_timeline(&[], &NWS_CONUS_LAYERS[1], 40.71, -74.0, now);
        let times: Vec<_> = slots.iter()
            .map(|s| parse_ts(&s.timestamp).unwrap().with_timezone(&Utc))
            .collect();
        let base = parse_ts("2026-12-31T10:00:00Z").unwrap().with_timezone(&Utc);
        assert_eq!(times.first().copied(), Some(base + Duration::hours(1)));
        assert_eq!(times[1] - times[0], Duration::hours(1));
        assert!(times.contains(&(base + Duration::hours(23))));
        assert!(!times.contains(&(base + Duration::hours(24))));
        assert!(times.contains(&(base + Duration::hours(26))));
        for pair in times.windows(2) {
            if pair[0] >= base + Duration::hours(24) {
                assert_eq!(pair[1] - pair[0], Duration::hours(3));
            }
        }
        let last = *times.last().unwrap();
        assert!(last <= base + Duration::hours(54));
        assert_eq!(last, base + Duration::hours(53));
    }

    #[test]
    fn unified_timeline_transitions_from_radar_to_model() {
        let now = parse_ts("2026-12-27T10:15:00Z").unwrap().with_timezone(&Utc);
        let radar = vec![
            "2026-12-27T09:00:00Z".to_string(),
            "2026-12-27T12:00:00Z".to_string(),
        ];
        let slots = unified_timeline(&radar, &DWD_PRECIP, 52.52, 13.405, now);
        assert_eq!(slots[0], TimelineSlot { timestamp: "2026-12-27T10:00:00+01:00".into(), is_model: false });
        assert_eq!(slots[1], TimelineSlot { timestamp: "2026-12-27T13:00:00+01:00".into(), is_model: false });
        assert!(slots[2].is_model);
        assert_eq!(slots[2].timestamp, "2026-12-27T16:00:00+01:00");
        assert_eq!(slots.last().unwrap().timestamp, "2027-01-01T01:00:00+01:00");

        // Just before a new run publishes (~10 h after 06Z), DWD T2M/UV10M
        // switch from 1 h to UTC-aligned 3 h steps by +78 h and stop at +120 h.
        let pre_publish = parse_ts("2026-12-27T15:00:00Z").unwrap().with_timezone(&Utc);
        let dwd_t2m = unified_timeline(&[], &DWD_TEMP, 52.52, 13.405, pre_publish);
        assert!(dwd_t2m.iter().any(|s| s.timestamp == "2026-12-30T11:00:00+01:00"));
        assert!(!dwd_t2m.iter().any(|s| s.timestamp == "2026-12-30T12:00:00+01:00"));
        assert!(dwd_t2m.iter().any(|s| s.timestamp == "2026-12-30T13:00:00+01:00"));
        assert!(!dwd_t2m.iter().any(|s| s.timestamp == "2026-12-30T14:00:00+01:00"));
        assert!(!dwd_t2m.iter().any(|s| s.timestamp == "2026-12-30T15:00:00+01:00"));
        assert!(dwd_t2m.iter().any(|s| s.timestamp == "2026-12-30T16:00:00+01:00"));
        assert!(!dwd_t2m.iter().any(|s| s.timestamp == "2027-01-01T10:00:00+01:00"));
        assert_eq!(dwd_t2m.last().unwrap().timestamp, "2027-01-01T04:00:00+01:00");
        for slot in &dwd_t2m {
            let ts = parse_ts(&slot.timestamp).unwrap().with_timezone(&Utc);
            if ts >= parse_ts("2026-12-30T12:00:00Z").unwrap().with_timezone(&Utc) {
                assert_eq!(ts.hour() % 3, 0, "expected 3 h step at {}", slot.timestamp);
            }
        }

        // Exact 10 h lag boundary stays inside the 06Z run's +78 h/+120 h limits.
        let ten_h_lag = parse_ts("2026-12-27T16:00:00Z").unwrap().with_timezone(&Utc);
        let dwd_boundary = unified_timeline(&[], &DWD_TEMP, 52.52, 13.405, ten_h_lag);
        assert!(dwd_boundary.iter().any(|s| s.timestamp == "2026-12-30T12:00:00+01:00"));
        assert!(dwd_boundary.iter().any(|s| s.timestamp == "2026-12-30T13:00:00+01:00"));
        assert!(!dwd_boundary.iter().any(|s| s.timestamp == "2026-12-30T14:00:00+01:00"));
        assert_eq!(dwd_boundary.last().unwrap().timestamp, "2027-01-01T07:00:00+01:00");

        // ECCC HRDPS stops before +48 h of the 06Z run during publish lag.
        let eccc = unified_timeline(&[], &ECCC_TEMP, 43.65, -79.38, pre_publish);
        assert!(!eccc.iter().any(|s| s.timestamp == "2026-12-29T02:00:00-05:00"));
        assert_eq!(eccc.last().unwrap().timestamp, "2026-12-29T00:00:00-05:00");
        assert_eq!(
            unified_timeline(&[], &ECCC_TEMP, 43.65, -79.38, ten_h_lag)
                .last().unwrap().timestamp,
            "2026-12-29T01:00:00-05:00",
        );

        // Static satellite layer does not append model slots.
        let static_slots = unified_timeline(&radar, &SATELLITE, 52.52, 13.405, now);
        assert_eq!(static_slots.len(), 2);
    }

    #[test]
    fn unified_timeline_sorts_dedupes_and_keeps_radar_before_model() {
        let now = parse_ts("2026-12-27T10:15:00Z").unwrap().with_timezone(&Utc);
        let radar = vec![
            "2026-12-27T12:00:00Z".to_string(),
            "2026-12-27T10:00:00+01:00".to_string(), // 09:00Z, same epoch as next
            "2026-12-27T09:00:00Z".to_string(),
            "".to_string(),
            "not a timestamp".to_string(),
            "2026-12-27T11:00:00Z".to_string(),
        ];
        let slots = unified_timeline(&radar, &DWD_TEMP, 52.52, 13.405, now);
        let radar_slots: Vec<_> = slots.iter().filter(|s| !s.is_model).collect();
        assert_eq!(radar_slots.len(), 3, "duplicate and invalid radar timestamps dropped");
        let epochs: Vec<_> = slots
            .iter()
            .map(|s| parse_ts(&s.timestamp).unwrap().timestamp())
            .collect();
        assert!(epochs.windows(2).all(|w| w[0] < w[1]), "strictly increasing: {slots:?}");
        let first_model = first_model_index(&slots).expect("model slots present");
        assert!(slots[..first_model].iter().all(|s| !s.is_model));
        assert!(slots[first_model..].iter().all(|s| s.is_model));
        assert_eq!(slots[first_model].timestamp, "2026-12-27T14:00:00+01:00");

        // Stale radar timestamps never create model slots in the past.
        let stale = vec!["2026-12-27T07:00:00Z".to_string()];
        let future = unified_timeline(&stale, &DWD_TEMP, 52.52, 13.405, now);
        assert_eq!(future.iter().find(|s| s.is_model).unwrap().timestamp, "2026-12-27T12:00:00+01:00");
        let only_radar = unified_timeline(&stale, &SATELLITE, 52.52, 13.405, now);
        assert_eq!(only_radar.len(), 1);
    }

    #[test]
    fn unified_timeline_keeps_radar_timezone_offset_for_model_slots() {
        let now = parse_ts("2026-12-27T10:15:00Z").unwrap().with_timezone(&Utc);
        let radar = vec!["2026-12-27T12:00:00+01:00".to_string()];
        let slots = unified_timeline(&radar, &DWD_TEMP, 52.52, 13.405, now);
        assert_eq!(slots[0].timestamp, "2026-12-27T12:00:00+01:00");
        let first_model = &slots[first_model_index(&slots).unwrap()];
        assert_eq!(first_model.timestamp, "2026-12-27T13:00:00+01:00");
        let ts = parse_ts(&first_model.timestamp).unwrap();
        assert_eq!(ts.hour(), 13, "model clock uses the place's local time");
    }

    #[test]
    fn unified_timeline_uses_place_offset_without_radar_and_across_dst() {
        let now = parse_ts("2026-12-27T10:15:00Z").unwrap().with_timezone(&Utc);
        let berlin = unified_timeline(&[], &DWD_TEMP, 52.52, 13.405, now);
        assert!(berlin.iter().all(|s| s.timestamp.ends_with("+01:00")), "{berlin:?}");
        assert_eq!(berlin[0].timestamp, "2026-12-27T12:00:00+01:00");

        let toronto = unified_timeline(&[], &ECCC_TEMP, 43.65, -79.38, now);
        assert!(toronto.iter().all(|s| s.timestamp.ends_with("-05:00")), "{toronto:?}");
        assert_eq!(toronto[0].timestamp, "2026-12-27T06:00:00-05:00");

        let dst_now = parse_ts("2026-03-28T10:15:00Z").unwrap().with_timezone(&Utc);
        let dst = unified_timeline(&[], &DWD_TEMP, 52.52, 13.405, dst_now);
        assert!(dst.iter().any(|s| s.timestamp == "2026-03-28T13:00:00+01:00"), "{dst:?}");
        assert!(dst.iter().any(|s| s.timestamp == "2026-03-29T14:00:00+02:00"), "{dst:?}");
    }

    #[test]
    fn unified_timeline_normalizes_radar_frames_to_the_place_offset() {
        let now = parse_ts("2026-12-27T10:15:00Z").unwrap().with_timezone(&Utc);
        let radar = vec!["2026-12-27T12:00:00+00:00".to_string()];
        let slots = unified_timeline(&radar, &DWD_TEMP, 52.52, 13.405, now);
        assert_eq!(slots[0].timestamp, "2026-12-27T13:00:00+01:00");
        assert!(slots[1..].iter().all(|s| s.timestamp.ends_with("+01:00")), "{slots:?}");
        assert!(slots.iter().all(|s| parse_ts(&s.timestamp)
            .is_some_and(|ts| ts.with_timezone(&Utc) >= parse_ts("2026-12-27T12:00:00Z")
                .unwrap().with_timezone(&Utc))));
    }

    #[test]
    fn timeline_instant_helpers_handle_offsets_and_unparseable_strings() {
        assert!(same_instant("2026-12-27T12:00:00Z", "2026-12-27T13:00:00+01:00"));
        assert!(same_instant("2026-01-01T00:00:00+14:00", "2025-12-31T10:00:00Z"));
        assert!(!same_instant("2026-12-27T12:00:00Z", "2026-12-27T12:00:01Z"));
        assert!(same_instant("not-a-time", "not-a-time"));
        assert!(!same_instant("not-a-time", "other"));

        let slots = vec![
            TimelineSlot { timestamp: "2026-12-27T10:00:00Z".into(), is_model: false },
            TimelineSlot { timestamp: "2026-12-27T12:00:00+01:00".into(), is_model: true },
            TimelineSlot { timestamp: "2026-12-27T12:00:00Z".into(), is_model: true },
        ];
        assert_eq!(timeline_slot_index(&slots, "2026-12-27T11:00:00Z"), Some(1));
        assert_eq!(timeline_slot_index(&slots, "2026-12-27T12:00:00Z"), Some(2));
        assert_eq!(timeline_slot_index(&slots, "not-a-time"), None);

        let raw = vec![TimelineSlot { timestamp: "not-a-time".into(), is_model: false }];
        assert_eq!(timeline_slot_index(&raw, "not-a-time"), Some(0));
    }

    #[test]
    fn now_frame_index_picks_closest_with_ties_and_fallback() {
        let at = |value: &str| parse_ts(value).unwrap().with_timezone(&Utc);
        assert_eq!(now_frame_index(&[], at("2026-01-01T14:00:00Z")), None);
        let frames = vec![
            "2026-01-01T14:00:00Z".to_string(),
            "2026-01-01T15:05:00+01:00".to_string(), // 14:05Z
        ];
        assert_eq!(now_frame_index(&frames, at("2026-01-01T14:04:00Z")), Some(1));
        // A tie keeps the earlier frame.
        assert_eq!(now_frame_index(&frames, at("2026-01-01T14:02:30Z")), Some(0));
        let garbage = vec!["not a timestamp".to_string()];
        assert_eq!(now_frame_index(&garbage, at("2026-01-01T14:04:00Z")), Some(0));
    }

    #[test]
    fn merge_timeline_slots_sorts_dedupes_and_drops_stale_model_slots() {
        let radar = vec![
            "2026-01-01T12:00:00Z".to_string(),
            "2026-01-01T11:00:00Z".to_string(),
        ];
        let model = vec![
            TimelineSlot { timestamp: "2026-01-01T11:30:00Z".into(), is_model: true },
            TimelineSlot { timestamp: "2026-01-01T12:00:00Z".into(), is_model: true },
            TimelineSlot { timestamp: "2026-01-01T13:00:00Z".into(), is_model: true },
            TimelineSlot { timestamp: "2026-01-01T13:00:00+00:00".into(), is_model: true },
            TimelineSlot { timestamp: "2026-01-01T14:00:00Z".into(), is_model: false },
        ];
        let slots = merge_timeline_slots(&radar, &model);
        let got: Vec<_> = slots
            .iter()
            .map(|slot| (slot.timestamp.as_str(), slot.is_model))
            .collect();
        assert_eq!(
            got,
            vec![
                ("2026-01-01T11:00:00Z", false),
                ("2026-01-01T12:00:00Z", false),
                ("2026-01-01T13:00:00+00:00", true),
            ],
        );

        // Same instant with different offsets collapses; the raw string tie
        // break matches the old frontend sort order.
        let duplicates = vec![
            "2026-01-01T12:00:00Z".to_string(),
            "2026-01-01T13:00:00+01:00".to_string(),
        ];
        let deduped = merge_timeline_slots(&duplicates, &[]);
        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped[0].timestamp, "2026-01-01T12:00:00Z");

        // Without parseable radar timestamps, model slots survive; stale or
        // unparseable model slots are dropped once a parseable radar frame exists.
        let models = vec![
            TimelineSlot { timestamp: "not-a-time".into(), is_model: true },
            TimelineSlot { timestamp: "not-a-time".into(), is_model: true },
            TimelineSlot { timestamp: "2026-01-01T12:00:00Z".into(), is_model: true },
        ];
        let merged = merge_timeline_slots(&[], &models);
        let got: Vec<_> = merged
            .iter()
            .map(|slot| (slot.timestamp.as_str(), slot.is_model))
            .collect();
        assert_eq!(
            got,
            vec![("not-a-time", true), ("2026-01-01T12:00:00Z", true)],
        );
        let with_radar = merge_timeline_slots(
            &["2026-01-01T12:00:00Z".to_string()],
            &[
                TimelineSlot { timestamp: "not-a-time".into(), is_model: true },
                TimelineSlot { timestamp: "2026-01-01T13:00:00Z".into(), is_model: true },
            ],
        );
        assert_eq!(with_radar.len(), 2);
        assert_eq!(with_radar[1].timestamp, "2026-01-01T13:00:00Z");
    }

    #[test]
    fn resolve_timeline_index_matches_selected_and_prefers_segment() {
        let at = |value: &str| parse_ts(value).unwrap().with_timezone(&Utc);
        let slots = vec![
            TimelineSlot { timestamp: "2026-01-01T11:00:00Z".into(), is_model: false },
            TimelineSlot { timestamp: "2026-01-01T12:00:00Z".into(), is_model: false },
            TimelineSlot { timestamp: "2026-01-01T13:00:00Z".into(), is_model: true },
            TimelineSlot { timestamp: "2026-01-01T14:00:00Z".into(), is_model: true },
        ];
        let now = at("2026-01-01T12:05:00Z");
        assert_eq!(resolve_timeline_index(&[], None, false, None, now), None);
        assert_eq!(resolve_timeline_index(&slots, None, false, None, now), Some(1));
        assert_eq!(resolve_timeline_index(&slots, None, true, None, now), Some(2));
        // No model slot: jump falls through to the normal selection.
        assert_eq!(resolve_timeline_index(&slots[..2], None, true, None, now), Some(1));
        assert_eq!(
            resolve_timeline_index(&slots, Some("2026-01-01T14:00:00Z"), false, Some(true), now),
            Some(3),
        );
        assert_eq!(
            resolve_timeline_index(&slots, Some("2026-01-01T10:00:00Z"), false, Some(false), now),
            Some(0),
        );
        assert_eq!(
            resolve_timeline_index(&slots, Some("2026-01-01T10:00:00Z"), false, Some(true), now),
            Some(2),
        );
        // Same instant with an offset still matches exactly.
        assert_eq!(
            resolve_timeline_index(&slots, Some("2026-01-01T13:00:00+01:00"), false, None, now),
            Some(1),
        );
        // Equal distance across radar/model keeps the earlier candidate.
        assert_eq!(
            resolve_timeline_index(&slots, Some("2026-01-01T12:30:00Z"), false, None, now),
            Some(1),
        );
        assert_eq!(
            resolve_timeline_index(&slots, Some("2026-01-01T12:30:00Z"), false, Some(true), now),
            Some(2),
        );

        let raw_slots = vec![
            TimelineSlot { timestamp: "raw-b".into(), is_model: false },
            TimelineSlot { timestamp: "raw-a".into(), is_model: true },
        ];
        assert_eq!(
            resolve_timeline_index(&raw_slots, Some("raw-a"), false, None, now),
            Some(1),
        );
        assert_eq!(
            resolve_timeline_index(&raw_slots, Some("missing"), false, None, now),
            Some(0),
        );

        // A matched prefer_model segment with no parseable timestamps falls
        // back to now instead of switching segments.
        let unparseable_model = vec![
            TimelineSlot { timestamp: "2026-01-01T10:00:00Z".into(), is_model: false },
            TimelineSlot { timestamp: "2026-01-01T12:00:00Z".into(), is_model: false },
            TimelineSlot { timestamp: "bad".into(), is_model: true },
        ];
        assert_eq!(
            resolve_timeline_index(
                &unparseable_model,
                Some("2026-01-01T13:00:00Z"),
                false,
                Some(true),
                at("2026-01-01T10:00:00Z"),
            ),
            Some(0),
        );
    }

    #[test]
    fn map_layer_legends_match_verified_wms_styles() {
        fn valid_hex(color: &str) -> bool {
            color.len() == 7
                && color.starts_with('#')
                && color[1..].chars().all(|c| c.is_ascii_hexdigit())
        }
        let all = [
            SATELLITE, DWD_TEMP, DWD_WIND, DWD_PRECIP,
            ECCC_SATELLITE_EAST, ECCC_SATELLITE_WEST, ECCC_TEMP, ECCC_WIND, ECCC_PRECIP,
            NWS_SATELLITE_GOES, NWS_SATELLITE_GLOBAL,
            NWS_CONUS_LAYERS[1], NWS_CONUS_LAYERS[2], NWS_CONUS_LAYERS[3],
            NWS_ALASKA_LAYERS[1], NWS_HAWAII_LAYERS[1],
            NWS_PUERTO_RICO_LAYERS[1], NWS_GUAM_LAYERS[1],
            JMA_SATELLITE,
            GEOSPHERE_TEMP, GEOSPHERE_WIND, GEOSPHERE_PRECIP,
        ];
        for layer in all {
            assert!(!layer.title_key.is_empty());
            assert!(!layer.legend.unit.is_empty() || layer.kind == MapLayerKind::Satellite);
            assert!(!layer.legend.period_key.is_empty());
            assert!(!layer.legend.description_key.is_empty());
            for stop in layer.legend.stops {
                assert!(valid_hex(stop.color_hex), "{}: bad color {}", layer.id, stop.color_hex);
            }
            match layer.legend.style {
                MapLayerLegendStyle::ColorScale | MapLayerLegendStyle::WindArrows => {
                    assert!(!layer.legend.stops.is_empty(), "{} needs stops", layer.title_key);
                    let labeled = layer.legend.stops.iter().filter(|s| !s.label.is_empty()).count();
                    assert!(labeled >= 4, "{} needs readable tick labels", layer.title_key);
                }
                MapLayerLegendStyle::WindBarbs | MapLayerLegendStyle::Qualitative => {
                    assert!(layer.legend.stops.is_empty());
                }
            }
            assert!(layer.legend.style != MapLayerLegendStyle::Qualitative || layer.kind == MapLayerKind::Satellite);
        }
        assert_eq!(DWD_TEMP.legend.unit, "°C");
        assert_eq!(DWD_WIND.legend.style, MapLayerLegendStyle::WindBarbs);
        assert_eq!(DWD_PRECIP.legend.unit, "mm / 3 h");
        assert_eq!(ECCC_WIND.legend.style, MapLayerLegendStyle::WindArrows);
        assert_eq!(ECCC_PRECIP.legend.unit, "mm");
        assert_eq!(SATELLITE.legend.style, MapLayerLegendStyle::Qualitative);
        assert_eq!(JMA_SATELLITE.legend.unit, "°C");
        assert_eq!(JMA_SATELLITE.legend.style, MapLayerLegendStyle::ColorScale);
        for (layer, first, last) in [
            (&NWS_CONUS_LAYERS[1], "-20", "40"),
            (&NWS_HAWAII_LAYERS[1], "-20", "40"),
            (&NWS_ALASKA_LAYERS[1], "-25", "25"),
            (&NWS_PUERTO_RICO_LAYERS[1], "10", "38"),
            (&NWS_GUAM_LAYERS[1], "10", "38"),
        ] {
            assert_eq!(layer.legend.stops.first().unwrap().label, first);
            assert_eq!(layer.legend.stops.last().unwrap().label, last);
        }
        assert_eq!(legend_label("0.1–2.0", true), "0,1–2,0");
        assert_eq!(legend_label("0.1–2.0", false), "0.1–2.0");
    }

    #[test]
    fn model_fetch_radius_is_capped_but_static_layers_keep_radar_coverage() {
        assert_eq!(effective_radius_m(&DWD_TEMP, 500_000.0), 110_000.0);
        assert_eq!(effective_radius_m(&DWD_TEMP, 150_000.0), 110_000.0);
        assert_eq!(effective_radius_m(&DWD_TEMP, 100_000.0), 100_000.0);
        assert_eq!(effective_radius_m(&SATELLITE, 500_000.0), 500_000.0);
        assert_eq!(effective_radius_m(&SATELLITE, 150_000.0), 150_000.0);
        assert_eq!(effective_radius_m(&GEOSPHERE_TEMP, 500_000.0), 45_000.0);
        assert_eq!(effective_radius_m(&GEOSPHERE_TEMP, 30_000.0), 30_000.0);
        assert_eq!(effective_radius_m(&GEOSPHERE_TEMP, 1_000.0), 5_000.0);
    }

    #[test]
    fn geosphere_inca_layers_capabilities_and_bbox_clamping() {
        let at = layers(48.21, 16.37);
        assert_eq!(at.len(), 3);
        let temp = at.iter().find(|l| l.id == "model-temp").unwrap();
        assert_eq!(temp.title_key, "Temperature (INCA)");
        assert_eq!(temp.attribution, "GeoSphere Austria (CC BY 4.0)");
        assert_eq!(temp.layer, "t2m");
        assert_eq!(temp.style, "inca-temp");
        assert_eq!(temp.legend.unit, "°C");
        assert_eq!(temp.legend.period_key, "2 m air temperature");
        assert_eq!(temp.legend.description_key, "Forecast air temperature at 2 m above ground");
        let wind = at.iter().find(|l| l.id == "model-wind").unwrap();
        assert_eq!(wind.title_key, "Wind (INCA)");
        assert_eq!(wind.layer, "ff");
        assert_eq!(wind.style, "inca-wind");
        assert_eq!(wind.legend.unit, "km/h");
        assert_eq!(wind.legend.period_key, "10 m wind");
        assert_eq!(wind.legend.description_key, "Forecast 10 m wind speed");
        let precip = at.iter().find(|l| l.id == "model-precip").unwrap();
        assert_eq!(precip.title_key, "Precipitation (INCA)");
        assert_eq!(precip.layer, "rr");
        assert_eq!(precip.style, "inca-precip");
        assert_eq!(precip.legend.unit, "mm / 15 min");
        assert_eq!(precip.legend.period_key, "15-minute precipitation total");
        assert_eq!(
            precip.legend.description_key,
            "Forecast total precipitation over the preceding 15 minutes"
        );
        for layer in at {
            assert_eq!(layer.endpoint, GEOSPHERE_INCA_BASE);
            assert!(layer.supports_time && layer.step_hours == 1 && layer.max_hours == 3);
            assert_eq!(capabilities_cache_name(layer), "nowcast");
        }
        let (url, params) = capabilities_request(&GEOSPHERE_TEMP).unwrap();
        assert_eq!(url, format!("{GEOSPHERE_INCA_BASE}/metadata"));
        assert!(params.is_empty());

        let meta = r#"{"last_forecast_reftime":"2027-01-02T17:30+00:00","forecast_length":13}"#;
        let caps = parse_geosphere_inca_capabilities(meta).expect("metadata");
        assert_eq!(caps.times.len(), 13);
        let start = parse_ts("2027-01-02T17:30:00Z").unwrap().with_timezone(&Utc);
        assert_eq!(caps.reference_time, Some(start));
        assert_eq!(caps.times[0], start);
        assert_eq!(caps.times[1] - caps.times[0], Duration::minutes(15));
        assert_eq!(*caps.times.last().unwrap(), start + Duration::minutes(180));
        let default_caps = parse_geosphere_inca_capabilities(
            r#"{"last_forecast_reftime":"2027-01-02T17:30+00:00"}"#,
        )
        .unwrap();
        assert_eq!(default_caps.times.len(), 13);
        assert!(parse_geosphere_inca_capabilities("{}").is_none());

        // Eastern Burgenland border: east is clamped to the dataset bound.
        let (south, west, north, east) = geosphere_inca_bbox(47.9, 17.5, 45_000.0).unwrap();
        assert!((east - GEOSPHERE_INCA_LON_MAX).abs() < 1e-9, "east={east}");
        assert!(west < east && south < north);
        assert!((south..=north).contains(&47.9));
        assert!(geosphere_inca_bbox(47.9, 25.0, 10_000.0).is_err());
    }

    #[test]
    fn geosphere_inca_geojson_rasterizes_colors_holes_and_rejects_empty() {
        let (south, west, north, east) = (48.0, 16.0, 48.2, 16.15);
        let (grid_nx, grid_ny) = inca_grid_dims(south, west, north, east);
        let cell_center = |x: u32, y: u32| {
            let lon = west + (x as f64 + 0.5) / grid_nx as f64 * (east - west);
            let lat = north - (y as f64 + 0.5) / grid_ny as f64 * (north - south);
            (lon, lat)
        };
        let feature = |param: &str, x: u32, y: u32, value: f64| {
            let (lon, lat) = cell_center(x, y);
            let mut parameters = serde_json::Map::new();
            parameters.insert(param.to_string(), serde_json::json!({"data": [value]}));
            serde_json::json!({
                "type": "Feature",
                "geometry": {"type": "Point", "coordinates": [lon, lat]},
                "properties": {"parameters": parameters}
            })
        };
        let grid_body = |features: Vec<serde_json::Value>| {
            serde_json::json!({
                "timestamps": ["2027-01-02T17:30+00:00"],
                "features": features
            })
            .to_string()
        };
        let pixel = |rgba: &[u8], width: u32, x: u32, y: u32| -> [u8; 4] {
            let idx = ((y * width + x) * 4) as usize;
            [rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3]]
        };
        let render = |body: &str, param: &str, kind: MapLayerKind| {
            let points = parse_geosphere_inca_grid(body, param).unwrap();
            let (w, h, rgba) = rasterize_geosphere_inca(
                &points, south, west, north, east, kind,
            );
            let png = crate::radar::encode_png_rgba(w, h, &rgba).unwrap();
            crate::radar::decode_png_rgba(&png).unwrap()
        };

        // Temperature: 20 °C and clamped -30 °C colors.
        let temp_body = grid_body(vec![
            feature("t2m", 2, 3, 20.0),
            feature("t2m", 4, 6, -30.0),
        ]);
        let (tw, th, temp_rgba) = render(&temp_body, "t2m", MapLayerKind::Temperature);
        assert_eq!((tw, th), (grid_nx, grid_ny));
        assert_eq!(pixel(&temp_rgba, tw, 2, 3), [0xF9, 0x73, 0x16, 185]);
        assert_eq!(pixel(&temp_rgba, tw, 4, 6), [0x4B, 0x00, 0x82, 185]);

        // Wind: 50 m/s converts to 180 km/h (top of the km/h ramp).
        let wind_body = grid_body(vec![
            feature("ff", 1, 1, 50.0),
            feature("ff", 2, 2, 0.0),
        ]);
        let (ww, _, wind_rgba) = render(&wind_body, "ff", MapLayerKind::Wind);
        assert_eq!(pixel(&wind_rgba, ww, 1, 1), [0x4C, 0x05, 0x19, 185]);
        assert_eq!(pixel(&wind_rgba, ww, 2, 2), [0xE0, 0xF2, 0xFE, 185]);

        // Precipitation: rr < 0.05 transparent, wet pixels on the rain ramp.
        let precip_body = grid_body(vec![
            feature("rr", 1, 1, 0.01),
            feature("rr", 2, 1, 0.049),
            feature("rr", 3, 1, 0.05),
            feature("rr", 4, 1, 1.0),
            feature("rr", 5, 1, 10.0),
        ]);
        let (pw, _, precip_rgba) = render(&precip_body, "rr", MapLayerKind::Precipitation);
        assert_eq!(pixel(&precip_rgba, pw, 1, 1), [0, 0, 0, 0]);
        assert_eq!(pixel(&precip_rgba, pw, 2, 1), [0, 0, 0, 0]);
        assert_eq!(pixel(&precip_rgba, pw, 3, 1), [0xA7, 0xF3, 0xD0, 200]);
        assert_eq!(pixel(&precip_rgba, pw, 4, 1), [0xFD, 0xE0, 0x47, 200]);
        assert_eq!(pixel(&precip_rgba, pw, 5, 1), [0xEF, 0x44, 0x44, 200]);

        // Hole filling: an empty cell surrounded by four filled cells is averaged.
        let hole_body = grid_body(vec![
            feature("t2m", 5, 4, 20.0),
            feature("t2m", 4, 5, 20.0),
            feature("t2m", 6, 5, 20.0),
            feature("t2m", 5, 6, 20.0),
        ]);
        let (hw, _, hole_rgba) = render(&hole_body, "t2m", MapLayerKind::Temperature);
        assert_eq!(pixel(&hole_rgba, hw, 5, 5), [0xF9, 0x73, 0x16, 185]);
        assert_eq!(pixel(&hole_rgba, hw, 1, 1), [0, 0, 0, 0]);

        let empty = parse_geosphere_inca_grid(r#"{"timestamps":[],"features":[]}"#, "t2m")
            .unwrap_err();
        assert!(empty.contains("timestamp"), "{empty}");
        let no_values = parse_geosphere_inca_grid(
            r#"{"timestamps":["2027-01-02T17:30+00:00"],"features":[]}"#,
            "t2m",
        )
        .unwrap_err();
        assert!(no_values.contains("finite"), "{no_values}");
    }

    #[test]
    fn satellite_fixture_decodes_as_an_overlay() {
        let png = include_bytes!("../../../tests/fixtures/dwd_satellite.png");
        let image = crate::radar::overlay_from_png(png, 53.8, 51.1, 11.2, 15.6, false)
            .expect("fixture decodes");
        assert_eq!(image.width, 96);
        assert_eq!(image.height, 96);
        assert_eq!(image.north, 53.8);
        assert_eq!(image.rgba[3], 255, "satellite keeps its opaque alpha");
    }

    fn dwd_icon_xml(layer: &str, time_content: &str, reference_time: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<WMS_Capabilities version="1.3.0">
  <Capability><Layer><Name>root</Name>
    <Layer>
      <Name>{layer}</Name>
      <Dimension name="time" default="current" units="ISO8601">{time_content}</Dimension>
      <Dimension name="REFERENCE_TIME" default="{reference_time}" units="ISO8601">{reference_time}</Dimension>
    </Layer>
  </Layer></Capability>
</WMS_Capabilities>"#
        )
    }

    #[test]
    fn dwd_capabilities_limit_runs_and_coarsen_after_78_hours() {
        let now_18z = parse_ts("2026-12-29T17:00:00Z").unwrap().with_timezone(&Utc);
        let xml_18z = dwd_icon_xml(
            "Icon_reg025_fd_sl_T2M",
            "2026-12-29T18:00:00.000Z/2027-01-06T00:00:00.000Z/PT1H",
            "2026-12-29T18:00:00.000Z",
        );
        let caps = parse_layer_time_capabilities(&xml_18z, "Icon_reg025_fd_sl_T2M").unwrap();
        assert_eq!(
            caps.reference_time,
            Some(parse_ts("2026-12-29T18:00:00Z").unwrap().with_timezone(&Utc))
        );
        assert!(!caps.times.is_empty());
        let slots = unified_timeline_with_capabilities(
            &[], &DWD_TEMP, 52.52, 13.405, now_18z, Some(&caps),
        );
        assert_eq!(slots[0].timestamp, "2026-12-29T19:00:00+01:00");
        assert_eq!(slots.last().unwrap().timestamp, "2027-01-03T19:00:00+01:00");
        assert!(!slots.iter().any(|s| s.timestamp == "2027-01-03T20:00:00+01:00"));
        // 18Z run stops at +120 h and uses 3 h steps after +78 h.
        assert!(slots.iter().any(|s| s.timestamp == "2027-01-02T01:00:00+01:00"));
        assert!(!slots.iter().any(|s| s.timestamp == "2027-01-02T02:00:00+01:00"));
        assert!(slots.iter().any(|s| s.timestamp == "2027-01-02T04:00:00+01:00"));

        let now_12z = parse_ts("2026-12-29T11:00:00Z").unwrap().with_timezone(&Utc);
        let xml_12z = dwd_icon_xml(
            "Icon_reg025_fd_sl_T2M",
            "2026-12-29T12:00:00.000Z/2027-01-06T00:00:00.000Z/PT1H",
            "2026-12-29T12:00:00.000Z",
        );
        let caps_12z = parse_layer_time_capabilities(&xml_12z, "Icon_reg025_fd_sl_T2M").unwrap();
        let slots_12z = unified_timeline_with_capabilities(
            &[], &DWD_TEMP, 52.52, 13.405, now_12z, Some(&caps_12z),
        );
        assert_eq!(slots_12z.last().unwrap().timestamp, "2027-01-06T01:00:00+01:00");
        assert!(!slots_12z.iter().any(|s| s.timestamp == "2027-01-06T02:00:00+01:00"));
        assert!(slots_12z.iter().any(|s| s.timestamp == "2027-01-01T19:00:00+01:00"));
        assert!(!slots_12z.iter().any(|s| s.timestamp == "2027-01-01T20:00:00+01:00"));
        assert!(slots_12z.iter().any(|s| s.timestamp == "2027-01-01T22:00:00+01:00"));

        // 3-hour DWD precipitation layer keeps its PT3H interval.
        let xml_precip = dwd_icon_xml(
            "Icon_reg025_fd_sl_TOTPREC03H",
            "2026-12-29T12:00:00.000Z/2026-12-30T12:00:00.000Z/PT3H",
            "2026-12-29T12:00:00.000Z",
        );
        let precip = parse_layer_time_capabilities(&xml_precip, "Icon_reg025_fd_sl_TOTPREC03H")
            .unwrap();
        assert_eq!(precip.times.len(), 9);
        assert_eq!(
            (precip.times[1] - precip.times[0]).num_hours(),
            3,
            "PT3H interval steps by three hours"
        );
    }

    #[test]
    fn eccc_capabilities_stop_at_the_published_end() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<WMS_Capabilities version="1.3.0">
  <Capability><Layer><Name>root</Name>
    <Layer>
      <Name>HRDPS.CONTINENTAL_TT</Name>
      <Dimension name="time" units="ISO8601" default="2026-12-29T18:00:00Z" nearestValue="0">2026-12-29T18:00:00Z/2026-12-30T12:00:00Z/PT1H</Dimension>
      <Dimension name="reference_time" units="ISO8601" default="2026-12-29T18:00:00Z">2026-12-29T18:00:00Z</Dimension>
    </Layer>
  </Layer></Capability>
</WMS_Capabilities>"#;
        let caps = parse_layer_time_capabilities(xml, "HRDPS.CONTINENTAL_TT").unwrap();
        assert_eq!(caps.times.len(), 19);
        assert_eq!(
            caps.reference_time,
            Some(parse_ts("2026-12-29T18:00:00Z").unwrap().with_timezone(&Utc))
        );
        let now = parse_ts("2026-12-29T17:00:00Z").unwrap().with_timezone(&Utc);
        let slots = unified_timeline_with_capabilities(
            &[], &ECCC_TEMP, 43.65, -79.38, now, Some(&caps),
        );
        assert_eq!(slots[0].timestamp, "2026-12-29T13:00:00-05:00");
        assert_eq!(slots.last().unwrap().timestamp, "2026-12-30T07:00:00-05:00");
        assert!(!slots.iter().any(|s| s.timestamp == "2026-12-30T08:00:00-05:00"));
    }

    #[test]
    fn self_closing_dimension_before_time_is_skipped() {
        let xml = r#"<WMS_Capabilities><Layer><Name>Root</Name>
            <Layer><Name>SelfClose</Name>
              <Dimension name="elevation" units="m"/>
              <Dimension name="time" units="ISO8601">2026-12-27T12:00:00Z, 2026-12-27T13:00:00Z</Dimension>
            </Layer>
        </Layer></WMS_Capabilities>"#;
        let caps = parse_layer_time_capabilities(xml, "SelfClose").unwrap();
        assert_eq!(
            caps.times,
            vec![
                parse_ts("2026-12-27T12:00:00Z").unwrap().with_timezone(&Utc),
                parse_ts("2026-12-27T13:00:00Z").unwrap().with_timezone(&Utc),
            ]
        );
    }

    #[test]
    fn late_failed_capabilities_do_not_overwrite_fresh_success() {
        let key = capabilities_cache_key("test://late-failure", "LateFailure");
        let fresh = LayerTimeCapabilities {
            times: vec![parse_ts("2026-12-27T12:00:00Z").unwrap().with_timezone(&Utc)],
            reference_time: None,
        };
        let started = StdInstant::now();
        assert_eq!(
            store_capabilities_result(key.clone(), Some(fresh.clone()), started),
            Some(fresh.clone())
        );
        let earlier = started - StdDuration::from_secs(1);
        assert_eq!(
            store_capabilities_result(key.clone(), None, earlier),
            Some(fresh.clone()),
            "late failed request returns the newer cached success"
        );
        let cache = capabilities_cache().lock().unwrap();
        assert_eq!(cache.get(&key).and_then(|entry| entry.caps.clone()), Some(fresh));
    }

    #[test]
    fn capabilities_parse_lists_mixed_intervals_and_reject_malformed_input() {
        let xml = r#"<WMS_Capabilities><Layer><Name>Root</Name>
            <Layer><Name>wms:Combo</Name>
              <Dimension units="ISO8601" name='time'>2026-12-27T12:00:00Z, 2026-12-27T13:00:00Z/2026-12-27T15:00:00Z/PT1H</Dimension>
            </Layer>
        </Layer></WMS_Capabilities>"#;
        let caps = parse_layer_time_capabilities(xml, "Combo").unwrap();
        let expected: Vec<DateTime<Utc>> = [
            "2026-12-27T12:00:00Z",
            "2026-12-27T13:00:00Z",
            "2026-12-27T14:00:00Z",
            "2026-12-27T15:00:00Z",
        ]
        .iter()
        .map(|ts| parse_ts(ts).unwrap().with_timezone(&Utc))
        .collect();
        assert_eq!(caps.times, expected);
        assert_eq!(caps.reference_time, None);

        // Malformed, missing-layer, empty and zero-period inputs yield None.
        assert!(parse_layer_time_capabilities("", "Combo").is_none());
        assert!(parse_layer_time_capabilities(xml, "Missing").is_none());
        for content in [
            "",
            "not a timestamp",
            "2026-12-27T12:00:00Z/2026-12-27T15:00:00Z/PT0H",
            "2026-12-27T12:00:00Z/2026-12-27T15:00:00Z/P1ä",
            "2026-12-27T12:00:00Z/2026-12-27T15:00:00Z/P€",
            "2026-12-27T12:00:00Z/2026-12-27T15:00:00Z/PT9223372036854775807S",
            "2026-12-27T12:00:00Z/2026-12-27T15:00:00Z/P106751991168D",
        ] {
            let bad = format!(
                "<WMS_Capabilities><Layer><Name>Bad</Name><Dimension name=\"time\">{content}</Dimension></Layer></WMS_Capabilities>"
            );
            assert!(parse_layer_time_capabilities(&bad, "Bad").is_none(), "{content}");
        }
        let huge = r#"<Layer><Name>Huge</Name><Dimension name="time">2000-01-01T00:00:00Z/2100-01-01T00:00:00Z/PT1H</Dimension></Layer>"#;
        assert_eq!(
            parse_layer_time_capabilities(huge, "Huge").unwrap().times.len(),
            MAX_CAPABILITIES_SLOTS
        );

        // Empty or stale capabilities fall back to the deterministic heuristic.
        let now = parse_ts("2026-12-27T10:15:00Z").unwrap().with_timezone(&Utc);
        let static_slots = unified_timeline(&[], &DWD_TEMP, 52.52, 13.405, now);
        let stale = LayerTimeCapabilities {
            times: vec![parse_ts("2026-12-20T00:00:00Z").unwrap().with_timezone(&Utc)],
            reference_time: None,
        };
        assert_eq!(
            unified_timeline_with_capabilities(
                &[], &DWD_TEMP, 52.52, 13.405, now, Some(&stale),
            ),
            static_slots
        );
    }

    fn test_capability_layer(endpoint: &'static str, layer: &'static str) -> MapLayer {
        MapLayer {
            id: "test",
            title_key: "Test",
            attribution: "Test",
            kind: MapLayerKind::Temperature,
            legend: DWD_TEMP_LEGEND,
            endpoint,
            layer,
            style: "",
            mercator_bbox: false,
            supports_time: true,
            step_hours: 1,
            max_hours: 110,
            coarse_after_hours: 0,
            coarse_step_hours: 0,
        }
    }

    #[test]
    fn capabilities_http_fetch_is_cached_and_errors_are_negative_cached() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let server_hits = hits.clone();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            server_hits.fetch_add(1, Ordering::Relaxed);
            let mut head = [0u8; 1024];
            let _ = stream.read(&mut head);
            let xml = b"<WMS_Capabilities><Layer><Name>CacheTest</Name><Dimension name=\"time\">2026-12-29T18:00:00Z/2026-12-29T20:00:00Z/PT1H</Dimension></Layer></WMS_Capabilities>";
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                xml.len()
            );
            stream.write_all(reply.as_bytes()).unwrap();
            stream.write_all(xml).unwrap();
        });
        let endpoint: &'static str =
            Box::leak(format!("http://{addr}/geoserver/dwd/wms").into_boxed_str());
        let layer = test_capability_layer(endpoint, "CacheTest");
        let first = fetch_layer_time_capabilities(&layer).expect("remote caps");
        let second = fetch_layer_time_capabilities(&layer).expect("cached caps");
        assert_eq!(first, second);
        assert_eq!(first.times.len(), 3);
        assert_eq!(hits.load(Ordering::Relaxed), 1, "second call must use the cache");
        server.join().unwrap();

        let err_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let err_addr = err_listener.local_addr().unwrap();
        let err_hits = Arc::new(AtomicUsize::new(0));
        let server_hits = err_hits.clone();
        let err_server = std::thread::spawn(move || {
            let (mut stream, _) = err_listener.accept().unwrap();
            server_hits.fetch_add(1, Ordering::Relaxed);
            let mut head = [0u8; 1024];
            let _ = stream.read(&mut head);
            stream
                .write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
        });
        let err_endpoint: &'static str =
            Box::leak(format!("http://{err_addr}/geoserver/dwd/wms").into_boxed_str());
        let err_layer = test_capability_layer(err_endpoint, "ErrorTest");
        assert!(fetch_layer_time_capabilities(&err_layer).is_none());
        assert!(fetch_layer_time_capabilities(&err_layer).is_none());
        assert_eq!(
            err_hits.load(Ordering::Relaxed),
            1,
            "negative cache avoids hammering a failing server"
        );
        err_server.join().unwrap();
    }
}
