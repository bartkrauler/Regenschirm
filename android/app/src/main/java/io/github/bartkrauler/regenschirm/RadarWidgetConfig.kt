/**
 * Per-instance configuration for [RadarWidget]: animation toggle, custom
 * relative time range (-2 h .. +2 h around now) and top-center overlay choice
 * (North indicator vs compact current weather). Stored per `appWidgetId` in
 * private SharedPreferences with a reactive version counter for open Glance
 * widget sessions.
 */
package io.github.bartkrauler.regenschirm

import android.appwidget.AppWidgetManager
import android.content.Context
import android.content.SharedPreferences
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import kotlinx.coroutines.flow.MutableStateFlow
import uniffi.regenschirm_ffi.FfiWidgetRadarRequest

enum class RadarTopOverlay(val key: String) {
    NORTH("north"),
    WEATHER("weather"),
    ;

    companion object {
        fun fromKey(key: String?): RadarTopOverlay =
            entries.firstOrNull { it.key == key } ?: NORTH
    }
}

data class RadarWidgetConfig(
    val animate: Boolean = true,
    val startOffsetMin: Int = DEFAULT_START_MIN,
    val endOffsetMin: Int = DEFAULT_END_MIN,
    val topOverlay: RadarTopOverlay = RadarTopOverlay.NORTH,
) {
    /** Clamp offsets to [-120, 0] and [0, 120] and ensure a non-zero span. */
    fun normalized(): RadarWidgetConfig {
        val start = snapOffset(startOffsetMin).coerceIn(MIN_OFFSET_MIN, 0)
        val end = snapOffset(endOffsetMin).coerceIn(0, MAX_OFFSET_MIN)
        val (fixedStart, fixedEnd) = if (start == 0 && end == 0) {
            0 to DEFAULT_END_MIN
        } else {
            start to end
        }
        return copy(startOffsetMin = fixedStart, endOffsetMin = fixedEnd)
    }

    fun toFfiRequest(): FfiWidgetRadarRequest {
        val norm = normalized()
        return if (norm.animate) {
            FfiWidgetRadarRequest(
                startMin = norm.startOffsetMin,
                endMin = norm.endOffsetMin,
                maxFrames = MAX_FRAMES.toUInt(),
            )
        } else {
            // A still widget needs no range: send a static now request while the
            // stored offsets stay untouched so re-enabling animation restores them.
            FfiWidgetRadarRequest(startMin = 0, endMin = 0, maxFrames = 1u)
        }
    }

    companion object {
        const val MIN_OFFSET_MIN = -120
        const val MAX_OFFSET_MIN = 120
        const val STEP_MIN = 15
        const val DEFAULT_START_MIN = 0
        const val DEFAULT_END_MIN = 120
        const val MAX_FRAMES = 6

        fun snapOffset(minutes: Int): Int {
            val clamped = minutes.coerceIn(MIN_OFFSET_MIN, MAX_OFFSET_MIN)
            return kotlin.math.round(clamped / STEP_MIN.toDouble()).toInt() * STEP_MIN
        }
    }
}

object RadarWidgetConfigStore {
    private const val PREFS_NAME = "regenschirm_radar_widgets"
    private val _version = MutableStateFlow(0L)

    private fun prefs(context: Context): SharedPreferences =
        context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    private fun keyAnimate(id: Int) = "widget_${id}_animate"
    private fun keyStart(id: Int) = "widget_${id}_start_min"
    private fun keyEnd(id: Int) = "widget_${id}_end_min"
    private fun keyTopOverlay(id: Int) = "widget_${id}_top_overlay"

    fun get(context: Context, appWidgetId: Int): RadarWidgetConfig {
        if (appWidgetId == AppWidgetManager.INVALID_APPWIDGET_ID) return RadarWidgetConfig()
        val p = prefs(context)
        return RadarWidgetConfig(
            animate = p.getBoolean(keyAnimate(appWidgetId), true),
            startOffsetMin = p.getInt(keyStart(appWidgetId), RadarWidgetConfig.DEFAULT_START_MIN),
            endOffsetMin = p.getInt(keyEnd(appWidgetId), RadarWidgetConfig.DEFAULT_END_MIN),
            topOverlay = RadarTopOverlay.fromKey(p.getString(keyTopOverlay(appWidgetId), null)),
        ).normalized()
    }

    fun save(context: Context, appWidgetId: Int, config: RadarWidgetConfig) {
        if (appWidgetId == AppWidgetManager.INVALID_APPWIDGET_ID) return
        val norm = config.normalized()
        prefs(context).edit()
            .putBoolean(keyAnimate(appWidgetId), norm.animate)
            .putInt(keyStart(appWidgetId), norm.startOffsetMin)
            .putInt(keyEnd(appWidgetId), norm.endOffsetMin)
            .putString(keyTopOverlay(appWidgetId), norm.topOverlay.key)
            .apply()
        _version.value = _version.value + 1
    }

    fun delete(context: Context, appWidgetIds: IntArray) {
        if (appWidgetIds.isEmpty()) return
        val editor = prefs(context).edit()
        for (id in appWidgetIds) {
            editor
                .remove(keyAnimate(id))
                .remove(keyStart(id))
                .remove(keyEnd(id))
                .remove(keyTopOverlay(id))
        }
        editor.apply()
        _version.value = _version.value + 1
    }

    @Composable
    fun observe(context: Context, appWidgetId: Int): RadarWidgetConfig {
        _version.collectAsState().value
        return get(context, appWidgetId)
    }
}
