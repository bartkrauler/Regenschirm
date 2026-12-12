package io.github.bartkrauler.regenschirm.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExposedDropdownMenuBox
import androidx.compose.material3.ExposedDropdownMenuDefaults
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import uniffi.regenschirm_ffi.FfiHistoryModel
import java.time.LocalDate
import java.time.Year

private val monthMsgids = listOf(
    "January", "February", "March", "April", "May", "June",
    "July", "August", "September", "October", "November", "December",
)

private fun daysInMonth(month: Int, specificYear: Int?): Int {
    val leap = specificYear?.let { Year.of(it).isLeap } ?: true
    return when (month) {
        4, 6, 9, 11 -> 30
        2 -> if (leap) 29 else 28
        else -> 31
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun HistorySheet(
    viewModel: WeatherViewModel,
    onDismiss: () -> Unit,
) {
    val today = LocalDate.now()
    var month by remember { mutableIntStateOf(today.monthValue) }
    var day by remember { mutableIntStateOf(today.dayOfMonth) }
    var lastFive by remember { mutableStateOf(true) }
    var year by remember { mutableIntStateOf(today.year - 1) }
    var history by remember { mutableStateOf<FfiHistoryModel?>(null) }
    var loading by remember { mutableStateOf(true) }

    val maxDay = daysInMonth(month, if (lastFive) null else year)
    val effectiveDay = day.coerceAtMost(maxDay)

    LaunchedEffect(month, effectiveDay, lastFive, year) {
        delay(350)
        loading = true
        history = viewModel.fetchHistory(month, effectiveDay, if (lastFive) 0 else year)
        loading = false
    }

    ModalBottomSheet(onDismissRequest = onDismiss) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp, vertical = 8.dp),
        ) {
            Text(
                text = viewModel.tr("Past weather"),
                style = MaterialTheme.typography.titleLarge,
            )
            Spacer(modifier = Modifier.height(12.dp))

            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                ChoiceDropdown(
                    value = viewModel.tr(monthMsgids[month - 1]),
                    options = monthMsgids.indices.map { it + 1 },
                    label = { viewModel.tr(monthMsgids[it - 1]) },
                    modifier = Modifier.weight(1f),
                    onSelect = { month = it },
                )
                ChoiceDropdown(
                    value = effectiveDay.toString(),
                    options = (1..maxDay).toList(),
                    label = { it.toString() },
                    modifier = Modifier.weight(0.6f),
                    onSelect = { day = it },
                )
            }
            Spacer(modifier = Modifier.height(10.dp))
            SingleChoiceSegmentedButtonRow(modifier = Modifier.fillMaxWidth()) {
                SegmentedButton(
                    selected = lastFive,
                    onClick = { lastFive = true },
                    shape = SegmentedButtonDefaults.itemShape(0, 2),
                ) { Text(viewModel.tr("Last 5 years")) }
                SegmentedButton(
                    selected = !lastFive,
                    onClick = { lastFive = false },
                    shape = SegmentedButtonDefaults.itemShape(1, 2),
                ) { Text(viewModel.tr("Single year")) }
            }
            if (!lastFive) {
                Spacer(modifier = Modifier.height(10.dp))
                val years = (2010..today.year).toList().reversed()
                ChoiceDropdown(
                    value = year.toString(),
                    options = years,
                    label = { it.toString() },
                    modifier = Modifier.fillMaxWidth(),
                    onSelect = { year = it },
                )
            }

            Spacer(modifier = Modifier.height(16.dp))
            val model = history
            if (loading && model != null) {
                LinearProgressIndicator(modifier = Modifier.fillMaxWidth())
                Spacer(modifier = Modifier.height(8.dp))
            }
            when {
                loading && model == null -> Text(viewModel.tr("Loading…"))
                model == null -> Text(
                    text = viewModel.tr("Could not load past weather"),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                model.daysWithData.toInt() == 0 -> Text(
                    text = viewModel.tr("No data"),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                else -> {
                    Text(
                        text = viewModel.tr("Average"),
                        style = MaterialTheme.typography.titleSmall,
                    )
                    HorizontalDivider(modifier = Modifier.padding(vertical = 6.dp))
                    val stats = buildList {
                        if (model.avgTminText != null && model.avgTmaxText != null) {
                            add(
                                viewModel.tr("Temperature") to
                                    "${model.avgTminText} – ${model.avgTmaxText}",
                            )
                        }
                        add(viewModel.tr("Rainy days") to model.rainyDays.toString())
                        add(viewModel.tr("Precipitation") to model.avgPrecipText)
                        model.avgSunshineText?.let { hours ->
                            add(viewModel.tr("Sunshine") to hours)
                        }
                    }
                    stats.forEach { (label, value) ->
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(vertical = 4.dp),
                        ) {
                            Text(
                                text = label,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                modifier = Modifier.weight(1f),
                            )
                            Text(text = value, style = MaterialTheme.typography.bodyLarge)
                        }
                    }
                    Spacer(modifier = Modifier.height(12.dp))
                    val globalMin = model.minTemp ?: 0.0
                    val globalMax = model.maxTemp ?: (globalMin + 1.0)
                    val globalSpan = (globalMax - globalMin).coerceAtLeast(1.0)
                    model.rows.forEach { row ->
                        HistoryRow(row, viewModel, globalMin, globalSpan)
                    }
                }
            }
            Spacer(modifier = Modifier.height(24.dp))
        }
    }
}

@Composable
private fun HistoryRow(
    row: uniffi.regenschirm_ffi.FfiDailyRow,
    viewModel: WeatherViewModel,
    globalMin: Double,
    globalSpan: Double,
) {
    var expanded by remember(row.date) { mutableStateOf(false) }
    Column {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .clickable { expanded = !expanded }
                .padding(vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = row.date,
                style = MaterialTheme.typography.bodyLarge,
                modifier = Modifier.width(96.dp),
            )
            Icon(
                painter = painterResource(io.github.bartkrauler.regenschirm.core.weatherIconRes(row.icon)),
                contentDescription = null,
                modifier = Modifier.size(22.dp),
                tint = androidx.compose.ui.graphics.Color.Unspecified,
            )
            Spacer(modifier = Modifier.width(8.dp))
            Column(modifier = Modifier.weight(1f)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        text = row.tminText ?: "–",
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Spacer(modifier = Modifier.width(6.dp))
                    TempBar(row, globalMin, globalSpan, Modifier.weight(1f))
                    Spacer(modifier = Modifier.width(6.dp))
                    Text(text = row.tmaxText ?: "–", style = MaterialTheme.typography.bodyMedium)
                }
                val context = buildList {
                    row.sunshineText?.let { add("${viewModel.tr("Sunshine")} $it") }
                    if (row.precipSum > 0.0) add(row.precipText)
                }
                if (context.isNotEmpty()) {
                    Text(
                        text = context.joinToString(" · "),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }
        AnimatedVisibility(visible = expanded) {
            Column(modifier = Modifier.padding(bottom = 8.dp)) {
                row.periods.forEachIndexed { index, period ->
                    val label = viewModel.tr(periodLabels.getOrElse(index) { "" })
                    val parts = buildList {
                        period.tempText?.let { add(it) }
                        if (period.precipSum > 0.0) add(period.precipText)
                        period.kind?.let { add(viewModel.tr(it.replaceFirstChar { c -> c.uppercase() })) }
                    }
                    if (parts.isNotEmpty()) {
                        Text(
                            text = "$label: ${parts.joinToString(" · ")}",
                            style = MaterialTheme.typography.bodyMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
                val lines = buildList {
                    if (row.precipSum > 0.0) {
                        add(viewModel.tr("Precipitation") to row.precipText)
                    }
                    row.sunshineText?.let { hours ->
                        add(viewModel.tr("Sunshine") to hours)
                    }
                    row.windText?.let { wind ->
                        add(viewModel.tr("Wind") to wind)
                    }
                }
                lines.forEach { (label, value) ->
                    Text(
                        text = "$label: $value",
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ChoiceDropdown(
    value: String,
    options: List<Int>,
    label: (Int) -> String,
    modifier: Modifier = Modifier,
    onSelect: (Int) -> Unit,
) {
    var expanded by remember { mutableStateOf(false) }
    ExposedDropdownMenuBox(
        expanded = expanded,
        onExpandedChange = { expanded = it },
        modifier = modifier,
    ) {
        OutlinedTextField(
            value = value,
            onValueChange = {},
            readOnly = true,
            trailingIcon = { ExposedDropdownMenuDefaults.TrailingIcon(expanded = expanded) },
            modifier = Modifier
                .fillMaxWidth()
                .menuAnchor(),
        )
        ExposedDropdownMenu(
            expanded = expanded,
            onDismissRequest = { expanded = false },
        ) {
            options.forEach { option ->
                DropdownMenuItem(
                    text = { Text(label(option)) },
                    onClick = {
                        onSelect(option)
                        expanded = false
                    },
                )
            }
        }
    }
}
