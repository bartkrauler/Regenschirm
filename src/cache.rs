//! Linux cache adapter: the core `Cache` rooted at the XDG cache dir.

use std::sync::LazyLock;
use std::time::SystemTime;

pub use regenschirm_core::cache::{
    Cache, HISTORY_MAX_AGE_SECS, MAX_AGE_SECS, TILE_MAX_AGE_SECS, write_atomic,
};

static CACHE: LazyLock<Cache> = LazyLock::new(|| {
    Cache::new(glib::user_cache_dir().join("regenschirm"))
});

pub fn instance() -> &'static Cache {
    &CACHE
}

pub fn save<T: serde::Serialize>(name: &str, lat: f64, lon: f64, data: &T) {
    CACHE.save(name, lat, lon, data);
}

pub fn load<T: serde::de::DeserializeOwned>(
    name: &str,
    lat: f64,
    lon: f64,
    max_age_secs: i64,
) -> Option<(T, SystemTime)> {
    CACHE.load(name, lat, lon, max_age_secs)
}

pub fn prune() {
    CACHE.prune();
}
