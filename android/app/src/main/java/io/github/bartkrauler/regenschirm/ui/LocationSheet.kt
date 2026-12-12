package io.github.bartkrauler.regenschirm.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.MyLocation
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import io.github.bartkrauler.regenschirm.core.weatherIconRes
import uniffi.regenschirm_ffi.FfiSavedPlacePreview
import uniffi.regenschirm_ffi.formatPlaceName

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun LocationSheet(
    viewModel: WeatherViewModel,
    onDismiss: () -> Unit,
) {
    val tr = viewModel::tr
    val state by viewModel.state.collectAsState()
    val results by viewModel.searchResults.collectAsState()
    val searchLoading by viewModel.searchLoading.collectAsState()
    val searchFailed by viewModel.searchFailed.collectAsState()
    val saved by viewModel.savedPreviews.collectAsState()
    var query by remember { mutableStateOf("") }
    var searched by remember { mutableStateOf(false) }

    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)

    LaunchedEffect(Unit) {
        viewModel.clearSearch()
        viewModel.loadSavedPreviews()
    }

    ModalBottomSheet(onDismissRequest = onDismiss, sheetState = sheetState) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 16.dp, vertical = 8.dp)
                .navigationBarsPadding(),
        ) {
            Text(text = tr("Choose location"), style = MaterialTheme.typography.titleLarge)
            Spacer(modifier = Modifier.height(12.dp))

            OutlinedTextField(
                value = query,
                onValueChange = {
                    query = it
                    searched = false
                    viewModel.clearSearch()
                },
                label = { Text(tr("City")) },
                leadingIcon = { Icon(Icons.Filled.Search, contentDescription = null) },
                singleLine = true,
                modifier = Modifier.fillMaxWidth(),
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                keyboardActions = KeyboardActions(
                    onSearch = {
                        if (query.isNotBlank()) {
                            searched = true
                            viewModel.searchCity(query.trim())
                        }
                    },
                ),
            )

            if (results.isNotEmpty()) {
                Text(
                    text = tr("Search results"),
                    style = MaterialTheme.typography.titleSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(top = 12.dp, bottom = 4.dp),
                )
                results.forEach { place ->
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(8.dp))
                            .clickable {
                                viewModel.pickPlace(place)
                                onDismiss()
                            }
                            .padding(vertical = 10.dp, horizontal = 4.dp),
                    ) {
                        Text(text = place.name, style = MaterialTheme.typography.bodyLarge)
                        Text(
                            text = "%.3f, %.3f".format(place.lat, place.lon),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            } else if (searchLoading) {
                Text(
                    text = tr("Loading…"),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(top = 12.dp),
                )
            } else if (searchFailed) {
                Text(
                    text = tr("Search failed. Check your connection."),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(top = 12.dp),
                )
            } else if (searched) {
                Text(
                    text = tr("No results"),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(top = 12.dp),
                )
            }

            val automatic = state.settings?.locationMode != "city"
            DynamicLocationRow(
                name = if (automatic) {
                    state.snapshot?.place?.ifBlank { null } ?: tr("My location")
                } else {
                    tr("My location")
                },
                selected = automatic,
                tr = tr,
                onClick = {
                    viewModel.setAutomaticLocation()
                    onDismiss()
                },
            )

            if (saved.isNotEmpty()) {
                Text(
                    text = tr("Saved places"),
                    style = MaterialTheme.typography.titleSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(top = 14.dp, bottom = 4.dp),
                )
                saved.forEach { preview ->
                    val selected = state.settings?.locationMode == "city" &&
                        kotlin.math.abs((state.settings?.cityLat ?: 0.0) - preview.lat) < 0.01 &&
                        kotlin.math.abs((state.settings?.cityLon ?: 0.0) - preview.lon) < 0.01
                    SavedPlaceRow(
                        preview = preview,
                        selected = selected,
                        showState = state.settings?.showState == true,
                        tr = tr,
                        onPick = {
                            viewModel.pickSaved(preview)
                            onDismiss()
                        },
                        onRemove = { viewModel.removeSaved(preview) },
                    )
                }
            }

            Spacer(modifier = Modifier.height(14.dp))
        }
    }
}

@Composable
private fun DynamicLocationRow(
    name: String,
    selected: Boolean,
    tr: (String) -> String,
    onClick: () -> Unit,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(8.dp))
            .clickable(onClick = onClick)
            .padding(vertical = 10.dp, horizontal = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(
            Icons.Filled.MyLocation,
            contentDescription = null,
            tint = MaterialTheme.colorScheme.primary,
            modifier = Modifier.size(24.dp),
        )
        Spacer(modifier = Modifier.width(10.dp))
        Column(modifier = Modifier.weight(1f)) {
            Text(text = name, style = MaterialTheme.typography.bodyLarge)
            Text(
                text = tr("Use the device location"),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        if (selected) {
            Icon(
                Icons.Filled.Check,
                contentDescription = tr("Automatic"),
                tint = MaterialTheme.colorScheme.primary,
                modifier = Modifier.size(22.dp),
            )
        }
    }
}

@Composable
private fun SavedPlaceRow(
    preview: FfiSavedPlacePreview,
    selected: Boolean,
    showState: Boolean,
    tr: (String) -> String,
    onPick: () -> Unit,
    onRemove: () -> Unit,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(8.dp))
            .clickable(onClick = onPick)
            .padding(vertical = 8.dp, horizontal = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(
            painter = painterResource(weatherIconRes(preview.icon)),
            contentDescription = null,
            modifier = Modifier.size(28.dp),
            tint = Color.Unspecified,
        )
        Spacer(modifier = Modifier.width(10.dp))
        Column(modifier = Modifier.weight(1f)) {
            Text(text = formatPlaceName(preview.name, showState), style = MaterialTheme.typography.bodyLarge)
            preview.tempText?.let { temp ->
                Text(
                    text = temp,
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        if (preview.hasWarning) {
            Icon(
                Icons.Filled.Warning,
                contentDescription = tr("Warnings"),
                tint = MaterialTheme.colorScheme.error,
                modifier = Modifier.size(20.dp),
            )
            Spacer(modifier = Modifier.width(4.dp))
        }
        if (selected) {
            Icon(
                Icons.Filled.Check,
                contentDescription = tr("Active"),
                tint = MaterialTheme.colorScheme.primary,
                modifier = Modifier.size(20.dp),
            )
            Spacer(modifier = Modifier.width(4.dp))
        }
        IconButton(onClick = onRemove) {
            Icon(Icons.Filled.Close, contentDescription = tr("Remove"))
        }
    }
}
