package io.github.bartkrauler.regenschirm.core

import uniffi.regenschirm_ffi.FfiMetricKind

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
