/**
 * Next-24-hours widget. Short sizes render a horizontal strip of 5-8 evenly
 * spaced hours; taller sizes switch to a vertical list with wind (on wide
 * sizes) and the core's hourly summary.
 */
package io.github.bartkrauler.regenschirm

import android.content.Context
import androidx.compose.runtime.Composable
import androidx.compose.ui.unit.dp
import androidx.glance.GlanceId
import androidx.glance.GlanceModifier
import androidx.glance.Image
import androidx.glance.ImageProvider
import androidx.glance.LocalSize
import androidx.glance.appwidget.GlanceAppWidget
import androidx.glance.appwidget.SizeMode
import androidx.glance.appwidget.provideContent
import androidx.glance.layout.Alignment
import androidx.glance.layout.Box
import androidx.glance.layout.Column
import androidx.glance.layout.Row
import androidx.glance.layout.Spacer
import androidx.glance.layout.fillMaxSize
import androidx.glance.layout.fillMaxWidth
import androidx.glance.layout.height
import androidx.glance.layout.size
import androidx.glance.layout.width
import androidx.glance.text.FontWeight
import io.github.bartkrauler.regenschirm.core.weatherIconRes
import io.github.bartkrauler.regenschirm.ui.BaseRegenschirmWidgetReceiver
import io.github.bartkrauler.regenschirm.widget.ExpressiveWidgetBox
import io.github.bartkrauler.regenschirm.widget.RegenschirmWidgetTheme
import io.github.bartkrauler.regenschirm.widget.WidgetDataCache
import io.github.bartkrauler.regenschirm.widget.WidgetPill
import io.github.bartkrauler.regenschirm.widget.WidgetSkyBlue
import io.github.bartkrauler.regenschirm.widget.WidgetSurfaceStrip
import io.github.bartkrauler.regenschirm.widget.StaleNote
import io.github.bartkrauler.regenschirm.widget.WidgetText
import io.github.bartkrauler.regenschirm.widget.openAppAction
import io.github.bartkrauler.regenschirm.widget.shortPlace
import io.github.bartkrauler.regenschirm.widget.shortTemp
import io.github.bartkrauler.regenschirm.widget.weatherWidgetTint
import io.github.bartkrauler.regenschirm.widget.widgetLabelStyle
import kotlin.math.roundToInt
import uniffi.regenschirm_ffi.FfiHourlyRecord
import uniffi.regenschirm_ffi.FfiWidgetSnapshot

/** Widget 2 — the next 24 hours, one strip or a growing vertical list. */
class Forecast24hWidget : GlanceAppWidget() {
    override val sizeMode: SizeMode = SizeMode.Exact

    override suspend fun provideGlance(context: Context, id: GlanceId) {
        WidgetDataCache.get(context)
        provideContent {
            val snapshot = WidgetDataCache.observe()
            RegenschirmWidgetTheme {
                Forecast24hContent(snapshot)
            }
        }
    }
}

class Forecast24hWidgetReceiver : BaseRegenschirmWidgetReceiver() {
    override val glanceAppWidget: GlanceAppWidget = Forecast24hWidget()
}

/** Evenly spread `count` entries across the list (first and last included). */
internal fun <T> selectEvenly(
    items: List<T>,
    count: Int,
): List<T> {
    if (items.isEmpty() || count <= 0) return emptyList()
    if (items.size <= count) return items
    if (count == 1) return listOf(items.first())
    return (0 until count).map { index ->
        val at = (index.toDouble() * (items.size - 1) / (count - 1)).roundToInt()
        items[at]
    }
}

@Composable
private fun Forecast24hContent(snapshot: FfiWidgetSnapshot?) {
    val civil = snapshot?.hasActiveCivilAlert == true
    val (tint, alpha) = weatherWidgetTint(snapshot?.icon)
    ExpressiveWidgetBox(
        civilAlert = civil,
        onClick = openAppAction(),
        tintColor = tint,
        tintAlpha = alpha,
    ) { palette ->
        if (snapshot == null) {
            WidgetText(androidx.glance.LocalContext.current.getString(R.string.app_name), civilAlert = false, style = widgetLabelStyle(14))
            return@ExpressiveWidgetBox
        }
        val size = LocalSize.current
        val highLow = listOfNotNull(
            snapshot.todayMaxText?.let(::shortTemp),
            snapshot.todayMinText?.let(::shortTemp),
        ).joinToString(" / ")
        Row(
            modifier = GlanceModifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Image(
                provider = ImageProvider(weatherIconRes(snapshot.icon)),
                contentDescription = snapshot.condition,
                modifier = GlanceModifier.size(30.dp),
            )
            Spacer(GlanceModifier.width(8.dp))
            Column(modifier = GlanceModifier.defaultWeight()) {
                WidgetText(
                    shortPlace(snapshot.place),
                    civilAlert = civil,
                    style = widgetLabelStyle(14, FontWeight.Medium),
                    color = palette.onSurface,
                )
                WidgetText(
                    "${shortTemp(snapshot.tempText)} · ${snapshot.condition}",
                    civilAlert = civil,
                    style = widgetLabelStyle(11),
                    color = palette.onMuted,
                )
                StaleNote(snapshot, palette.onMuted)
            }
            Spacer(GlanceModifier.width(8.dp))
            if (highLow.isNotBlank()) {
                WidgetPill(
                    text = highLow,
                    background = palette.strip,
                    foreground = palette.onSurface,
                )
            }
        }
        Spacer(GlanceModifier.height(8.dp))
        if (size.height < 240.dp) {
            val count = ((size.width - 36.dp) / 52.dp).toInt().coerceIn(5, 8)
            val hours = selectEvenly(snapshot.next24h, count)
            WidgetSurfaceStrip(
                background = palette.strip,
                modifier = GlanceModifier.fillMaxWidth().defaultWeight(),
            ) {
                Row(
                    modifier = GlanceModifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    hours.forEach { hour ->
                        HourColumn(hour, civil, palette, GlanceModifier.defaultWeight())
                    }
                }
            }
        } else {
            if (snapshot.hourlySummary.isNotBlank()) {
                WidgetText(
                    snapshot.hourlySummary,
                    civilAlert = civil,
                    style = widgetLabelStyle(11),
                    color = palette.onMuted,
                )
                Spacer(GlanceModifier.height(4.dp))
            }
            val rows = ((size.height - 96.dp) / 32.dp).toInt().coerceIn(4, 12)
            val hours = selectEvenly(snapshot.next24h, rows)
            WidgetSurfaceStrip(
                background = palette.strip,
                modifier = GlanceModifier.fillMaxWidth().defaultWeight(),
            ) {
                Column(modifier = GlanceModifier.fillMaxSize()) {
                    hours.forEach { hour ->
                        Row(
                            modifier = GlanceModifier.fillMaxWidth().defaultWeight(),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Box(modifier = GlanceModifier.width(38.dp)) {
                                WidgetText(
                                    hour.timeText,
                                    civilAlert = civil,
                                    style = widgetLabelStyle(11),
                                    color = palette.onMuted,
                                )
                            }
                            Image(
                                provider = ImageProvider(weatherIconRes(hour.icon)),
                                contentDescription = null,
                                modifier = GlanceModifier.size(20.dp),
                            )
                            Spacer(GlanceModifier.width(6.dp))
                            Box(modifier = GlanceModifier.width(38.dp)) {
                                val probability = hour.precipProb
                                if (probability != null && probability > 0.0) {
                                    WidgetText(
                                        "${probability.toInt()} %",
                                        civilAlert = civil,
                                        style = widgetLabelStyle(10, FontWeight.Medium),
                                        color = if (civil) palette.onSurface else WidgetSkyBlue,
                                    )
                                }
                            }
                            Spacer(GlanceModifier.defaultWeight())
                            if (size.width >= 300.dp) {
                                WidgetText(
                                    hour.windText.orEmpty(),
                                    civilAlert = civil,
                                    style = widgetLabelStyle(10),
                                    color = palette.onMuted,
                                )
                                Spacer(GlanceModifier.width(8.dp))
                            }
                            WidgetText(
                                shortTemp(hour.tempText),
                                civilAlert = civil,
                                style = widgetLabelStyle(12, FontWeight.Bold),
                                color = palette.onSurface,
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
internal fun HourColumn(
    hour: FfiHourlyRecord,
    civil: Boolean,
    palette: io.github.bartkrauler.regenschirm.widget.WidgetSurfacePalette,
    modifier: GlanceModifier,
) {
    Column(
        modifier = modifier,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        WidgetText(
            hour.timeText,
            civilAlert = civil,
            style = widgetLabelStyle(10),
            color = palette.onMuted,
        )
        Spacer(GlanceModifier.height(2.dp))
        Image(
            provider = ImageProvider(weatherIconRes(hour.icon)),
            contentDescription = null,
            modifier = GlanceModifier.size(26.dp),
        )
        Spacer(GlanceModifier.height(2.dp))
        WidgetText(
            shortTemp(hour.tempText),
            civilAlert = civil,
            style = widgetLabelStyle(12, FontWeight.Bold),
            color = palette.onSurface,
        )
        val probability = hour.precipProb
        if (probability != null && probability > 0.0) {
            WidgetText(
                "${probability.toInt()} %",
                civilAlert = civil,
                style = widgetLabelStyle(9, FontWeight.Medium),
                color = if (civil) palette.onSurface else WidgetSkyBlue,
            )
        } else {
            Spacer(GlanceModifier.height(12.dp))
        }
    }
}
