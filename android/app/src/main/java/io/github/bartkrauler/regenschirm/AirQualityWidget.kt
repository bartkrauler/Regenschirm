/**
 * Air quality widget: 2x1 pill or 2x2 card with AQI value, band pill and a
 * bitmap gauge rendered by [WidgetAqiBar]. Tapping deep-links into the app's
 * air-quality metric detail sheet.
 */
package io.github.bartkrauler.regenschirm

import android.content.Context
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import androidx.glance.ColorFilter
import androidx.glance.GlanceId
import androidx.glance.GlanceModifier
import androidx.glance.Image
import androidx.glance.ImageProvider
import androidx.glance.LocalSize
import androidx.glance.appwidget.GlanceAppWidget
import androidx.glance.appwidget.SizeMode
import androidx.glance.appwidget.provideContent
import androidx.glance.layout.Alignment
import androidx.glance.layout.Column
import androidx.glance.layout.Row
import androidx.glance.layout.Spacer
import androidx.glance.layout.fillMaxWidth
import androidx.glance.layout.height
import androidx.glance.layout.size
import androidx.glance.layout.width
import androidx.glance.text.FontWeight
import androidx.glance.text.TextAlign
import androidx.glance.unit.ColorProvider
import androidx.glance.layout.ContentScale
import io.github.bartkrauler.regenschirm.core.metricIconRes
import io.github.bartkrauler.regenschirm.ui.BaseRegenschirmWidgetReceiver
import io.github.bartkrauler.regenschirm.ui.hexColor
import io.github.bartkrauler.regenschirm.widget.ExpressiveWidgetBox
import io.github.bartkrauler.regenschirm.widget.RegenschirmWidgetTheme
import io.github.bartkrauler.regenschirm.widget.WidgetDataCache
import io.github.bartkrauler.regenschirm.widget.WidgetPill
import io.github.bartkrauler.regenschirm.widget.WidgetText
import io.github.bartkrauler.regenschirm.widget.onSaturatedColor
import io.github.bartkrauler.regenschirm.widget.openAppAction
import io.github.bartkrauler.regenschirm.widget.widgetLabelStyle
import io.github.bartkrauler.regenschirm.widget.widgetTempStyle
import uniffi.regenschirm_ffi.FfiMetricKind
import uniffi.regenschirm_ffi.FfiWidgetSnapshot

/** Widget 4 — air quality pill (2x1) or AQI card (2x2). */
class AirQualityWidget : GlanceAppWidget() {
    override val sizeMode: SizeMode = SizeMode.Exact

    override suspend fun provideGlance(context: Context, id: GlanceId) {
        WidgetDataCache.get(context)
        provideContent {
            val snapshot = WidgetDataCache.observe()
            RegenschirmWidgetTheme {
                AirQualityContent(snapshot)
            }
        }
    }
}

class AirQualityWidgetReceiver : BaseRegenschirmWidgetReceiver() {
    override val glanceAppWidget: GlanceAppWidget = AirQualityWidget()
}

@Composable
private fun AirQualityContent(snapshot: FfiWidgetSnapshot?) {
    val civil = snapshot?.hasActiveCivilAlert == true
    val aqiColor = hexColor(snapshot?.aqiToneHex) ?: Color(0xFF22C55E)
    val compact = LocalSize.current.height < 115.dp
    ExpressiveWidgetBox(
        civilAlert = civil,
        onClick = openAppAction(metricKind = "air-quality"),
        tintColor = aqiColor,
        tintAlpha = 0.18f,
        verticalAlignment = if (compact) Alignment.CenterVertically else Alignment.Top,
        horizontalAlignment = Alignment.Start,
        padding = if (compact) 12.dp else 14.dp,
    ) { palette ->
        if (snapshot == null) {
            WidgetText(androidx.glance.LocalContext.current.getString(R.string.app_name), civilAlert = false, style = widgetLabelStyle(14))
            return@ExpressiveWidgetBox
        }
        val aqi = snapshot.aqi
        val aqiText = snapshot.aqiValue ?: aqi?.toInt()?.toString() ?: "–"
        val label = snapshot.aqiLabel.orEmpty()
        if (compact) {
            Row(
                modifier = GlanceModifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Image(
                    provider = ImageProvider(metricIconRes(FfiMetricKind.AIR_QUALITY)),
                    contentDescription = null,
                    colorFilter = ColorFilter.tint(ColorProvider(aqiColor)),
                    modifier = GlanceModifier.size(20.dp),
                )
                Spacer(GlanceModifier.width(6.dp))
                WidgetText(
                    aqiText,
                    civilAlert = civil,
                    style = widgetTempStyle(24),
                    color = palette.onSurface,
                )
                Spacer(GlanceModifier.width(8.dp))
                if (label.isNotBlank()) {
                    Spacer(GlanceModifier.defaultWeight())
                    WidgetPill(
                        text = label,
                        background = ColorProvider(aqiColor),
                        foreground = ColorProvider(onSaturatedColor(aqiColor)),
                    )
                }
            }
            Spacer(GlanceModifier.height(8.dp))
            Image(
                provider = ImageProvider(WidgetAqiBar.render(aqi)),
                contentDescription = label.ifBlank { null },
                contentScale = ContentScale.FillBounds,
                modifier = GlanceModifier.fillMaxWidth().height(12.dp),
            )
        } else {
            Row(
                modifier = GlanceModifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Image(
                    provider = ImageProvider(metricIconRes(FfiMetricKind.AIR_QUALITY)),
                    contentDescription = null,
                    colorFilter = ColorFilter.tint(ColorProvider(aqiColor)),
                    modifier = GlanceModifier.size(16.dp),
                )
                Spacer(GlanceModifier.width(6.dp))
                WidgetText(
                    text = androidx.glance.LocalContext.current.getString(R.string.widget_air_quality_title),
                    civilAlert = civil,
                    style = widgetLabelStyle(12, FontWeight.Medium),
                    color = palette.onMuted,
                    modifier = GlanceModifier.defaultWeight(),
                )
            }
            Column(
                modifier = GlanceModifier.fillMaxWidth().defaultWeight(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                WidgetText(
                    aqiText,
                    civilAlert = civil,
                    style = widgetTempStyle(38),
                    color = palette.onSurface,
                )
                Spacer(GlanceModifier.height(4.dp))
                if (label.isNotBlank()) {
                    WidgetPill(
                        text = label,
                        background = ColorProvider(aqiColor),
                        foreground = ColorProvider(onSaturatedColor(aqiColor)),
                    )
                }
            }
            Image(
                provider = ImageProvider(WidgetAqiBar.render(aqi)),
                contentDescription = label.ifBlank { null },
                contentScale = ContentScale.FillBounds,
                modifier = GlanceModifier.fillMaxWidth().height(12.dp),
            )
            snapshot.aqiPrimary?.let {
                Spacer(GlanceModifier.height(4.dp))
                WidgetText(
                    it,
                    civilAlert = civil,
                    style = widgetLabelStyle(10, align = TextAlign.Center),
                    color = palette.onMuted,
                    modifier = GlanceModifier.fillMaxWidth(),
                )
            }
        }
    }
}
