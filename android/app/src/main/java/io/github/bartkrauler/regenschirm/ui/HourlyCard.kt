/**
 * 48-hour chart card with Temperature/Precipitation/Wind toggle, tap or
 * long-press scrubbing to pin a point and show its core-generated summary.
 * The canvas mirrors the GNOME hourly graph (day/night wash, temperature curve,
 * wind arrows and the precipitation intensity chart); summaries, scaling and
 * tangents come from the core.
 */
package io.github.bartkrauler.regenschirm.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextMeasurer
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.github.bartkrauler.regenschirm.core.weatherIconRes
import uniffi.regenschirm_ffi.FfiDashboardSnapshot
import uniffi.regenschirm_ffi.FfiHourlyRecord
import uniffi.regenschirm_ffi.FfiPrecipChart
import uniffi.regenschirm_ffi.FfiPrecipKind
import uniffi.regenschirm_ffi.FfiPrecipPoint
import java.time.DayOfWeek
import java.time.OffsetDateTime
import kotlin.math.max

private val HourWidth = 56.dp

/** Index of the hour column containing [x]; columns span [i, i+1) * hourPx. */
internal fun hourIndexAt(x: Float, hourPx: Float, lastIndex: Int): Int =
    (x / hourPx).toInt().coerceIn(0, lastIndex)

/** Tapping the already-selected hour unpins it back to the overview (like GNOME). */
internal fun toggleHourSelection(current: Int?, tapped: Int): Int? =
    if (current == tapped) null else tapped

/**
 * Left edge of the "now" pill, kept [margin] inside the chart. A pill wider
 * than the chart (only one forecast hour left) starts at the margin.
 */
internal fun nowPillX(nowX: Float, pillWidth: Float, width: Float, margin: Float): Float =
    (nowX - pillWidth / 2f).coerceIn(margin, (width - pillWidth - margin).coerceAtLeast(margin))

/** X position of the "now" line; columns are centred at (i + 0.5) * hourPx. */
internal fun nowMarkerX(
    firstTimestamp: String?,
    hourPx: Float,
    width: Float,
    now: OffsetDateTime = OffsetDateTime.now(),
): Float {
    val first = firstTimestamp
        ?.let { runCatching { OffsetDateTime.parse(it) }.getOrNull() }
        ?: return hourPx / 2f
    val minutes = (now.toEpochSecond() - first.toEpochSecond()) / 60.0
    return ((minutes / 60.0) * hourPx + hourPx / 2f).toFloat().coerceIn(0f, width)
}

/** Index of the nearest precipitation point in hourly-column units, or null when empty. */
internal fun nearestPointIndexAt(xPx: Float, hourPx: Float, pointXs: List<Double>): Int? {
    if (pointXs.isEmpty()) return null
    var best = 0
    var bestDistance = Float.MAX_VALUE
    for (index in pointXs.indices) {
        val distance = kotlin.math.abs(xPx - (pointXs[index] * hourPx).toFloat())
        if (distance < bestDistance) {
            bestDistance = distance
            best = index
        }
    }
    return best
}

private enum class HourlyMode { Temperature, Precipitation, Wind }

@Composable
fun HourlyCard(
    snapshot: FfiDashboardSnapshot,
    tangents: List<Double>,
    overviewWeather: String,
    overviewWind: String,
    hourSummaries: List<String>,
    tr: (String) -> String,
    modifier: Modifier = Modifier,
    precipitationFocusToken: Int = 0,
) {
    val records = snapshot.hourly
    val precip = snapshot.precipChart
    val precipXs = remember(precip) { precip.selections.map { it.x } }
    var mode by remember { mutableStateOf(HourlyMode.Temperature) }
    var selected by remember(records) { mutableStateOf<Int?>(null) }
    val haptics = LocalHapticFeedback.current
    val density = LocalDensity.current
    val hourPx = with(density) { HourWidth.toPx() }
    val textMeasurer = rememberTextMeasurer()
    val onSurface = MaterialTheme.colorScheme.onSurface
    val isDark = MaterialTheme.colorScheme.surface.luminance() < 0.5f
    val orangeSeries = if (isDark) Color(0xFFF5821F) else Color(0xFFD96B00)
    val blueSeries = if (isDark) Color(0xFF4A9AF5) else Color(0xFF1C71D8)
    val rainCue = snapshot.rainKind == "raining" || snapshot.rainKind == "starting"

    LaunchedEffect(precipitationFocusToken) {
        if (precipitationFocusToken > 0) {
            mode = HourlyMode.Precipitation
            selected = null
        }
    }
    LaunchedEffect(precip.hasHighRes, precip.points.size, precip.points.firstOrNull()?.timestamp) {
        if (mode == HourlyMode.Precipitation) {
            selected = null
        }
    }

    Card(
        modifier = modifier.fillMaxWidth(),
        colors = CardDefaults.cardColors(
            containerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
            contentColor = onSurface,
        ),
    ) {
        Column(modifier = Modifier.padding(16.dp)) {
            SingleChoiceSegmentedButtonRow(modifier = Modifier.fillMaxWidth()) {
                SegmentedButton(
                    selected = mode == HourlyMode.Temperature,
                    onClick = { mode = HourlyMode.Temperature; selected = null },
                    shape = SegmentedButtonDefaults.itemShape(0, 3),
                    icon = {},
                ) {
                    Text(
                        tr("Temperature"),
                        maxLines = 1,
                        softWrap = false,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                SegmentedButton(
                    selected = mode == HourlyMode.Precipitation,
                    onClick = { mode = HourlyMode.Precipitation; selected = null },
                    shape = SegmentedButtonDefaults.itemShape(1, 3),
                    icon = {},
                    colors = SegmentedButtonDefaults.colors(
                        inactiveContainerColor = if (rainCue) blueSeries.copy(alpha = 0.16f) else Color.Transparent,
                    ),
                ) {
                    Text(
                        tr("Precipitation"),
                        maxLines = 1,
                        softWrap = false,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                SegmentedButton(
                    selected = mode == HourlyMode.Wind,
                    onClick = { mode = HourlyMode.Wind; selected = null },
                    shape = SegmentedButtonDefaults.itemShape(2, 3),
                    icon = {},
                ) {
                    Text(
                        tr("Wind"),
                        maxLines = 1,
                        softWrap = false,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }

            Spacer(modifier = Modifier.height(8.dp))
            val summary = if (mode == HourlyMode.Precipitation) {
                selected?.let { index -> precip.selections.getOrNull(index)?.scrubText }
                    ?: precip.summary
            } else {
                selected?.let { hourSummaries.getOrNull(it) }
                    ?: if (mode == HourlyMode.Wind) overviewWind else overviewWeather
            }
            if (summary.isNotBlank()) {
                Text(
                    text = summary,
                    style = MaterialTheme.typography.bodySmall,
                    color = if (selected != null) onSurface else MaterialTheme.colorScheme.onSurfaceVariant,
                    fontWeight = if (selected != null) FontWeight.Medium else FontWeight.Normal,
                    modifier = Modifier.fillMaxWidth(),
                )
            }

            Spacer(modifier = Modifier.height(6.dp))
            ChartKey(mode, orangeSeries, blueSeries, precip, tr)
            Spacer(modifier = Modifier.height(8.dp))

            // The Precipitation tab can draw from radar samples without a forecast.
            val noData = records.isEmpty() && !(mode == HourlyMode.Precipitation &&
                (precip.points.isNotEmpty() || precip.probabilities.isNotEmpty()))
            if (noData) {
                Text(
                    text = tr("Could not load the forecast"),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            } else {
                val widthColumns = if (mode == HourlyMode.Precipitation) {
                    precip.columns.toFloat()
                } else {
                    records.size.toFloat()
                }
                val chartWidth = HourWidth * widthColumns
                val nowLabel = tr("Now")
                val chartScroll = rememberScrollState()
                Box(modifier = Modifier.horizontalScroll(chartScroll)) {
                    Column {
                        // Top icon strip: weather icons or wind arrows; the
                        // precipitation chart uses its own lead-in timeline.
                        if (mode != HourlyMode.Precipitation) {
                            Row(modifier = Modifier.width(chartWidth)) {
                                records.forEach { record ->
                                    Box(
                                        modifier = Modifier
                                            .width(HourWidth)
                                            .height(26.dp),
                                        contentAlignment = Alignment.Center,
                                    ) {
                                        if (mode == HourlyMode.Wind) {
                                            WindArrowCell(
                                                directionDeg = record.windDir,
                                                speedKmh = record.windKmh,
                                                fallbackColor = onSurface.copy(alpha = 0.35f),
                                            )
                                        } else {
                                            Icon(
                                                painter = painterResource(weatherIconRes(record.icon)),
                                                contentDescription = null,
                                                modifier = Modifier.size(22.dp),
                                                tint = Color.Unspecified,
                                            )
                                        }
                                    }
                                }
                            }
                        }

                        Canvas(
                            modifier = Modifier
                                .semantics { contentDescription = summary }
                                .width(chartWidth)
                                .height(216.dp)
                                // New data resets `selected`, so old handlers must be replaced too.
                                .pointerInput(records, mode, precip) {
                                    detectTapGestures { offset ->
                                        val idx = if (mode == HourlyMode.Precipitation) {
                                            nearestPointIndexAt(offset.x, hourPx, precipXs)
                                        } else {
                                            hourIndexAt(offset.x, hourPx, records.lastIndex)
                                        }
                                        if (idx != null) {
                                            selected = toggleHourSelection(selected, idx)
                                            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                                        }
                                    }
                                }
                                .pointerInput(records, mode, precip) {
                                    // Long-press drag scrubs; plain horizontal drags still scroll.
                                    detectDragGesturesAfterLongPress { change, _ ->
                                        val idx = if (mode == HourlyMode.Precipitation) {
                                            nearestPointIndexAt(change.position.x, hourPx, precipXs)
                                        } else {
                                            hourIndexAt(change.position.x, hourPx, records.lastIndex)
                                        }
                                        if (idx != null && idx != selected) {
                                            selected = idx
                                            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                                        }
                                    }
                                },
                        ) {
                            if (mode == HourlyMode.Precipitation) {
                                drawPrecipitationChart(
                                    chart = precip,
                                    selected = selected,
                                    hourPx = hourPx,
                                    fg = onSurface,
                                    blueSeries = blueSeries,
                                    nowLabel = nowLabel,
                                    textMeasurer = textMeasurer,
                                    scrollOffset = chartScroll.value.toFloat(),
                                )
                            } else {
                                drawHourlyChart(
                                    records = records,
                                    tangents = tangents,
                                    mode = mode,
                                    selected = selected,
                                    hourPx = hourPx,
                                    fg = onSurface,
                                    orangeSeries = orangeSeries,
                                    blueSeries = blueSeries,
                                    nowLabel = nowLabel,
                                    textMeasurer = textMeasurer,
                                    tr = tr,
                                )
                            }
                        }
                    }
                }
                if (mode == HourlyMode.Temperature) {
                    if (records.any { it.tempP10C != null && it.tempP90C != null }) {
                        Spacer(modifier = Modifier.height(6.dp))
                        Text(
                            text = tr("Shaded band: 10–90 % ensemble range"),
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                } else if (mode == HourlyMode.Precipitation) {
                    PrecipLegend(precip.points, blueSeries, tr)
                }
            }
        }
    }
}

@Composable
private fun WindArrowCell(
    directionDeg: Double?,
    speedKmh: Double?,
    fallbackColor: Color,
) {
    Canvas(modifier = Modifier.size(24.dp)) {
        val center = Offset(size.width / 2f, size.height / 2f)
        if (directionDeg != null) {
            drawWindArrow(
                center = center,
                halfLen = 7.5.dp.toPx(),
                fromDeg = directionDeg,
                color = windFlowColor(speedKmh),
            )
        } else {
            drawCircle(fallbackColor, radius = 2.5.dp.toPx(), center = center)
        }
    }
}

@Composable
private fun ChartKey(
    mode: HourlyMode,
    orange: Color,
    blue: Color,
    precip: FfiPrecipChart,
    tr: (String) -> String,
) {
    Row(
        modifier = Modifier.horizontalScroll(rememberScrollState()),
        horizontalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        when (mode) {
            HourlyMode.Wind -> {
                KeyEntry(blue, tr("Wind"))
                KeyEntry(orange, tr("Gusts"), dashed = true)
            }
            HourlyMode.Precipitation -> {
                // Intensity-band key needs intensity points; probability-only and
                // empty charts show no bands.
                if (precip.points.isNotEmpty()) {
                    precip.bands.forEachIndexed { index, band ->
                        KeyEntry(blue.copy(alpha = 0.30f + 0.25f * index), band.label, pill = true)
                    }
                }
            }
            HourlyMode.Temperature -> {
                KeyEntry(orange, tr("Temperature"))
            }
        }
    }
}

@Composable
private fun KeyEntry(
    color: Color,
    label: String,
    dashed: Boolean = false,
    pill: Boolean = false,
) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        when {
            dashed -> Canvas(modifier = Modifier.size(width = 16.dp, height = 4.dp)) {
                drawLine(
                    color = color,
                    start = Offset(0f, size.height / 2),
                    end = Offset(size.width, size.height / 2),
                    strokeWidth = 2.dp.toPx(),
                    pathEffect = PathEffect.dashPathEffect(floatArrayOf(8f, 6f)),
                )
            }
            pill -> Box(
                modifier = Modifier
                    .size(width = 12.dp, height = 8.dp)
                    .background(color, RoundedCornerShape(3.dp)),
            )
            else -> Box(
                modifier = Modifier
                    .size(width = 16.dp, height = 3.dp)
                    .background(color, RoundedCornerShape(2.dp)),
            )
        }
        Spacer(modifier = Modifier.width(5.dp))
        Text(
            text = label,
            style = MaterialTheme.typography.labelSmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

private fun precipKindColor(kind: FfiPrecipKind, blue: Color): Color = when (kind) {
    FfiPrecipKind.RAIN -> blue
    FfiPrecipKind.SLEET -> Color(0xFF62D0F0)
    FfiPrecipKind.SNOW -> Color(0xFFBFE3FF)
    FfiPrecipKind.HAIL -> Color(0xFF9141AC)
}

@Composable
private fun PrecipLegend(
    points: List<FfiPrecipPoint>,
    blueSeries: Color,
    tr: (String) -> String,
) {
    if (points.none { it.mmPerHour > 0.0 && it.kind != FfiPrecipKind.RAIN }) return
    Spacer(modifier = Modifier.height(6.dp))
    Row(
        modifier = Modifier.horizontalScroll(rememberScrollState()),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        listOf(
            FfiPrecipKind.RAIN to "Rain",
            FfiPrecipKind.SLEET to "Sleet",
            FfiPrecipKind.SNOW to "Snow",
            FfiPrecipKind.HAIL to "Hail",
        ).forEach { (kind, label) ->
            Row(verticalAlignment = Alignment.CenterVertically) {
                Box(
                    modifier = Modifier
                        .size(10.dp)
                        .background(precipKindColor(kind, blueSeries), RoundedCornerShape(3.dp)),
                )
                Spacer(modifier = Modifier.width(4.dp))
                Text(text = tr(label), style = MaterialTheme.typography.labelSmall)
            }
        }
    }
}

private fun DrawScope.drawHourlyChart(
    records: List<FfiHourlyRecord>,
    tangents: List<Double>,
    mode: HourlyMode,
    selected: Int?,
    hourPx: Float,
    fg: Color,
    orangeSeries: Color,
    blueSeries: Color,
    nowLabel: String,
    textMeasurer: TextMeasurer,
    tr: (String) -> String,
) {
    if (records.isEmpty()) return
    val windMode = mode == HourlyMode.Wind

    val tempTop = 34.dp.toPx()
    val precipBot = 166.dp.toPx()
    val tempBot = precipBot - 6.dp.toPx()
    val probY = 172.dp.toPx()
    val timeY = 192.dp.toPx()
    val centerX = { i: Int -> (i + 0.5f) * hourPx }

    val labelStyle = TextStyle(color = fg.copy(alpha = 0.88f), fontSize = 10.sp)
    val dimStyle = TextStyle(color = fg.copy(alpha = 0.65f), fontSize = 10.sp)
    val dayStyle = TextStyle(color = fg.copy(alpha = 0.92f), fontSize = 10.sp, fontWeight = FontWeight.Medium)

    fun drawCentered(text: String, x: Float, topY: Float, style: TextStyle) {
        if (text.isBlank()) return
        val layout = textMeasurer.measure(text, style)
        drawText(layout, topLeft = Offset(x - layout.size.width / 2f, topY))
    }

    // 1. Alternating day backgrounds + night wash (solar <= 0, fallback to clock).
    val plotTop = tempTop - 6.dp.toPx()
    val plotHeight = precipBot - plotTop
    var currentDay = records.first().timestamp.substringBefore("T")
    var dayIdx = 0
    records.forEachIndexed { i, record ->
        val date = record.timestamp.substringBefore("T")
        if (i > 0 && date != currentDay) {
            dayIdx++
            currentDay = date
        }
        if (dayIdx % 2 == 1) {
            drawRect(
                color = fg.copy(alpha = 0.035f),
                topLeft = Offset(i * hourPx, plotTop),
                size = Size(hourPx, plotHeight),
            )
        }
    }
    val hasSolar = records.any { it.solar != null }
    records.forEachIndexed { i, record ->
        val isNight = if (hasSolar) {
            record.solar != null && record.solar!! <= 0.0
        } else {
            val h = record.timestamp.substringAfter("T", "").take(2).toIntOrNull()
            h != null && (h <= 5 || h >= 19)
        }
        if (isNight) {
            drawRect(
                color = Color(0xFF5273A6).copy(alpha = 0.08f),
                topLeft = Offset(i * hourPx, plotTop),
                size = Size(hourPx, plotHeight),
            )
        }
    }

    // 2. Three faint horizontal guides + baseline above secondary row.
    val guideBot = precipBot
    for (step in 0..2) {
        val y = tempTop + step / 2f * (guideBot - tempTop)
        drawLine(fg.copy(alpha = 0.08f), Offset(0f, y), Offset(size.width, y), 1.dp.toPx())
    }
    drawLine(fg.copy(alpha = 0.14f), Offset(0f, precipBot), Offset(size.width, precipBot), 1.dp.toPx())

    fun seriesRange(values: List<Double?>): Pair<Double, Double> {
        val present = values.filterNotNull()
        var lo = present.minOrNull() ?: 0.0
        var hi = present.maxOrNull() ?: 1.0
        if (hi - lo < 0.1) {
            lo -= 1.0
            hi += 1.0
        }
        val pad = (hi - lo) * 0.12
        return (lo - pad) to (hi + pad)
    }

    fun smoothCurve(
        values: List<Double?>,
        yFor: (Double) -> Float,
        scale: Double,
        useTangents: Boolean,
    ): Pair<Path, Pair<Float, Float>?> {
        val path = Path()
        var firstX: Float? = null
        var lastX = 0f
        for (i in records.indices) {
            val v = values.getOrNull(i) ?: continue
            val x = centerX(i)
            val y = yFor(v)
            if (firstX == null) {
                path.moveTo(x, y)
                firstX = x
                lastX = x
                continue
            }
            val prevIndex = (i - 1).downTo(0).firstOrNull { values.getOrNull(it) != null } ?: i
            val prev = values[prevIndex]!!
            val prevX = centerX(prevIndex)
            val prevY = yFor(prev)
            val dx = (x - prevX) / 3f
            val step = (i - prevIndex).toFloat() / 3f
            val m0 = if (useTangents) tangents.getOrNull(prevIndex) ?: 0.0 else 0.0
            val m1 = if (useTangents) tangents.getOrNull(i) ?: 0.0 else 0.0
            path.cubicTo(
                prevX + dx, (prevY - m0 * step * scale).toFloat(),
                x - dx, (y + m1 * step * scale).toFloat(),
                x, y,
            )
            lastX = x
        }
        return path to firstX?.let { it to lastX }
    }

    var selectedPoint: Pair<Float, Color>? = null

    if (windMode) {
        val windValues = records.map { it.windKmh }
        val gustValues = records.map { it.gustKmh }
        val maxW = max((windValues + gustValues).filterNotNull().maxOrNull() ?: 10.0, 10.0)
        val windTop = tempTop + 10.dp.toPx()
        val windBot = precipBot - 6.dp.toPx()
        val yFor = { v: Double ->
            (windBot - (v / maxW).coerceIn(0.0, 1.0) * (windBot - windTop)).toFloat()
        }
        val (gustPath, _) = smoothCurve(gustValues, yFor, 0.0, useTangents = false)
        drawPath(
            gustPath,
            color = orangeSeries.copy(alpha = 0.80f),
            style = Stroke(
                width = 1.8.dp.toPx(),
                pathEffect = PathEffect.dashPathEffect(floatArrayOf(10f, 8f)),
            ),
        )
        val (windPath, bounds) = smoothCurve(windValues, yFor, 0.0, useTangents = false)
        if (bounds != null) {
            val fill = Path().apply {
                addPath(windPath)
                lineTo(bounds.second, precipBot)
                lineTo(bounds.first, precipBot)
                close()
            }
            drawPath(fill, color = blueSeries.copy(alpha = 0.12f))
            drawPath(windPath, color = blueSeries, style = Stroke(width = 2.5.dp.toPx()))
        }
        records.forEachIndexed { i, record ->
            if (i % 3 == 0) {
                val speed = record.windKmh
                val label = record.windText
                if (speed != null && label != null) {
                    drawCentered(label, centerX(i), yFor(speed) - 16.dp.toPx(), labelStyle)
                }
            }
            record.windDirText?.let { dir ->
                drawCentered(dir, centerX(i), probY, dimStyle)
            }
        }
        selected?.let { idx ->
            windValues.getOrNull(idx)?.let { v -> selectedPoint = yFor(v) to blueSeries }
        }
    } else {
        // Temperature curve + warm translucent fill (full plot height).
        val temps = records.map { it.tempC }
        val bandValues = records.flatMap { listOfNotNull(it.tempP10C, it.tempP90C) }
        val (lo, hi) = seriesRange(temps + bandValues)
        val yFor = { v: Double ->
            (tempBot - (v - lo) / (hi - lo) * (tempBot - tempTop)).toFloat()
        }
        val bandPoints = records.indices.filter {
            records[it].tempP10C != null && records[it].tempP90C != null
        }
        if (bandPoints.size >= 2) {
            val hiPath = Path()
            val loPath = Path()
            bandPoints.forEachIndexed { position, i ->
                val x = centerX(i)
                val hiY = yFor(records[i].tempP90C!!)
                val loY = yFor(records[i].tempP10C!!)
                if (position == 0) {
                    hiPath.moveTo(x, hiY)
                    loPath.moveTo(x, loY)
                } else {
                    hiPath.lineTo(x, hiY)
                    loPath.lineTo(x, loY)
                }
            }
            val bandPath = Path().apply {
                addPath(hiPath)
                bandPoints.asReversed().forEach { i ->
                    lineTo(centerX(i), yFor(records[i].tempP10C!!))
                }
                close()
            }
            // Blue keeps the band distinct from the orange data line and its fill.
            drawPath(bandPath, color = blueSeries.copy(alpha = 0.22f))
            val edge = Stroke(
                width = 1.dp.toPx(),
                pathEffect = PathEffect.dashPathEffect(floatArrayOf(8f, 6f)),
            )
            val edgeColor = blueSeries.copy(alpha = 0.55f)
            drawPath(hiPath, color = edgeColor, style = edge)
            drawPath(loPath, color = edgeColor, style = edge)
        }
        val (tempPath, bounds) = smoothCurve(temps, yFor, (tempBot - tempTop) / (hi - lo), useTangents = true)
        if (bounds != null) {
            val fill = Path().apply {
                addPath(tempPath)
                lineTo(bounds.second, tempBot)
                lineTo(bounds.first, tempBot)
                close()
            }
            drawPath(fill, color = orangeSeries.copy(alpha = 0.12f))
            drawPath(tempPath, color = orangeSeries, style = Stroke(width = 2.5.dp.toPx()))
        }
        records.forEachIndexed { i, record ->
            if (i % 3 == 0) {
                val label = record.tempText ?: return@forEachIndexed
                drawCentered(label, centerX(i), probY, labelStyle)
            }
        }
        selected?.let { idx ->
            temps.getOrNull(idx)?.let { v -> selectedPoint = yFor(v) to orangeSeries }
        }
    }

    // 3. Time axis (weekday at midnight, clock every 3rd hour).
    records.forEachIndexed { i, record ->
        val hour = record.timestamp.substringAfter("T", "").take(2).toIntOrNull()
        if (hour == 0 && i > 0) {
            drawCentered(weekdayShort(record.timestamp, tr), centerX(i), timeY, dayStyle)
        } else if (i % 3 == 0) {
            drawCentered(record.timeText, centerX(i), timeY, dimStyle)
        }
    }

    // 4. Selected hour vertical marker + dot.
    selected?.let { idx ->
        if (idx in records.indices) {
            val x = centerX(idx)
            drawLine(fg.copy(alpha = 0.35f), Offset(x, plotTop), Offset(x, precipBot), 1.dp.toPx())
            selectedPoint?.let { (y, col) ->
                drawCircle(col, radius = 4.5.dp.toPx(), center = Offset(x, y))
            }
        }
    }

    // 5. "Now" pill + dashed anchor line positioned at the real current minute.
    val nowX = nowMarkerX(records.firstOrNull()?.timestamp, hourPx, size.width)
    val accent = if (windMode) blueSeries else orangeSeries
    val pillH = 16.dp.toPx()
    drawLine(
        color = fg.copy(alpha = 0.35f),
        start = Offset(nowX, pillH),
        end = Offset(nowX, precipBot),
        strokeWidth = 1.2.dp.toPx(),
        pathEffect = PathEffect.dashPathEffect(floatArrayOf(6f, 6f)),
    )
    val nowStyle = TextStyle(color = accent, fontSize = 10.sp, fontWeight = FontWeight.Medium)
    val nowLayout = textMeasurer.measure(nowLabel, nowStyle)
    val pillW = nowLayout.size.width + 12.dp.toPx()
    val pillX = nowPillX(nowX, pillW, size.width, margin = 1.dp.toPx())
    drawRoundRect(
        color = accent.copy(alpha = 0.18f),
        topLeft = Offset(pillX, 0f),
        size = Size(pillW, pillH),
        cornerRadius = CornerRadius(pillH / 2f, pillH / 2f),
    )
    drawText(
        nowLayout,
        topLeft = Offset(
            pillX + (pillW - nowLayout.size.width) / 2f,
            (pillH - nowLayout.size.height) / 2f,
        ),
    )
}

private fun DrawScope.drawPrecipitationChart(
    chart: FfiPrecipChart,
    selected: Int?,
    hourPx: Float,
    fg: Color,
    blueSeries: Color,
    nowLabel: String,
    textMeasurer: TextMeasurer,
    scrollOffset: Float,
) {
    val points = chart.points
    val probabilities = chart.probabilities
    if (points.isEmpty() && probabilities.isEmpty()) return
    val probabilityOnly = points.isEmpty()
    val top = 34.dp.toPx()
    val bottom = 166.dp.toPx()
    val probY = 172.dp.toPx()
    val timeY = 192.dp.toPx()
    val xFor = { x: Double -> (x * hourPx).toFloat() }
    val yFor = { y: Double -> (bottom - y.coerceIn(0.0, 1.0).toFloat() * (bottom - top)) }
    val pctY = { p: Double -> yFor((p / 100.0).coerceIn(0.0, 1.0)) }
    val dimStyle = TextStyle(color = fg.copy(alpha = 0.65f), fontSize = 10.sp)
    val dayStyle = TextStyle(color = fg.copy(alpha = 0.92f), fontSize = 10.sp, fontWeight = FontWeight.Medium)
    val probStyle = TextStyle(color = blueSeries, fontSize = 10.sp)

    probabilities.forEach { probability ->
        val layout = textMeasurer.measure(probability.text, probStyle)
        drawText(layout, topLeft = Offset(xFor(probability.x) - layout.size.width / 2f, probY))
    }

    if (probabilityOnly) {
        // Probability-only forecasts (e.g. ECCC) get a 0-100 % curve.
        drawLine(fg.copy(alpha = 0.16f), Offset(0f, bottom), Offset(size.width, bottom), 1.dp.toPx())
        val midY = pctY(50.0)
        drawLine(
            color = fg.copy(alpha = 0.25f),
            start = Offset(0f, midY),
            end = Offset(size.width, midY),
            strokeWidth = 1.dp.toPx(),
            pathEffect = PathEffect.dashPathEffect(floatArrayOf(8f, 6f)),
        )
        val midLayout = textMeasurer.measure("50 %", dimStyle)
        drawText(midLayout, topLeft = Offset(scrollOffset + 4.dp.toPx(), midY - midLayout.size.height / 2f))
        if (probabilities.size >= 2) {
            val fill = Path().apply {
                moveTo(xFor(probabilities.first().x), pctY(probabilities.first().probability))
                probabilities.drop(1).forEach { p -> lineTo(xFor(p.x), pctY(p.probability)) }
                lineTo(xFor(probabilities.last().x), bottom)
                lineTo(xFor(probabilities.first().x), bottom)
                close()
            }
            drawPath(fill, color = blueSeries.copy(alpha = 0.12f))
            for (index in 1 until probabilities.size) {
                val previous = probabilities[index - 1]
                val point = probabilities[index]
                drawLine(
                    color = blueSeries,
                    start = Offset(xFor(previous.x), pctY(previous.probability)),
                    end = Offset(xFor(point.x), pctY(point.probability)),
                    strokeWidth = 2.5.dp.toPx(),
                )
            }
        }
        selected?.let { index ->
            chart.selections.getOrNull(index)?.let { selection ->
                val x = xFor(selection.x)
                drawLine(
                    color = fg.copy(alpha = 0.35f),
                    start = Offset(x, top - 4.dp.toPx()),
                    end = Offset(x, bottom),
                    strokeWidth = 1.dp.toPx(),
                )
                probabilities.firstOrNull {
                    kotlin.math.abs(it.x - selection.x) < 1e-6
                }?.let { probability ->
                    drawCircle(
                        color = blueSeries,
                        radius = 4.dp.toPx(),
                        center = Offset(x, pctY(probability.probability)),
                    )
                }
            }
        }
    } else {
        chart.bands.forEachIndexed { index, band ->
            val yTop = yFor(band.upperY)
            val yBottom = yFor(band.lowerY)
            drawRect(
                color = blueSeries.copy(alpha = 0.05f + 0.035f * index),
                topLeft = Offset(0f, yTop),
                size = Size(size.width, max(yBottom - yTop, 1f)),
            )
        }
        chart.bands.dropLast(1).forEach { band ->
            val y = yFor(band.upperY)
            drawLine(fg.copy(alpha = 0.08f), Offset(0f, y), Offset(size.width, y), 1.dp.toPx())
        }
        drawLine(fg.copy(alpha = 0.16f), Offset(0f, bottom), Offset(size.width, bottom), 1.dp.toPx())

        if (points.size >= 2) {
            val fill = Path().apply {
                moveTo(xFor(points.first().x), yFor(points.first().y))
                points.drop(1).forEach { point -> lineTo(xFor(point.x), yFor(point.y)) }
                lineTo(xFor(points.last().x), bottom)
                lineTo(xFor(points.first().x), bottom)
                close()
            }
            drawPath(fill, color = blueSeries.copy(alpha = 0.10f))
        }
        for (index in 1 until points.size) {
            val previous = points[index - 1]
            val point = points[index]
            val color = if (point.highRes) blueSeries else precipKindColor(point.kind, blueSeries)
            drawLine(
                color = color,
                start = Offset(xFor(previous.x), yFor(previous.y)),
                end = Offset(xFor(point.x), yFor(point.y)),
                strokeWidth = (if (point.highRes) 2.dp else 2.5.dp).toPx(),
            )
        }
        points.filter { !it.highRes && it.mmPerHour > 0.0 }.forEach { point ->
            drawCircle(
                color = precipKindColor(point.kind, blueSeries),
                radius = 2.5.dp.toPx(),
                center = Offset(xFor(point.x), yFor(point.y)),
            )
        }

        selected?.let { index ->
            chart.selections.getOrNull(index)?.let { selection ->
                val x = xFor(selection.x)
                drawLine(
                    color = fg.copy(alpha = 0.35f),
                    start = Offset(x, top - 4.dp.toPx()),
                    end = Offset(x, bottom),
                    strokeWidth = 1.dp.toPx(),
                )
                selection.pointIndex?.let { pointIndex ->
                    points.getOrNull(pointIndex)?.let { point ->
                        drawCircle(
                            color = if (point.highRes) blueSeries else precipKindColor(point.kind, blueSeries),
                            radius = 4.dp.toPx(),
                            center = Offset(x, yFor(point.y)),
                        )
                    }
                }
            }
        }

        // Preformatted y-axis ticks from the core, above the curve (like GNOME).
        // Pinned to the viewport edge: the chart scrolls, the scale must not.
        chart.ticks.forEach { tick ->
            val layout = textMeasurer.measure(tick.label, dimStyle)
            drawText(layout, topLeft = Offset(scrollOffset + 4.dp.toPx(), yFor(tick.y) - layout.size.height / 2f))
        }
    }

    var lastLabelX = -Float.MAX_VALUE
    if (points.isEmpty()) {
        chart.probabilities.forEachIndexed { index, probability ->
            val ts = runCatching { OffsetDateTime.parse(probability.timestamp) }.getOrNull()
            val midnight = ts != null && ts.hour == 0 && ts.minute == 0
            if (index % 3 == 0 || midnight) {
                val x = xFor(probability.x)
                if (x - lastLabelX >= 32.dp.toPx()) {
                    val style = if (midnight) dayStyle else dimStyle
                    val layout = textMeasurer.measure(probability.axisText, style)
                    drawText(layout, topLeft = Offset(x - layout.size.width / 2f, timeY))
                    lastLabelX = x
                }
            }
        }
    } else {
        // Union of intensity points and probability-only hours: every hour
        // with data gets exactly one time-axis column, so sparse providers
        // keep the every-third-hour cadence and their midnight weekday mark.
        val axis = points.map { AxisColumn(it.x, it.timestamp, it.axisText, it.highRes) } +
            probabilities.filter { p -> points.none { kotlin.math.abs(it.x - p.x) < 1e-6 } }
                .map { AxisColumn(it.x, it.timestamp, it.axisText, false) }
        var hourlyIndex = 0
        axis.sortedBy { it.x }.forEach { column ->
            val ts = runCatching { OffsetDateTime.parse(column.timestamp) }.getOrNull()
            val show = if (column.highRes) {
                ts != null && ts.minute % 30 == 0
            } else {
                val midnight = ts != null && ts.hour == 0 && ts.minute == 0
                val everyThird = hourlyIndex % 3 == 0
                hourlyIndex++
                everyThird || midnight
            }
            val x = xFor(column.x)
            if (show && x - lastLabelX >= 32.dp.toPx()) {
                val style = if (!column.highRes && ts != null && ts.hour == 0) dayStyle else dimStyle
                val layout = textMeasurer.measure(column.axisText, style)
                drawText(layout, topLeft = Offset(x - layout.size.width / 2f, timeY))
                lastLabelX = x
            }
        }
    }

    // "Now" pill positioned from the core's column-unit timeline.
    val nowX = xFor(chart.nowX)
    val pillH = 16.dp.toPx()
    drawLine(
        color = fg.copy(alpha = 0.35f),
        start = Offset(nowX, pillH),
        end = Offset(nowX, bottom),
        strokeWidth = 1.2.dp.toPx(),
        pathEffect = PathEffect.dashPathEffect(floatArrayOf(6f, 6f)),
    )
    val nowStyle = TextStyle(color = blueSeries, fontSize = 10.sp, fontWeight = FontWeight.Medium)
    val nowLayout = textMeasurer.measure(nowLabel, nowStyle)
    val pillW = nowLayout.size.width + 12.dp.toPx()
    val pillX = nowPillX(nowX, pillW, size.width, margin = 1.dp.toPx())
    drawRoundRect(
        color = blueSeries.copy(alpha = 0.18f),
        topLeft = Offset(pillX, 0f),
        size = Size(pillW, pillH),
        cornerRadius = CornerRadius(pillH / 2f, pillH / 2f),
    )
    drawText(
        nowLayout,
        topLeft = Offset(
            pillX + (pillW - nowLayout.size.width) / 2f,
            (pillH - nowLayout.size.height) / 2f,
        ),
    )
}

private fun weekdayShort(timestamp: String, tr: (String) -> String): String =
    runCatching {
        when (OffsetDateTime.parse(timestamp).dayOfWeek) {
            DayOfWeek.MONDAY -> tr("Mon")
            DayOfWeek.TUESDAY -> tr("Tue")
            DayOfWeek.WEDNESDAY -> tr("Wed")
            DayOfWeek.THURSDAY -> tr("Thu")
            DayOfWeek.FRIDAY -> tr("Fri")
            DayOfWeek.SATURDAY -> tr("Sat")
            DayOfWeek.SUNDAY -> tr("Sun")
        }
    }.getOrDefault("")

/** One time-axis column of the precipitation chart: an intensity point or a probability-only hour. */
private data class AxisColumn(val x: Double, val timestamp: String, val axisText: String, val highRes: Boolean)
