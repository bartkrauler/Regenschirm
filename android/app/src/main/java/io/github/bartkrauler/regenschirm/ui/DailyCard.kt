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
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.github.bartkrauler.regenschirm.core.weatherIconRes
import uniffi.regenschirm_ffi.FfiDailyRow

// Day-period labels in order: morning (6-11), afternoon (12-17), evening (18-23).
internal val periodLabels = listOf("Morning", "Afternoon", "Evening")

// Shared column weights keep the header aligned with every daily row.
private const val RAIN_WEIGHT = 1.0f
private const val BAR_WEIGHT = 0.9f
private const val TEMP_WEIGHT = 1.7f

@Composable
fun DailyCard(
    daily: List<FfiDailyRow>,
    tr: (String) -> String,
    extended: Boolean = false,
    modifier: Modifier = Modifier,
) {
    if (daily.isEmpty()) return
    val globalMin = daily.mapNotNull { it.tmin }.minOrNull() ?: 0.0
    val globalMax = daily.mapNotNull { it.tmax }.maxOrNull() ?: 1.0
    val span = if (globalMax - globalMin < 0.1) 1.0 else globalMax - globalMin

    Card(
        modifier = modifier.fillMaxWidth(),
        colors = CardDefaults.cardColors(
            containerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
            contentColor = MaterialTheme.colorScheme.onSurface,
        ),
    ) {
        Column {
            DailyHeader(tr)
            HorizontalDivider(
                color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f),
            )
            daily.take(10).forEachIndexed { index, day ->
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
private fun DailyHeader(tr: (String) -> String) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 12.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Spacer(modifier = Modifier.size(16.dp))
        Spacer(modifier = Modifier.width(4.dp))
        Spacer(modifier = Modifier.width(50.dp))
        Spacer(modifier = Modifier.size(22.dp))
        Spacer(modifier = Modifier.width(8.dp))
        DailyHeading(tr("Rain"), Modifier.weight(RAIN_WEIGHT))
        Spacer(modifier = Modifier.width(10.dp))
        Spacer(modifier = Modifier.weight(BAR_WEIGHT))
        Spacer(modifier = Modifier.width(8.dp))
        DailyHeading(tr("Min"), Modifier.weight(TEMP_WEIGHT))
        Spacer(modifier = Modifier.width(6.dp))
        DailyHeading(tr("Max"), Modifier.weight(TEMP_WEIGHT))
    }
}

@Composable
private fun DailyRow(
    day: FfiDailyRow,
    isToday: Boolean,
    globalMin: Double,
    globalSpan: Double,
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
                .padding(horizontal = 12.dp, vertical = 9.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(
                imageVector = if (expanded) Icons.Filled.ExpandMore else Icons.Filled.ChevronRight,
                contentDescription = null,
                modifier = Modifier.size(16.dp),
                tint = if (hasDetails) {
                    MaterialTheme.colorScheme.onSurfaceVariant
                } else {
                    Color.Transparent
                },
            )
            Spacer(modifier = Modifier.width(4.dp))
            Text(
                text = if (isToday) tr("Today") else day.weekday,
                style = MaterialTheme.typography.bodyMedium,
                fontWeight = if (isToday) FontWeight.Bold else FontWeight.Normal,
                maxLines = 1,
                softWrap = false,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.width(50.dp),
            )
            Icon(
                painter = painterResource(weatherIconRes(day.icon)),
                contentDescription = null,
                modifier = Modifier.size(22.dp),
                tint = Color.Unspecified,
            )
            Spacer(modifier = Modifier.width(8.dp))
            Column(
                modifier = Modifier.weight(RAIN_WEIGHT),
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
            Spacer(modifier = Modifier.width(10.dp))
            TempBar(day, globalMin, globalSpan, Modifier.weight(BAR_WEIGHT))
            Spacer(modifier = Modifier.width(8.dp))
            Text(
                text = day.tminText ?: "–",
                style = MaterialTheme.typography.labelSmall.copy(fontFeatureSettings = "tnum"),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                textAlign = TextAlign.End,
                maxLines = 1,
                softWrap = false,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(TEMP_WEIGHT),
            )
            Spacer(modifier = Modifier.width(6.dp))
            Text(
                text = day.tmaxText ?: "–",
                style = MaterialTheme.typography.labelSmall.copy(fontFeatureSettings = "tnum"),
                fontWeight = FontWeight.Medium,
                textAlign = TextAlign.End,
                maxLines = 1,
                softWrap = false,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(TEMP_WEIGHT),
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
