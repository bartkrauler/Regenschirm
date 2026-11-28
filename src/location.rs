//! Location: automatic via the XDG location portal, manual via Nominatim search.

use crate::api::{user_agent, ApiResult};
use serde::Deserialize;
use std::future::Future;
use std::sync::LazyLock;
use std::time::Duration;

/// Single long-lived Tokio runtime for all `ashpd` portal calls. `ashpd` caches
/// one global D-Bus connection whose driver task lives on the runtime that
/// created it; a per-call runtime would kill that connection after the first call.
static PORTAL_RT: LazyLock<tokio::runtime::Handle> = LazyLock::new(|| {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let _ = tx.send(rt.handle().clone());
        rt.block_on(std::future::pending::<()>());
    });
    rx.recv().expect("portal runtime thread")
});

/// Run an async portal future on the shared runtime and block until it finishes.
pub fn run_portal<F, T>(fut: F) -> T
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    PORTAL_RT.spawn(async move {
        let _ = tx.send(fut.await);
    });
    rx.recv().expect("portal runtime stopped")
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
    let (tx, rx) = futures_channel::oneshot::channel();
    glib::MainContext::default().spawn_local(async move {
        if let Ok(res) = rx.await { callback(res); }
    });
    std::thread::spawn(move || {
        let portal = run_portal(portal_location());
        let res = match portal {
            Ok((lat, lon)) => Ok(Location { lat, lon, city: None, ip: false }),
            Err(portal_err) => ip_location()
                .map(|(lat, lon, city)| Location { lat, lon, city, ip: true })
                .map_err(|ip_err| format!("{portal_err}; {ip_err}")),
        };
        let _ = tx.send(res);
    });
}

async fn portal_location() -> Result<(f64, f64), String> {
    tokio::time::timeout(Duration::from_secs(10), portal_location_inner())
        .await
        .map_err(|_| "location timed out".to_string())?
}

async fn portal_location_inner() -> Result<(f64, f64), String> {
    use ashpd::desktop::location::{Accuracy, CreateSessionOptions, LocationProxy};
    use futures_util::StreamExt;

    let proxy = LocationProxy::new().await.map_err(|e| format!("location portal unavailable: {e}"))?;
    let session = proxy
        .create_session(CreateSessionOptions::default().set_accuracy(Accuracy::City))
        .await.map_err(|e| format!("session: {e}"))?;
    let mut stream = proxy.receive_location_updated().await.map_err(|e| format!("signal: {e}"))?;
    let _request = proxy.start(&session, None, Default::default()).await.map_err(|e| format!("start: {e}"))?;
    let loc = stream.next().await.ok_or_else(|| "no location received".to_string())?;
    let _ = session.close().await;

    let (lat, lon) = (loc.latitude(), loc.longitude());
    validate(lat, lon)?;
    Ok((lat, lon))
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
    let config = ureq::Agent::config_builder()
        .user_agent(user_agent())
        .timeout_global(Some(Duration::from_secs(10)))
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let mut resp = agent.get("https://ipwho.is/").call().map_err(|e| format!("ip location: {e}"))?;
    let body = resp.body_mut().read_to_string().map_err(|e| format!("ip location read: {e}"))?;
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
    let config = ureq::Agent::config_builder()
        .user_agent(user_agent())
        .timeout_global(Some(Duration::from_secs(20)))
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let mut resp = agent.get("https://nominatim.openstreetmap.org/search")
        .query("q", query)
        .query("format", "jsonv2")
        .query("limit", "5")
        .query("accept-language", lang)
        .call().map_err(|e| format!("search failed: {e}"))?;
    let body = resp.body_mut().read_to_string().map_err(|e| format!("read: {e}"))?;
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
