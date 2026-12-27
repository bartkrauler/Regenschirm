/**
 * Multi-day forecast card (up to 10 days) with a shared temperature-range
 * scale, expandable morning/afternoon/evening periods and an Open-Meteo
 * extension footer when the core extended a short national outlook.
 */
package io.github.bartkrauler.regenschirm.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ChevronRight
import androidx.compose.material.icons.filled.ExpandMore
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import io.github.bartkrauler.regenschirm.core.weatherIconRes
import uniffi.regenschirm_ffi.FfiDailyRow

// Day-period labels in order: morning (6-11), afternoon (12-17), evening (18-23).
internal val periodLabels = listOf("Morning", "Afternoon", "Evening")

private val ROW_HORIZONTAL_PADDING = 12.dp
private val EXPAND_ICON_SIZE = 16.dp
private val EXPAND_SPACER = 4.dp
private val WEEKDAY_WIDTH = 50.dp
private val WEATHER_ICON_SIZE = 22.dp
private val ICON_SPACER = 6.dp
private val RAIN_BAR_SPACER = 6.dp
private val BAR_MIN_SPACER = 6.dp
private val MIN_MAX_SPACER = 6.dp
private val MIN_BAR_WIDTH = 10.dp
private val COLUMN_WIDTH_BUFFER = 1.dp
private val FIXED_ROW_WIDTH = ROW_HORIZONTAL_PADDING * 2 +
    EXPAND_ICON_SIZE + EXPAND_SPACER +
    WEEKDAY_WIDTH + WEATHER_ICON_SIZE + ICON_SPACER +
    RAIN_BAR_SPACER + BAR_MIN_SPACER + MIN_MAX_SPACER

internal data class DailyColumnWidths(
    val rain: Dp,
    val min: Dp,
    val max: Dp,
)

/** Scales numeric columns down proportionally so the temperature bar keeps [minBarWidth]. */
internal fun fitDailyColumnWidths(
    rain: Float,
    min: Float,
    max: Float,
    available: Float,
    minBarWidth: Float,
): Triple<Float, Float, Float> {
    val total = rain + min + max
    val maxCols = (available - minBarWidth).coerceAtLeast(0f)
    if (total <= 0f || total <= maxCols) return Triple(rain, min, max)
    val scale = maxCols / total
    return Triple(rain * scale, min * scale, max * scale)
}

@Composable
fun DailyCard(
    daily: List<FfiDailyRow>,
    tr: (String) -> String,
    extended: Boolean = false,
    modifier: Modifier = Modifier,
) {
    if (daily.isEmpty()) return
    val days = remember(daily) { daily.take(10) }
    val globalMin = days.mapNotNull { it.tmin }.minOrNull() ?: 0.0
    val globalMax = days.mapNotNull { it.tmax }.maxOrNull() ?: 1.0
    val span = if (globalMax - globalMin < 0.1) 1.0 else globalMax - globalMin

    val headingStyle = MaterialTheme.typography.labelSmall
    val valueStyle = headingStyle.copy(fontFeatureSettings = "tnum")
    val maxValueStyle = valueStyle.copy(fontWeight = FontWeight.Medium)
    val density = LocalDensity.current
    val measurer = rememberTextMeasurer()
    val rainHeading = tr("Rain")
    val minHeading = tr("Min")
    val maxHeading = tr("Max")
    val measuredWidths = remember(
        measurer,
        days,
        rainHeading,
        minHeading,
        maxHeading,
        headingStyle,
        valueStyle,
        maxValueStyle,
        density,
    ) {
        fun measureMaxDp(header: String, values: List<String>, style: TextStyle): Dp {
            val headerPx = measurer.measure(header, style = headingStyle, maxLines = 1, softWrap = false).size.width
            val maxValuePx = values.maxOfOrNull {
                measurer.measure(it, style = style, maxLines = 1, softWrap = false).size.width
            } ?: 0
            return with(density) { maxOf(headerPx, maxValuePx).toDp() } + COLUMN_WIDTH_BUFFER
        }

        val rainTexts = buildList {
            days.forEach { day ->
                add(day.probText)
                if (day.precipSum > 0.0) add(day.precipText)
            }
        }
        DailyColumnWidths(
            rain = measureMaxDp(rainHeading, rainTexts, valueStyle),
            min = measureMaxDp(minHeading, days.map { it.tminText ?: "–" }, valueStyle),
            max = measureMaxDp(maxHeading, days.map { it.tmaxText ?: "–" }, maxValueStyle),
        )
    }

    Card(
        modifier = modifier.fillMaxWidth(),
        colors = CardDefaults.cardColors(
            containerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
            contentColor = MaterialTheme.colorScheme.onSurface,
        ),
    ) {
        BoxWithConstraints(modifier = Modifier.fillMaxWidth()) {
            val (rainWidth, minWidth, maxTempWidth) = fitDailyColumnWidths(
                rain = measuredWidths.rain.value,
                min = measuredWidths.min.value,
                max = measuredWidths.max.value,
                available = (maxWidth - FIXED_ROW_WIDTH).value,
                minBarWidth = MIN_BAR_WIDTH.value,
            )
            val columns = DailyColumnWidths(rainWidth.dp, minWidth.dp, maxTempWidth.dp)
            Column {
                DailyHeader(rainHeading, minHeading, maxHeading, columns)
                HorizontalDivider(
                    color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f),
                )
                days.forEachIndexed { index, day ->
                    if (index > 0) {
                        HorizontalDivider(
                            color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f),
                        )
                    }
                    DailyRow(
                        day = day,
                        isToday = index == 0,
                        globalMin = globalMin,
                        globalSpan = span,
                        columns = columns,
                        tr = tr,
                    )
                }
                if (extended) {
                    Text(
                        text = tr("Days 4–10 · Open-Meteo/ECMWF"),
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
                    )
                }
            }
        }
    }
}

@Composable
private fun DailyHeading(text: String, modifier: Modifier) {
    Text(
        text = text,
        style = MaterialTheme.typography.labelSmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        textAlign = TextAlign.End,
        maxLines = 1,
        softWrap = false,
        overflow = TextOverflow.Ellipsis,
        modifier = modifier,
    )
}

@Composable
private fun DailyHeader(
    rainHeading: String,
    minHeading: String,
    maxHeading: String,
    columns: DailyColumnWidths,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = ROW_HORIZONTAL_PADDING, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Spacer(modifier = Modifier.size(EXPAND_ICON_SIZE))
        Spacer(modifier = Modifier.width(EXPAND_SPACER))
        Spacer(modifier = Modifier.width(WEEKDAY_WIDTH))
        Spacer(modifier = Modifier.size(WEATHER_ICON_SIZE))
        Spacer(modifier = Modifier.width(ICON_SPACER))
        DailyHeading(rainHeading, Modifier.width(columns.rain))
        Spacer(modifier = Modifier.width(RAIN_BAR_SPACER))
        Spacer(modifier = Modifier.weight(1f))
        Spacer(modifier = Modifier.width(BAR_MIN_SPACER))
        DailyHeading(minHeading, Modifier.width(columns.min))
        Spacer(modifier = Modifier.width(MIN_MAX_SPACER))
        DailyHeading(maxHeading, Modifier.width(columns.max))
    }
}

@Composable
private fun DailyRow(
    day: FfiDailyRow,
    isToday: Boolean,
    globalMin: Double,
    globalSpan: Double,
    columns: DailyColumnWidths,
    tr: (String) -> String,
) {
    var expanded by remember(day.date) { mutableStateOf(false) }
    val hasDetails = day.periods.any { it.tempText != null || it.precipSum > 0.0 } ||
        day.windText != null || day.precipRangeText != null

    Column {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .then(if (hasDetails) Modifier.clickable { expanded = !expanded } else Modifier)
                .padding(horizontal = ROW_HORIZONTAL_PADDING, vertical = 9.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(
                imageVector = if (expanded) Icons.Filled.ExpandMore else Icons.Filled.ChevronRight,
                contentDescription = null,
                modifier = Modifier.size(EXPAND_ICON_SIZE),
                tint = if (hasDetails) {
                    MaterialTheme.colorScheme.onSurfaceVariant
                } else {
                    Color.Transparent
                },
            )
            Spacer(modifier = Modifier.width(EXPAND_SPACER))
            Text(
                text = if (isToday) tr("Today") else day.weekday,
                style = MaterialTheme.typography.bodyMedium,
                fontWeight = if (isToday) FontWeight.Bold else FontWeight.Normal,
                maxLines = 1,
                softWrap = false,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.width(WEEKDAY_WIDTH),
            )
            Icon(
                painter = painterResource(weatherIconRes(day.icon)),
                contentDescription = null,
                modifier = Modifier.size(WEATHER_ICON_SIZE),
                tint = Color.Unspecified,
            )
            Spacer(modifier = Modifier.width(ICON_SPACER))
            Column(
                modifier = Modifier.width(columns.rain),
                horizontalAlignment = Alignment.End,
            ) {
                Text(
                    text = day.probText,
                    style = MaterialTheme.typography.labelSmall.copy(fontFeatureSettings = "tnum"),
                    color = if (day.probMax > 0.0) {
                        MaterialTheme.colorScheme.onSurface
                    } else {
                        MaterialTheme.colorScheme.onSurfaceVariant
                    },
                    maxLines = 1,
                    softWrap = false,
                    overflow = TextOverflow.Ellipsis,
                )
                if (day.precipSum > 0.0) {
                    Text(
                        text = day.precipText,
                        style = MaterialTheme.typography.labelSmall.copy(fontFeatureSettings = "tnum"),
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                        softWrap = false,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
            Spacer(modifier = Modifier.width(RAIN_BAR_SPACER))
            TempBar(day, globalMin, globalSpan, Modifier.weight(1f))
            Spacer(modifier = Modifier.width(BAR_MIN_SPACER))
            Text(
                text = day.tminText ?: "–",
                style = MaterialTheme.typography.labelSmall.copy(fontFeatureSettings = "tnum"),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                textAlign = TextAlign.End,
                maxLines = 1,
                softWrap = false,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.width(columns.min),
            )
            Spacer(modifier = Modifier.width(MIN_MAX_SPACER))
            Text(
                text = day.tmaxText ?: "–",
                style = MaterialTheme.typography.labelSmall.copy(fontFeatureSettings = "tnum"),
                fontWeight = FontWeight.Medium,
                textAlign = TextAlign.End,
                maxLines = 1,
                softWrap = false,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.width(columns.max),
            )
        }
        AnimatedVisibility(visible = expanded && hasDetails) {
            Column(
                modifier = Modifier.padding(start = 32.dp, end = 12.dp, bottom = 10.dp),
                verticalArrangement = Arrangement.spacedBy(5.dp),
            ) {
                day.precipRangeText?.let { range ->
                    Text(
                        text = "${tr("Precipitation range")} · $range",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                day.periods.forEachIndexed { index, period ->
                    val label = tr(periodLabels.getOrElse(index) { "" })
                    val parts = buildList {
                        period.tempText?.let { add(it) }
                        if (period.precipSum > 0.0) {
                            val kind = period.kind?.takeIf { it != "rain" }
                                ?.let { tr(it.replaceFirstChar { c -> c.uppercase() }) }
                            add(if (kind != null) "${period.precipText} $kind" else period.precipText)
                        }
                    }
                    if (parts.isNotEmpty()) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Icon(
                                painter = painterResource(weatherIconRes(period.icon)),
                                contentDescription = null,
                                modifier = Modifier.size(16.dp),
                                tint = Color.Unspecified,
                            )
                            Spacer(modifier = Modifier.width(8.dp))
                            Text(
                                text = "$label · ${parts.joinToString(" · ")}",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                }
                val windLine = buildList {
                    day.windText?.let { w ->
                        add(tr("Wind up to {wind}").replace("{wind}", w))
                    }
                    day.gustText?.let { g ->
                        add(tr("Gusts up to {gusts}").replace("{gusts}", g))
                    }
                }
                if (windLine.isNotEmpty()) {
                    Text(
                        text = windLine.joinToString(" · "),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }
    }
}

/** Bar start and width fractions; keeps `start + width <= 1` for flat ranges. */
internal fun tempBarFractions(
    tmin: Double,
    tmax: Double,
    globalMin: Double,
    globalSpan: Double,
): Pair<Float, Float> {
    val startFrac = ((tmin - globalMin) / globalSpan).toFloat().coerceIn(0f, 0.95f)
    val widthFrac = ((tmax - tmin) / globalSpan).toFloat().coerceIn(0.05f, 1f - startFrac)
    return startFrac to widthFrac
}

@Composable
internal fun TempBar(day: FfiDailyRow, globalMin: Double, globalSpan: Double, modifier: Modifier) {
    val isDark = MaterialTheme.colorScheme.surface.luminance() < 0.5f
    val blue = if (isDark) Color(0xFF3584E4) else Color(0xFF2166BF)
    val orange = if (isDark) Color(0xFFFF7800) else Color(0xFFD95400)
    val track = MaterialTheme.colorScheme.onSurface.copy(alpha = 0.12f)

    val tmin = day.tmin ?: globalMin
    val tmax = day.tmax ?: (globalMin + globalSpan)
    val (startFrac, widthFrac) = tempBarFractions(tmin, tmax, globalMin, globalSpan)
    Box(
        modifier = modifier
            .height(7.dp)
            .clip(RoundedCornerShape(50))
            .background(track),
    ) {
        Row(modifier = Modifier.fillMaxWidth().fillMaxHeight()) {
            if (startFrac > 0.001f) {
                Spacer(modifier = Modifier.weight(startFrac))
            }
            Box(
                modifier = Modifier
                    .weight(widthFrac.coerceAtLeast(0.05f))
                    .fillMaxHeight()
                    .clip(RoundedCornerShape(50))
                    .background(Brush.horizontalGradient(listOf(blue, orange))),
            )
            val tail = 1f - startFrac - widthFrac
            if (tail > 0.001f) {
                Spacer(modifier = Modifier.weight(tail))
            }
        }
    }
}
