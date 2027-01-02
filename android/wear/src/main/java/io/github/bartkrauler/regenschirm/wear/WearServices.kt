/**
 * Watch surface endpoints: one Material 3 tile, temperature, rain and
 * UV/AQI/pollen complication services. Each request reads the shared Rust
 * snapshot through `core-android`'s [awaitWidgetSnapshot] (60 s cache, soft
 * timeout, redraw callback) so replies stay within the system budget; taps open
 * [MainActivity]. The tile asks for a 15-minute freshness refresh.
 */
package io.github.bartkrauler.regenschirm.wear

import android.content.ComponentName
import androidx.wear.protolayout.material3.MaterialScope
import androidx.wear.protolayout.material3.primaryLayout
import androidx.wear.protolayout.material3.text
import androidx.wear.tiles.Material3TileService
import androidx.wear.tiles.RequestBuilders
import androidx.wear.tiles.TileBuilders
import androidx.wear.tiles.TileService
import androidx.wear.watchface.complications.data.ComplicationData
import androidx.wear.watchface.complications.data.ComplicationType
import androidx.wear.watchface.complications.data.NoDataComplicationData
import androidx.wear.watchface.complications.data.PlainComplicationText
import androidx.wear.watchface.complications.data.RangedValueComplicationData
import androidx.wear.watchface.complications.data.ShortTextComplicationData
import androidx.wear.watchface.complications.datasource.ComplicationDataSourceUpdateRequester
import androidx.wear.watchface.complications.datasource.ComplicationRequest
import androidx.wear.watchface.complications.datasource.SuspendingComplicationDataSourceService
import io.github.bartkrauler.regenschirm.R
import io.github.bartkrauler.regenschirm.core.awaitWidgetSnapshot

/** Wear Tile: current weather, 4-hour preview, rain nowcast, warning badge. */
class RegenschirmTileService : Material3TileService() {
    override suspend fun MaterialScope.tileResponse(
        requestParams: RequestBuilders.TileRequest,
    ): TileBuilders.Tile {
        val scopeRef = this
        val snapshot = awaitWidgetSnapshot(applicationContext) {
            runCatching {
                TileService.getUpdater(applicationContext)
                    .requestUpdate(RegenschirmTileService::class.java)
            }
        }
        val temp = snapshot?.tempText?.ifBlank { "–" } ?: "–"
        val preview = snapshot?.nextHours?.take(4)?.joinToString("  ") { hour ->
            "${hour.timeText} ${hour.tempText ?: "–"}"
        }.orEmpty()
        val warning = snapshot?.warning?.let { "\u26A0 $it" }.orEmpty()
        // `temp` already sits in the main slot; do not print it twice.
        val contentText = listOfNotNull(
            preview.ifBlank { null }, snapshot?.rainNowcast, warning.ifBlank { null },
        ).joinToString("\n")
        fun ls(value: String) = androidx.wear.protolayout.types.LayoutString(value)
        val element = primaryLayout(
            titleSlot = { scopeRef.text(ls(snapshot?.place?.ifBlank { applicationContext.getString(R.string.app_name) } ?: applicationContext.getString(R.string.app_name))) },
            mainSlot = {
                scopeRef.text(
                    ls(
                        listOfNotNull(temp, snapshot?.condition?.ifBlank { null })
                            .joinToString(" \u00B7 ").ifBlank { " " },
                    ),
                )
            },
            bottomSlot = { scopeRef.text(ls(contentText.ifBlank { " " })) },
        )
        return TileBuilders.Tile.Builder()
            .setTileTimeline(
                androidx.wear.protolayout.TimelineBuilders.Timeline.fromLayoutElement(element),
            )
            .setFreshnessIntervalMillis(15 * 60 * 1000)
            .build()
    }
}

/** Temperature complication (ranged value + short text fallback). */
class TemperatureComplicationService : SuspendingComplicationDataSourceService() {
    override suspend fun onComplicationRequest(
        request: ComplicationRequest,
    ): ComplicationData {
        val snapshot = awaitWidgetSnapshot(applicationContext) {
            requestComplicationUpdate(TemperatureComplicationService::class.java)
        }
        val temp = snapshot?.tempC
        val tempText = snapshot?.tempText?.ifBlank { "–" } ?: "–"
        val tapIntent = complicationTapIntent()
        val text = PlainComplicationText.Builder(tempText).build()
        val title = PlainComplicationText.Builder("Temperature").build()
        return when {
            request.complicationType == ComplicationType.RANGED_VALUE && temp != null ->
                RangedValueComplicationData.Builder(
                    temp.coerceIn(-30.0, 40.0).toFloat(), -30f, 40f, text,
                )
                    .setTitle(title)
                    .setText(text)
                    .setTapAction(tapIntent)
                    .build()
            request.complicationType == ComplicationType.SHORT_TEXT ->
                ShortTextComplicationData.Builder(text, title)
                    .setTapAction(tapIntent)
                    .build()
            else -> NoDataComplicationData()
        }
    }

    override fun getPreviewData(type: ComplicationType): ComplicationData {
        val text = PlainComplicationText.Builder("21\u00B0").build()
        val title = PlainComplicationText.Builder("Temperature").build()
        return if (type == ComplicationType.RANGED_VALUE) {
            RangedValueComplicationData.Builder(21f, -30f, 40f, text)
                .setTitle(title)
                .setText(text)
                .build()
        } else {
            ShortTextComplicationData.Builder(text, title).build()
        }
    }
}

/** Rain/thunderstorm nowcast complication (short text). */
class RainComplicationService : SuspendingComplicationDataSourceService() {
    override suspend fun onComplicationRequest(
        request: ComplicationRequest,
    ): ComplicationData {
        val snapshot = awaitWidgetSnapshot(applicationContext) {
            requestComplicationUpdate(RainComplicationService::class.java)
        }
        val text = snapshot?.rainNowcastShort ?: snapshot?.stormNowcastShort ?: "–"
        return ShortTextComplicationData.Builder(
            PlainComplicationText.Builder(text).build(),
            PlainComplicationText.Builder(
                snapshot?.rainNowcast ?: snapshot?.stormNowcast ?: "Rain",
            ).build(),
        )
            .setTapAction(complicationTapIntent())
            .build()
    }

    override fun getPreviewData(type: ComplicationType): ComplicationData =
        ShortTextComplicationData.Builder(
            PlainComplicationText.Builder("Rain").build(),
            PlainComplicationText.Builder("Rain").build(),
        ).build()
}

/** UV / AQI / pollen complication (ranged value, UV preferred). */
class UvAqiPollenComplicationService : SuspendingComplicationDataSourceService() {
    override suspend fun onComplicationRequest(
        request: ComplicationRequest,
    ): ComplicationData {
        val snapshot = awaitWidgetSnapshot(applicationContext) {
            requestComplicationUpdate(UvAqiPollenComplicationService::class.java)
        }
        val uv = snapshot?.uvIndex
        val aqi = snapshot?.aqi
        val aqiValue = snapshot?.aqiValue
        val tapIntent = complicationTapIntent()
        val ranged = when {
            uv != null -> Triple(uv.coerceIn(0.0, 12.0), 0f, 12f) to
                ("UV ${uv.toInt()}" to "UV")
            aqiValue != null -> Triple((aqi ?: 0.0).coerceIn(0.0, 120.0), 0f, 120f) to
                ("AQHI $aqiValue" to "AQHI")
            aqi != null -> Triple(aqi.coerceIn(0.0, 120.0), 0f, 120f) to
                ("AQI ${aqi.toInt()}" to "AQI")
            else -> null
        }
        // The short-text fallback must name whichever metric it actually shows.
        val short = uvAqiPollenLabel(uv, aqi, snapshot?.pollenLabel, aqiValue)
        return when {
            request.complicationType == ComplicationType.RANGED_VALUE && ranged != null -> {
                val (value, min, max) = ranged.first
                val label = ranged.second
                val text = PlainComplicationText.Builder(label.first).build()
                RangedValueComplicationData.Builder(value.toFloat(), min, max, text)
                    .setTitle(PlainComplicationText.Builder(label.second).build())
                    .setText(text)
                    .setTapAction(tapIntent)
                    .build()
            }
            request.complicationType == ComplicationType.SHORT_TEXT ->
                ShortTextComplicationData.Builder(
                    PlainComplicationText.Builder(compactShortText(short.first)).build(),
                    PlainComplicationText.Builder(short.second).build(),
                )
                    .setTapAction(tapIntent)
                    .build()
            else -> NoDataComplicationData()
        }
    }

    override fun getPreviewData(type: ComplicationType): ComplicationData {
        val text = PlainComplicationText.Builder("UV 3").build()
        val title = PlainComplicationText.Builder("UV").build()
        return if (type == ComplicationType.RANGED_VALUE) {
            RangedValueComplicationData.Builder(3f, 0f, 12f, text)
                .setTitle(title)
                .setText(text)
                .build()
        } else {
            ShortTextComplicationData.Builder(text, title).build()
        }
    }
}

private fun SuspendingComplicationDataSourceService.complicationTapIntent() =
    android.app.PendingIntent.getActivity(
        this,
        0,
        android.content.Intent(this, MainActivity::class.java),
        android.app.PendingIntent.FLAG_UPDATE_CURRENT or android.app.PendingIntent.FLAG_IMMUTABLE,
    )

/** Ask Wear to re-query this complication after a timed-out snapshot refresh completes. */
private fun SuspendingComplicationDataSourceService.requestComplicationUpdate(
    service: Class<out SuspendingComplicationDataSourceService>,
) {
    runCatching {
        ComplicationDataSourceUpdateRequester.create(
            applicationContext,
            ComponentName(applicationContext, service),
        ).requestUpdateAll()
    }
}

/** Shorten long pollen labels for the small short-text slot. */
internal fun compactShortText(label: String): String =
    if (label.length <= 7) label else label.substringBefore(' ').trimEnd(':').take(7)

/** (text, title) for the UV/AQI/pollen short-text complication. */
internal fun uvAqiPollenLabel(
    uv: Double?,
    aqi: Double?,
    pollen: String?,
    aqiValue: String? = null,
): Pair<String, String> = when {
    uv != null -> "UV ${uv.toInt()}" to "UV"
    aqiValue != null -> (if (aqiValue.length > 2) "AQHI$aqiValue" else "AQHI $aqiValue") to "AQHI"
    aqi != null -> "AQI ${aqi.toInt()}" to "AQI"
    else -> (pollen ?: "–") to "Pollen"
}
