//! Location: automatic via the XDG location portal, manual via Nominatim search.

use crate::api::{user_agent, ApiResult};
use serde::Deserialize;
use std::time::Duration;

/// Ask the location portal once. The callback runs on the GTK main loop.
pub fn locate_async(callback: impl FnOnce(Result<(f64, f64), String>) + 'static) {
    let (tx, rx) = futures_channel::oneshot::channel();
    glib::MainContext::default().spawn_local(async move {
        if let Ok(res) = rx.await { callback(res); }
    });
    std::thread::spawn(move || {
        let res = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("runtime: {e}"))
            .and_then(|rt| rt.block_on(portal_location()));
        let _ = tx.send(res);
    });
}

async fn portal_location() -> Result<(f64, f64), String> {
    tokio::time::timeout(Duration::from_secs(15), portal_location_inner())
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
