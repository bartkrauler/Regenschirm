//! Location: automatic via the XDG location portal, manual via Nominatim search.

use crate::api::ApiResult;
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::sync::LazyLock;
use std::time::Duration;

/// Single long-lived Tokio runtime for all `ashpd` portal calls. `ashpd` caches
/// one global D-Bus connection whose driver task lives on the runtime that
/// created it; a per-call runtime would kill that connection after the first call.
static PORTAL_RT: LazyLock<Option<tokio::runtime::Handle>> = LazyLock::new(|| {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            let _ = tx.send(None);
            return;
        };
        let _ = tx.send(Some(rt.handle().clone()));
        rt.block_on(std::future::pending::<()>());
    });
    rx.recv().unwrap_or_default()
});

/// Run an async portal future on the shared runtime and block until it finishes.
/// Returns `None` instead of panicking when the runtime or the future stops early,
/// so main-thread callers (clock-format read) cannot abort the app.
pub fn run_portal<F, T>(fut: F) -> Option<T>
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let rt = PORTAL_RT.as_ref()?;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    rt.spawn(async move {
        let _ = tx.send(fut.await);
    });
    rx.recv().ok()
}

/// Result of a location lookup. `ip` marks the approximate IP fallback.
#[derive(Debug, Clone)]
pub struct Location {
    pub lat: f64,
    pub lon: f64,
    pub city: Option<String>,
    pub ip: bool,
}

/// Ask the location portal once, falling back to an IP-based estimate. The
/// callback runs on the GTK main loop.
pub fn locate_async(callback: impl FnOnce(Result<Location, String>) + 'static) {
    glib::MainContext::default().spawn_local(async move {
        // A panicking lookup still answers, so callers reset their busy flag and
        // show the normal error instead of hanging.
        let res = gio::spawn_blocking(move || {
            let portal = run_portal(portal_location_inner());
            match portal {
                Some(Ok((lat, lon))) => Ok(Location { lat, lon, city: None, ip: false }),
                Some(Err(portal_err)) => ip_location()
                    .map(|(lat, lon, city)| Location { lat, lon, city, ip: true })
                    .map_err(|ip_err| format!("{portal_err}; {ip_err}")),
                None => ip_location()
                    .map(|(lat, lon, city)| Location { lat, lon, city, ip: true })
                    .map_err(|ip_err| format!("location portal stopped; {ip_err}")),
            }
        })
        .await
        .unwrap_or_else(|_| Err("location lookup stopped".into()));
        callback(res);
    });
}

async fn portal_location_inner() -> Result<(f64, f64), String> {
    use ashpd::desktop::location::{Accuracy, CreateSessionOptions, LocationProxy};
    use futures_util::StreamExt;

    let proxy = tokio::time::timeout(Duration::from_secs(10), LocationProxy::new())
        .await
        .map_err(|_| "location timed out".to_string())?
        .map_err(|e| format!("location portal unavailable: {e}"))?;
    let session = tokio::time::timeout(
        Duration::from_secs(10),
        proxy.create_session(CreateSessionOptions::default().set_accuracy(Accuracy::City)),
    )
    .await
    .map_err(|_| "location timed out".to_string())?
    .map_err(|e| format!("session: {e}"))?;

    // Close the session even when the wait fails or times out; ashpd does not
    // close an open portal session on drop.
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        let mut stream = proxy.receive_location_updated().await.map_err(|e| format!("signal: {e}"))?;
        let _request = proxy.start(&session, None, Default::default()).await.map_err(|e| format!("start: {e}"))?;
        let loc = stream.next().await.ok_or_else(|| "no location received".to_string())?;
        let (lat, lon) = (loc.latitude(), loc.longitude());
        validate(lat, lon)?;
        Ok((lat, lon))
    })
    .await
    .unwrap_or_else(|_| Err("location timed out".to_string()));
    let _ = tokio::time::timeout(Duration::from_secs(2), session.close()).await;
    result
}

fn validate(lat: f64, lon: f64) -> Result<(), String> {
    if (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) {
        Ok(())
    } else {
        Err("invalid coordinates".into())
    }
}

#[derive(Deserialize)]
struct IpWhoIs {
    success: bool,
    latitude: Option<f64>,
    longitude: Option<f64>,
    city: Option<String>,
}

/// Approximate location from the public IP (only when the portal fails).
fn ip_location() -> ApiResult<(f64, f64, Option<String>)> {
    let mut resp = crate::api::http_agent()
        .get("https://ipwho.is/")
        .config()
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .call()
        .map_err(|e| format!("ip location: {e}"))?;
    let body = resp.body_mut().with_config().limit(64 * 1024).read_to_string().map_err(|e| format!("ip location read: {e}"))?;
    let r: IpWhoIs = serde_json::from_str(&body).map_err(|e| format!("ip location parse: {e}"))?;
    if !r.success { return Err("ip location unavailable".into()); }
    let (lat, lon) = (
        r.latitude.ok_or("ip location has no latitude")?,
        r.longitude.ok_or("ip location has no longitude")?,
    );
    validate(lat, lon)?;
    Ok((lat, lon, r.city))
}

#[derive(Debug, Clone)]
pub struct Place {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
}

#[derive(Deserialize)]
struct NomResult {
    display_name: String,
    lat: String,
    lon: String,
}

/// Blocking city search (run on a worker thread). Only called on Enter, never
/// per keystroke, to respect Nominatim's usage policy.
pub fn search_city(query: &str, lang: &str) -> ApiResult<Vec<Place>> {
    let mut resp = crate::api::http_agent()
        .get("https://nominatim.openstreetmap.org/search")
        .config()
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .query("q", query)
        .query("format", "jsonv2")
        .query("limit", "5")
        .query("accept-language", lang)
        .call().map_err(|e| format!("search failed: {e}"))?;
    let body = resp.body_mut().with_config().limit(256 * 1024).read_to_string().map_err(|e| format!("read: {e}"))?;
    let results: Vec<NomResult> = serde_json::from_str(&body).map_err(|e| format!("parse: {e}"))?;

    let mut places = Vec::new();
    for r in results {
        let (Ok(lat), Ok(lon)) = (r.lat.parse::<f64>(), r.lon.parse::<f64>()) else { continue };
        if validate(lat, lon).is_ok() {
            places.push(Place { name: r.display_name, lat, lon });
        }
    }
    Ok(places)
}

/// A place remembered in the location popover, independent of the active city.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedLocation {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
}

pub const MAX_SAVED: usize = 10;

pub fn parse_saved(json: &str) -> Vec<SavedLocation> {
    serde_json::from_str(json).unwrap_or_default()
}

pub fn serialize_saved(list: &[SavedLocation]) -> String {
    serde_json::to_string(list).unwrap_or_else(|_| "[]".to_string())
}

/// Newest first, duplicate coordinates move to the top instead of repeating.
pub fn add_saved(list: &mut Vec<SavedLocation>, place: SavedLocation) {
    list.retain(|saved| !same_place(saved, &place));
    list.insert(0, place);
    list.truncate(MAX_SAVED);
}

pub fn remove_saved(list: &mut Vec<SavedLocation>, target: &SavedLocation) {
    list.retain(|saved| !same_place(saved, target));
}

/// Store the place the user just picked as the newest saved entry.
pub fn remember_saved(settings: &crate::settings::Settings, place: SavedLocation) {
    let mut saved = parse_saved(&settings.string("saved-locations"));
    add_saved(&mut saved, place);
    settings.set_string("saved-locations", &serialize_saved(&saved));
}

fn same_place(a: &SavedLocation, b: &SavedLocation) -> bool {
    (a.lat - b.lat).abs() < 0.01 && (a.lon - b.lon).abs() < 0.01
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(name: &str, lat: f64, lon: f64) -> SavedLocation {
        SavedLocation {
            name: name.to_string(),
            lat,
            lon,
        }
    }

    #[test]
    fn saved_locations_round_trip_and_deduplicate() {
        assert!(parse_saved("not json").is_empty());
        assert!(parse_saved("").is_empty());

        let mut list = Vec::new();
        add_saved(&mut list, place("Berlin", 52.52, 13.405));
        add_saved(&mut list, place("Hamburg", 53.55, 9.99));
        add_saved(&mut list, place("Berlin", 52.520001, 13.405001));

        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "Berlin");
        assert_eq!(parse_saved(&serialize_saved(&list)), list);

        remove_saved(&mut list, &place("Berlin", 52.52, 13.405));
        assert_eq!(list, vec![place("Hamburg", 53.55, 9.99)]);
    }

    #[test]
    fn saved_locations_are_capped() {
        let mut list = Vec::new();
        for index in 0..(MAX_SAVED + 4) {
            add_saved(&mut list, place(&format!("Place {index}"), index as f64, 0.0));
        }
        assert_eq!(list.len(), MAX_SAVED);
        assert_eq!(list[0].name, format!("Place {}", MAX_SAVED + 3));
    }
}
