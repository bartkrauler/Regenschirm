/**
 * "Weather now" home-screen widget. Picks a layout from the exact Glance
 * size: 2x2 gets the umbrella canopy shape, short/narrow sizes get a compact
 * row and wide sizes get the full card. Content comes from [WidgetDataCache];
 * periodic refresh is scheduled by [BaseRegenschirmWidgetReceiver].
 */
package io.github.bartkrauler.regenschirm

import android.content.Context
import androidx.compose.runtime.Composable
import androidx.compose.ui.unit.dp
import androidx.glance.ColorFilter
import androidx.glance.GlanceId
import androidx.glance.GlanceModifier
import androidx.glance.GlanceTheme
import androidx.glance.Image
import androidx.glance.ImageProvider
import androidx.glance.LocalSize
import androidx.glance.action.clickable
import androidx.glance.appwidget.GlanceAppWidget
import androidx.glance.appwidget.SizeMode
import androidx.glance.appwidget.appWidgetBackground
import androidx.glance.appwidget.provideContent
import androidx.glance.layout.Alignment
import androidx.glance.layout.Box
import androidx.glance.layout.Column
import androidx.glance.layout.ColumnScope
import androidx.glance.layout.ContentScale
import androidx.glance.layout.Row
import androidx.glance.layout.Spacer
import androidx.glance.layout.fillMaxSize
import androidx.glance.layout.fillMaxWidth
import androidx.glance.layout.height
import androidx.glance.layout.padding
import androidx.glance.layout.size
import androidx.glance.layout.width
import androidx.glance.text.FontWeight
import io.github.bartkrauler.regenschirm.core.weatherIconRes
import io.github.bartkrauler.regenschirm.ui.BaseRegenschirmWidgetReceiver
import io.github.bartkrauler.regenschirm.widget.ExpressiveWidgetBox
import io.github.bartkrauler.regenschirm.widget.RegenschirmWidgetTheme
import io.github.bartkrauler.regenschirm.widget.StaleNote
import io.github.bartkrauler.regenschirm.widget.WidgetDataCache
import io.github.bartkrauler.regenschirm.widget.WidgetOnSkyBlue
import io.github.bartkrauler.regenschirm.widget.WidgetOnStormOrange
import io.github.bartkrauler.regenschirm.widget.WidgetPill
import io.github.bartkrauler.regenschirm.widget.WidgetSkyBlue
import io.github.bartkrauler.regenschirm.widget.WidgetStormOrange
import io.github.bartkrauler.regenschirm.widget.WidgetSurfacePalette
import io.github.bartkrauler.regenschirm.widget.WidgetText
import io.github.bartkrauler.regenschirm.widget.openAppAction
import io.github.bartkrauler.regenschirm.widget.shortPlace
import io.github.bartkrauler.regenschirm.widget.shortTemp
import io.github.bartkrauler.regenschirm.widget.weatherWidgetTint
import io.github.bartkrauler.regenschirm.widget.widgetLabelStyle
import io.github.bartkrauler.regenschirm.widget.widgetSurfacePalette
import io.github.bartkrauler.regenschirm.widget.widgetTempStyle
import uniffi.regenschirm_ffi.FfiWidgetSnapshot

/**
 * Widget 1 — weather now. The receiver name is unchanged from the previous
 * version so already placed homescreen widgets survive the update.
 */
class RegenschirmWidget : GlanceAppWidget() {
    override val sizeMode: SizeMode = SizeMode.Exact

    override suspend fun provideGlance(context: Context, id: GlanceId) {
        WidgetDataCache.get(context)
        provideContent {
            val snapshot = WidgetDataCache.observe()
            RegenschirmWidgetTheme {
                WeatherNowContent(snapshot)
            }
        }
    }
}

class RegenschirmWidgetReceiver : BaseRegenschirmWidgetReceiver() {
    override val glanceAppWidget: GlanceAppWidget = RegenschirmWidget()
}

@Composable
private fun WeatherNowContent(snapshot: FfiWidgetSnapshot?) {
    val civil = snapshot?.hasActiveCivilAlert == true
    val (tint, alpha) = weatherWidgetTint(snapshot?.icon)
    val size = LocalSize.current
    val compact = size.height < 130.dp
    val wide = size.width >= 220.dp

    // 2x2 gets the playful umbrella canopy instead of a rectangle.
    if (!compact && !wide && snapshot != null) {
        WeatherNowUmbrella(snapshot, civil, tint, alpha)
        return
    }

    ExpressiveWidgetBox(
        civilAlert = civil,
        onClick = openAppAction(),
        tintColor = tint,
        tintAlpha = alpha,
        verticalAlignment = if (compact) Alignment.CenterVertically else Alignment.Top,
        padding = if (compact) 10.dp else 14.dp,
        cornerRadius = if (compact) (size.height / 2).coerceAtLeast(24.dp) else 30.dp,
    ) { palette ->
        if (snapshot == null) {
            WidgetText(androidx.glance.LocalContext.current.getString(R.string.app_name), civilAlert = false, style = widgetLabelStyle(14))
            return@ExpressiveWidgetBox
        }
        val highLow = highLowText(snapshot)
        val alertOrNowcast = alertOrNowcast(snapshot, civil)
        when {
            compact && !wide -> CompactNowRow(snapshot, civil, palette, highLow, alertOrNowcast)
            compact -> CompactWideNowRow(snapshot, civil, palette, highLow, alertOrNowcast)
            else -> WideNowCard(snapshot, civil, palette, highLow, alertOrNowcast)
        }
    }
}

/** "max / min" pill text; each side is optional so missing data leaves no stray separator. */
internal fun highLowText(snapshot: FfiWidgetSnapshot): String = listOfNotNull(
    snapshot.todayMaxText?.let(::shortTemp),
    snapshot.todayMinText?.let(::shortTemp),
).joinToString(" / ")

/** Single secondary line: civil alert outranks rain nowcast, which outranks storm nowcast. */
internal fun alertOrNowcast(snapshot: FfiWidgetSnapshot, civil: Boolean): String? = when {
    civil -> snapshot.civilAlertHeadline
    !snapshot.rainNowcast.isNullOrBlank() -> snapshot.rainNowcast
    else -> snapshot.stormNowcast
}

@Composable
private fun CompactNowRow(
    snapshot: FfiWidgetSnapshot,
    civil: Boolean,
    palette: WidgetSurfacePalette,
    highLow: String,
    alert: String?,
) {
    val secondary = alert ?: highLow.ifBlank { snapshot.condition }
    Row(
        modifier = GlanceModifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Image(
            provider = ImageProvider(weatherIconRes(snapshot.icon)),
            contentDescription = snapshot.condition,
            modifier = GlanceModifier.size(30.dp),
        )
        Spacer(GlanceModifier.width(6.dp))
        WidgetText(
            shortTemp(snapshot.tempText),
            civilAlert = civil,
            style = widgetTempStyle(30),
            color = palette.onSurface,
        )
        Spacer(GlanceModifier.width(8.dp))
        Column(modifier = GlanceModifier.defaultWeight()) {
            WidgetText(
                shortPlace(snapshot.place),
                civilAlert = civil,
                style = widgetLabelStyle(11, FontWeight.Medium),
                color = palette.onSurface,
            )
            if (secondary.isNotBlank()) {
                WidgetText(
                    secondary,
                    civilAlert = civil,
                    style = widgetLabelStyle(10),
                    color = alertColor(snapshot, civil, palette),
                )
            }
            StaleNote(snapshot, palette.onMuted)
        }
    }
}

@Composable
private fun CompactWideNowRow(
    snapshot: FfiWidgetSnapshot,
    civil: Boolean,
    palette: WidgetSurfacePalette,
    highLow: String,
    alert: String?,
) {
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
            style = widgetTempStyle(32),
            color = palette.onSurface,
        )
        Spacer(GlanceModifier.width(10.dp))
        Column(modifier = GlanceModifier.defaultWeight()) {
            WidgetText(
                shortPlace(snapshot.place),
                civilAlert = civil,
                style = widgetLabelStyle(12, FontWeight.Medium),
                color = palette.onSurface,
            )
            WidgetText(
                alert ?: snapshot.condition,
                civilAlert = civil,
                style = widgetLabelStyle(11),
                color = alertColor(snapshot, civil, palette),
            )
            StaleNote(snapshot, palette.onMuted)
        }
        if (alert == null && highLow.isNotBlank()) {
            WidgetPill(
                text = highLow,
                background = palette.strip,
                foreground = palette.onSurface,
            )
        }
    }
}

@Composable
private fun ColumnScope.WideNowCard(
    snapshot: FfiWidgetSnapshot,
    civil: Boolean,
    palette: WidgetSurfacePalette,
    highLow: String,
    alert: String?,
) {
    Row(
        modifier = GlanceModifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        WidgetText(
            shortPlace(snapshot.place),
            civilAlert = civil,
            style = widgetLabelStyle(14, FontWeight.Medium),
            color = palette.onSurface,
            modifier = GlanceModifier.defaultWeight(),
        )
        Spacer(GlanceModifier.width(8.dp))
        if (highLow.isNotBlank()) {
            WidgetPill(
                text = highLow,
                background = palette.strip,
                foreground = palette.onSurface,
            )
        }
    }
    Row(
        modifier = GlanceModifier.fillMaxWidth().defaultWeight(),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Image(
            provider = ImageProvider(weatherIconRes(snapshot.icon)),
            contentDescription = snapshot.condition,
            modifier = GlanceModifier.size(58.dp),
        )
        Spacer(GlanceModifier.width(10.dp))
        Column(modifier = GlanceModifier.defaultWeight()) {
            WidgetText(
                shortTemp(snapshot.tempText),
                civilAlert = civil,
                style = widgetTempStyle(48),
                color = palette.onSurface,
            )
            WidgetText(
                snapshot.condition,
                civilAlert = civil,
                style = widgetLabelStyle(13, FontWeight.Medium),
                color = palette.onMuted,
            )
            StaleNote(snapshot, palette.onMuted)
        }
        Column(horizontalAlignment = Alignment.End) {
            snapshot.windText?.let {
                WidgetText(it, civilAlert = civil, style = widgetLabelStyle(12), color = palette.onSurface)
            }
            snapshot.gustText?.let {
                WidgetText(it, civilAlert = civil, style = widgetLabelStyle(11), color = palette.onMuted)
            }
        }
    }
    if (alert != null) {
        StatusPill(snapshot, civil, alert)
    }
}

@Composable
private fun WeatherNowUmbrella(
    snapshot: FfiWidgetSnapshot,
    civil: Boolean,
    tint: androidx.compose.ui.graphics.Color,
    tintAlpha: Float,
) {
    val palette = widgetSurfacePalette(tint = tint, tintAlpha = tintAlpha, civilAlert = civil)
    val secondary = alertOrNowcast(snapshot, civil)
        ?: highLowText(snapshot).ifBlank { snapshot.condition }
    Box(
        modifier = GlanceModifier
            .fillMaxSize()
            .appWidgetBackground()
            .clickable(openAppAction()),
        contentAlignment = Alignment.Center,
    ) {
        Image(
            provider = ImageProvider(R.drawable.widget_shape_umbrella),
            contentDescription = null,
            colorFilter = ColorFilter.tint(palette.container),
            contentScale = ContentScale.Fit,
            modifier = GlanceModifier.fillMaxSize(),
        )
        Column(
            modifier = GlanceModifier.fillMaxSize().padding(24.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            WidgetText(
                shortPlace(snapshot.place),
                civilAlert = civil,
                style = widgetLabelStyle(12, FontWeight.Medium),
                color = palette.onSurface,
            )
            Row(verticalAlignment = Alignment.CenterVertically) {
                Image(
                    provider = ImageProvider(weatherIconRes(snapshot.icon)),
                    contentDescription = snapshot.condition,
                    modifier = GlanceModifier.size(46.dp),
                )
                Spacer(GlanceModifier.width(6.dp))
                WidgetText(
                    shortTemp(snapshot.tempText),
                    civilAlert = civil,
                    style = widgetTempStyle(38),
                    color = palette.onSurface,
                )
            }
            WidgetText(
                secondary,
                civilAlert = civil,
                style = widgetLabelStyle(11),
                color = alertColor(snapshot, civil, palette),
            )
            StaleNote(snapshot, palette.onMuted)
        }
    }
}

@Composable
private fun alertColor(
    snapshot: FfiWidgetSnapshot,
    civil: Boolean,
    palette: WidgetSurfacePalette,
) = when {
    civil -> palette.onSurface
    !snapshot.rainNowcast.isNullOrBlank() -> WidgetSkyBlue
    !snapshot.stormNowcast.isNullOrBlank() -> WidgetStormOrange
    else -> palette.onMuted
}

@Composable
private fun StatusPill(snapshot: FfiWidgetSnapshot, civil: Boolean, text: String) {
    when {
        civil -> WidgetPill(
            text = text,
            background = GlanceTheme.colors.error,
            foreground = GlanceTheme.colors.onError,
        )
        !snapshot.rainNowcast.isNullOrBlank() -> WidgetPill(
            text = text,
            background = WidgetSkyBlue,
            foreground = WidgetOnSkyBlue,
        )
        else -> WidgetPill(
            text = text,
            background = WidgetStormOrange,
            foreground = WidgetOnStormOrange,
        )
    }
}
