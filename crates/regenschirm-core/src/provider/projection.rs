//! Coordinate transforms for providers that publish projected GeoJSON or
//! projected radar grids.
//!
//! GeoSphere Austria's WarnAPI sends municipality polygons in MGI /
//! EPSG:31287 (Austria Lambert, metres); the shared map needs WGS84.
//! ARSO radar grids use a spherical Lambert conformal conic in kilometres.
//! The math is implemented locally to keep the offline/Flatpak build free
//! of a PROJ/GDAL dependency; datum shifts are neglected because warning
//! polygons and radar cells tolerate the small offset.

/// Inverse Austria Lambert conformal conic (EPSG:31287) on the Bessel
/// ellipsoid: standard parallels 46°/49°N, origin 47.5°N, central meridian
/// 31° Ferro (= 13.3333° E Greenwich), false origin 400 km east/north.
/// Maps EPSG:31287 metres `(x, y)` to `(lat, lon)` degrees on the MGI datum;
/// the MGI->WGS84 datum shift is neglected, which is fine at warning-polygon
/// resolution.
pub(crate) fn lcc31287_inverse(x: f64, y: f64) -> (f64, f64) {
    let a: f64 = 6377397.155;
    let f: f64 = 1.0 / 299.1528128;
    let e2: f64 = f * (2.0 - f);
    let e: f64 = e2.sqrt();
    let lat1 = 46.0f64.to_radians();
    let lat2 = 49.0f64.to_radians();
    let lat0 = 47.5f64.to_radians();
    // Central meridian 31° Ferro = 13.3333° Greenwich.
    let lon0: f64 = (31.0f64 - 17.6666666667f64).to_radians();
    let (x0, y0) = (400_000.0, 400_000.0);
    let m = |phi: f64| phi.cos() / (1.0 - e2 * phi.sin().powi(2)).sqrt();
    let t = |phi: f64| {
        (std::f64::consts::FRAC_PI_4 - phi / 2.0).tan()
            / ((1.0 - e * phi.sin()) / (1.0 + e * phi.sin())).powf(e / 2.0)
    };
    let n = (m(lat1) / m(lat2)).ln() / (t(lat1) / t(lat2)).ln();
    let big_f = m(lat1) / (n * t(lat1).powf(n));
    let rho0 = a * big_f * t(lat0).powf(n);
    let rho = ((x - x0).powi(2) + (rho0 - (y - y0)).powi(2)).sqrt();
    let theta = (x - x0).atan2(rho0 - (y - y0));
    let tt = (rho / (a * big_f)).powf(1.0 / n);
    let mut phi = std::f64::consts::FRAC_PI_2 - 2.0 * tt.atan();
    // Fixed-point iteration for latitude; a few passes already exceed map precision.
    for _ in 0..12 {
        phi = std::f64::consts::FRAC_PI_2
            - 2.0 * (tt * ((1.0 - e * phi.sin()) / (1.0 + e * phi.sin())).powf(e / 2.0)).atan();
    }
    (phi.to_degrees(), (lon0 + theta / n).to_degrees())
}

/// Approximate WGS84 -> Swiss LV95 (EPSG:2056) forward projection using
/// Swisstopo's official formula; returns `(easting, northing)` in metres.
pub(crate) fn wgs84_to_lv95(lat: f64, lon: f64) -> (f64, f64) {
    let lat_aux = (lat * 3600.0 - 169028.66) / 10000.0;
    let lon_aux = (lon * 3600.0 - 26782.5) / 10000.0;
    let e = 2_600_072.37
        + 211_455.93 * lon_aux
        - 10_938.51 * lon_aux * lat_aux
        - 0.36 * lon_aux * lat_aux * lat_aux
        - 44.54 * lon_aux.powi(3);
    let n = 1_200_147.07
        + 308_807.95 * lat_aux
        + 3_745.25 * lon_aux * lon_aux
        + 76.63 * lat_aux * lat_aux
        - 194.56 * lon_aux * lon_aux * lat_aux
        + 119.79 * lat_aux.powi(3);
    (e, n)
}

/// Approximate Swiss LV95 (EPSG:2056) -> WGS84 with Swisstopo's official
/// inverse formula (accurate to about a metre); returns `(lat, lon)` degrees.
pub(crate) fn lv95_to_wgs84(e: f64, n: f64) -> (f64, f64) {
    let y = (e - 2_600_000.0) / 1_000_000.0;
    let x = (n - 1_200_000.0) / 1_000_000.0;
    let lon = (2.6779094 + 4.728982 * y + 0.791484 * y * x + 0.1306 * y * x * x
        - 0.0436 * y * y * y)
        * 100.0
        / 36.0;
    let lat = (16.9023892 + 3.238272 * x - 0.270978 * y * y - 0.002528 * x * x
        - 0.0447 * y * y * x
        - 0.0140 * x * x * x)
        * 100.0
        / 36.0;
    (lat, lon)
}

/// Forward Canada Atlas Lambert conformal conic (EPSG:3978) on GRS80:
/// standard parallels 49°/77°N, origin 49°N, central meridian 95°W, false
/// easting/northing 0. Returns `(x, y)` in metres.
pub(crate) fn lcc3978_forward(lat: f64, lon: f64) -> (f64, f64) {
    let a = 6_378_137.0;
    let f = 1.0 / 298.257222101;
    let e2: f64 = f * (2.0 - f);
    let e: f64 = e2.sqrt();
    let lat1 = 49.0f64.to_radians();
    let lat2 = 77.0f64.to_radians();
    let lat0 = 49.0f64.to_radians();
    let lon0 = (-95.0f64).to_radians();
    let m = |phi: f64| phi.cos() / (1.0 - e2 * phi.sin().powi(2)).sqrt();
    let t = |phi: f64| {
        (std::f64::consts::FRAC_PI_4 - phi / 2.0).tan()
            / ((1.0 - e * phi.sin()) / (1.0 + e * phi.sin())).powf(e / 2.0)
    };
    let n = (m(lat1) / m(lat2)).ln() / (t(lat1) / t(lat2)).ln();
    let big_f = m(lat1) / (n * t(lat1).powf(n));
    let rho0 = a * big_f * t(lat0).powf(n);
    let phi = lat.to_radians();
    let rho = a * big_f * t(phi).powf(n);
    let theta = n * (lon.to_radians() - lon0);
    (rho * theta.sin(), rho0 - rho * theta.cos())
}

/// Forward spherical Lambert conformal conic from WGS84 `(lat, lon)` degrees
/// to ARSO radar grid coordinates in km relative to the grid centre: x grows
/// east (-200..=+200), y grows north (-150..=+150), including the header's
/// +4/+6 km false easting/northing. Tangent at 46.120°N, central meridian
/// 14.815°E, R = 6371 km (SRD-3 `LCC` header values); the +4/+6 km false
/// origin matches the SRD-3 grid indexing used by `arso.rs`.
pub(crate) fn arso_lcc_km(lat: f64, lon: f64) -> (f64, f64) {
    const R: f64 = 6371.0;
    let lat1 = 46.120f64.to_radians();
    let lon0 = 14.815f64.to_radians();
    let n = lat1.sin();
    let f = lat1.cos() * (std::f64::consts::FRAC_PI_4 + lat1 / 2.0).tan().powf(n) / n;
    let rho0 = R * f / (std::f64::consts::FRAC_PI_4 + lat1 / 2.0).tan().powf(n);
    let phi = lat.to_radians();
    let rho = R * f / (std::f64::consts::FRAC_PI_4 + phi / 2.0).tan().powf(n);
    let theta = n * (lon.to_radians() - lon0);
    // SRD-3 shift -4/-6 means PROJ false easting/northing +4/+6 km.
    (rho * theta.sin() + 4.0, rho0 - rho * theta.cos() + 6.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lcc31287_roundtrip_wien() {
        let (lat, lon) = lcc31287_inverse(625350.0, 482209.0);
        assert!((lat - 48.200).abs() < 0.01, "lat={lat}");
        assert!((lon - 16.367).abs() < 0.01, "lon={lon}");
    }

    #[test]
    fn wgs84_to_lv95_matches_bern() {
        let (e, n) = wgs84_to_lv95(46.9480, 7.4474);
        assert!((e - 2_600_670.0).abs() < 200.0, "e={e}");
        assert!((n - 1_199_660.0).abs() < 200.0, "n={n}");
    }

    #[test]
    fn lcc3978_forward_origin_and_ottawa() {
        let (x, y) = lcc3978_forward(49.0, -95.0);
        assert!(x.abs() < 1e-6 && y.abs() < 1e-6, "origin ({x}, {y})");
        // Reference from the EPSG:3978 definition (PROJ): Ottawa is
        // (1,510,616, -169,813) m, not the rough 1,472 / -141 km guess.
        let (x, y) = lcc3978_forward(45.4215, -75.6972);
        assert!((x - 1_510_615.0).abs() < 50.0, "x={x}");
        assert!((y + 169_811.0).abs() < 50.0, "y={y}");
    }

    #[test]
    fn arso_lcc_matches_documented_corners() {
        // SRD-3 format doc lists the WGS84 grid corners and centre.
        let corners = [
            ((44.687306, 12.230101), (-200.0, -150.0)),
            ((44.689702, 17.289933), (200.0, -150.0)),
            ((47.385828, 17.412818), (200.0, 150.0)),
            ((47.383315, 12.101924), (-200.0, 150.0)),
            ((46.065727, 14.758668), (0.0, 0.0)),
        ];
        for ((lat, lon), (ex, ey)) in corners {
            let (x, y) = arso_lcc_km(lat, lon);
            assert!((x - ex).abs() < 0.6, "lon {lon}: x={x} vs {ex}");
            assert!((y - ey).abs() < 0.6, "lat {lat}: y={y} vs {ey}");
        }
    }
}
