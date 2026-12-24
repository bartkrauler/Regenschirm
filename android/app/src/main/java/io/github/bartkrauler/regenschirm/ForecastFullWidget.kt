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
import androidx.glance.layout.ColumnScope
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
import io.github.bartkrauler.regenschirm.widget.WidgetStormOrange
import io.github.bartkrauler.regenschirm.widget.WidgetSurfacePalette
import io.github.bartkrauler.regenschirm.widget.WidgetSurfaceStrip
import io.github.bartkrauler.regenschirm.widget.StaleNote
import io.github.bartkrauler.regenschirm.widget.WidgetText
import io.github.bartkrauler.regenschirm.widget.openAppAction
import io.github.bartkrauler.regenschirm.widget.shortPlace
import io.github.bartkrauler.regenschirm.widget.shortTemp
import io.github.bartkrauler.regenschirm.widget.weatherWidgetTint
import io.github.bartkrauler.regenschirm.widget.widgetLabelStyle
import io.github.bartkrauler.regenschirm.widget.widgetTempStyle
import uniffi.regenschirm_ffi.FfiWidgetSnapshot

/**
 * Combined widget: now, next 24 h and the multi-day outlook in one card.
 * Height drives the layout: hourly strip only below 260 dp, day columns from
 * 260 dp, and stacked day rows only on tall narrow sizes (from 320 dp high
 * when narrower than 250 dp) so wide widgets keep the preview's columns.
 */
class ForecastFullWidget : GlanceAppWidget() {
    override val sizeMode: SizeMode = SizeMode.Exact

    override suspend fun provideGlance(context: Context, id: GlanceId) {
        WidgetDataCache.get(context)
        provideContent {
            val snapshot = WidgetDataCache.observe()
            RegenschirmWidgetTheme {
                ForecastFullContent(snapshot)
            }
        }
    }
}

class ForecastFullWidgetReceiver : BaseRegenschirmWidgetReceiver() {
    override val glanceAppWidget: GlanceAppWidget = ForecastFullWidget()
}

@Composable
private fun ForecastFullContent(snapshot: FfiWidgetSnapshot?) {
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
        val highLow = highLowText(snapshot)
        Header(snapshot, civil, palette, highLow)
        Spacer(GlanceModifier.height(8.dp))
        val showDaily = size.height >= 260.dp
        val stackDaily = showDaily && useFullDailyRows(size)
        HourlyStrip(
            snapshot = snapshot,
            civil = civil,
            palette = palette,
            size = size,
            modifier = if (stackDaily) {
                GlanceModifier.fillMaxWidth()
            } else {
                GlanceModifier.fillMaxWidth().defaultWeight()
            },
        )
        if (showDaily) {
            Spacer(GlanceModifier.height(6.dp))
            if (stackDaily) {
                DailyRows(snapshot, civil, palette, size)
            } else {
                DailyColumns(snapshot, civil, palette, size)
            }
        }
    }
}

internal fun useFullDailyRows(size: androidx.compose.ui.unit.DpSize): Boolean =
    size.height >= 320.dp && size.width < 250.dp

@Composable
private fun Header(
    snapshot: FfiWidgetSnapshot,
    civil: Boolean,
    palette: WidgetSurfacePalette,
    highLow: String,
) {
    val alert = alertOrNowcast(snapshot, civil)
    val secondary = alert ?: snapshot.condition
    val secondaryColor = when {
        civil -> palette.onSurface
        !snapshot.rainNowcast.isNullOrBlank() -> WidgetSkyBlue
        !snapshot.stormNowcast.isNullOrBlank() -> WidgetStormOrange
        else -> palette.onMuted
    }
    Row(
        modifier = GlanceModifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Image(
            provider = ImageProvider(weatherIconRes(snapshot.icon)),
            contentDescription = snapshot.condition,
            modifier = GlanceModifier.size(34.dp),
        )
        Spacer(GlanceModifier.width(8.dp))
        WidgetText(
            shortTemp(snapshot.tempText),
            civilAlert = civil,
            style = widgetTempStyle(30),
            color = palette.onSurface,
        )
        Spacer(GlanceModifier.width(10.dp))
        Column(modifier = GlanceModifier.defaultWeight()) {
            WidgetText(
                shortPlace(snapshot.place),
                civilAlert = civil,
                style = widgetLabelStyle(13, FontWeight.Medium),
                color = palette.onSurface,
            )
            WidgetText(
                secondary,
                civilAlert = civil,
                style = widgetLabelStyle(11),
                color = secondaryColor,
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
}

@Composable
private fun HourlyStrip(
    snapshot: FfiWidgetSnapshot,
    civil: Boolean,
    palette: WidgetSurfacePalette,
    size: androidx.compose.ui.unit.DpSize,
    modifier: GlanceModifier,
) {
    val columns = ((size.width - 36.dp) / 50.dp).toInt().coerceIn(4, 7)
    WidgetSurfaceStrip(
        background = palette.strip,
        modifier = modifier,
    ) {
        Row(
            modifier = GlanceModifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            selectEvenly(snapshot.next24h, columns).forEach { hour ->
                HourColumn(hour, civil, palette, GlanceModifier.defaultWeight())
            }
        }
    }
}

@Composable
private fun ColumnScope.DailyColumns(
    snapshot: FfiWidgetSnapshot,
    civil: Boolean,
    palette: WidgetSurfacePalette,
    size: androidx.compose.ui.unit.DpSize,
) {
    val columns = ((size.width - 36.dp) / 54.dp).toInt().coerceIn(4, 7)
    WidgetSurfaceStrip(
        background = palette.strip,
        modifier = GlanceModifier.fillMaxWidth().defaultWeight(),
    ) {
        Row(
            modifier = GlanceModifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            snapshot.daily.take(columns).forEach { day ->
                Column(
                    modifier = GlanceModifier.defaultWeight(),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    WidgetText(
                        day.weekday,
                        civilAlert = civil,
                        style = widgetLabelStyle(11, FontWeight.Medium),
                        color = palette.onMuted,
                    )
                    Image(
                        provider = ImageProvider(weatherIconRes(day.icon)),
                        contentDescription = null,
                        modifier = GlanceModifier.size(22.dp),
                    )
                    WidgetText(
                        shortTemp(day.tmaxText),
                        civilAlert = civil,
                        style = widgetLabelStyle(13, FontWeight.Bold),
                        color = palette.onSurface,
                    )
                    WidgetText(
                        shortTemp(day.tminText),
                        civilAlert = civil,
                        style = widgetLabelStyle(11),
                        color = palette.onMuted,
                    )
                    if (day.probMax >= 10.0) {
                        WidgetText(
                            "${day.probMax.toInt()} %",
                            civilAlert = civil,
                            style = widgetLabelStyle(9, FontWeight.Medium),
                            color = if (civil) palette.onSurface else WidgetSkyBlue,
                        )
                    } else {
                        Spacer(GlanceModifier.height(12.dp))
                    }
                }
            }
        }
    }
}

@Composable
private fun ColumnScope.DailyRows(
    snapshot: FfiWidgetSnapshot,
    civil: Boolean,
    palette: WidgetSurfacePalette,
    size: androidx.compose.ui.unit.DpSize,
) {
    val rows = ((size.height - 182.dp) / 30.dp).toInt().coerceIn(3, 8)
    WidgetSurfaceStrip(
        background = palette.strip,
        modifier = GlanceModifier.fillMaxWidth().defaultWeight(),
    ) {
        Column(modifier = GlanceModifier.fillMaxSize()) {
            snapshot.daily.take(rows).forEach { day ->
                Row(
                    modifier = GlanceModifier.fillMaxWidth().defaultWeight(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Box(modifier = GlanceModifier.width(36.dp)) {
                        WidgetText(
                            day.weekday,
                            civilAlert = civil,
                            style = widgetLabelStyle(12, FontWeight.Medium),
                            color = palette.onSurface,
                        )
                    }
                    Image(
                        provider = ImageProvider(weatherIconRes(day.icon)),
                        contentDescription = null,
                        modifier = GlanceModifier.size(20.dp),
                    )
                    Spacer(GlanceModifier.width(8.dp))
                    Box(modifier = GlanceModifier.width(40.dp)) {
                        if (day.probMax >= 10.0) {
                            WidgetText(
                                "${day.probMax.toInt()} %",
                                civilAlert = civil,
                                style = widgetLabelStyle(10, FontWeight.Medium),
                                color = if (civil) palette.onSurface else WidgetSkyBlue,
                            )
                        }
                    }
                    Spacer(GlanceModifier.defaultWeight())
                    WidgetText(
                        shortTemp(day.tmaxText),
                        civilAlert = civil,
                        style = widgetLabelStyle(12, FontWeight.Bold),
                        color = palette.onSurface,
                    )
                    Spacer(GlanceModifier.width(4.dp))
                    WidgetText(
                        shortTemp(day.tminText),
                        civilAlert = civil,
                        style = widgetLabelStyle(11),
                        color = palette.onMuted,
                    )
                }
            }
        }
    }
}
