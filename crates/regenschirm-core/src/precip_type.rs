//! Shared precipitation-type radar overlay facade.
//!
//! Dispatches to DWD HymecNG (HDF5 composite rendered locally) and WMS-PNG
//! precipitation-type composites for ECCC MSC GeoMet (`Radar_1km_SfcPrecipType`)
//! and NOAA OpenGeo MRMS (`{region}_pcpn_typ`).

use crate::api::{parse_ts, ApiResult};
use crate::map_layers::{LegendStop, MapLayerLegend, MapLayerLegendStyle};
use crate::provider::{cached_get_bytes_if, nws, resolve, wms_mercator_box, ProviderId};
use crate::radar::{overlay_from_png, RadarOverlayImage};
use chrono::{DateTime, Duration, Utc};
use std::time::Duration as StdDuration;

pub const ECCC_ATTRIBUTION: &str = "ECCC GeoMet";
pub const NOAA_ATTRIBUTION: &str = "NOAA MRMS / OpenGeo";

const MAX_PNG_BYTES: u64 = 4 * 1024 * 1024;
const CACHE_TTL: StdDuration = StdDuration::from_secs(300);
const FALLBACK_WINDOW_SECS: i64 = 900;
const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Five main ECCC `Radar_1km_SfcPrecipType` (`SfcPrecipType_Dis`) classes,
/// sampled from MSC GeoMet `GetLegendGraphic`.
pub const ECCC_LEGEND_STOPS: &[LegendStop] = &[
    LegendStop { color_hex: "#00CB00", label: "Rain" },
    LegendStop { color_hex: "#C36DD2", label: "Mixed rain/snow" },
    LegendStop { color_hex: "#47A4F0", label: "Snow" },
    LegendStop { color_hex: "#FEC007", label: "Hail" },
    LegendStop { color_hex: "#FE1E0D", label: "Freezing rain" },
];

/// Seven NOAA MRMS `PrecipFlag` (`radar_precip_type`) classes, sampled from
/// OpenGeo `GetLegendGraphic`.
pub const NOAA_LEGEND_STOPS: &[LegendStop] = &[
    LegendStop { color_hex: "#0450A4", label: "Warm stratiform rain" },
    LegendStop { color_hex: "#6EFFFF", label: "Cool stratiform rain" },
    LegendStop { color_hex: "#FF3232", label: "Convective rain" },
    LegendStop { color_hex: "#00F900", label: "Tropical stratiform rain" },
    LegendStop { color_hex: "#009700", label: "Tropical convective rain" },
    LegendStop { color_hex: "#C8C8C8", label: "Snow" },
    LegendStop { color_hex: "#960096", label: "Hail" },
];

/// Rendered precipitation-type radar overlay with source credit.
pub struct PrecipTypeFrame {
    pub image: RadarOverlayImage,
    pub fallback: bool,
    pub attribution: &'static str,
}

/// Legend metadata for one provider, or `None` when precipitation-type radar
/// is unsupported.
pub fn legend_for_provider(id: ProviderId) -> Option<MapLayerLegend> {
    match id {
        ProviderId::Dwd => Some(crate::hymecng::legend()),
        ProviderId::Eccc => Some(MapLayerLegend {
            style: MapLayerLegendStyle::ColorScale,
            unit: "",
            period_key: "Precipitation type",
            description_key: "Precipitation type from ECCC GeoMet (past and current radar only)",
            stops: ECCC_LEGEND_STOPS,
        }),
        ProviderId::Nws => Some(MapLayerLegend {
            style: MapLayerLegendStyle::ColorScale,
            unit: "",
            period_key: "Precipitation type",
            description_key: "Precipitation type from NOAA MRMS (past and current radar only)",
            stops: NOAA_LEGEND_STOPS,
        }),
        _ => None,
    }
}

/// Legend metadata for the provider serving `(lat, lon)`.
pub fn legend_for(lat: f64, lon: f64) -> Option<MapLayerLegend> {
    legend_for_provider(resolve(lat, lon))
}

/// Short attribution credit for one provider's precipitation-type overlay.
pub fn attribution_for_provider(id: ProviderId) -> Option<&'static str> {
    match id {
        ProviderId::Dwd => Some(crate::hymecng::ATTRIBUTION),
        ProviderId::Eccc => Some(ECCC_ATTRIBUTION),
        ProviderId::Nws => Some(NOAA_ATTRIBUTION),
        _ => None,
    }
}

/// Short attribution credit for the provider serving `(lat, lon)`.
pub fn attribution_for(lat: f64, lon: f64) -> Option<&'static str> {
    attribution_for_provider(resolve(lat, lon))
}

fn is_png(bytes: &[u8]) -> bool {
    bytes.starts_with(PNG_MAGIC)
}

fn floor_secs(ts: DateTime<Utc>, step_secs: i64) -> DateTime<Utc> {
    let bucket = ts.timestamp().div_euclid(step_secs) * step_secs;
    DateTime::<Utc>::from_timestamp(bucket, 0).unwrap_or(ts)
}

fn eccc_wms_url(bbox: (f64, f64, f64, f64), dim: u32, time: Option<DateTime<Utc>>) -> String {
    let mut url = format!(
        "https://geo.weather.gc.ca/geomet?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=Radar_1km_SfcPrecipType&STYLES=SfcPrecipType_Dis&FORMAT=image/png&TRANSPARENT=true&CRS=EPSG:3857&BBOX={},{},{},{}&WIDTH={dim}&HEIGHT={dim}",
        bbox.0, bbox.1, bbox.2, bbox.3
    );
    if let Some(ts) = time {
        let rounded = floor_secs(ts, 360);
        url.push_str("&TIME=");
        url.push_str(&rounded.format("%Y-%m-%dT%H:%M:%SZ").to_string());
    }
    url
}

fn nws_wms_url(
    region: &str,
    bbox: (f64, f64, f64, f64),
    dim: u32,
    time: Option<DateTime<Utc>>,
) -> String {
    let layer = format!("{region}_pcpn_typ");
    let mut url = format!(
        "https://opengeo.ncep.noaa.gov/geoserver/{region}/{layer}/ows?service=WMS&version=1.3.0&request=GetMap&layers={layer}&bbox={},{},{},{}&width={dim}&height={dim}&crs=EPSG:3857&format=image/png&transparent=true",
        bbox.0, bbox.1, bbox.2, bbox.3
    );
    if let Some(ts) = time {
        let rounded = floor_secs(ts, 60);
        url.push_str("&TIME=");
        url.push_str(&rounded.format("%Y-%m-%dT%H:%M:%SZ").to_string());
    }
    url
}

fn decode_overlay(
    bytes: &[u8],
    bounds: (f64, f64, f64, f64),
    fallback: bool,
    attribution: &'static str,
) -> ApiResult<PrecipTypeFrame> {
    let image = overlay_from_png(bytes, bounds.0, bounds.1, bounds.2, bounds.3, true)
        .ok_or_else(|| "invalid precipitation-type PNG".to_string())?;
    Ok(PrecipTypeFrame { image, fallback, attribution })
}

fn fetch_wms_with_fallback(
    build_url: impl Fn(Option<DateTime<Utc>>) -> String,
    bounds: (f64, f64, f64, f64),
    now: DateTime<Utc>,
    time_iso: Option<&str>,
    attribution: &'static str,
) -> ApiResult<Option<PrecipTypeFrame>> {
    let Some(raw) = time_iso else {
        let url = build_url(None);
        let Some(bytes) = cached_get_bytes_if(&url, &[], MAX_PNG_BYTES, CACHE_TTL, is_png)? else {
            return Ok(None);
        };
        return Ok(Some(decode_overlay(&bytes, bounds, false, attribution)?));
    };
    let Some(parsed) = parse_ts(raw) else {
        return Ok(None);
    };
    let ts = parsed.with_timezone(&Utc);
    if ts > now + Duration::seconds(30) {
        return Ok(None);
    }
    let url = build_url(Some(ts));
    if let Some(bytes) = cached_get_bytes_if(&url, &[], MAX_PNG_BYTES, CACHE_TTL, is_png)? {
        return Ok(Some(decode_overlay(&bytes, bounds, false, attribution)?));
    }
    // Newest past/current slot can lag publication by 6-12 minutes (notably ECCC GeoMet);
    // fall back to the server's latest default frame without TIME.
    if (now - ts).num_seconds() <= FALLBACK_WINDOW_SECS {
        let fallback_url = build_url(None);
        if let Some(bytes) =
            cached_get_bytes_if(&fallback_url, &[], MAX_PNG_BYTES, CACHE_TTL, is_png)?
        {
            return Ok(Some(decode_overlay(&bytes, bounds, true, attribution)?));
        }
    }
    Ok(None)
}

/// Fetch and render the precipitation-type overlay for a radar slot.
/// Future slots (more than 30 seconds ahead) and unsupported providers return `Ok(None)`.
pub fn fetch_for_timestamp(
    lat: f64,
    lon: f64,
    radius_m: f64,
    time_iso: Option<&str>,
    max_dim: u32,
) -> ApiResult<Option<PrecipTypeFrame>> {
    if !lat.is_finite() || !lon.is_finite() {
        return Ok(None);
    }
    match resolve(lat, lon) {
        ProviderId::Dwd => {
            let Some(frame) =
                crate::hymecng::fetch_for_timestamp(lat, lon, radius_m, time_iso, max_dim)?
            else {
                return Ok(None);
            };
            Ok(Some(PrecipTypeFrame {
                image: frame.image,
                fallback: frame.fallback,
                attribution: crate::hymecng::ATTRIBUTION,
            }))
        }
        ProviderId::Eccc => {
            let dim = max_dim.clamp(1, 1024);
            let (min_x, min_y, max_x, max_y, north, south, west, east) =
                wms_mercator_box(lat, lon, radius_m);
            let bbox = (min_x, min_y, max_x, max_y);
            fetch_wms_with_fallback(
                |t| eccc_wms_url(bbox, dim, t),
                (north, south, west, east),
                Utc::now(),
                time_iso,
                ECCC_ATTRIBUTION,
            )
        }
        ProviderId::Nws => {
            let dim = max_dim.clamp(1, 1024);
            let (min_x, min_y, max_x, max_y, north, south, west, east) =
                wms_mercator_box(lat, lon, radius_m);
            let bbox = (min_x, min_y, max_x, max_y);
            let region = nws::radar_region(lat, lon);
            fetch_wms_with_fallback(
                |t| nws_wms_url(region, bbox, dim, t),
                (north, south, west, east),
                Utc::now(),
                time_iso,
                NOAA_ATTRIBUTION,
            )
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn legend_and_attribution_cover_dwd_eccc_and_nws() {
        assert_eq!(attribution_for_provider(ProviderId::Dwd), Some("DWD HymecNG"));
        assert_eq!(attribution_for_provider(ProviderId::Eccc), Some("ECCC GeoMet"));
        assert_eq!(
            attribution_for_provider(ProviderId::Nws),
            Some("NOAA MRMS / OpenGeo")
        );
        assert_eq!(attribution_for_provider(ProviderId::OpenMeteo), None);
        assert_eq!(attribution_for(48.8566, 2.3522), None);

        assert_eq!(legend_for(52.52, 13.405).unwrap().stops.len(), 6);
        assert_eq!(legend_for(43.65, -79.38).unwrap().stops.len(), 5);
        assert_eq!(legend_for(40.71, -74.0).unwrap().stops.len(), 7);
        assert!(legend_for(48.8566, 2.3522).is_none());
    }

    #[test]
    fn eccc_url_rounds_time_to_six_minutes_and_omits_when_none() {
        let ts = DateTime::parse_from_rfc3339("2027-01-02T07:35:40Z")
            .unwrap()
            .with_timezone(&Utc);
        let timed = eccc_wms_url((-9000.0, 5200.0, -8600.0, 5600.0), 512, Some(ts));
        assert!(timed.contains("LAYERS=Radar_1km_SfcPrecipType"));
        assert!(timed.contains("STYLES=SfcPrecipType_Dis"));
        assert!(timed.contains("WIDTH=512&HEIGHT=512"));
        assert!(timed.ends_with("&TIME=2027-01-02T07:30:00Z"), "{timed}");

        let latest = eccc_wms_url((-9000.0, 5200.0, -8600.0, 5600.0), 768, None);
        assert!(latest.contains("WIDTH=768&HEIGHT=768"));
        assert!(!latest.contains("&TIME="), "{latest}");
    }

    #[test]
    fn nws_url_supports_all_five_regions() {
        let ts = DateTime::parse_from_rfc3339("2027-01-02T07:30:45Z")
            .unwrap()
            .with_timezone(&Utc);
        for (lat, lon, region) in [
            (39.05, -95.68, "conus"),
            (61.22, -149.90, "alaska"),
            (21.31, -157.86, "hawaii"),
            (18.47, -66.11, "carib"),
            (13.44, 144.79, "guam"),
        ] {
            assert_eq!(nws::radar_region(lat, lon), region);
            let url = nws_wms_url(region, (0.0, 1.0, 2.0, 3.0), 512, Some(ts));
            assert!(
                url.contains(&format!("/{region}/{region}_pcpn_typ/ows?")),
                "{url}"
            );
            assert!(url.contains(&format!("layers={region}_pcpn_typ")), "{url}");
            assert!(url.ends_with("&TIME=2027-01-02T07:30:00Z"), "{url}");
        }
    }

    #[test]
    fn future_slots_return_none_without_network() {
        for (lat, lon) in [(52.52, 13.405), (43.65, -79.38), (40.71, -74.0)] {
            assert!(
                fetch_for_timestamp(lat, lon, 150_000.0, Some("2099-01-01T00:00:00Z"), 64)
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[test]
    fn wms_xml_exception_falls_back_to_latest_only_within_window() {
        let png = include_bytes!("../../../tests/fixtures/png_rgba.png");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut req = Vec::new();
                let mut byte = [0u8; 1];
                while !req.ends_with(b"\r\n\r\n") {
                    if stream.read(&mut byte).unwrap_or(0) == 0 {
                        break;
                    }
                    req.push(byte[0]);
                }
                let head_str = String::from_utf8_lossy(&req);
                let (ctype, body): (&str, &[u8]) = if head_str.contains("TIME=") {
                    (
                        "application/xml",
                        b"<?xml version=\"1.0\"?><ServiceException code=\"NoMatch\"/>",
                    )
                } else {
                    ("image/png", png.as_slice())
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(body);
            }
        });

        let now = DateTime::parse_from_rfc3339("2027-01-02T07:38:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let build = |t: Option<DateTime<Utc>>| match t {
            Some(ts) => format!("{base}/wms?TIME={}", ts.format("%Y-%m-%dT%H:%M:%SZ")),
            None => format!("{base}/wms"),
        };

        // Recent slot (2 min old): XML ServiceException triggers fallback without TIME.
        let recent = fetch_wms_with_fallback(
            build,
            (45.0, 43.0, -80.0, -78.0),
            now,
            Some("2027-01-02T07:36:00Z"),
            ECCC_ATTRIBUTION,
        )
        .unwrap()
        .expect("recent slot falls back to latest PNG");
        assert!(recent.fallback);
        assert_eq!(recent.attribution, ECCC_ATTRIBUTION);
        assert!(recent.image.width > 0 && recent.image.height > 0);
        assert_eq!(recent.image.rgba[3], 191);
        assert_eq!(recent.image.rgba[7], 0);
        assert_eq!(recent.image.rgba[11], 95);

        // Older slot (30 min old): XML ServiceException must NOT silently show latest.
        let older = fetch_wms_with_fallback(
            build,
            (45.0, 43.0, -80.0, -78.0),
            now,
            Some("2027-01-02T07:08:00Z"),
            ECCC_ATTRIBUTION,
        )
        .unwrap();
        assert!(older.is_none());

        server.join().unwrap();
    }
}
