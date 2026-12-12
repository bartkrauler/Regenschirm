//! Linux adapter: automatic location via the XDG portal; everything else
//! (IP fallback, city search, saved places) lives in `regenschirm_core`.

use std::future::Future;
use std::sync::LazyLock;
use std::time::Duration;

pub use regenschirm_core::location::*;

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

/// Store the place the user just picked as the newest saved entry.
pub fn remember_saved(settings: &crate::settings::Settings, place: SavedLocation) {
    let mut saved = parse_saved(&settings.string("saved-locations"));
    add_saved(&mut saved, place);
    settings.set_string("saved-locations", &serialize_saved(&saved));
}
