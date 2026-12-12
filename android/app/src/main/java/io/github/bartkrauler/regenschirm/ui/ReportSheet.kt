package io.github.bartkrauler.regenschirm.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.regenschirm_ffi.FfiReport

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ReportSheet(
    viewModel: WeatherViewModel,
    onDismiss: () -> Unit,
) {
    var report by remember { mutableStateOf<FfiReport?>(null) }
    LaunchedEffect(Unit) {
        report = withContext(Dispatchers.IO) { viewModel.report() }
    }

    ModalBottomSheet(onDismissRequest = onDismiss) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp, vertical = 8.dp),
        ) {
            val model = report
            if (model == null) {
                Text(
                    text = viewModel.tr("Could not load the weather report"),
                    modifier = Modifier.padding(vertical = 24.dp),
                )
            } else {
                Text(text = model.headline, style = MaterialTheme.typography.titleLarge)
                Spacer(modifier = Modifier.height(4.dp))
                Text(
                    text = listOf(model.issued, model.areaName, model.office)
                        .filter { it.isNotBlank() }.joinToString(" · "),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                if (model.synoptic.isNotBlank()) {
                    ReportSection(viewModel.tr("Synoptic situation"), model.synoptic)
                }
                if (model.warnShort.isNotBlank()) {
                    ReportSection(viewModel.tr("Warnings (short term)"), model.warnShort)
                }
                if (model.warnMedium.isNotBlank()) {
                    ReportSection(viewModel.tr("Warnings (medium term)"), model.warnMedium)
                }
                model.forecasts.forEach { forecast ->
                    ReportSection(forecast.label, forecast.value)
                }
                Spacer(modifier = Modifier.height(24.dp))
            }
        }
    }
}

@Composable
private fun ReportSection(title: String, body: String) {
    Spacer(modifier = Modifier.height(16.dp))
    Text(text = title, style = MaterialTheme.typography.titleSmall)
    HorizontalDivider(modifier = Modifier.padding(vertical = 6.dp))
    Text(text = body, style = MaterialTheme.typography.bodyMedium)
}
