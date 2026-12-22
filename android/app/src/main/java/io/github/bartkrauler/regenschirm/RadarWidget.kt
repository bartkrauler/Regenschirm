/**
 * Radar widget: circular scope on near-square sizes, wide orb+text card on
 * wide sizes. Its snapshot includes radar frames so [RadarOrb] can either draw
 * one static bitmap or hand a six-frame RemoteViews flipper to the launcher.
 * Taps deep-link into radar playback in [MainActivity].
 */
package io.github.bartkrauler.regenschirm

import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.widget.RemoteViews
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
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
import androidx.glance.appwidget.SizeMode
import androidx.glance.appwidget.appWidgetBackground
import androidx.glance.appwidget.provideContent
import androidx.glance.layout.Alignment
import androidx.glance.layout.Box
import androidx.glance.layout.Column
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
import androidx.glance.text.TextAlign
import io.github.bartkrauler.regenschirm.ui.BaseRegenschirmWidgetReceiver
import io.github.bartkrauler.regenschirm.widget.ExpressiveWidgetBox
import io.github.bartkrauler.regenschirm.widget.RegenschirmWidgetTheme
import io.github.bartkrauler.regenschirm.widget.WidgetDataCache
import io.github.bartkrauler.regenschirm.widget.WidgetOnSkyBlue
import io.github.bartkrauler.regenschirm.widget.WidgetPill
import io.github.bartkrauler.regenschirm.widget.WidgetSkyBlue
import io.github.bartkrauler.regenschirm.widget.StaleNote
import io.github.bartkrauler.regenschirm.widget.WidgetText
import io.github.bartkrauler.regenschirm.widget.openAppAction
import io.github.bartkrauler.regenschirm.widget.shortPlace
import io.github.bartkrauler.regenschirm.widget.widgetIsDark
import io.github.bartkrauler.regenschirm.widget.widgetLabelStyle
import io.github.bartkrauler.regenschirm.widget.widgetSurfacePalette
import uniffi.regenschirm_ffi.FfiWidgetSnapshot

/** Widget 5 — round radar scope with up to six animated DWD rain frames. */
class RadarWidget : GlanceAppWidget() {
    override val sizeMode: SizeMode = SizeMode.Exact

    override suspend fun provideGlance(context: Context, id: GlanceId) {
        WidgetDataCache.get(context, includeRadarImage = true)
        provideContent {
            val snapshot = WidgetDataCache.observe(withRadar = true)
            RegenschirmWidgetTheme {
                RadarWidgetContent(snapshot)
            }
        }
    }
}

class RadarWidgetReceiver : BaseRegenschirmWidgetReceiver() {
    override val glanceAppWidget: GlanceAppWidget = RadarWidget()
}

@OptIn(ExperimentalGlanceRemoteViewsApi::class)
@Composable
private fun RadarWidgetContent(snapshot: FfiWidgetSnapshot?) {
    val civil = snapshot?.hasActiveCivilAlert == true
    val context = LocalContext.current
    val size = LocalSize.current
    val dark = widgetIsDark()
    val description = context.getString(R.string.widget_radar_label)
    val nowcast = snapshot?.rainNowcast?.takeIf { it.isNotBlank() }
        ?: if (snapshot?.hasRainNowcast == true) context.getString(R.string.widget_dry_two_hours) else null
    val tint = Color(0xFF0284C7)
    val palette = widgetSurfacePalette(tint = tint, tintAlpha = 0.14f, civilAlert = civil)
    val wide = size.width >= size.height * 1.45f

    if (!wide) {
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
                    dark = dark,
                    description = description,
                    modifier = GlanceModifier.fillMaxSize(),
                )
                if (snapshot != null) {
                    Column(
                        modifier = GlanceModifier.fillMaxSize().padding(bottom = 10.dp),
                        verticalAlignment = Alignment.Bottom,
                        horizontalAlignment = Alignment.CenterHorizontally,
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
                }
            }
        }
        return
    }

    ExpressiveWidgetBox(
        civilAlert = civil,
        onClick = openAppAction(focusRadar = true),
        tintColor = tint,
        tintAlpha = 0.14f,
        padding = 10.dp,
        cornerRadius = 30.dp,
    ) { widePalette ->
        if (snapshot == null) {
            WidgetText(androidx.glance.LocalContext.current.getString(R.string.app_name), civilAlert = false, style = widgetLabelStyle(14))
            return@ExpressiveWidgetBox
        }
        val orbSize = (size.height - 24.dp).coerceIn(64.dp, 190.dp)
        Row(
            modifier = GlanceModifier.fillMaxSize(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            RadarOrb(
                snapshot = snapshot,
                dark = dark,
                description = description,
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

@OptIn(ExperimentalGlanceRemoteViewsApi::class)
@Composable
private fun RadarOrb(
    snapshot: FfiWidgetSnapshot?,
    dark: Boolean,
    description: String,
    modifier: GlanceModifier,
) {
    val context = LocalContext.current
    val frames = snapshot?.radarFrames.orEmpty()
    // A flipper with a single or fully transparent frame gains nothing over a static image.
    val animate = frames.size >= 2 && frames.any { WidgetRadarRenderer.hasVisibleRain(it.image) }
    if (animate) {
        AndroidRemoteViews(
            remoteViews = radarRemoteViews(context, snapshot!!, dark),
            modifier = modifier,
        )
    } else {
        Image(
            provider = ImageProvider(
                WidgetRadarRenderer.render(snapshot, dark, WidgetRadarRenderer.SCOPE_PX),
            ),
            contentDescription = description,
            contentScale = ContentScale.Fit,
            modifier = modifier,
        )
    }
}

/**
 * Six PNG icons in a ViewFlipper: the launcher animates the rain frames on its
 * own, between our normal 30-minute widget updates. PNG data keeps the binder
 * payload at a few dozen KB instead of several MB of raw bitmaps.
 */
private fun radarRemoteViews(
    context: Context,
    snapshot: FfiWidgetSnapshot,
    dark: Boolean,
): RemoteViews {
    val views = RemoteViews(context.packageName, R.layout.widget_radar_animated)
    views.setImageViewIcon(
        R.id.radar_backdrop,
        WidgetRadarRenderer.toPngIcon(
            WidgetRadarRenderer.renderBackdrop(dark, WidgetRadarRenderer.SCOPE_PX),
        ),
    )
    val frameIds = intArrayOf(
        R.id.radar_frame_0, R.id.radar_frame_1, R.id.radar_frame_2,
        R.id.radar_frame_3, R.id.radar_frame_4, R.id.radar_frame_5,
    )
    val frames = snapshot.radarFrames
    if (frames.isNotEmpty()) {
        frameIds.forEachIndexed { slot, id ->
            // Extra slots repeat the newest frame instead of the oldest, so
            // the loop ends on "now" rather than jumping back in time.
            val frame = frames[if (slot < frames.size) slot else frames.lastIndex]
            views.setImageViewIcon(
                id,
                WidgetRadarRenderer.toPngIcon(
                    WidgetRadarRenderer.renderRainFrame(
                        frame.image, frame.label, dark, WidgetRadarRenderer.FRAME_PX,
                    ),
                ),
            )
        }
    }
    views.setImageViewIcon(
        R.id.radar_foreground,
        WidgetRadarRenderer.toPngIcon(
            WidgetRadarRenderer.renderForeground(dark, WidgetRadarRenderer.SCOPE_PX),
        ),
    )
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
