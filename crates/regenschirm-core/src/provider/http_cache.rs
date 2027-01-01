//! Process-global HTTP caches: a revalidating GET cache for providers whose
//! terms require honouring `Expires`/`Last-Modified` (MET Norway,
//! GeoSphere WarnAPI `getWarnstatus`, MeteoAlarm) and a short-lived body
//! cache for live provider responses shared by all clients in the process.
//!
//! The revalidating cache keeps a body until `Expires` (or 10 minutes when
//! the header is absent), then sends `If-Modified-Since` with any stored
//! `Last-Modified`; a 304 refreshes the expiry, reuses the body and sets
//! `FetchedBody::fetched_at` to the revalidation time. A fresh in-memory hit
//! before `Expires` returns the original fetch timestamp, which lets persisted
//! feed caches skip redundant writes.
//! Concurrent requests for the same URL are single-flighted: one leader
//! performs the request and waiters share its result. The cache holds at
//! most 64 entries / 32 MiB, dropping stale entries before the oldest.
//!
//! The body cache is keyed by URL plus params; when it reaches 160 entries
//! it drops expired entries first, then evicts by age to stay within 32 MiB.
//! Neither cache replaces the persistent offline cache.

use crate::api::ApiResult;
use chrono::{DateTime, Duration, Utc};
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration as StdDuration, Instant, SystemTime};

/// One cached response. Stale entries stay in the map for conditional
/// revalidation until eviction removes them.
struct CacheEntry {
    expires_at: Instant,
    inserted_at: Instant,
    fetched_at: SystemTime,
    last_modified: Option<String>,
    body: String,
}

/// Response body plus the timestamp of the last network fetch or 304 revalidation.
#[derive(Clone)]
pub(crate) struct FetchedBody {
    /// Response body read lossily as UTF-8.
    pub body: String,
    /// Time of the last network fetch or 304 revalidation; fresh cache hits
    /// keep the original fetch time.
    pub fetched_at: SystemTime,
}

/// Coordination record for one in-flight request: waiters block on `cv`
/// until the leader stores the result in `done`.
struct Flight {
    done: Mutex<Option<ApiResult<FetchedBody>>>,
    cv: Condvar,
}

/// Leader's drop guard: always removes the flight and wakes waiters, even
/// if the leader panics or is cancelled before finishing.
struct FlightGuard<'a> {
    cell: &'a Mutex<HttpState>,
    url: String,
    flight: Arc<Flight>,
    finished: bool,
}

impl FlightGuard<'_> {
    /// Publish the leader's result and detach the guard.
    fn finish(mut self, result: ApiResult<FetchedBody>) -> ApiResult<FetchedBody> {
        self.publish(result.clone());
        self.finished = true;
        result
    }

    /// Remove the flight and wake every waiter with `result`.
    fn publish(&self, result: ApiResult<FetchedBody>) {
        let mut state = self.cell.lock().unwrap_or_else(|e| e.into_inner());
        state.flights.remove(&self.url);
        let mut done = self.flight.done.lock().unwrap_or_else(|e| e.into_inner());
        *done = Some(result);
        self.flight.cv.notify_all();
    }
}

impl Drop for FlightGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.publish(Err("request interrupted".into()));
        }
    }
}

/// Process-wide cache entries and in-flight requests under one mutex; the
/// lock is never held across network I/O.
struct HttpState {
    cache: HashMap<String, CacheEntry>,
    flights: HashMap<String, Arc<Flight>>,
}

static HTTP_STATE: OnceLock<Mutex<HttpState>> = OnceLock::new();
const MAX_HTTP_CACHE: usize = 64;
const MAX_HTTP_CACHE_BYTES: usize = 32 * 1024 * 1024;

fn state_cell() -> &'static Mutex<HttpState> {
    HTTP_STATE.get_or_init(|| {
        Mutex::new(HttpState {
            cache: HashMap::new(),
            flights: HashMap::new(),
        })
    })
}

/// Parse an HTTP-date `Expires` header into an `Instant`; invalid dates
/// yield `None` so callers use the 10-minute default, past dates yield now.
fn http_date_to_instant(s: &str) -> Option<Instant> {
    let dt = DateTime::parse_from_rfc2822(s).ok()?
        .with_timezone(&Utc);
    let secs = dt.signed_duration_since(Utc::now()).num_seconds();
    // A past Expires header means the entry is stale right away, not fresh
    // for a clamped minimum.
    if secs <= 0 {
        return Some(Instant::now());
    }
    Some(Instant::now() + Duration::seconds(secs).to_std().ok()?)
}

/// Evict stale entries when at the entry cap, then the oldest inserted
/// entries until both the entry and byte budgets (including the incoming
/// body) fit.
fn evict_http_cache(map: &mut HashMap<String, CacheEntry>, incoming_bytes: usize) {
    if map.len() >= MAX_HTTP_CACHE {
        map.retain(|_, entry| entry.expires_at > Instant::now());
    }
    let mut total: usize = map.values().map(|e| e.body.len()).sum();
    while !map.is_empty()
        && (map.len() >= MAX_HTTP_CACHE || total + incoming_bytes > MAX_HTTP_CACHE_BYTES)
    {
        let Some(oldest) = map.iter().min_by_key(|(_, e)| e.inserted_at).map(|(k, _)| k.clone())
        else { break; };
        if let Some(removed) = map.remove(&oldest) {
            total = total.saturating_sub(removed.body.len());
        }
    }
}

/// GET with an `Expires`-aware cache and `If-Modified-Since` revalidation.
/// A 304 refreshes the expiry, serves the cached body and updates `fetched_at`
/// to the revalidation time; without an `Expires` header the entry lives for
/// 10 minutes. A fresh in-memory hit before `Expires` keeps the original
/// network fetch timestamp. Concurrent callers for the same URL wait for one
/// leader request instead of issuing parallel requests; bodies larger than
/// 32 MiB are returned but not cached.
pub(crate) fn revalidating_get_with_origin(url: &str, limit: u64) -> ApiResult<FetchedBody> {
    revalidating_get_inner(url, limit, None)
}

/// Like [`revalidating_get_with_origin`], but with an explicit timeout for
/// slow or unreliable national warning feeds.
pub(crate) fn revalidating_get_with_origin_timeout(
    url: &str,
    limit: u64,
    timeout: StdDuration,
) -> ApiResult<FetchedBody> {
    revalidating_get_inner(url, limit, Some(timeout))
}

fn revalidating_get_inner(
    url: &str,
    limit: u64,
    timeout: Option<StdDuration>,
) -> ApiResult<FetchedBody> {
    let cell = state_cell();
    let (cached_body, last_modified, flight, leader) = {
        let mut state = cell.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = state.cache.get(url)
            && entry.expires_at > Instant::now() {
                return Ok(FetchedBody {
                    body: entry.body.clone(),
                    fetched_at: entry.fetched_at,
                });
            }
        if let Some(flight) = state.flights.get(url) {
            (None, None, Arc::clone(flight), false)
        } else {
            let flight = Arc::new(Flight {
                done: Mutex::new(None),
                cv: Condvar::new(),
            });
            state.flights.insert(url.to_string(), Arc::clone(&flight));
            let cached = state.cache.get(url)
                .map(|entry| (Some(entry.body.clone()), entry.last_modified.clone()));
            let (body, modified) = cached.unwrap_or((None, None));
            (body, modified, flight, true)
        }
    };
    if !leader {
        let mut done = flight.done.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(result) = done.as_ref() {
                return result.clone();
            }
            done = flight.cv.wait(done).unwrap_or_else(|e| e.into_inner());
        }
    }

    let guard = FlightGuard {
        cell,
        url: url.to_string(),
        flight,
        finished: false,
    };
    let result = (|| -> ApiResult<FetchedBody> {
        let mut req = crate::api::http_agent().get(url);
        if let Some(lm) = &last_modified {
            req = req.header("If-Modified-Since", lm.as_str());
        }
        let mut resp = match crate::api::request_timeout(timeout) {
            Some(timeout) => req.config().timeout_global(Some(timeout)).build().call(),
            None => req.call(),
        }
        .map_err(|e| format!("request failed: {e}"))?;
        let fetched_at = SystemTime::now();
        if resp.status().as_u16() == 304 {
            if let Some(body) = cached_body {
                // Refresh expiry from the 304 response when offered.
                let expires = resp.headers().get("Expires")
                    .and_then(|v| v.to_str().ok())
                    .and_then(http_date_to_instant)
                    .unwrap_or_else(|| Instant::now() + Duration::seconds(600).to_std().unwrap());
                let mut state = cell.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = state.cache.get_mut(url) {
                    entry.expires_at = expires;
                    entry.fetched_at = fetched_at;
                }
                return Ok(FetchedBody { body, fetched_at });
            }
            return Err("request failed: 304 without cache".into());
        }
        let expires_hdr = resp.headers().get("Expires")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let lastmod_hdr = resp.headers().get("Last-Modified")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let body = resp.body_mut()
            .with_config()
            .limit(limit)
            .lossy_utf8(true)
            .read_to_string()
            .map_err(|e| format!("read failed: {e}"))?;
        let expires = expires_hdr.as_deref()
            .and_then(http_date_to_instant)
            .unwrap_or_else(|| Instant::now() + Duration::seconds(600).to_std().unwrap());
        if body.len() <= MAX_HTTP_CACHE_BYTES {
            let mut state = cell.lock().unwrap_or_else(|e| e.into_inner());
            evict_http_cache(&mut state.cache, body.len());
            state.cache.insert(url.to_string(), CacheEntry {
                expires_at: expires,
                inserted_at: Instant::now(),
                fetched_at,
                last_modified: lastmod_hdr,
                body: body.clone(),
            });
        }
        Ok(FetchedBody { body, fetched_at })
    })();
    guard.finish(result)
}

/// Body-only convenience wrapper around `revalidating_get_with_origin`.
pub(crate) fn revalidating_get(url: &str, limit: u64) -> ApiResult<String> {
    revalidating_get_with_origin(url, limit).map(|fetched| fetched.body)
}

/// Short-lived body cache shared by all clients in a process. It dedupes
/// the dashboard's alert+warning-map pair and widget/app radar calls without
/// touching the persistent cache (these responses are live data).
pub(crate) struct CachedBody {
    /// Instant the body was fetched.
    pub(crate) at: Instant,
    /// Age after which the entry is considered expired.
    pub(crate) ttl: StdDuration,
    /// Raw response bytes.
    pub(crate) bytes: Vec<u8>,
    /// True when the origin answered HTTP 404 (cached by `cached_get_bytes_optional`).
    pub(crate) missing: bool,
}

static BODY_CACHE: OnceLock<Mutex<HashMap<String, CachedBody>>> = OnceLock::new();
pub(crate) const MAX_BODY_CACHE_ENTRIES: usize = 160;
const MAX_BODY_CACHE_BYTES: usize = 32 * 1024 * 1024;

/// Evict by each entry's own TTL, then the oldest entries until the entry and
/// byte budgets fit the incoming body.
pub(crate) fn prune_body_cache(map: &mut HashMap<String, CachedBody>, incoming_bytes: usize) {
    if incoming_bytes > MAX_BODY_CACHE_BYTES {
        return;
    }
    if map.len() >= MAX_BODY_CACHE_ENTRIES {
        map.retain(|_, entry| entry.at.elapsed() < entry.ttl);
    }
    let mut total: usize = map.values().map(|entry| entry.bytes.len()).sum();
    while !map.is_empty()
        && (map.len() >= MAX_BODY_CACHE_ENTRIES || total + incoming_bytes > MAX_BODY_CACHE_BYTES)
    {
        if let Some(oldest) = map.iter().min_by_key(|(_, e)| e.at).map(|(k, _)| k.clone()) {
            if let Some(removed) = map.remove(&oldest) {
                total = total.saturating_sub(removed.bytes.len());
            }
        } else {
            break;
        }
    }
}

fn body_cache_lookup(
    cell: &Mutex<HashMap<String, CachedBody>>,
    key: &str,
) -> Option<(bool, Vec<u8>)> {
    let map = cell.lock().unwrap_or_else(|e| e.into_inner());
    let entry = map.get(key)?;
    (entry.at.elapsed() < entry.ttl).then(|| (entry.missing, entry.bytes.clone()))
}

fn body_cache_store(
    cell: &Mutex<HashMap<String, CachedBody>>,
    key: String,
    bytes: Vec<u8>,
    missing: bool,
    ttl: StdDuration,
) {
    let mut map = cell.lock().unwrap_or_else(|e| e.into_inner());
    prune_body_cache(&mut map, bytes.len());
    if bytes.len() <= MAX_BODY_CACHE_BYTES {
        map.insert(key, CachedBody { at: Instant::now(), ttl, bytes, missing });
    }
}

/// GET `url` with `params` through the process-wide short-lived body cache.
/// The key includes the debug-formatted params; hits within `ttl` return a
/// clone. Unlike `revalidating_get`, concurrent misses are not
/// single-flighted and errors are not cached.
pub(crate) fn cached_get_bytes(
    url: &str,
    params: &[(&str, String)],
    limit: u64,
    ttl: StdDuration,
) -> ApiResult<Vec<u8>> {
    let key = format!("{url}?{params:?}");
    let cell = BODY_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((false, bytes)) = body_cache_lookup(cell, &key) {
        return Ok(bytes);
    }
    let bytes = crate::api::get_bytes_url(url, params, limit)?;
    body_cache_store(cell, key, bytes.clone(), false, ttl);
    Ok(bytes)
}

/// Like [`cached_get_bytes`], but only responses accepted by `accept` are
/// cached and returned; rejected bodies (e.g. HTTP 200 XML error pages) are
/// returned as `Ok(None)` without being stored.
pub(crate) fn cached_get_bytes_if(
    url: &str,
    params: &[(&str, String)],
    limit: u64,
    ttl: StdDuration,
    accept: impl Fn(&[u8]) -> bool,
) -> ApiResult<Option<Vec<u8>>> {
    let key = format!("{url}?{params:?}");
    let cell = BODY_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((false, bytes)) = body_cache_lookup(cell, &key)
        && accept(&bytes)
    {
        return Ok(Some(bytes));
    }
    let bytes = crate::api::get_bytes_url(url, params, limit)?;
    if !accept(&bytes) {
        return Ok(None);
    }
    body_cache_store(cell, key, bytes.clone(), false, ttl);
    Ok(Some(bytes))
}

/// Like [`cached_get_bytes`], but HTTP 404 is cached as `Ok(None)` so dry radar
/// tiles (JMA) are not fetched twice per refresh.
pub(crate) fn cached_get_bytes_optional(
    url: &str,
    params: &[(&str, String)],
    limit: u64,
    ttl: StdDuration,
) -> ApiResult<Option<Vec<u8>>> {
    let key = format!("{url}?{params:?}");
    let cell = BODY_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((missing, bytes)) = body_cache_lookup(cell, &key) {
        return Ok((!missing).then_some(bytes));
    }
    let fetched = crate::api::get_bytes_url_optional(url, params, limit)?;
    let (bytes, missing) = match &fetched {
        Some(b) => (b.clone(), false),
        None => (Vec::new(), true),
    };
    body_cache_store(cell, key, bytes, missing, ttl);
    Ok(fetched)
}

#[cfg(test)]
fn expire_cached(url: &str) {
    let mut state = state_cell().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = state.cache.get_mut(url) {
        entry.expires_at = Instant::now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn past_expires_headers_are_not_clamped_fresh() {
        let past = http_date_to_instant("Wed, 21 Oct 2015 07:28:00 GMT").expect("date");
        assert!(past <= Instant::now());
        let future = http_date_to_instant("Wed, 21 Oct 2099 07:28:00 GMT").expect("date");
        assert!(future > Instant::now() + Duration::hours(1).to_std().unwrap());
    }

    #[test]
    fn cache_reuses_expires_and_revalidates_with_304() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for i in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    if stream.read(&mut byte).unwrap_or(0) == 0 { break; }
                    head.push(byte[0]);
                }
                let request = String::from_utf8_lossy(&head).to_ascii_lowercase();
                assert_eq!(i == 1, request.contains("if-modified-since"));
                if i == 0 {
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nLast-Modified: Wed, 21 Oct 2015 07:28:00 GMT\r\nExpires: Wed, 21 Oct 2099 07:28:00 GMT\r\nConnection: close\r\n\r\npayload",
                    );
                } else {
                    let _ = stream.write_all(
                        b"HTTP/1.1 304 Not Modified\r\nExpires: Wed, 21 Oct 2099 07:28:00 GMT\r\nConnection: close\r\n\r\n",
                    );
                }
            }
        });
        assert_eq!(revalidating_get(&url, 1024).unwrap(), "payload");
        // Still inside Expires: no second request.
        assert_eq!(revalidating_get(&url, 1024).unwrap(), "payload");
        expire_cached(&url);
        assert_eq!(revalidating_get(&url, 1024).unwrap(), "payload");
        server.join().unwrap();
    }

    #[test]
    fn cached_get_bytes_if_rejects_without_caching_then_caches_accepted() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for i in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    if stream.read(&mut byte).unwrap_or(0) == 0 { break; }
                    head.push(byte[0]);
                }
                let body: &[u8] = if i == 0 {
                    b"<?xml version=\"1.0\"?><ServiceException/>"
                } else {
                    b"\x89PNG\r\n\x1a\npngdata"
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body);
            }
        });
        let ttl = StdDuration::from_secs(60);
        let accept = |b: &[u8]| b.starts_with(b"\x89PNG\r\n\x1a\n");
        assert_eq!(cached_get_bytes_if(&url, &[], 1024, ttl, accept).unwrap(), None);
        assert_eq!(
            cached_get_bytes_if(&url, &[], 1024, ttl, accept).unwrap(),
            Some(b"\x89PNG\r\n\x1a\npngdata".to_vec())
        );
        assert_eq!(
            cached_get_bytes_if(&url, &[], 1024, ttl, accept).unwrap(),
            Some(b"\x89PNG\r\n\x1a\npngdata".to_vec())
        );
        server.join().unwrap();
    }

    #[test]
    fn dropped_flight_unblocks_waiters_with_error() {
        let cell = state_cell();
        let url = "http://test.invalid/interrupted-flight".to_string();
        let flight = Arc::new(Flight {
            done: Mutex::new(None),
            cv: Condvar::new(),
        });
        cell.lock().unwrap_or_else(|e| e.into_inner())
            .flights
            .insert(url.clone(), Arc::clone(&flight));
        let waiter = {
            let flight = Arc::clone(&flight);
            std::thread::spawn(move || {
                let mut done = flight.done.lock().unwrap();
                loop {
                    if let Some(result) = done.as_ref() {
                        return result.clone();
                    }
                    done = flight.cv.wait(done).unwrap();
                }
            })
        };
        {
            let _guard = FlightGuard {
                cell,
                url: url.clone(),
                flight,
                finished: false,
            };
        }
        let result = waiter.join().unwrap();
        assert!(result.is_err());
        assert!(!cell.lock().unwrap_or_else(|e| e.into_inner()).flights.contains_key(&url));
    }

    #[test]
    fn concurrent_requests_share_one_flight() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::{Arc, Barrier};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let requests = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let server = {
            let requests = requests.clone();
            let stop = stop.clone();
            std::thread::spawn(move || {
                let mut served = false;
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            requests.fetch_add(1, Ordering::Relaxed);
                            let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(200)));
                            let mut head = Vec::new();
                            let mut byte = [0u8; 1];
                            while !head.ends_with(b"\r\n\r\n") {
                                if stream.read(&mut byte).unwrap_or(0) == 0 { break; }
                                head.push(byte[0]);
                            }
                            if !served {
                                std::thread::sleep(std::time::Duration::from_millis(120));
                                let _ = stream.write_all(
                                    b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nExpires: Wed, 21 Oct 2099 07:28:00 GMT\r\nConnection: close\r\n\r\npayload",
                                );
                                served = true;
                            } else {
                                let _ = stream.write_all(
                                    b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                );
                            }
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            })
        };
        let barrier = Arc::new(Barrier::new(2));
        let threads: Vec<_> = (0..2)
            .map(|_| {
                let url = url.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    revalidating_get_with_origin(&url, 1024)
                })
            })
            .collect();
        let results: Vec<_> = threads.into_iter().map(|thread| thread.join().unwrap()).collect();
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();
        for result in results {
            assert_eq!(result.unwrap().body, "payload");
        }
        assert_eq!(requests.load(Ordering::Relaxed), 1);
    }
}
