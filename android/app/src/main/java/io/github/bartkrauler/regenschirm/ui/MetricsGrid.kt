/**
 * Details grid of metric tiles from the core snapshot (2/3/4 columns by
 * width), with small Compose-canvas gauges mirroring the Linux cards. Pinned
 * metrics are excluded because [HeroCard] already shows them.
 */
package io.github.bartkrauler.regenschirm.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.github.bartkrauler.regenschirm.core.metricIconRes
import io.github.bartkrauler.regenschirm.ui.theme.isHighContrast
import uniffi.regenschirm_ffi.FfiDashboardSnapshot
import uniffi.regenschirm_ffi.FfiMetricKind
import uniffi.regenschirm_ffi.FfiMetricTile
import java.time.OffsetDateTime
import kotlin.math.PI
import kotlin.math.cos

private val TileMinHeight = 148.dp

private val PollenStepColors = listOf(
    Color(0xFFFBBF24), Color(0xFFFBBF24),
    Color(0xFFF97316), Color(0xFFF97316),
    Color(0xFFEF4444), Color(0xFFEF4444),
)
private val BiowetterStepColors = listOf(
    Color(0xFF22C55E), Color(0xFFFBBF24), Color(0xFFF97316),
)
private val FireDangerStepColors = listOf(
    Color(0xFF22C55E), Color(0xFF84CC16), Color(0xFFFBBF24),
    Color(0xFFF97316), Color(0xFFEF4444),
)
private val AvalancheStepColors = listOf(
    Color(0xFF22C55E), Color(0xFFFBBF24), Color(0xFFF97316),
    Color(0xFFEF4444), Color(0xFF8B5CF6),
)
private val LandslideStepColors = listOf(
    Color(0xFF22C55E), Color(0xFFFBBF24), Color(0xFFF97316),
    Color(0xFFEF4444),
)

/** Wind speed colour matching core `tone::WIND_LIMITS` (20 / 39 / 62 km/h) and `gauges.rs`. */
internal fun windFlowColor(speedKmh: Double?): Color = when {
    speedKmh != null && speedKmh >= 62.0 -> Color(0xFFEF4444)
    speedKmh != null && speedKmh >= 39.0 -> Color(0xFFF97316)
    speedKmh != null && speedKmh >= 20.0 -> Color(0xFFFBBF24)
    else -> Color(0xFF38BDF8)
}

/** Filled directional arrow showing where the wind blows towards (`fromDeg + 180°`). */
internal fun DrawScope.drawWindArrow(
    center: Offset,
    halfLen: Float,
    fromDeg: Double,
    color: Color,
) {
    rotate(degrees = ((fromDeg + 180.0) % 360.0).toFloat(), pivot = center) {
        val path = Path().apply {
            moveTo(center.x, center.y - halfLen)
            lineTo(center.x + halfLen * 0.68f, center.y + halfLen * 0.72f)
            lineTo(center.x, center.y + halfLen * 0.28f)
            lineTo(center.x - halfLen * 0.68f, center.y + halfLen * 0.72f)
            close()
        }
        drawPath(path, color)
    }
}

@Composable
fun MetricsGrid(
    snapshot: FfiDashboardSnapshot,
    onTileClick: (FfiMetricTile) -> Unit,
    onTileTogglePin: (FfiMetricKind) -> Unit,
    modifier: Modifier = Modifier,
) {
    // Pinned metrics live in the hero card, not duplicated in the details grid (like GNOME).
    val pinnedKinds = snapshot.pinned.map { it.kind }.toSet()
    val gridTiles = snapshot.tiles.filter { it.kind !in pinnedKinds }
    if (gridTiles.isEmpty()) return

    BoxWithConstraints(modifier = modifier.fillMaxWidth()) {
        val columns = when {
            maxWidth >= 840.dp -> 4
            maxWidth >= 600.dp -> 3
            else -> 2
        }
        Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
            gridTiles.chunked(columns).forEach { rowTiles ->
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(IntrinsicSize.Min),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    rowTiles.forEach { tile ->
                        MetricTile(
                            tile = tile,
                            snapshot = snapshot,
                            modifier = Modifier
                                .weight(1f)
                                .fillMaxHeight(),
                            onClick = { onTileClick(tile) },
                            onLongClick = { onTileTogglePin(tile.kind) },
                        )
                    }
                    repeat(columns - rowTiles.size) {
                        Spacer(modifier = Modifier.weight(1f))
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun MetricTile(
    tile: FfiMetricTile,
    snapshot: FfiDashboardSnapshot,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
    onLongClick: () -> Unit,
) {
    if (tile.kind == FfiMetricKind.MOON) {
        MoonTile(
            tile = tile,
            snapshot = snapshot,
            modifier = modifier,
            onClick = onClick,
            onLongClick = onLongClick,
        )
        return
    }
    val haptic = LocalHapticFeedback.current
    val tone = hexColor(tile.toneHex)
    val base = MaterialTheme.colorScheme.surfaceContainerHigh
    val isDark = MaterialTheme.colorScheme.surface.luminance() < 0.5f
    val highContrast = isHighContrast(androidx.compose.ui.platform.LocalContext.current)
    val alpha = ((tile.toneAlpha ?: 0.16f) + if (isDark) 0.04f else 0f).coerceAtMost(0.32f)
    val containerColor = if (!highContrast && tone != null) {
        tone.copy(alpha = alpha).compositeOver(base)
    } else {
        base
    }

    Card(
        modifier = modifier
            .heightIn(min = TileMinHeight)
            .combinedClickable(
                onClick = onClick,
                onLongClick = {
                    haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                    onLongClick()
                },
            )
            .semantics { contentDescription = "${tile.title}: ${tile.value}" },
        shape = RoundedCornerShape(24.dp),
        colors = CardDefaults.cardColors(
            containerColor = containerColor,
            contentColor = MaterialTheme.colorScheme.onSurface,
        ),
        border = if (highContrast && tone != null) {
            androidx.compose.foundation.BorderStroke(1.5.dp, tone)
        } else {
            null
        },
    ) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(14.dp),
            verticalArrangement = Arrangement.SpaceBetween,
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(
                    painter = painterResource(metricIconRes(tile.kind)),
                    contentDescription = null,
                    modifier = Modifier.size(16.dp),
                    tint = tone ?: MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Spacer(modifier = Modifier.width(6.dp))
                Text(
                    text = tile.title,
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
            }
            Column(modifier = Modifier.fillMaxWidth().padding(top = 8.dp)) {
            when (tile.kind) {
                FfiMetricKind.WIND -> Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    ValueAndSub(tile, Modifier.weight(1f))
                    Spacer(modifier = Modifier.width(6.dp))
                    WindCompassGauge(
                        directionDeg = snapshot.windDir,
                        speedKmh = snapshot.windKmh,
                    )
                }
                FfiMetricKind.SUN -> Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        tile.value.split(" · ").forEach { line ->
                            Text(
                                text = line,
                                style = MaterialTheme.typography.titleMedium,
                                fontWeight = FontWeight.SemiBold,
                                maxLines = 1,
                            )
                        }
                        tile.sub?.let { sub ->
                            Text(
                                text = sub,
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                    Spacer(modifier = Modifier.width(4.dp))
                    SunArcGauge(snapshot.sunrise, snapshot.sunset)
                }
                else -> {
                    ValueAndSub(tile)
                    FullWidthGauge(tile, snapshot, tone)
                }
            }
            }
        }
    }
}

/**
 * Moon tile mirroring the GNOME card: the card itself is a split moon gradient
 * showing the lit fraction on the waxing/waning side, with `Moon · 1,9 %` in
 * the header and the phase label prominently below.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun MoonTile(
    tile: FfiMetricTile,
    snapshot: FfiDashboardSnapshot,
    modifier: Modifier,
    onClick: () -> Unit,
    onLongClick: () -> Unit,
) {
    val haptic = LocalHapticFeedback.current
    val isDark = MaterialTheme.colorScheme.surface.luminance() < 0.5f
    val rawLit = if (snapshot.moonPhase == "Full Moon") 100.0 else (snapshot.moonIllumination ?: 0.0)
    val litFrac = if (rawLit >= 99.5) 1f else (rawLit / 100.0).toFloat().coerceIn(0f, 1f)
    val waxing = isWaxing(snapshot.moonPhase)
    val litColor = if (isDark) Color(0xFF565B66) else Color(0xFFE7E9EF)
    val shadowColor = if (isDark) Color(0xFF282B31) else Color(0xFFBCC2CD)
    val headText = tile.sub?.let { "${tile.title} · $it" } ?: tile.title

    Card(
        modifier = modifier
            .heightIn(min = TileMinHeight)
            .combinedClickable(
                onClick = onClick,
                onLongClick = {
                    haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                    onLongClick()
                },
            )
            .semantics { contentDescription = "$headText: ${tile.value}" },
        shape = RoundedCornerShape(24.dp),
        colors = CardDefaults.cardColors(
            containerColor = Color.Transparent,
            contentColor = MaterialTheme.colorScheme.onSurface,
        ),
    ) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .heightIn(min = TileMinHeight)
                .background(
                    brush = if (waxing) {
                        val cut = 1f - litFrac
                        Brush.horizontalGradient(
                            0f to shadowColor,
                            cut to shadowColor,
                            cut to litColor,
                            1f to litColor,
                        )
                    } else {
                        Brush.horizontalGradient(
                            0f to litColor,
                            litFrac to litColor,
                            litFrac to shadowColor,
                            1f to shadowColor,
                        )
                    },
                )
                .padding(14.dp),
        ) {
            Column(
                modifier = Modifier.fillMaxSize(),
                verticalArrangement = Arrangement.SpaceBetween,
            ) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Icon(
                        painter = painterResource(metricIconRes(tile.kind)),
                        contentDescription = null,
                        modifier = Modifier.size(16.dp),
                        tint = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Spacer(modifier = Modifier.width(6.dp))
                    Text(
                        text = headText,
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                Text(
                    text = tile.value,
                    fontSize = 20.sp,
                    lineHeight = 24.sp,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}

@Composable
private fun ValueAndSub(tile: FfiMetricTile, modifier: Modifier = Modifier) {
    val hasGauge = tile.kind in setOf(
        FfiMetricKind.HUMIDITY,
        FfiMetricKind.PRESSURE,
        FfiMetricKind.UV_INDEX,
        FfiMetricKind.AIR_QUALITY,
        FfiMetricKind.VISIBILITY,
        FfiMetricKind.CLOUD_COVER,
        FfiMetricKind.PRECIPITATION,
        FfiMetricKind.SUNSHINE,
        FfiMetricKind.POLLEN,
        FfiMetricKind.BIOWETTER,
        FfiMetricKind.FIRE_DANGER,
        FfiMetricKind.AVALANCHE,
    )
    val large = tile.sub == null && !hasGauge
    Column(modifier = modifier) {
        if (large) {
            Text(
                text = tile.value,
                fontSize = 20.sp,
                lineHeight = 24.sp,
                fontWeight = FontWeight.SemiBold,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        } else {
            Text(
                text = tile.value,
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
        tile.sub?.let { sub ->
            Text(
                text = sub,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun FullWidthGauge(tile: FfiMetricTile, snapshot: FfiDashboardSnapshot, tone: Color?) {
    when (tile.kind) {
        FfiMetricKind.HUMIDITY -> {
            Spacer(modifier = Modifier.height(6.dp))
            HorizontalMeterGauge(
                fraction = ((snapshot.humidity ?: 0.0) / 100.0).toFloat().coerceIn(0f, 1f),
                accent = tone ?: Color(0xFF33C773),
                comfort = 0.30f to 0.70f,
            )
        }
        FfiMetricKind.PRESSURE -> {
            Spacer(modifier = Modifier.height(6.dp))
            PressureScaleGauge(hpa = snapshot.pressureHpa ?: 1013.0)
        }
        FfiMetricKind.UV_INDEX -> {
            Spacer(modifier = Modifier.height(6.dp))
            HorizontalMeterGauge(
                fraction = (((tile.raw ?: snapshot.uvIndex) ?: 0.0) / 11.0).toFloat().coerceIn(0f, 1f),
                accent = tone ?: Color(0xFF33C773),
                comfort = null,
            )
        }
        FfiMetricKind.AIR_QUALITY -> {
            Spacer(modifier = Modifier.height(6.dp))
            AqiBarGauge(aqi = snapshot.aqi ?: 0.0)
        }
        FfiMetricKind.VISIBILITY -> {
            Spacer(modifier = Modifier.height(6.dp))
            VisibilityHorizonGauge(
                meters = snapshot.visibilityM ?: 0.0,
                accent = tone ?: Color(0xFF22C55E),
            )
        }
        FfiMetricKind.CLOUD_COVER -> {
            Spacer(modifier = Modifier.height(6.dp))
            val isDay = sunProgress(snapshot.sunrise, snapshot.sunset)?.second ?: true
            CloudSkyGauge(percent = snapshot.cloudCover ?: 0.0, isDay = isDay)
        }
        FfiMetricKind.PRECIPITATION -> {
            Spacer(modifier = Modifier.height(6.dp))
            PrecipitationGauge(mm = tile.raw ?: 0.0)
        }
        FfiMetricKind.SUNSHINE -> {
            Spacer(modifier = Modifier.height(6.dp))
            SunshineGauge(minutes = tile.raw ?: 0.0)
        }
        FfiMetricKind.POLLEN -> {
            Spacer(modifier = Modifier.height(6.dp))
            StepScaleGauge(
                active = (tile.raw ?: 0.0).toInt(),
                colors = PollenStepColors,
            )
        }
        FfiMetricKind.BIOWETTER -> {
            Spacer(modifier = Modifier.height(6.dp))
            val active = when ((tile.raw ?: 0.0).toInt()) {
                0, 1 -> 1
                2 -> 2
                else -> 3
            }
            StepScaleGauge(active = active, colors = BiowetterStepColors)
        }
        FfiMetricKind.FIRE_DANGER -> {
            Spacer(modifier = Modifier.height(6.dp))
            StepScaleGauge(
                active = (tile.raw ?: 0.0).toInt(),
                colors = FireDangerStepColors,
            )
        }
        FfiMetricKind.AVALANCHE -> when (tile.scaleSteps) {
            5u.toUByte() -> {
                Spacer(modifier = Modifier.height(6.dp))
                StepScaleGauge(
                    active = (tile.raw ?: 0.0).toInt(),
                    colors = AvalancheStepColors,
                )
            }
            4u.toUByte() -> {
                Spacer(modifier = Modifier.height(6.dp))
                StepScaleGauge(
                    active = (tile.raw ?: 0.0).toInt(),
                    colors = LandslideStepColors,
                )
            }
            else -> Unit
        }
        else -> Unit
    }
}

/** Four receding ridges fading into haze with falling visibility (mirrors `gauges::visibility_horizon`). */
@Composable
private fun VisibilityHorizonGauge(meters: Double, accent: Color) {
    val fg = MaterialTheme.colorScheme.onSurface
    val clarity = (kotlin.math.ln(1.0 + meters.coerceAtLeast(0.0) / 1000.0) / kotlin.math.ln(26.0))
        .coerceIn(0.0, 1.0).toFloat()
    Canvas(
        modifier = Modifier
            .fillMaxWidth()
            .height(22.dp)
            .semantics { contentDescription = "Visibility" },
    ) {
        val w = size.width
        val h = size.height
        val clip = Path().apply {
            addRoundRect(
                androidx.compose.ui.geometry.RoundRect(
                    left = 0f, top = 0f, right = w, bottom = h,
                    cornerRadius = CornerRadius(6.dp.toPx(), 6.dp.toPx()),
                ),
            )
        }
        clipPath(clip) {
            drawRect(fg.copy(alpha = 0.08f))
            val layers = listOf(
                Triple(0.28f, 0.18f, 0.20f),
                Triple(0.68f, 0.34f, 0.32f),
                Triple(0.42f, 0.52f, 0.44f),
                Triple(0.78f, 0.70f, 0.58f),
            )
            layers.forEachIndexed { idx, (peak, amp, base) ->
                val vis = ((clarity - idx * 0.25f) / 0.25f).coerceIn(0f, 1f)
                val alpha = if (idx == 0) {
                    0.38f + 0.50f * vis
                } else {
                    0.06f + (base + (3 - idx) * 0.12f) * vis
                }
                val path = Path()
                path.moveTo(0f, h)
                for (step in 0..24) {
                    val x = w * step / 24f
                    val dx = (x - peak * w) / (w * 0.24f)
                    val y = h - h * amp * kotlin.math.exp(-(dx * dx).toDouble()).toFloat()
                    path.lineTo(x, y)
                }
                path.lineTo(w, h)
                path.close()
                drawPath(path, accent.copy(alpha = alpha))
            }
            if (clarity < 0.75f) {
                drawRect(
                    color = fg.copy(alpha = (1f - clarity) * 0.20f),
                    topLeft = Offset.Zero,
                    size = Size(w, h * 0.55f),
                )
            }
        }
    }
}

/** Day/night sky pill with the cloud deck sliding in from the right (mirrors `gauges::cloud_sky_bar`). */
@Composable
private fun CloudSkyGauge(percent: Double, isDay: Boolean) {
    val fg = MaterialTheme.colorScheme.onSurface
    val frac = (percent / 100.0).coerceIn(0.0, 1.0).toFloat()
    Canvas(
        modifier = Modifier
            .fillMaxWidth()
            .height(22.dp)
            .semantics { contentDescription = "Cloud cover" },
    ) {
        val w = size.width
        val h = size.height
        val radius = h / 2f
        val clip = Path().apply {
            addRoundRect(
                androidx.compose.ui.geometry.RoundRect(
                    left = 0f, top = 0f, right = w, bottom = h,
                    cornerRadius = CornerRadius(radius, radius),
                ),
            )
        }
        clipPath(clip) {
            drawRect(
                if (isDay) Color(0xFF38BDF8).copy(alpha = 0.78f)
                else Color(0xFF1E3A8A).copy(alpha = 0.88f),
            )
            if (isDay) {
                drawCircle(Color(0xFFFBBF24).copy(alpha = 0.30f), h * 0.42f, Offset(h * 0.65f, h * 0.48f))
                drawCircle(Color(0xFFFBBF24), h * 0.26f, Offset(h * 0.65f, h * 0.48f))
            } else {
                drawCircle(Color(0xFFE3E7EF).copy(alpha = 0.90f), h * 0.20f, Offset(h * 0.60f, h * 0.48f))
                drawCircle(Color(0xFFE3E7EF).copy(alpha = 0.75f), 1.2.dp.toPx(), Offset(h * 1.18f, h * 0.34f))
            }
            if (frac > 0.02f) {
                val edge = w * (1f - frac)
                val cloud = Color(
                    red = 0.80f + (0.48f - 0.80f) * frac,
                    green = 0.84f + (0.55f - 0.84f) * frac,
                    blue = 0.89f + (0.65f - 0.89f) * frac,
                )
                for ((y, bump) in listOf(0.34f to 0.36f, 0.68f to 0.46f, 0.98f to 0.32f)) {
                    drawCircle(cloud, h * bump, Offset(edge + h * 0.05f, h * y))
                }
                drawRect(cloud, topLeft = Offset(edge, 0f), size = Size(w - edge, h))
            }
        }
        drawPath(
            Path().apply {
                addRoundRect(
                    androidx.compose.ui.geometry.RoundRect(
                        left = 0.5f, top = 0.5f, right = w - 1f, bottom = h - 1f,
                        cornerRadius = CornerRadius(radius, radius),
                    ),
                )
            },
            fg.copy(alpha = 0.16f),
            style = Stroke(1.dp.toPx()),
        )
    }
}

/** Logarithmic rain meter with the light/moderate threshold ticks. */
@Composable
private fun PrecipitationGauge(mm: Double) {
    val fg = MaterialTheme.colorScheme.onSurface
    val frac = (kotlin.math.ln(1.0 + mm.coerceAtLeast(0.0)) / kotlin.math.ln(6.0))
        .coerceIn(0.0, 1.0).toFloat()
    val accent = when {
        mm < 0.5 -> Color(0xFF8CD3F7)
        mm < 2.0 -> Color(0xFF38BDF8)
        else -> Color(0xFF0284C7)
    }
    Canvas(
        modifier = Modifier
            .fillMaxWidth()
            .height(22.dp)
            .semantics { contentDescription = "Precipitation" },
    ) {
        val w = size.width
        val h = size.height
        val barH = 8.dp.toPx()
        val y = (h - barH) / 2f
        drawRoundRect(
            color = fg.copy(alpha = 0.12f),
            topLeft = Offset(0f, y),
            size = Size(w, barH),
            cornerRadius = CornerRadius(barH / 2f, barH / 2f),
        )
        if (frac > 0f) {
            val fillW = (w * frac).coerceAtLeast(barH).coerceAtMost(w)
            drawRoundRect(
                color = accent,
                topLeft = Offset(0f, y),
                size = Size(fillW, barH),
                cornerRadius = CornerRadius(barH / 2f, barH / 2f),
            )
        }
        for (limit in listOf(0.5, 2.0)) {
            val x = (kotlin.math.ln(1.0 + limit) / kotlin.math.ln(6.0))
                .toFloat().coerceIn(0f, 1f) * w
            drawLine(
                color = fg.copy(alpha = 0.35f),
                start = Offset(x, y - 1.5.dp.toPx()),
                end = Offset(x, y + barH + 1.5.dp.toPx()),
                strokeWidth = 1.2.dp.toPx(),
            )
        }
    }
}

/** Gold fill bar for sunshine minutes per hour with quarter-hour ticks. */
@Composable
private fun SunshineGauge(minutes: Double) {
    val fg = MaterialTheme.colorScheme.onSurface
    val frac = (minutes / 60.0).coerceIn(0.0, 1.0).toFloat()
    Canvas(
        modifier = Modifier
            .fillMaxWidth()
            .height(22.dp)
            .semantics { contentDescription = "Sunshine" },
    ) {
        val w = size.width
        val h = size.height
        val barH = 8.dp.toPx()
        val y = (h - barH) / 2f
        drawRoundRect(
            color = fg.copy(alpha = 0.12f),
            topLeft = Offset(0f, y),
            size = Size(w, barH),
            cornerRadius = CornerRadius(barH / 2f, barH / 2f),
        )
        if (frac > 0f) {
            val fillW = (w * frac).coerceAtLeast(barH).coerceAtMost(w)
            drawRoundRect(
                color = Color(0xFFFBBF24),
                topLeft = Offset(0f, y),
                size = Size(fillW, barH),
                cornerRadius = CornerRadius(barH / 2f, barH / 2f),
            )
            drawCircle(
                color = Color(0xFFFFF7D6),
                radius = barH * 0.30f,
                center = Offset(fillW - barH / 2f, h / 2f),
            )
        }
        for (q in listOf(0.25f, 0.5f, 0.75f)) {
            val x = q * w
            drawLine(
                color = fg.copy(alpha = 0.35f),
                start = Offset(x, y - 1.5.dp.toPx()),
                end = Offset(x, y + barH + 1.5.dp.toPx()),
                strokeWidth = 1.2.dp.toPx(),
            )
        }
    }
}

/** Segmented step scale for hazard levels (pollen, bioweather, forest fire). */
@Composable
private fun StepScaleGauge(active: Int, colors: List<Color>) {
    val fg = MaterialTheme.colorScheme.onSurface
    val lit = active.coerceIn(0, colors.size)
    Canvas(
        modifier = Modifier
            .fillMaxWidth()
            .height(16.dp)
            .semantics { contentDescription = "Level" },
    ) {
        val w = size.width
        val h = size.height
        val gap = 3.dp.toPx()
        val count = colors.size.coerceAtLeast(1)
        val seg = ((w - gap * (count - 1)) / count).coerceAtLeast(2.dp.toPx())
        colors.forEachIndexed { index, color ->
            val x = index * (seg + gap)
            drawRoundRect(
                color = if (index < lit) color else fg.copy(alpha = 0.16f),
                topLeft = Offset(x, 0f),
                size = Size(seg, h),
                cornerRadius = CornerRadius(h / 2f, h / 2f),
            )
        }
    }
}

private fun isWaxing(phase: String?): Boolean =
    phase == "Waxing Crescent" || phase == "First Quarter" || phase == "Waxing Gibbous"

@Composable
private fun WindCompassGauge(directionDeg: Double?, speedKmh: Double?) {
    val fg = MaterialTheme.colorScheme.onSurface
    val textMeasurer = rememberTextMeasurer()
    val nStyle = TextStyle(color = fg.copy(alpha = 0.65f), fontSize = 8.sp, fontWeight = FontWeight.Bold)
    Canvas(
        modifier = Modifier
            .size(width = 44.dp, height = 46.dp)
            .semantics { contentDescription = "Wind" },
    ) {
        val cx = size.width / 2f
        val cy = size.height / 2f + 4.dp.toPx()
        val r = minOf(size.width, size.height) / 2f - 7.5.dp.toPx()

        drawCircle(fg.copy(alpha = 0.18f), r, Offset(cx, cy), style = Stroke(1.2.dp.toPx()))

        val nLayout = textMeasurer.measure("N", nStyle)
        drawText(nLayout, topLeft = Offset(cx - nLayout.size.width / 2f, 0f))

        if (directionDeg != null) {
            drawWindArrow(
                center = Offset(cx, cy),
                halfLen = 8.dp.toPx(),
                fromDeg = directionDeg,
                color = windFlowColor(speedKmh),
            )
        } else {
            drawCircle(fg.copy(alpha = 0.35f), 2.5.dp.toPx(), Offset(cx, cy))
        }
    }
}

@Composable
private fun HorizontalMeterGauge(
    fraction: Float,
    accent: Color,
    comfort: Pair<Float, Float>?,
) {
    val fg = MaterialTheme.colorScheme.onSurface
    Canvas(
        modifier = Modifier
            .fillMaxWidth()
            .height(14.dp),
    ) {
        val barH = 5.dp.toPx()
        val top = (size.height - barH) / 2f
        val radius = CornerRadius(barH / 2f, barH / 2f)

        drawRoundRect(
            color = fg.copy(alpha = 0.14f),
            topLeft = Offset(0f, top),
            size = Size(size.width, barH),
            cornerRadius = radius,
        )
        val clamped = fraction.coerceIn(0f, 1f)
        if (clamped > 0f) {
            val fillW = (size.width * clamped).coerceAtLeast(barH).coerceAtMost(size.width)
            drawRoundRect(
                color = accent,
                topLeft = Offset(0f, top),
                size = Size(fillW, barH),
                cornerRadius = radius,
            )
        }
        comfort?.let { (z1, z2) ->
            for (z in listOf(z1, z2)) {
                val x = size.width * z.coerceIn(0f, 1f)
                drawLine(
                    color = fg.copy(alpha = 0.42f),
                    start = Offset(x, top - 2.dp.toPx()),
                    end = Offset(x, top + barH + 2.dp.toPx()),
                    strokeWidth = 1.2.dp.toPx(),
                )
            }
        }
    }
}

@Composable
private fun PressureScaleGauge(hpa: Double) {
    val fg = MaterialTheme.colorScheme.onSurface
    Canvas(
        modifier = Modifier
            .fillMaxWidth()
            .height(18.dp)
            .semantics { contentDescription = "Pressure $hpa hPa" },
    ) {
        val pad = 3.dp.toPx()
        val usable = (size.width - 2f * pad).coerceAtLeast(1f)
        val ticks = 20
        val top = 7.dp.toPx()
        val tickH = (size.height - top - 1.dp.toPx()).coerceAtLeast(5.dp.toPx())

        for (i in 0..ticks) {
            val x = pad + (i.toFloat() / ticks) * usable
            val mid = i == ticks / 2
            drawLine(
                color = fg.copy(alpha = if (mid) 0.55f else 0.24f),
                start = Offset(x, top),
                end = Offset(x, top + tickH),
                strokeWidth = (if (mid) 1.6f else 1.1f).dp.toPx(),
            )
        }

        val frac = ((hpa - 970.0) / 75.0).coerceIn(0.0, 1.0).toFloat()
        val mx = pad + frac * usable
        val tri = Path().apply {
            moveTo(mx, top - 1.dp.toPx())
            lineTo(mx - 3.dp.toPx(), 1.dp.toPx())
            lineTo(mx + 3.dp.toPx(), 1.dp.toPx())
            close()
        }
        drawPath(tri, fg.copy(alpha = 0.90f))
    }
}

@Composable
private fun AqiBarGauge(aqi: Double) {
    val fg = MaterialTheme.colorScheme.onSurface
    val segments = listOf(
        Color(0xFF22C55E),
        Color(0xFFFBBF24),
        Color(0xFFF97316),
        Color(0xFFEF4444),
        Color(0xFF8B5CF6),
    )
    Canvas(
        modifier = Modifier
            .fillMaxWidth()
            .height(14.dp)
            .semantics { contentDescription = "AQI $aqi" },
    ) {
        val pad = 5.dp.toPx()
        val usable = (size.width - 2f * pad).coerceAtLeast(5f)
        val barH = 5.dp.toPx()
        val top = (size.height - barH) / 2f
        val segW = usable / segments.size

        val clip = Path().apply {
            addRoundRect(
                androidx.compose.ui.geometry.RoundRect(
                    left = pad, top = top, right = pad + usable, bottom = top + barH,
                    cornerRadius = CornerRadius(barH / 2f, barH / 2f),
                ),
            )
        }
        clipPath(clip) {
            segments.forEachIndexed { idx, color ->
                drawRect(
                    color = color,
                    topLeft = Offset(pad + idx * segW, top),
                    size = Size(segW + 1f, barH),
                )
            }
        }

        val frac = (aqi / 100.0).coerceIn(0.0, 1.0).toFloat()
        val mx = pad + frac * usable
        val my = size.height / 2f
        drawCircle(fg, 4.5.dp.toPx(), Offset(mx, my))
        drawCircle(Color.White, 2.5.dp.toPx(), Offset(mx, my))
    }
}

/**
 * Full-day cosine curve showing sunrise/sunset horizon and current sun
 * position (orange dot & arc during daylight, blue dot below horizon at night),
 * matching `gauges::sun_arc`.
 */
@Composable
private fun SunArcGauge(sunrise: String?, sunset: String?) {
    val fg = MaterialTheme.colorScheme.onSurface
    Canvas(
        modifier = Modifier
            .size(width = 74.dp, height = 40.dp)
            .semantics { contentDescription = "Sun" },
    ) {
        val pad = 5.dp.toPx()
        val usable = (size.width - 2f * pad).coerceAtLeast(1f)
        val horizon = size.height * 0.58f
        val amp = size.height * 0.36f
        val point = { u: Double ->
            Offset(
                (pad + u * usable).toFloat(),
                (horizon - amp * cos((u - 0.5) * 2.0 * PI)).toFloat(),
            )
        }

        // Horizon hairline.
        drawLine(
            color = fg.copy(alpha = 0.22f),
            start = Offset(pad - 2.dp.toPx(), horizon),
            end = Offset(size.width - pad + 2.dp.toPx(), horizon),
            strokeWidth = 1.dp.toPx(),
        )

        // Base full-day cosine curve.
        val basePath = Path()
        for (step in 0..48) {
            val pt = point(step / 48.0)
            if (step == 0) basePath.moveTo(pt.x, pt.y) else basePath.lineTo(pt.x, pt.y)
        }
        drawPath(basePath, fg.copy(alpha = 0.24f), style = Stroke(1.8.dp.toPx()))

        val progress = sunProgress(sunrise, sunset) ?: return@Canvas
        val (u, isDay) = progress
        if (isDay) {
            val dayColor = Color(0xFFF5A619)
            val dayPath = Path()
            for (step in 0..24) {
                val t = 0.25 + (u - 0.25) * (step / 24.0)
                val pt = point(t)
                if (step == 0) dayPath.moveTo(pt.x, pt.y) else dayPath.lineTo(pt.x, pt.y)
            }
            drawPath(dayPath, dayColor, style = Stroke(2.4.dp.toPx()))
            drawCircle(dayColor, 4.5.dp.toPx(), point(u))
        } else {
            drawCircle(Color(0xFF739EE6), 4.dp.toPx(), point(u))
        }
    }
}

internal fun sunProgress(
    sunrise: String?,
    sunset: String?,
    now: OffsetDateTime = OffsetDateTime.now(),
): Pair<Double, Boolean>? {
    val sr = sunrise?.let { runCatching { OffsetDateTime.parse(it) }.getOrNull() } ?: return null
    val ss = sunset?.let { runCatching { OffsetDateTime.parse(it) }.getOrNull() } ?: return null
    val srSec = sr.toLocalTime().toSecondOfDay().toDouble()
    val ssSec = ss.toLocalTime().toSecondOfDay().toDouble()
    if (srSec <= 0.0 || ssSec <= srSec || ssSec >= 86_400.0) return null
    val srEpoch = sr.toEpochSecond()
    val ssEpoch = ss.toEpochSecond()
    val nowEpoch = now.toEpochSecond()
    val daySecs = (ssEpoch - srEpoch).toDouble()
    if (daySecs <= 0.0) return null
    return when {
        nowEpoch < srEpoch ->
            (0.25 * (1.0 - (srEpoch - nowEpoch).toDouble() / srSec).coerceIn(0.0, 1.0)) to false
        nowEpoch <= ssEpoch ->
            (0.25 + 0.50 * ((nowEpoch - srEpoch).toDouble() / daySecs)) to true
        else ->
            (0.75 + 0.25 * ((nowEpoch - ssEpoch).toDouble() / (86_400.0 - ssSec)).coerceIn(0.0, 1.0)) to false
    }
}
