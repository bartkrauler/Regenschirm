/**
 * Stable core storage keys for [FfiMetricKind], persisted in the
 * `hidden-tiles` / `pinned-tiles` settings and used as widget deep-link extras
 * handled in MainActivity. Do not rename: values are shared with the Rust core.
 */
package io.github.bartkrauler.regenschirm.ui

import uniffi.regenschirm_ffi.FfiMetricKind

/** Core storage key used in the `hidden-tiles` / `pinned-tiles` settings. */
fun FfiMetricKind.storageKey(): String = when (this) {
    FfiMetricKind.WIND -> "wind"
    FfiMetricKind.PRESSURE -> "pressure"
    FfiMetricKind.VISIBILITY -> "visibility"
    FfiMetricKind.HUMIDITY -> "humidity"
    FfiMetricKind.CLOUD_COVER -> "cloud-cover"
    FfiMetricKind.PRECIPITATION -> "precipitation"
    FfiMetricKind.SUNSHINE -> "sunshine"
    FfiMetricKind.SUN -> "sun"
    FfiMetricKind.AIR_QUALITY -> "air-quality"
    FfiMetricKind.UV_INDEX -> "uv-index"
    FfiMetricKind.MOON -> "moon"
    FfiMetricKind.POLLEN -> "pollen"
    FfiMetricKind.BIOWETTER -> "biowetter"
    FfiMetricKind.FIRE_DANGER -> "fire-danger"
    FfiMetricKind.FLOOD -> "flood"
    FfiMetricKind.AURORA -> "aurora"
    FfiMetricKind.AVALANCHE -> "avalanche"
}
