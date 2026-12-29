/**
 * Provider warnings and civil-protection alerts from the core snapshot.
 * Cards tint by severity and expand for details; the section renders nothing
 * when the region is quiet, matching the Linux app. [sharePlainText] is also
 * reused by [ReportSheet].
 */
package io.github.bartkrauler.regenschirm.ui

import android.content.Context
import android.content.Intent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ExpandLess
import androidx.compose.material.icons.filled.ExpandMore
import androidx.compose.material.icons.filled.Share
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import io.github.bartkrauler.regenschirm.ui.theme.isHighContrast
import uniffi.regenschirm_ffi.FfiAlert
import uniffi.regenschirm_ffi.FfiExternalAdvisory

/** Opens an ACTION_SEND chooser; blank text is ignored and missing share targets are swallowed. */
internal fun sharePlainText(context: Context, text: String, chooserTitle: String) {
    if (text.isBlank()) return
    val intent = Intent(Intent.ACTION_SEND).apply {
        type = "text/plain"
        putExtra(Intent.EXTRA_TEXT, text)
    }
    // A stripped-down device without any share target must not crash on tap.
    runCatching { context.startActivity(Intent.createChooser(intent, chooserTitle)) }
}

/** Card tint: none for all-clear notices, fixed red for civil alerts, else severity tone/hex. */
internal fun alertCardTint(
    isCancel: Boolean,
    isCivil: Boolean,
    severity: String?,
    colorHex: String?,
): Pair<Color, Float>? = when {
    isCancel -> null
    isCivil -> Color(0xFFE01B24) to 0.24f
    severity == "extreme" -> (hexColor(colorHex) ?: Color(0xFFE01B24)) to 0.24f
    severity == "severe" -> (hexColor(colorHex) ?: Color(0xFFFF7800)) to 0.22f
    severity == "moderate" -> (hexColor(colorHex) ?: Color(0xFFF6D32D)) to 0.20f
    severity == "minor" -> (hexColor(colorHex) ?: Color(0xFF3584E4)) to 0.20f
    else -> null
}

internal fun advisoryLinkText(advisory: FfiExternalAdvisory): String =
    "${advisory.title} · ${advisory.provider} ↗"

@Composable
fun AlertsSection(
    alerts: List<FfiAlert>,
    tr: (String) -> String,
    note: String? = null,
    advisories: List<FfiExternalAdvisory> = emptyList(),
    modifier: Modifier = Modifier,
) {
    // Nothing is rendered when the region is quiet and there is no update note or link.
    if (alerts.isEmpty() && note == null && advisories.isEmpty()) return
    Column(modifier = modifier.fillMaxWidth()) {
        Text(
            text = tr("Warnings"),
            style = MaterialTheme.typography.titleMedium,
            fontWeight = FontWeight.SemiBold,
            color = MaterialTheme.colorScheme.onBackground,
            modifier = Modifier.padding(start = 4.dp, bottom = 6.dp),
        )
        if (note != null) {
            Text(
                text = note,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(start = 4.dp, bottom = 6.dp),
            )
        }
        alerts.forEach { alert ->
            AlertCard(alert, tr)
            Spacer(modifier = Modifier.height(8.dp))
        }
        if (advisories.isNotEmpty()) {
            val uriHandler = LocalUriHandler.current
            advisories.forEach { advisory ->
                TextButton(
                    onClick = { runCatching { uriHandler.openUri(advisory.url) } },
                    contentPadding = androidx.compose.foundation.layout.PaddingValues(0.dp),
                    modifier = Modifier.padding(start = 4.dp),
                ) {
                    Text(
                        text = advisoryLinkText(advisory),
                        style = MaterialTheme.typography.labelMedium,
                    )
                }
            }
        }
    }
}

@Composable
private fun AlertCard(alert: FfiAlert, tr: (String) -> String) {
    var expanded by remember(alert.id) { mutableStateOf(false) }
    val civil = alert.isCivil
    val badge = if (alert.isCancel) tr("All-clear") else alert.sourceLabel
    val tint = alertCardTint(alert.isCancel, civil, alert.severity, alert.colorHex)
    val base = MaterialTheme.colorScheme.surfaceContainerHigh
    val isDark = MaterialTheme.colorScheme.surface.luminance() < 0.5f
    val highContrast = isHighContrast(LocalContext.current)
    val containerColor = if (!highContrast && tint != null) {
        val alpha = (tint.second + if (isDark) 0.04f else 0f).coerceAtMost(0.32f)
        tint.first.copy(alpha = alpha).compositeOver(base)
    } else {
        base
    }
    Card(
        modifier = Modifier
            .fillMaxWidth()
            .semantics { contentDescription = "$badge: ${alert.headline.ifBlank { alert.event }}" },
        shape = RoundedCornerShape(24.dp),
        colors = CardDefaults.cardColors(
            containerColor = containerColor,
            contentColor = MaterialTheme.colorScheme.onSurface,
        ),
        border = when {
            civil && !alert.isCancel -> BorderStroke(1.5.dp, MaterialTheme.colorScheme.error)
            highContrast && tint != null -> BorderStroke(1.5.dp, tint.first)
            else -> null
        },
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .clickable { expanded = !expanded }
                .padding(14.dp),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Surface(
                    shape = RoundedCornerShape(50),
                    color = if (civil && !alert.isCancel) {
                        MaterialTheme.colorScheme.errorContainer
                    } else {
                        MaterialTheme.colorScheme.onSurface.copy(alpha = 0.10f)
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
                alert.scopeLabel?.takeIf { it.isNotBlank() }?.let { scope ->
                    Spacer(modifier = Modifier.width(6.dp))
                    Surface(
                        shape = RoundedCornerShape(50),
                        color = MaterialTheme.colorScheme.secondaryContainer,
                        contentColor = MaterialTheme.colorScheme.onSecondaryContainer,
                    ) {
                        Text(
                            text = scope,
                            style = MaterialTheme.typography.labelSmall,
                            fontWeight = FontWeight.SemiBold,
                            modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp),
                        )
                    }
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
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        alert.url?.takeIf { it.isNotBlank() }?.let { url ->
                            val uriHandler = LocalUriHandler.current
                            TextButton(
                                onClick = { runCatching { uriHandler.openUri(url) } },
                                contentPadding = androidx.compose.foundation.layout.PaddingValues(0.dp),
                            ) {
                                Text(
                                    text = tr("Original warning"),
                                    style = MaterialTheme.typography.labelMedium,
                                )
                            }
                        }
                        Spacer(modifier = Modifier.weight(1f))
                        val context = LocalContext.current
                        IconButton(onClick = { sharePlainText(context, alert.shareText, tr("Share")) }) {
                            Icon(
                                Icons.Filled.Share,
                                contentDescription = tr("Share"),
                                tint = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                }
            }
        }
    }
}
