/**
 * Shared lookups from Rust-core string/enum keys to Android drawables and
 * msgids, used by both phone and watch. [parseHexRgb] accepts the `#rrggbb`
 * tone values produced by the core's metric/tone mapping.
 */
package io.github.bartkrauler.regenschirm.core

import uniffi.regenschirm_ffi.FfiMetricKind

/** `#rrggbb` to packed `0xRRGGBB`, or null for malformed input. Shared by phone and watch. */
fun parseHexRgb(hex: String?): Int? {
    if (hex.isNullOrBlank() || hex.length != 7 || !hex.startsWith("#")) return null
    return hex.substring(1).toIntOrNull(16)
}

/** Bright Sky icon key -> drawable; unknown/empty falls back to cloudy. */
fun weatherIconRes(icon: String?): Int = when (icon) {
    "clear-day" -> R.drawable.ic_regenschirm_clear_day
    "clear-night" -> R.drawable.ic_regenschirm_clear_night
    "partly-cloudy-day" -> R.drawable.ic_regenschirm_partly_cloudy_day
    "partly-cloudy-night" -> R.drawable.ic_regenschirm_partly_cloudy_night
    "fog" -> R.drawable.ic_regenschirm_fog
    "rain" -> R.drawable.ic_regenschirm_rain
    "sleet" -> R.drawable.ic_regenschirm_sleet
    "snow" -> R.drawable.ic_regenschirm_snow
    "hail" -> R.drawable.ic_regenschirm_hail
    "thunderstorm" -> R.drawable.ic_regenschirm_thunderstorm
    "wind" -> R.drawable.ic_regenschirm_wind
    else -> R.drawable.ic_regenschirm_cloudy
}

/** Metric tile kind -> drawable icon matching the Linux gauges. */
fun metricIconRes(kind: FfiMetricKind): Int = when (kind) {
    FfiMetricKind.WIND -> R.drawable.ic_wind
    FfiMetricKind.PRESSURE -> R.drawable.ic_pressure
    FfiMetricKind.VISIBILITY -> R.drawable.ic_visibility
    FfiMetricKind.HUMIDITY -> R.drawable.ic_humidity
    FfiMetricKind.CLOUD_COVER -> R.drawable.ic_cloud
    FfiMetricKind.PRECIPITATION -> R.drawable.ic_rain
    FfiMetricKind.SUNSHINE -> R.drawable.ic_sun
    FfiMetricKind.SUN -> R.drawable.ic_sun_times
    FfiMetricKind.AIR_QUALITY -> R.drawable.ic_air_quality
    FfiMetricKind.UV_INDEX -> R.drawable.ic_uv
    FfiMetricKind.MOON -> R.drawable.ic_moon
    FfiMetricKind.POLLEN -> R.drawable.ic_pollen
    FfiMetricKind.BIOWETTER -> R.drawable.ic_bioweather
    FfiMetricKind.FIRE_DANGER -> R.drawable.ic_fire_danger
    FfiMetricKind.FLOOD -> R.drawable.ic_flood
    FfiMetricKind.AURORA -> R.drawable.ic_aurora
    FfiMetricKind.AVALANCHE -> R.drawable.ic_avalanche
}

/** Bright Sky condition key -> msgid (same mapping as Linux `condition_text`). */
fun conditionMsgid(condition: String?): String = when (condition) {
    "dry" -> "Dry"
    "fog" -> "Fog"
    "rain" -> "Rain"
    "sleet" -> "Sleet"
    "snow" -> "Snow"
    "hail" -> "Hail"
    "thunderstorm" -> "Thunderstorm"
    else -> "Unknown"
}
