/**
 * Top summary of the dashboard: station/time line, current conditions,
 * briefing pill and pinned metric tiles. Sits directly on the weather
 * backdrop (no card surface); pinned tiles are excluded from [MetricsGrid].
 */
package io.github.bartkrauler.regenschirm.ui

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ChevronRight
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.github.bartkrauler.regenschirm.core.conditionMsgid
import io.github.bartkrauler.regenschirm.core.metricIconRes
import io.github.bartkrauler.regenschirm.core.weatherIconRes
import uniffi.regenschirm_ffi.FfiBriefingLevel
import uniffi.regenschirm_ffi.FfiBriefingTarget
import uniffi.regenschirm_ffi.FfiDashboardSnapshot
import uniffi.regenschirm_ffi.FfiMetricKind
import uniffi.regenschirm_ffi.FfiMetricTile

@OptIn(ExperimentalLayoutApi::class, ExperimentalFoundationApi::class)
@Composable
fun HeroCard(
    snapshot: FfiDashboardSnapshot,
    tr: (String) -> String,
    trFmt: (String, Pair<String, String>) -> String,
    onBriefingClick: (FfiBriefingTarget) -> Unit,
    onTileClick: (FfiMetricTile) -> Unit,
    onTileTogglePin: (FfiMetricKind) -> Unit,
    modifier: Modifier = Modifier,
) {
    val haptic = LocalHapticFeedback.current
    // The hero sits directly on the weather backdrop; only cards below it need
    // an opaque surface. The place name lives in the top app bar.
    Column(modifier = modifier.fillMaxWidth().padding(horizontal = 4.dp, vertical = 8.dp)) {
        val stationLine = snapshot.stationText ?: snapshot.station?.let {
            trFmt("Station {name}", "name" to it)
        }
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (!stationLine.isNullOrBlank()) {
                Text(
                    text = stationLine,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
            } else {
                Spacer(modifier = Modifier.weight(1f))
            }
            snapshot.timestampText?.takeIf { it.isNotBlank() }?.let { time ->
                Spacer(modifier = Modifier.width(8.dp))
                Text(
                    text = trFmt("As of {time}", "time" to time),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }

        Spacer(modifier = Modifier.height(8.dp))
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(
                painter = painterResource(weatherIconRes(snapshot.icon)),
                contentDescription = snapshot.condition?.let { tr(conditionMsgid(it)) },
                modifier = Modifier.size(64.dp),
                tint = Color.Unspecified,
            )
            Spacer(modifier = Modifier.width(12.dp))
            Column(modifier = Modifier.weight(1f)) {
                val tempText = snapshot.tempText
                if (tempText != null) {
                    val parts = tempText.split(" ", limit = 2)
                    Row(verticalAlignment = Alignment.Bottom) {
                        Text(
                            text = parts[0],
                            fontSize = 50.sp,
                            lineHeight = 52.sp,
                            fontWeight = FontWeight.Light,
                        )
                        if (parts.size > 1) {
                            Spacer(modifier = Modifier.width(4.dp))
                            Text(
                                text = parts[1],
                                style = MaterialTheme.typography.titleMedium,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                modifier = Modifier.padding(bottom = 8.dp),
                            )
                        }
                    }
                }
                val condition = snapshot.condition?.let { tr(conditionMsgid(it)) }
                if (condition != null) {
                    Text(text = condition, style = MaterialTheme.typography.titleMedium)
                }
                val todayMin = snapshot.todayMinText
                val todayMax = snapshot.todayMaxText
                if (todayMin != null && todayMax != null) {
                    Text(
                        text = tr("High {high} · Low {low}")
                            .replace("{high}", todayMax)
                            .replace("{low}", todayMin),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                snapshot.feelsLikeText?.let { feels ->
                    Text(
                        text = trFmt("Feels like {temp}", "temp" to feels),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                snapshot.climateLine?.takeIf { it.isNotBlank() }?.let { line ->
                    Text(
                        text = line,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }

        snapshot.briefing?.let { briefing ->
            Spacer(modifier = Modifier.height(10.dp))
            val civil = briefing.level == FfiBriefingLevel.CIVIL_ALERT
            Surface(
                onClick = { onBriefingClick(briefing.target) },
                shape = RoundedCornerShape(50),
                color = when (briefing.level) {
                    FfiBriefingLevel.CIVIL_ALERT -> MaterialTheme.colorScheme.errorContainer
                    FfiBriefingLevel.WARNING -> MaterialTheme.colorScheme.secondaryContainer
                    FfiBriefingLevel.INFO,
                    FfiBriefingLevel.CALM -> MaterialTheme.colorScheme.surfaceContainerHigh
                },
                contentColor = if (civil) {
                    MaterialTheme.colorScheme.onErrorContainer
                } else {
                    MaterialTheme.colorScheme.onSurface
                },
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 48.dp)
                    .semantics { contentDescription = briefing.text },
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 16.dp, vertical = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = briefing.text,
                        style = MaterialTheme.typography.bodyMedium,
                        fontWeight = FontWeight.Medium,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    Icon(
                        Icons.Filled.ChevronRight,
                        contentDescription = null,
                        modifier = Modifier.size(20.dp),
                    )
                }
            }
        }

        if (snapshot.pinned.isNotEmpty()) {
            Spacer(modifier = Modifier.height(10.dp))
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                snapshot.pinned.forEach { tile ->
                    Surface(
                        shape = RoundedCornerShape(50),
                        color = MaterialTheme.colorScheme.surfaceContainerHigh,
                        contentColor = MaterialTheme.colorScheme.onSurface,
                        modifier = Modifier
                            .heightIn(min = 48.dp)
                            .combinedClickable(
                                onClick = { onTileClick(tile) },
                                onLongClick = {
                                    haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                                    onTileTogglePin(tile.kind)
                                },
                            )
                            .semantics { contentDescription = "${tile.title} · ${tile.value}" },
                    ) {
                        Row(
                            modifier = Modifier.padding(horizontal = 13.dp, vertical = 9.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Icon(
                                painter = painterResource(metricIconRes(tile.kind)),
                                contentDescription = null,
                                modifier = Modifier.size(16.dp),
                                tint = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                            Spacer(modifier = Modifier.width(6.dp))
                            Text(
                                text = tile.value,
                                style = MaterialTheme.typography.labelLarge,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                }
            }
        }
    }
}
