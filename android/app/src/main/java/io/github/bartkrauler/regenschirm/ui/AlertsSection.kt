package io.github.bartkrauler.regenschirm.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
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
import androidx.compose.material.icons.filled.ExpandLess
import androidx.compose.material.icons.filled.ExpandMore
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import uniffi.regenschirm_ffi.FfiAlert
import uniffi.regenschirm_ffi.FfiAlertSource

private fun alertColor(alert: FfiAlert): Color = when {
    alert.isCancel -> Color(0xFF808080)
    alert.source != FfiAlertSource.DWD -> Color(0xFFE01B24)
    else -> hexColor(alert.colorHex) ?: Color(0xFF808080)
}

@Composable
fun AlertsSection(
    alerts: List<FfiAlert>,
    tr: (String) -> String,
    modifier: Modifier = Modifier,
) {
    // Nothing is rendered when the region is quiet: no dead "no warnings" card
    // in the top flow, matching Linux.
    if (alerts.isEmpty()) return
    Column(modifier = modifier.fillMaxWidth()) {
        Text(
            text = tr("Warnings"),
            style = MaterialTheme.typography.titleMedium,
            fontWeight = FontWeight.SemiBold,
            color = MaterialTheme.colorScheme.onBackground,
            modifier = Modifier.padding(start = 4.dp, bottom = 6.dp),
        )
        alerts.forEach { alert ->
            AlertCard(alert, tr)
            Spacer(modifier = Modifier.height(8.dp))
        }
    }
}

@Composable
private fun AlertCard(alert: FfiAlert, tr: (String) -> String) {
    var expanded by remember(alert.id) { mutableStateOf(false) }
    val civil = alert.source != FfiAlertSource.DWD
    val badge = if (alert.isCancel) tr("All-clear") else alert.sourceLabel
    Card(
        modifier = Modifier
            .fillMaxWidth()
            .semantics { contentDescription = "$badge: ${alert.headline.ifBlank { alert.event }}" },
        shape = RoundedCornerShape(24.dp),
        colors = CardDefaults.cardColors(
            containerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
            contentColor = MaterialTheme.colorScheme.onSurface,
        ),
        border = if (civil && !alert.isCancel) {
            BorderStroke(1.5.dp, MaterialTheme.colorScheme.error)
        } else {
            null
        },
    ) {
        Row(modifier = Modifier.fillMaxWidth().height(IntrinsicSize.Min)) {
            Box(
                modifier = Modifier
                    .width(4.dp)
                    .fillMaxHeight()
                    .background(alertColor(alert)),
            )
            Column(
                modifier = Modifier
                    .weight(1f)
                    .clickable { expanded = !expanded }
                    .padding(14.dp),
            ) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Surface(
                        shape = RoundedCornerShape(50),
                        color = if (civil && !alert.isCancel) {
                            MaterialTheme.colorScheme.errorContainer
                        } else {
                            MaterialTheme.colorScheme.surfaceContainerHighest
                        },
                        contentColor = if (civil && !alert.isCancel) {
                            MaterialTheme.colorScheme.onErrorContainer
                        } else {
                            MaterialTheme.colorScheme.onSurfaceVariant
                        },
                    ) {
                        Text(
                            text = badge,
                            style = MaterialTheme.typography.labelSmall,
                            fontWeight = FontWeight.SemiBold,
                            modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp),
                        )
                    }
                    Spacer(modifier = Modifier.width(8.dp))
                    Text(
                        text = alert.headline.ifBlank { alert.event },
                        style = MaterialTheme.typography.titleSmall,
                        modifier = Modifier.weight(1f),
                    )
                    Icon(
                        if (expanded) Icons.Filled.ExpandLess else Icons.Filled.ExpandMore,
                        contentDescription = null,
                        modifier = Modifier.size(20.dp),
                        tint = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                alert.areaDesc?.takeIf { it.isNotBlank() }?.let { area ->
                    Text(
                        text = area,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                if (alert.validity.isNotBlank()) {
                    Text(
                        text = alert.validity,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                AnimatedVisibility(visible = expanded) {
                    Column(modifier = Modifier.padding(top = 8.dp)) {
                        if (alert.description.isNotBlank()) {
                            Text(
                                text = alert.description,
                                style = MaterialTheme.typography.bodyMedium,
                            )
                        }
                        alert.instruction?.let { instruction ->
                            Spacer(modifier = Modifier.height(6.dp))
                            Text(
                                text = instruction,
                                style = MaterialTheme.typography.bodyMedium,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        alert.senderName?.takeIf { it.isNotBlank() }?.let { sender ->
                            Spacer(modifier = Modifier.height(6.dp))
                            Text(
                                text = sender,
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                }
            }
        }
    }
}
