/**
 * Metric detail sheet rendered entirely from the core's `metricDetail` model:
 * pollutants, official UV days, personal pollen filter checkboxes, bioweather,
 * hazard outlooks, scale bands and explanatory text.
 */
package io.github.bartkrauler.regenschirm.ui

import androidx.compose.foundation.background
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
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.PushPin
import androidx.compose.material.icons.outlined.PushPin
import androidx.compose.material3.Checkbox
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.regenschirm_ffi.FfiMetricDetailModel
import uniffi.regenschirm_ffi.FfiMetricKind
import io.github.bartkrauler.regenschirm.core.metricIconRes

// Canonical pollen kinds: core storage key -> English msgid label.
private val pollenKinds = listOf(
    "Hasel" to "Hazel",
    "Erle" to "Alder",
    "Esche" to "Ash",
    "Birke" to "Birch",
    "Graeser" to "Grasses",
    "Roggen" to "Rye",
    "Beifuss" to "Mugwort",
    "Ambrosia" to "Ragweed",
    "Buche" to "Beech",
    "Eiche" to "Oak",
    "Olive" to "Olive",
)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun MetricDetailSheet(
    viewModel: WeatherViewModel,
    kind: FfiMetricKind,
    onDismiss: () -> Unit,
) {
    val state by viewModel.state.collectAsState()
    val settings = state.settings
    val uriHandler = LocalUriHandler.current
    var detail by remember(kind) { mutableStateOf<FfiMetricDetailModel?>(null) }

    LaunchedEffect(kind, settings?.pollenFilter, state.dataVersion) {
        detail = withContext(Dispatchers.IO) { viewModel.metricDetail(kind) }
    }

    ModalBottomSheet(onDismissRequest = onDismiss) {
        val model = detail
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp, vertical = 8.dp),
        ) {
            if (model == null) {
                Text(
                    text = viewModel.tr("Loading…"),
                    modifier = Modifier.padding(vertical = 24.dp),
                )
            } else {
                val pinned = settings?.pinnedTiles?.contains(kind.storageKey()) == true
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Icon(
                        painter = painterResource(metricIconRes(kind)),
                        contentDescription = null,
                        modifier = Modifier.size(24.dp),
                        tint = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Spacer(modifier = Modifier.width(10.dp))
                    Text(
                        text = model.title,
                        style = MaterialTheme.typography.titleLarge,
                        modifier = Modifier.weight(1f),
                    )
                    Spacer(modifier = Modifier.width(8.dp))
                    FilterChip(
                        selected = pinned,
                        onClick = { viewModel.toggleTilePinKey(kind.storageKey()) },
                        label = {
                            Text(
                                viewModel.tr(if (pinned) "Pinned" else "Pin to the top"),
                                maxLines = 1,
                            )
                        },
                        leadingIcon = {
                            Icon(
                                if (pinned) Icons.Filled.PushPin else Icons.Outlined.PushPin,
                                contentDescription = null,
                                modifier = (if (pinned) Modifier else Modifier.rotate(45f)).size(16.dp),
                            )
                        },
                    )
                }
                Spacer(modifier = Modifier.height(4.dp))
                Text(
                    text = model.value,
                    style = MaterialTheme.typography.headlineSmall,
                )

                LabelRows(model.currentRows)

                if (model.pollutants.isNotEmpty()) {
                    SectionTitle(viewModel.tr("Pollutants"))
                    LabelRows(model.pollutants)
                }
                if (model.dwdUvDays.isNotEmpty()) {
                    SectionTitle(viewModel.tr("UV forecast"))
                    LabelRows(model.dwdUvDays)
                }

                if (kind == FfiMetricKind.POLLEN) {
                    SectionTitle(viewModel.tr("Your pollen types"))
                    Text(
                        text = viewModel.tr("Leave all unchecked to show every pollen type."),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    pollenKinds.filter { (key, _) -> key in model.pollenKinds }.forEach { (key, msgid) ->
                        val selectedNow = settings?.pollenFilter?.contains(key) ?: false
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Checkbox(
                                checked = selectedNow,
                                onCheckedChange = { viewModel.togglePollenFilter(key) },
                            )
                            Text(text = viewModel.tr(msgid), style = MaterialTheme.typography.bodyLarge)
                        }
                    }
                    if (model.pollenRows.isNotEmpty()) {
                        SectionTitle(viewModel.tr("Pollen"))
                        LabelRows(model.pollenRows)
                    }
                }

                if (model.biowetterToday.isNotBlank()) {
                    SectionTitle(viewModel.tr("Bioweather"))
                    Text(text = model.biowetterToday, style = MaterialTheme.typography.bodyLarge)
                }
                if (model.biowetterRecomms.isNotEmpty()) {
                    SectionTitle(viewModel.tr("Recommendations"))
                    model.biowetterRecomms.forEach { rec ->
                        Text(text = rec, style = MaterialTheme.typography.bodyMedium)
                        Spacer(modifier = Modifier.height(2.dp))
                    }
                }
                if (model.biowetterOutlook.isNotEmpty()) {
                    SectionTitle(viewModel.tr("Outlook"))
                    model.biowetterOutlook.forEach { line ->
                        Text(text = line, style = MaterialTheme.typography.bodyMedium)
                        Spacer(modifier = Modifier.height(2.dp))
                    }
                }

                if (model.fireDangerDays.isNotEmpty()) {
                    SectionTitle(viewModel.tr("Forest fire danger"))
                    LabelRows(model.fireDangerDays)
                }

                if (model.avalancheSummary.isNotBlank()) {
                    SectionTitle(viewModel.tr("Avalanche"))
                    Text(text = model.avalancheSummary, style = MaterialTheme.typography.bodyMedium)
                }
                if (model.avalancheElevations.isNotEmpty()) {
                    SectionTitle(viewModel.tr("Elevation ratings"))
                    LabelRows(model.avalancheElevations)
                }
                if (model.avalancheProblems.isNotEmpty()) {
                    SectionTitle(viewModel.tr("Avalanche problems"))
                    StackedRows(model.avalancheProblems)
                }
                if (model.avalancheOutlook.isNotEmpty()) {
                    SectionTitle(viewModel.tr("Outlook"))
                    LabelRows(model.avalancheOutlook)
                }
                if (model.avalancheAdvices.isNotEmpty()) {
                    SectionTitle(viewModel.tr("Terrain and travel advice"))
                    model.avalancheAdvices.forEach { advice ->
                        Text(text = advice, style = MaterialTheme.typography.bodyMedium)
                        Spacer(modifier = Modifier.height(2.dp))
                    }
                }
                if (model.landslideHeadline.isNotBlank() || model.landslideDetails.isNotEmpty()) {
                    SectionTitle(viewModel.tr("Landslide"))
                    if (model.landslideHeadline.isNotBlank()) {
                        Text(text = model.landslideHeadline, style = MaterialTheme.typography.bodyMedium)
                    }
                }
                if (model.landslideDetails.isNotEmpty()) {
                    StackedRows(model.landslideDetails)
                }
                model.externalUrl?.let { url ->
                    androidx.compose.material3.TextButton(
                        onClick = { runCatching { uriHandler.openUri(url) } },
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(text = viewModel.tr("Open official bulletin ↗"))
                    }
                }

                if (model.scaleBands.isNotEmpty()) {
                    SectionTitle(viewModel.tr("Colors and limits"))
                    model.scaleBands.forEach { band ->
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(vertical = 4.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            val tone = hexColor(band.toneHex)
                            Box(
                                modifier = Modifier
                                    .size(14.dp)
                                    .background(
                                        tone ?: MaterialTheme.colorScheme.surfaceVariant,
                                        androidx.compose.foundation.shape.RoundedCornerShape(4.dp),
                                    ),
                            )
                            Spacer(modifier = Modifier.width(10.dp))
                            Column {
                                Text(text = band.range, style = MaterialTheme.typography.bodyMedium)
                                if (band.meaning.isNotBlank()) {
                                    Text(
                                        text = band.meaning,
                                        style = MaterialTheme.typography.bodySmall,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    )
                                }
                            }
                        }
                    }
                }

                SectionTitle(viewModel.tr("What does it mean?"))
                Text(text = model.description, style = MaterialTheme.typography.bodyMedium)

                SectionTitle(viewModel.tr("Good to know"))
                Text(text = model.goodToKnow, style = MaterialTheme.typography.bodyMedium)

                SectionTitle(viewModel.tr("Data source"))
                Text(
                    text = model.source,
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Spacer(modifier = Modifier.height(24.dp))
            }
        }
    }
}

@Composable
private fun SectionTitle(text: String) {
    Spacer(modifier = Modifier.height(16.dp))
    Text(text = text, style = MaterialTheme.typography.titleSmall)
    HorizontalDivider(modifier = Modifier.padding(vertical = 6.dp))
}

@Composable
private fun StackedRows(rows: List<uniffi.regenschirm_ffi.FfiLabelValue>) {
    Column {
        rows.forEach { row ->
            Column(modifier = Modifier.fillMaxWidth().padding(vertical = 5.dp)) {
                Text(
                    text = row.label,
                    style = MaterialTheme.typography.bodyMedium,
                    fontWeight = androidx.compose.ui.text.font.FontWeight.Medium,
                )
                if (row.value.isNotBlank()) {
                    Text(
                        text = row.value,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }
    }
}

@Composable
private fun LabelRows(rows: List<uniffi.regenschirm_ffi.FfiLabelValue>) {
    Column {
        rows.forEach { row ->
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(vertical = 5.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = row.label,
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.weight(1f),
                )
                Text(text = row.value, style = MaterialTheme.typography.bodyLarge)
            }
        }
    }
}
