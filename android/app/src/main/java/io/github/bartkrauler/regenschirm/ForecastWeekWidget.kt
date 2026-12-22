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
import io.github.bartkrauler.regenschirm.widget.WidgetSkyBlue
import io.github.bartkrauler.regenschirm.widget.WidgetSurfaceStrip
import io.github.bartkrauler.regenschirm.widget.StaleNote
import io.github.bartkrauler.regenschirm.widget.WidgetText
import io.github.bartkrauler.regenschirm.widget.openAppAction
import io.github.bartkrauler.regenschirm.widget.shortPlace
import io.github.bartkrauler.regenschirm.widget.shortTemp
import io.github.bartkrauler.regenschirm.widget.weatherWidgetTint
import io.github.bartkrauler.regenschirm.widget.widgetLabelStyle
import uniffi.regenschirm_ffi.FfiWidgetSnapshot

/**
 * Multi-day forecast widget: day columns on wide/short sizes or a growing row
 * list on taller sizes. Shows up to ten days from the core snapshot and only
 * prints precipitation probability from 10 % upwards.
 */
class ForecastWeekWidget : GlanceAppWidget() {
    override val sizeMode: SizeMode = SizeMode.Exact

    override suspend fun provideGlance(context: Context, id: GlanceId) {
        WidgetDataCache.get(context)
        provideContent {
            val snapshot = WidgetDataCache.observe()
            RegenschirmWidgetTheme {
                ForecastWeekContent(snapshot)
            }
        }
    }
}

class ForecastWeekWidgetReceiver : BaseRegenschirmWidgetReceiver() {
    override val glanceAppWidget: GlanceAppWidget = ForecastWeekWidget()
}

@Composable
private fun ForecastWeekContent(snapshot: FfiWidgetSnapshot?) {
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
        Row(
            modifier = GlanceModifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Image(
                provider = ImageProvider(weatherIconRes(snapshot.icon)),
                contentDescription = snapshot.condition,
                modifier = GlanceModifier.size(22.dp),
            )
            Spacer(GlanceModifier.width(8.dp))
            Column(modifier = GlanceModifier.defaultWeight()) {
                WidgetText(
                    shortPlace(snapshot.place),
                    civilAlert = civil,
                    style = widgetLabelStyle(14, FontWeight.Medium),
                    color = palette.onSurface,
                )
                StaleNote(snapshot, palette.onMuted)
            }
            Spacer(GlanceModifier.width(8.dp))
            WidgetText(
                shortTemp(snapshot.tempText),
                civilAlert = civil,
                style = widgetLabelStyle(13, FontWeight.Bold),
                color = palette.onMuted,
            )
        }
        Spacer(GlanceModifier.height(8.dp))
        val size = LocalSize.current
        val listMode = size.height >= 165.dp
        if (listMode) {
            val rows = ((size.height - 76.dp) / 30.dp).toInt().coerceIn(5, 10)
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
                            Box(modifier = GlanceModifier.width(38.dp)) {
                                WidgetText(
                                    day.weekday,
                                    civilAlert = civil,
                                    style = widgetLabelStyle(12, FontWeight.Medium),
                                    color = palette.onSurface,
                                    maxLines = 1,
                                )
                            }
                            Image(
                                provider = ImageProvider(weatherIconRes(day.icon)),
                                contentDescription = null,
                                modifier = GlanceModifier.size(20.dp),
                            )
                            Spacer(GlanceModifier.defaultWeight())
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
        } else {
            val cols = ((size.width - 36.dp) / 54.dp).toInt().coerceIn(5, 7)
            WidgetSurfaceStrip(
                background = palette.strip,
                modifier = GlanceModifier.fillMaxWidth().defaultWeight(),
            ) {
                Row(
                    modifier = GlanceModifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    snapshot.daily.take(cols).forEach { day ->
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
                                modifier = GlanceModifier.size(24.dp),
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
    }
}
