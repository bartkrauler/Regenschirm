/**
 * Radar widget: compact sizes keep the circular scope, enlarged sizes switch
 * to a rounded square/rectangular card that uses the whole widget area, and
 * wide sizes keep the orb+text card. All labels ("N" and animated frame
 * times) are native TextViews/Text so they stay sharp at any widget size.
 * Its snapshot includes radar frames so [RadarOrb] can either draw one static
 * bitmap or hand a six-frame RemoteViews flipper to the launcher. Taps
 * deep-link into radar playback in [MainActivity].
 */
package io.github.bartkrauler.regenschirm

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.content.Context
import android.content.Intent
import android.view.View
import android.widget.RemoteViews
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp
import androidx.glance.GlanceId
import androidx.glance.GlanceModifier
import androidx.glance.Image
import androidx.glance.ImageProvider
import androidx.glance.LocalContext
import androidx.glance.LocalSize
import androidx.glance.action.clickable
import androidx.glance.appwidget.AndroidRemoteViews
import androidx.glance.appwidget.ExperimentalGlanceRemoteViewsApi
import androidx.glance.appwidget.GlanceAppWidget
import androidx.glance.appwidget.GlanceAppWidgetManager
import androidx.glance.appwidget.SizeMode
import androidx.glance.appwidget.appWidgetBackground
import androidx.glance.appwidget.cornerRadius
import androidx.glance.appwidget.provideContent
import androidx.glance.background
import androidx.glance.layout.Alignment
import androidx.glance.layout.Box
import androidx.glance.layout.Column
import androidx.glance.layout.ContentScale
import androidx.glance.layout.Row
import androidx.glance.layout.Spacer
import androidx.glance.layout.fillMaxSize
import androidx.glance.layout.height
import androidx.glance.layout.padding
import androidx.glance.layout.size
import androidx.glance.layout.width
import androidx.glance.text.FontWeight
import androidx.glance.text.TextAlign
import androidx.glance.unit.ColorProvider
import io.github.bartkrauler.regenschirm.core.weatherIconRes
import io.github.bartkrauler.regenschirm.ui.BaseRegenschirmWidgetReceiver
import io.github.bartkrauler.regenschirm.widget.ExpressiveWidgetBox
import io.github.bartkrauler.regenschirm.widget.RegenschirmWidgetTheme
import io.github.bartkrauler.regenschirm.widget.WidgetDataCache
import io.github.bartkrauler.regenschirm.widget.WidgetOnSkyBlue
import io.github.bartkrauler.regenschirm.widget.WidgetPill
import io.github.bartkrauler.regenschirm.widget.WidgetSkyBlue
import io.github.bartkrauler.regenschirm.widget.WidgetSurfacePalette
import io.github.bartkrauler.regenschirm.widget.StaleNote
import io.github.bartkrauler.regenschirm.widget.WidgetText
import io.github.bartkrauler.regenschirm.widget.openAppAction
import io.github.bartkrauler.regenschirm.widget.shortPlace
import io.github.bartkrauler.regenschirm.widget.shortTemp
import io.github.bartkrauler.regenschirm.widget.widgetIsDark
import io.github.bartkrauler.regenschirm.widget.widgetLabelStyle
import io.github.bartkrauler.regenschirm.widget.widgetSurfacePalette
import uniffi.regenschirm_ffi.FfiRadarWidgetFrame
import uniffi.regenschirm_ffi.FfiWidgetSnapshot
import kotlin.math.roundToInt

/** Widget 5 — configurable radar scope with up to six animated rain frames. */
class RadarWidget : GlanceAppWidget() {
    override val sizeMode: SizeMode = SizeMode.Exact

    override suspend fun provideGlance(context: Context, id: GlanceId) {
        val appWidgetId = runCatching { GlanceAppWidgetManager(context).getAppWidgetId(id) }
            .getOrDefault(AppWidgetManager.INVALID_APPWIDGET_ID)
        val initialConfig = RadarWidgetConfigStore.get(context, appWidgetId)
        WidgetDataCache.getForRequest(context, radarRequest = initialConfig.toFfiRequest())
        provideContent {
            val config = RadarWidgetConfigStore.observe(context, appWidgetId)
            val snapshot = WidgetDataCache.observe(config.toFfiRequest())
            RegenschirmWidgetTheme {
                RadarWidgetContent(snapshot, config)
            }
        }
    }
}

class RadarWidgetReceiver : BaseRegenschirmWidgetReceiver() {
    override val glanceAppWidget: GlanceAppWidget = RadarWidget()

    override fun onDeleted(context: Context, appWidgetIds: IntArray) {
        super.onDeleted(context, appWidgetIds)
        RadarWidgetConfigStore.delete(context, appWidgetIds)
    }
}

internal fun shouldAnimateRadar(
    config: RadarWidgetConfig,
    frames: List<FfiRadarWidgetFrame>,
): Boolean = config.animate &&
    frames.size >= 2 &&
    frames.any { WidgetRadarRenderer.hasVisibleRain(it.image) }

internal fun shouldShowWeatherTopOverlay(
    config: RadarWidgetConfig,
    snapshot: FfiWidgetSnapshot?,
): Boolean = config.topOverlay == RadarTopOverlay.WEATHER &&
    snapshot != null &&
    shortTemp(snapshot.tempText) != "–"

internal enum class RadarLayoutMode { CIRCLE, RECTANGULAR, WIDE }

internal fun radarLayoutMode(size: DpSize): RadarLayoutMode = when {
    size.width >= size.height * 1.45f -> RadarLayoutMode.WIDE
    minOf(size.width, size.height) < 210.dp && maxOf(size.width, size.height) < 240.dp ->
        RadarLayoutMode.CIRCLE
    else -> RadarLayoutMode.RECTANGULAR
}

private const val MAX_RADAR_LAYER_PX = 640

internal fun radarLayerPx(width: Dp, height: Dp, maxSide: Int, density: Float): Pair<Int, Int> {
    val widthPx = width.value * density
    val heightPx = height.value * density
    val scale = minOf(1f, maxSide / maxOf(widthPx, heightPx, 1f))
    return maxOf(1, (widthPx * scale).roundToInt()) to maxOf(1, (heightPx * scale).roundToInt())
}

internal fun radarCornerRadiusPx(
    cornerRadius: Dp,
    width: Dp,
    height: Dp,
    bitmapWidth: Int,
    bitmapHeight: Int,
    density: Float,
    rectangular: Boolean,
): Float {
    if (!rectangular || cornerRadius.value <= 0f) return 0f
    val minViewPx = minOf(width.value, height.value) * density
    if (minViewPx <= 0f) return 0f
    return cornerRadius.value * density * minOf(bitmapWidth, bitmapHeight) / minViewPx
}

@OptIn(ExperimentalGlanceRemoteViewsApi::class)
@Composable
private fun RadarWidgetContent(snapshot: FfiWidgetSnapshot?, config: RadarWidgetConfig) {
    val civil = snapshot?.hasActiveCivilAlert == true
    val context = LocalContext.current
    val size = LocalSize.current
    val dark = widgetIsDark()
    val description = context.getString(R.string.widget_radar_label)
    val nowcast = snapshot?.rainNowcast?.takeIf { it.isNotBlank() }
        ?: if (snapshot?.hasRainNowcast == true) context.getString(R.string.widget_dry_two_hours) else null
    val tint = Color(0xFF0284C7)
    val palette = widgetSurfacePalette(tint = tint, tintAlpha = 0.14f, civilAlert = civil)

    when (radarLayoutMode(size)) {
        RadarLayoutMode.CIRCLE -> {
            // Free-form circular widget: transparent outside the scope.
            val side = minOf(size.width, size.height)
            val compact = side < 210.dp
            val dry = context.getString(
                if (compact) R.string.widget_dry_short else R.string.widget_dry_two_hours,
            )
            Box(
                modifier = GlanceModifier
                    .fillMaxSize()
                    .appWidgetBackground()
                    .clickable(openAppAction(focusRadar = true)),
                contentAlignment = Alignment.Center,
            ) {
                Box(modifier = GlanceModifier.size(side)) {
                    RadarOrb(
                        snapshot = snapshot,
                        config = config,
                        dark = dark,
                        description = description,
                        width = side,
                        height = side,
                        rectangular = false,
                        modifier = GlanceModifier.fillMaxSize(),
                    )
                    RadarPillOverlay(snapshot, dry, palette)
                }
            }
        }

        RadarLayoutMode.RECTANGULAR -> {
            // Enlarged widgets fill a rounded card instead of leaving the
            // corners around a large circle unused.
            val corner = 28.dp
            val dry = context.getString(R.string.widget_dry_two_hours)
            Box(
                modifier = GlanceModifier
                    .fillMaxSize()
                    .appWidgetBackground()
                    .cornerRadius(corner)
                    .background(palette.container)
                    .clickable(openAppAction(focusRadar = true)),
            ) {
                RadarOrb(
                    snapshot = snapshot,
                    config = config,
                    dark = dark,
                    description = description,
                    width = size.width,
                    height = size.height,
                    rectangular = true,
                    cornerRadius = corner,
                    modifier = GlanceModifier.fillMaxSize(),
                )
                RadarPillOverlay(snapshot, dry, palette)
            }
        }

        RadarLayoutMode.WIDE -> ExpressiveWidgetBox(
            civilAlert = civil,
            onClick = openAppAction(focusRadar = true),
            tintColor = tint,
            tintAlpha = 0.14f,
            padding = 10.dp,
            cornerRadius = 30.dp,
        ) { widePalette ->
            if (snapshot == null) {
                WidgetText(context.getString(R.string.app_name), civilAlert = false, style = widgetLabelStyle(14))
                return@ExpressiveWidgetBox
            }
            val orbSize = (size.height - 24.dp).coerceIn(64.dp, 190.dp)
            Row(
                modifier = GlanceModifier.fillMaxSize(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                RadarOrb(
                    snapshot = snapshot,
                    config = config,
                    dark = dark,
                    description = description,
                    width = orbSize,
                    height = orbSize,
                    rectangular = false,
                    modifier = GlanceModifier.size(orbSize),
                )
                Spacer(GlanceModifier.width(12.dp))
                Column(
                    modifier = GlanceModifier.defaultWeight(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    WidgetText(
                        shortPlace(snapshot.place),
                        civilAlert = civil,
                        style = widgetLabelStyle(14, FontWeight.Medium),
                        color = widePalette.onSurface,
                    )
                    val radiusKm = WidgetRadarRenderer.scopeRadiusKm(snapshot.radarNow)
                    WidgetText(
                        "$description · $radiusKm km",
                        civilAlert = civil,
                        style = widgetLabelStyle(11),
                        color = widePalette.onMuted,
                    )
                    StaleNote(snapshot, widePalette.onMuted)
                    Spacer(GlanceModifier.height(8.dp))
                    if (!snapshot.rainNowcast.isNullOrBlank()) {
                        WidgetPill(
                            text = snapshot.rainNowcast!!,
                            background = WidgetSkyBlue,
                            foreground = WidgetOnSkyBlue,
                        )
                    } else if (nowcast != null) {
                        WidgetText(
                            nowcast,
                            civilAlert = civil,
                            style = widgetLabelStyle(12, align = TextAlign.Start),
                            color = widePalette.onSurface,
                            maxLines = 2,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun RadarPillOverlay(
    snapshot: FfiWidgetSnapshot?,
    dry: String,
    palette: WidgetSurfacePalette,
) {
    if (snapshot == null) return
    Column(
        modifier = GlanceModifier.fillMaxSize().padding(bottom = 10.dp),
        verticalAlignment = Alignment.Bottom,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        RadarPill(snapshot, dry, palette)
    }
}

@Composable
private fun RadarPill(
    snapshot: FfiWidgetSnapshot,
    dry: String,
    palette: WidgetSurfacePalette,
) {
    if (!snapshot.rainNowcast.isNullOrBlank()) {
        WidgetPill(
            text = snapshot.rainNowcast!!,
            background = WidgetSkyBlue,
            foreground = WidgetOnSkyBlue,
        )
    } else if (snapshot.hasRainNowcast) {
        WidgetPill(
            text = dry,
            background = palette.strip,
            foreground = palette.onSurface,
        )
    }
}

@OptIn(ExperimentalGlanceRemoteViewsApi::class)
@Composable
private fun RadarOrb(
    snapshot: FfiWidgetSnapshot?,
    config: RadarWidgetConfig,
    dark: Boolean,
    description: String,
    width: Dp,
    height: Dp,
    rectangular: Boolean,
    cornerRadius: Dp = 0.dp,
    modifier: GlanceModifier,
) {
    val context = LocalContext.current
    val frames = snapshot?.radarFrames.orEmpty()
    // A flipper with animation disabled, a single frame, or fully transparent
    // frames gains nothing over a static image.
    val animate = shouldAnimateRadar(config, frames)
    if (animate) {
        AndroidRemoteViews(
            remoteViews = radarRemoteViews(
                context, snapshot!!, config, dark, width, height, rectangular, cornerRadius,
            ),
            modifier = modifier,
        )
    } else {
        val density = context.resources.displayMetrics.density
        val (pxW, pxH) = radarLayerPx(width, height, MAX_RADAR_LAYER_PX, density)
        val radiusPx = radarCornerRadiusPx(
            cornerRadius, width, height, pxW, pxH, density, rectangular,
        )
        val textColor = ColorProvider(if (dark) Color(0xE6FFFFFF) else Color(0xEB075985))
        val pillBg = ColorProvider(if (dark) Color(0xCD082F49) else Color(0xE6FFFFFF))
        Box(modifier = modifier, contentAlignment = Alignment.TopCenter) {
            Image(
                provider = ImageProvider(
                    WidgetRadarRenderer.render(snapshot, dark, pxW, pxH, rectangular, radiusPx),
                ),
                contentDescription = description,
                contentScale = ContentScale.Fit,
                modifier = GlanceModifier.fillMaxSize(),
            )
            if (shouldShowWeatherTopOverlay(config, snapshot)) {
                Box(modifier = GlanceModifier.padding(top = 6.dp)) {
                    Row(
                        modifier = GlanceModifier
                            .cornerRadius(999.dp)
                            .background(pillBg)
                            .padding(horizontal = 7.dp, vertical = 2.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Image(
                            provider = ImageProvider(weatherIconRes(snapshot!!.icon)),
                            contentDescription = snapshot.condition,
                            modifier = GlanceModifier.size(14.dp),
                        )
                        Spacer(GlanceModifier.width(3.dp))
                        WidgetText(
                            shortTemp(snapshot.tempText),
                            civilAlert = false,
                            style = widgetLabelStyle(11, FontWeight.Bold),
                            color = textColor,
                        )
                    }
                }
            } else {
                WidgetText(
                    "N",
                    civilAlert = false,
                    style = widgetLabelStyle(11, FontWeight.Bold),
                    color = textColor,
                    modifier = GlanceModifier.padding(top = 6.dp),
                )
            }
        }
    }
}

/**
 * Six PNG icons in a ViewFlipper: the launcher animates the rain frames on its
 * own, between our normal 30-minute widget updates. PNG data keeps the binder
 * payload at a few dozen KB instead of several MB of raw bitmaps; the frame
 * time labels and top overlay are native views layered over the scope.
 */
internal fun radarRemoteViews(
    context: Context,
    snapshot: FfiWidgetSnapshot,
    config: RadarWidgetConfig,
    dark: Boolean,
    width: Dp,
    height: Dp,
    rectangular: Boolean,
    cornerRadius: Dp,
): RemoteViews {
    val views = RemoteViews(context.packageName, R.layout.widget_radar_animated)
    val density = context.resources.displayMetrics.density
    val (layerW, layerH) = radarLayerPx(width, height, MAX_RADAR_LAYER_PX, density)
    val layerRadius = radarCornerRadiusPx(
        cornerRadius, width, height, layerW, layerH, density, rectangular,
    )
    views.setImageViewIcon(
        R.id.radar_backdrop,
        WidgetRadarRenderer.toPngIcon(
            WidgetRadarRenderer.renderBackdrop(
                dark, layerW, layerH, rectangular, layerRadius,
                WidgetRadarRenderer.scopeRadiusKm(snapshot.radarNow),
            ),
        ),
    )
    val (frameW, frameH) = radarLayerPx(width, height, WidgetRadarRenderer.FRAME_PX, density)
    val frameRadius = radarCornerRadiusPx(
        cornerRadius, width, height, frameW, frameH, density, rectangular,
    )
    val frameIds = intArrayOf(
        R.id.radar_frame_0, R.id.radar_frame_1, R.id.radar_frame_2,
        R.id.radar_frame_3, R.id.radar_frame_4, R.id.radar_frame_5,
    )
    val labelIds = intArrayOf(
        R.id.radar_frame_label_0, R.id.radar_frame_label_1, R.id.radar_frame_label_2,
        R.id.radar_frame_label_3, R.id.radar_frame_label_4, R.id.radar_frame_label_5,
    )
    val frames = snapshot.radarFrames
    // Tiny orbs (wide cards at minimum height) have no room for a time pill
    // without covering the location dot.
    val showFrameLabels = minOf(width, height) >= 120.dp
    if (frames.isNotEmpty()) {
        frameIds.forEachIndexed { slot, id ->
            // Extra slots repeat the newest frame instead of the oldest, so
            // the loop ends on the last frame rather than jumping back in time.
            val frame = frames[if (slot < frames.size) slot else frames.lastIndex]
            views.setImageViewIcon(
                id,
                WidgetRadarRenderer.toPngIcon(
                    WidgetRadarRenderer.renderRainFrame(
                        frame.image, frameW, frameH, rectangular, frameRadius,
                    ),
                ),
            )
            if (frame.label.isNotBlank() && showFrameLabels) {
                views.setTextViewText(labelIds[slot], frame.label)
                views.setViewVisibility(labelIds[slot], View.VISIBLE)
            }
        }
    }
    views.setImageViewIcon(
        R.id.radar_foreground,
        WidgetRadarRenderer.toPngIcon(
            WidgetRadarRenderer.renderForeground(layerW, layerH),
        ),
    )
    if (shouldShowWeatherTopOverlay(config, snapshot)) {
        views.setViewVisibility(R.id.radar_north_label, View.GONE)
        views.setViewVisibility(R.id.radar_weather_badge, View.VISIBLE)
        views.setImageViewResource(R.id.radar_weather_icon, weatherIconRes(snapshot.icon))
        views.setTextViewText(R.id.radar_weather_temp, shortTemp(snapshot.tempText))
    } else {
        views.setViewVisibility(R.id.radar_north_label, View.VISIBLE)
        views.setViewVisibility(R.id.radar_weather_badge, View.GONE)
    }
    val intent = Intent(context, MainActivity::class.java).apply {
        putExtra(MainActivity.EXTRA_FOCUS_RADAR, true)
        flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP
    }
    val pendingIntent = PendingIntent.getActivity(
        context, 1, intent,
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
    )
    views.setOnClickPendingIntent(R.id.radar_root, pendingIntent)
    return views
}
