//! Tiny JSON file cache so a restart or a short network outage keeps the last
//! good dashboard visible instead of replacing it with error pages.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Upper bound for all cached dashboard responses. Radar and warnings change
/// quickly but a day-old cached page is still better than an empty one.
pub const MAX_AGE_SECS: i64 = 24 * 60 * 60;

/// Map tiles are re-downloaded after this age, so older files are dead weight.
pub const TILE_MAX_AGE_SECS: i64 = 7 * 24 * 60 * 60;

/// Historical days never change, so their cache entries live far longer than
/// forecast entries (see `prune_dir`).
pub const HISTORY_MAX_AGE_SECS: i64 = 365 * 24 * 60 * 60;

#[derive(Serialize, Deserialize)]
struct Entry<T> {
    saved_at: i64,
    data: T,
}

/// Filesystem cache rooted at a platform-chosen directory (the
/// `regenschirm` dir: `data/` and `tiles/` live below it).
#[derive(Clone)]
pub struct Cache { base_dir: PathBuf }

impl Cache {
    pub fn new(base_dir: PathBuf) -> Self { Self { base_dir } }
    pub fn base_dir(&self) -> &Path { &self.base_dir }
    pub fn data_dir(&self) -> PathBuf { self.base_dir.join("data") }
    pub fn tiles_dir(&self) -> PathBuf { self.base_dir.join("tiles") }
    pub fn save<T: Serialize>(&self, name: &str, lat: f64, lon: f64, data: &T) {
        let entry = Entry { saved_at: now(), data };
        let Ok(json) = serde_json::to_vec(&entry) else { return };
        let path = path_in(&self.data_dir(), name, lat, lon);
        if let Err(error) = write_atomic(&path, &json) {
            eprintln!("regenschirm: could not write cache {}: {error}", path.display());
        }
    }
    pub fn load<T: DeserializeOwned>(&self, name: &str, lat: f64, lon: f64, max_age_secs: i64) -> Option<(T, SystemTime)> {
        load_in(&self.data_dir(), name, lat, lon, max_age_secs)
    }
    /// Delete files the read paths already treat as stale.
    pub fn prune(&self) {
        prune_dir(&self.data_dir(), MAX_AGE_SECS);
        prune_dir(&self.tiles_dir(), TILE_MAX_AGE_SECS);
    }
}

/// Coordinates are rounded to about 1 km so small GPS drift still hits the
/// same cache entry.
fn path_in(base: &Path, name: &str, lat: f64, lon: f64) -> PathBuf {
    base.join(format!("{name}_{lat:.2}_{lon:.2}.json"))
}

fn load_in<T: DeserializeOwned>(
    base: &Path,
    name: &str,
    lat: f64,
    lon: f64,
    max_age_secs: i64,
) -> Option<(T, SystemTime)> {
    let bytes = std::fs::read(path_in(base, name, lat, lon)).ok()?;
    let entry: Entry<T> = serde_json::from_slice(&bytes).ok()?;
    let saved_at = u64::try_from(entry.saved_at).ok()?;
    let age = now().checked_sub(entry.saved_at)?;
    if !(0..=max_age_secs).contains(&age) {
        return None;
    }
    let timestamp = UNIX_EPOCH.checked_add(Duration::from_secs(saved_at))?;
    Some((entry.data, timestamp))
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn prune_dir(dir: &Path, max_age_secs: i64) {
    let Ok(entries) = std::fs::read_dir(dir) else { return; };
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue; };
        if !meta.is_file() { continue; }
        // History files (`history_YYYY-MM-DD_...`) hold immutable past days.
        let limit = if entry.file_name().to_string_lossy().starts_with("history_") {
            HISTORY_MAX_AGE_SECS
        } else {
            max_age_secs
        };
        let stale = meta.modified().ok()
            .and_then(|modified| SystemTime::now().duration_since(modified).ok())
            .map(|age| age.as_secs() as i64 > limit)
            .unwrap_or(false);
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Write a file through a unique temp sibling so concurrent worker threads or
/// interrupted writes never leave a partial file behind.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("{}.{}.tmp", std::process::id(), seq));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes into a scratch directory, never the real user cache.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-cache-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn save_at<T: Serialize>(base: &Path, name: &str, lat: f64, lon: f64, saved_at: i64, data: &T) {
        let entry = Entry { saved_at, data };
        let json = serde_json::to_vec(&entry).unwrap();
        write_atomic(&path_in(base, name, lat, lon), &json).unwrap();
    }

    #[test]
    fn round_trips_the_same_coordinates() {
        let dir = scratch("roundtrip");
        save_at(&dir, "current", 52.52, 13.405, now(), &vec![1, 2, 3]);
        let (data, saved): (Vec<i32>, SystemTime) =
            load_in(&dir, "current", 52.524, 13.399, MAX_AGE_SECS).expect("cache hit");
        assert_eq!(data, vec![1, 2, 3]);
        assert!(saved <= SystemTime::now());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_expired_negative_and_corrupt_entries() {
        let dir = scratch("expired");
        save_at(&dir, "weather", 1.0, 2.0, now() - 60, &"payload");
        assert!(load_in::<String>(&dir, "weather", 1.0, 2.0, 10).is_none());
        assert!(load_in::<String>(&dir, "weather", 1.0, 2.0, 120).is_some());

        save_at(&dir, "negative", 1.0, 2.0, -5, &"payload");
        assert!(load_in::<String>(&dir, "negative", 1.0, 2.0, MAX_AGE_SECS).is_none());

        // A different coordinate is a different key.
        assert!(load_in::<String>(&dir, "weather", 3.0, 4.0, MAX_AGE_SECS).is_none());
        std::fs::write(path_in(&dir, "broken", 0.0, 0.0), b"{not json").unwrap();
        assert!(load_in::<String>(&dir, "broken", 0.0, 0.0, MAX_AGE_SECS).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_atomic_writes_leave_no_temp_files() {
        let dir = scratch("concurrent");
        let target = dir.join("tile.bin");
        std::thread::scope(|scope| {
            for i in 0..8 {
                let target = &target;
                scope.spawn(move || {
                    write_atomic(target, format!("payload-{i}").as_bytes()).unwrap();
                });
            }
        });
        let content = std::fs::read_to_string(&target).unwrap();
        assert!(content.starts_with("payload-"), "content={content}");
        let leftover_tmp = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .any(|e| e.path().extension().is_some_and(|ext| ext == "tmp"));
        assert!(!leftover_tmp);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_removes_only_stale_files() {
        let dir = scratch("prune");
        let old = dir.join("old.json");
        let fresh = dir.join("fresh.json");
        let history = dir.join("history_2020-01-01_52.52_13.40.json");
        std::fs::write(&old, b"old").unwrap();
        std::fs::write(&fresh, b"fresh").unwrap();
        std::fs::write(&history, b"history").unwrap();
        for f in [&old, &history] {
            std::fs::File::options().write(true).open(f).unwrap()
                .set_times(std::fs::FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(100)))
                .unwrap();
        }
        prune_dir(&dir, 60);
        assert!(!old.exists());
        assert!(fresh.exists());
        // Immutable history survives the short forecast limit.
        assert!(history.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_methods_use_the_given_base_dir() {
        let dir = scratch("methods");
        let cache = Cache::new(dir.join("regenschirm"));
        assert!(cache.tiles_dir().ends_with("tiles"));
        cache.save("current", 52.52, 13.405, &vec![4, 5]);
        let (data, _): (Vec<i32>, SystemTime) = cache.load("current", 52.52, 13.405, MAX_AGE_SECS).expect("hit");
        assert_eq!(data, vec![4, 5]);
        assert!(cache.load::<Vec<i32>>("current", 1.0, 2.0, MAX_AGE_SECS).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
