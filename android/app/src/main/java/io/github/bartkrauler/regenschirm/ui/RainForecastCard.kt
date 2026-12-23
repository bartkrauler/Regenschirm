/**
 * Rain forecast graph: radar rain rates for the next two hours, or the hourly
 * forecast for the next 24. Tap or drag to read the value at a point in time.
 */
package io.github.bartkrauler.regenschirm.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextMeasurer
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import uniffi.regenschirm_ffi.FfiDashboardSnapshot
import java.time.OffsetDateTime

/** [tickSecs] is the spacing of the time labels. */
private enum class RainRange(val label: String, val lengthSecs: Long, val tickSecs: Long) {
    TwoHours("2 h", 2 * 3600L, 1800L),
    Day("24 h", 24 * 3600L, 6 * 3600L),
}

private fun nowSecs(): Long = System.currentTimeMillis() / 1000

@Composable
fun RainForecastCard(
    snapshot: FfiDashboardSnapshot,
    tr: (String) -> String,
    modifier: Modifier = Modifier,
) {
    var chosenRange by remember { mutableStateOf(RainRange.TwoHours) }
    // Keeps the graph moving while the dashboard stays open between refreshes.
    val now by produceState(initialValue = nowSecs()) {
        while (true) {
            delay(30_000)
            value = nowSecs()
        }
    }
    val radarPoints = remember(snapshot.rainSeries) {
        snapshot.rainSeries.map { RainPoint(it.epochSecs, it.mmPerHour, it.timeText, it.rateText) }
    }
    val hourlyPoints = remember(snapshot.hourly) {
        // DWD amounts are totals of the hour before the timestamp.
        hourlyRainPoints(
            snapshot.hourly.mapNotNull { record ->
                val time = runCatching { OffsetDateTime.parse(record.timestamp) }.getOrNull()
                    ?: return@mapNotNull null
                HourlyAmount(
                    endSecs = time.toEpochSecond(),
                    endText = record.timeText,
                    utcOffsetSecs = time.offset.totalSeconds,
                    amount = record.precipMm,
                    amountText = record.precipText.orEmpty(),
                )
            },
        )
    }
    // Without a refresh the nowcast expires while the dashboard stays open.
    val radarStale = isRadarStale(radarPoints, now)
    val range = if (radarStale) RainRange.Day else chosenRange
    var selectedSecs by remember(range) { mutableStateOf<Long?>(null) }
    val end = now + range.lengthSecs
    val points = rainWindow(
        if (range == RainRange.TwoHours) radarPoints else hourlyPoints,
        from = now,
        to = end,
    )
    val selected = points.firstOrNull { it.epochSecs == selectedSecs && it.epochSecs >= now }
    val shown = selected ?: currentRainPoint(points, now)

    val headline = if (range == RainRange.TwoHours) {
        snapshot.rainNowcast?.takeIf { it.isNotBlank() }
            ?: tr("Dry for the next 2 hours").takeIf { snapshot.rainKind == "dry" }
    } else {
        null
    }
    val readout = shown?.let {
        val time = if (selected == null) tr("Now") else it.timeText
        "$time · ${it.valueText}"
    }

    val onSurface = MaterialTheme.colorScheme.onSurface
    val isDark = MaterialTheme.colorScheme.surface.luminance() < 0.5f
    val rainColor = if (isDark) Color(0xFF4A9AF5) else Color(0xFF1C71D8)
    val textMeasurer = rememberTextMeasurer()
    val labelStyle = TextStyle(color = onSurface.copy(alpha = 0.65f), fontSize = 10.sp)
    // One word per line keeps the column beside the graph narrow.
    val bandLabels = listOf("light precipitation", "moderate precipitation", "heavy precipitation")
        .map { id ->
            val text = tr(id).replaceFirstChar { it.uppercase() }.replace(' ', '\n')
            textMeasurer.measure(text, labelStyle)
        }
    val labelColumn = with(LocalDensity.current) { bandLabels.maxOf { it.size.width } + 8.dp.toPx() }

    // The gesture handlers outlive a recomposition, so they read the latest values.
    val currentPoints by rememberUpdatedState(points)
    val currentStart by rememberUpdatedState(now)
    val currentEnd by rememberUpdatedState(end)
    val currentLabelColumn by rememberUpdatedState(labelColumn)

    Card(
        modifier = modifier.fillMaxWidth(),
        colors = CardDefaults.cardColors(
            containerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
            contentColor = onSurface,
        ),
    ) {
        Column(modifier = Modifier.padding(16.dp)) {
            Row(modifier = Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Column(modifier = Modifier.weight(1f)) {
                    if (headline != null) {
                        Text(
                            text = headline,
                            style = MaterialTheme.typography.bodyLarge,
                            fontWeight = FontWeight.Medium,
                        )
                    }
                    if (readout != null) {
                        Text(
                            text = readout,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
                if (hourlyPoints.isNotEmpty()) {
                    Spacer(modifier = Modifier.width(8.dp))
                    SingleChoiceSegmentedButtonRow {
                        RainRange.entries.forEachIndexed { index, option ->
                            SegmentedButton(
                                selected = range == option,
                                onClick = { chosenRange = option },
                                enabled = option == RainRange.Day || !radarStale,
                                shape = SegmentedButtonDefaults.itemShape(index, RainRange.entries.size),
                                icon = {},
                            ) { Text(option.label) }
                        }
                    }
                }
            }
            Spacer(modifier = Modifier.height(12.dp))
            Canvas(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(180.dp)
                    .semantics { contentDescription = listOfNotNull(headline, readout).joinToString(". ") }
                    .pointerInput(range) {
                        detectTapGestures { offset ->
                            val tapped = rainPointAt(
                                currentPoints, offset.x, size.width - currentLabelColumn, currentStart, currentEnd,
                            )?.epochSecs
                            selectedSecs = if (selectedSecs == tapped) null else tapped
                        }
                    }
                    .pointerInput(range) {
                        // Horizontal only: vertical drags keep scrolling the page.
                        detectHorizontalDragGestures { change, _ ->
                            change.consume()
                            selectedSecs = rainPointAt(
                                currentPoints, change.position.x, size.width - currentLabelColumn, currentStart, currentEnd,
                            )?.epochSecs
                        }
                    },
            ) {
                drawRainGraph(
                    points = points,
                    start = now,
                    end = end,
                    tickSecs = range.tickSecs,
                    // An hourly amount covers its whole hour.
                    stepped = range == RainRange.Day,
                    selected = selected,
                    bandLimits = snapshot.rainBandLimits,
                    bandLabels = bandLabels,
                    graphWidth = size.width - labelColumn,
                    labelStyle = labelStyle,
                    foreground = onSurface,
                    rainColor = rainColor,
                    textMeasurer = textMeasurer,
                )
            }
        }
    }
}

private fun DrawScope.drawRainGraph(
    points: List<RainPoint>,
    start: Long,
    end: Long,
    tickSecs: Long,
    stepped: Boolean,
    selected: RainPoint?,
    bandLimits: List<Double>,
    bandLabels: List<TextLayoutResult>,
    graphWidth: Float,
    labelStyle: TextStyle,
    foreground: Color,
    rainColor: Color,
    textMeasurer: TextMeasurer,
) {
    val bottom = size.height - 20.dp.toPx()
    val peak = points.maxOfOrNull { it.mmPerHour } ?: 0.0
    fun x(epochSecs: Long): Float = (epochSecs - start).toFloat() / (end - start) * graphWidth
    fun y(mmPerHour: Double): Float = bottom * (1f - rainFraction(mmPerHour, peak))

    // Rain area. The neighbours outside the window are clipped at the edges.
    if (points.size >= 2) {
        val curve = Path()
        points.forEachIndexed { i, point ->
            if (i == 0) {
                curve.moveTo(x(point.epochSecs), y(point.mmPerHour))
            } else {
                if (stepped) curve.lineTo(x(point.epochSecs), y(points[i - 1].mmPerHour))
                curve.lineTo(x(point.epochSecs), y(point.mmPerHour))
            }
        }
        val area = Path().apply {
            addPath(curve)
            lineTo(x(points.last().epochSecs), bottom)
            lineTo(x(points.first().epochSecs), bottom)
            close()
        }
        clipRect(top = -2.dp.toPx(), right = graphWidth, bottom = bottom) {
            drawPath(area, color = rainColor.copy(alpha = 0.45f))
            drawPath(curve, color = rainColor, style = Stroke(width = 2.dp.toPx()))
        }
    }

    // Intensity bands; each label sits beside the graph, just above the lower
    // limit of its band. A cloudburst squeezes the lower bands: labels that no
    // longer fit are left out.
    var freeBelow = bottom
    (listOf(0.0) + bandLimits).forEachIndexed { i, limit ->
        val lineY = y(limit)
        drawLine(
            color = foreground.copy(alpha = if (i == 0) 0.3f else 0.14f),
            start = Offset(0f, lineY),
            end = Offset(size.width, lineY),
            strokeWidth = 1.dp.toPx(),
        )
        val label = bandLabels[i]
        val labelTop = lineY - label.size.height - 1.dp.toPx()
        if (lineY <= freeBelow) {
            drawText(label, topLeft = Offset(graphWidth + 8.dp.toPx(), labelTop))
            freeBelow = labelTop
        }
    }

    // Time axis; a label that would leave the graph is moved inside.
    points.filter { it.epochSecs in start..end && isRainTick(it, tickSecs) }
        .forEach { point ->
            val label = textMeasurer.measure(point.timeText, labelStyle)
            val left = (x(point.epochSecs) - label.size.width / 2f)
                .coerceIn(0f, (graphWidth - label.size.width).coerceAtLeast(0f))
            drawText(label, topLeft = Offset(left, bottom + 4.dp.toPx()))
        }

    if (selected != null) {
        val at = Offset(x(selected.epochSecs), y(selected.mmPerHour))
        drawLine(foreground.copy(alpha = 0.5f), Offset(at.x, 0f), Offset(at.x, bottom), 1.dp.toPx())
        drawCircle(rainColor, radius = 4.5.dp.toPx(), center = at)
    }
}
