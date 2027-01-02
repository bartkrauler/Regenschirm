/**
 * Navigation root of the watch app: a single [WearRoute] page stack plus
 * swipe-to-dismiss overlays (warnings/report, metric detail). Uses Wear Compose
 * ScalingLazyColumn/ScreenScaffold, asks for coarse location only in automatic
 * mode, and renders detail pages from the shared [WearViewModel] snapshot.
 */
package io.github.bartkrauler.regenschirm.wear

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.speech.RecognizerIntent
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.wear.compose.foundation.lazy.ScalingLazyColumn
import androidx.wear.compose.foundation.lazy.items
import androidx.wear.compose.foundation.lazy.itemsIndexed
import androidx.wear.compose.foundation.lazy.rememberScalingLazyListState
import androidx.wear.compose.foundation.requestFocusOnHierarchyActive
import androidx.wear.compose.foundation.rotary.RotaryScrollableBehavior
import androidx.wear.compose.foundation.rotary.rotaryScrollable
import androidx.wear.compose.material3.AppScaffold
import androidx.wear.compose.material3.Button
import androidx.wear.compose.material3.Card
import androidx.wear.compose.material3.CardDefaults
import androidx.wear.compose.material3.Icon
import androidx.wear.compose.material3.ListHeader
import androidx.wear.compose.material3.MaterialTheme
import androidx.wear.compose.material3.ScreenScaffold
import androidx.wear.compose.material3.SwipeToDismissBox
import androidx.wear.compose.material3.Text
import androidx.wear.compose.material3.TimeText
import io.github.bartkrauler.regenschirm.core.backgroundCheckWaitingForLocation
import io.github.bartkrauler.regenschirm.core.metricIconRes
import io.github.bartkrauler.regenschirm.core.notificationsEnabled
import io.github.bartkrauler.regenschirm.core.weatherIconRes
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import uniffi.regenschirm_ffi.FfiAppSettings
import uniffi.regenschirm_ffi.FfiDashboardSnapshot
import uniffi.regenschirm_ffi.FfiMetricKind
import uniffi.regenschirm_ffi.FfiReport

internal enum class WearRoute { Home, Hourly, Daily, Radar, Measurements, History, Settings }

private sealed interface WearOverlay {
    data object Warnings : WearOverlay
    data object Report : WearOverlay
    data class TileDetail(val kind: FfiMetricKind) : WearOverlay
}

@Composable
private fun DismissibleRoute(onDismiss: () -> Unit, content: @Composable () -> Unit) {
    SwipeToDismissBox(onDismissed = onDismiss) {
        content()
    }
}

@Composable
fun RegenschirmWearApp(viewModel: WearViewModel) {
    val state by viewModel.state.collectAsState()
    // Derived reads keep the root from recomposing for history/radar updates.
    val snapshot by remember { derivedStateOf { state.snapshot } }
    val loading by remember { derivedStateOf { state.loading } }
    val refreshing by remember { derivedStateOf { state.refreshing } }
    val locationMode by remember { derivedStateOf { state.settings?.locationMode } }
    // Ask for location only when automatic location is used, never in city mode.
    val context = LocalContext.current
    val locationPermission = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted -> if (granted) viewModel.onPermissionGranted() }
    LaunchedEffect(locationMode) {
        val mode = locationMode ?: return@LaunchedEffect
        val granted = ContextCompat.checkSelfPermission(
            context, Manifest.permission.ACCESS_COARSE_LOCATION,
        ) == PackageManager.PERMISSION_GRANTED
        if (mode != "city" && !granted) {
            locationPermission.launch(Manifest.permission.ACCESS_COARSE_LOCATION)
        }
    }
    var route by remember { mutableStateOf(WearRoute.Home) }
    var overlay by remember { mutableStateOf<WearOverlay?>(null) }
    val openRoute = remember { { next: WearRoute -> route = next } }
    val showWarnings = remember { { overlay = WearOverlay.Warnings } }
    val showReport = remember { { overlay = WearOverlay.Report } }

    BackHandler(enabled = overlay != null || route != WearRoute.Home) {
        if (overlay != null) overlay = null else route = WearRoute.Home
    }

    MaterialTheme(colorScheme = WearColorScheme) {
        AppScaffold(timeText = { TimeText() }) {
            val currentOverlay = overlay
            if (currentOverlay != null) {
                when (currentOverlay) {
                    WearOverlay.Warnings -> WarningsOverlay(
                        viewModel = viewModel,
                        snapshot = snapshot,
                        reportOnly = false,
                    ) { overlay = null }
                    WearOverlay.Report -> WarningsOverlay(
                        viewModel = viewModel,
                        snapshot = snapshot,
                        reportOnly = true,
                    ) { overlay = null }
                    is WearOverlay.TileDetail -> TileDetailOverlay(
                        viewModel = viewModel,
                        kind = currentOverlay.kind,
                    ) { overlay = null }
                }
            } else {
                when (route) {
                    WearRoute.Home -> WearHomePage(
                        viewModel = viewModel,
                        snapshot = snapshot,
                        loading = loading,
                        refreshing = refreshing,
                        onOpen = openRoute,
                        onWarnings = showWarnings,
                        onReport = showReport,
                    )
                    WearRoute.Hourly -> DismissibleRoute({ route = WearRoute.Home }) {
                        HourlyPage(viewModel, snapshot)
                    }
                    WearRoute.Daily -> DismissibleRoute({ route = WearRoute.Home }) {
                        DailyPage(viewModel, snapshot)
                    }
                    WearRoute.Radar -> DismissibleRoute({ route = WearRoute.Home }) {
                        RadarPage(viewModel)
                    }
                    WearRoute.Measurements -> DismissibleRoute({ route = WearRoute.Home }) {
                        MeasurementsPage(
                            viewModel = viewModel,
                            snapshot = snapshot,
                            onTile = { overlay = WearOverlay.TileDetail(it) },
                        )
                    }
                    WearRoute.History -> DismissibleRoute({ route = WearRoute.Home }) {
                        HistoryPage(viewModel)
                    }
                    WearRoute.Settings -> DismissibleRoute({ route = WearRoute.Home }) {
                        SettingsPage(viewModel) { route = WearRoute.Home }
                    }
                }
            }
        }
    }
}

@Composable
private fun HourlyPage(viewModel: WearViewModel, snapshot: FfiDashboardSnapshot?) {
    val listState = rememberScalingLazyListState()
    var selectedHour by remember { mutableStateOf<Int?>(null) }
    ScreenScaffold(scrollState = listState) { contentPadding ->
        ScalingLazyColumn(
            state = listState,
            modifier = Modifier.fillMaxSize(),
            contentPadding = contentPadding,
        ) {
            item { ListHeader { Text(viewModel.tr("Hourly")) } }
            val hourly = snapshot?.hourly.orEmpty()
            itemsIndexed(hourly) { index, record ->
                Card(onClick = { selectedHour = index }, modifier = Modifier.fillMaxWidth()) {
                    Column {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Text(
                                text = record.timeText,
                                modifier = Modifier.width(60.dp),
                            )
                            Image(
                                painter = painterResource(weatherIconRes(record.icon)),
                                contentDescription = null,
                                modifier = Modifier.size(24.dp),
                            )
                            Spacer(modifier = Modifier.width(8.dp))
                            Text(
                                text = record.tempText ?: "–",
                                fontWeight = FontWeight.Bold,
                            )
                            Spacer(modifier = Modifier.weight(1f))
                            record.precipProb?.let { Text("${it.toInt()}%") }
                        }
                        if (selectedHour == index) {
                            val summary = record.summary
                            if (summary.isNotBlank()) {
                                Text(
                                    text = summary,
                                    style = MaterialTheme.typography.bodySmall,
                                )
                            }
                        }
                    }
                }
            }
            item { Spacer(modifier = Modifier.height(24.dp)) }
        }
    }
}

@Composable
private fun DailyPage(viewModel: WearViewModel, snapshot: FfiDashboardSnapshot?) {
    val listState = rememberScalingLazyListState()
    var selectedDay by remember { mutableStateOf<String?>(null) }
    ScreenScaffold(scrollState = listState) { contentPadding ->
        ScalingLazyColumn(
            state = listState,
            modifier = Modifier.fillMaxSize(),
            contentPadding = contentPadding,
        ) {
            item { ListHeader { Text(viewModel.tr("Next days")) } }
            val daily = snapshot?.daily.orEmpty()
            items(daily) { day ->
                Card(
                    onClick = { selectedDay = if (selectedDay == day.date) null else day.date },
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Column {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Column(modifier = Modifier.weight(1f)) {
                                Text(text = day.weekday, style = MaterialTheme.typography.bodyLarge)
                                Text(
                                    text = day.date.substringAfter("-", ""),
                                    style = MaterialTheme.typography.bodySmall,
                                )
                            }
                            Image(
                                painter = painterResource(weatherIconRes(day.icon)),
                                contentDescription = null,
                                modifier = Modifier.size(24.dp),
                            )
                            Spacer(modifier = Modifier.width(8.dp))
                            Text(
                                text = "${day.tmaxText ?: "–"} / ${day.tminText ?: "–"}",
                            )
                        }
                        if (selectedDay == day.date) {
                            day.periods.forEachIndexed { index, period ->
                                val label = viewModel.tr(listOf("Morning", "Afternoon", "Evening")[index])
                                val parts = buildList {
                                    period.tempText?.let { add(it) }
                                    if (period.precipSum > 0.0) {
                                        add(period.precipText)
                                    }
                                    period.kind?.let { add(viewModel.tr(it.replaceFirstChar { c -> c.uppercase() })) }
                                }
                                if (parts.isNotEmpty()) {
                                    Text(
                                        text = "$label: ${parts.joinToString(" · ")}",
                                        style = MaterialTheme.typography.bodySmall,
                                    )
                                }
                            }
                            val wind = listOfNotNull(
                                day.windText,
                                day.gustText?.let { "($it)" },
                            ).joinToString(" ")
                            if (wind.isNotBlank()) {
                                Text(text = "${viewModel.tr("Wind")}: $wind", style = MaterialTheme.typography.bodySmall)
                            }
                        }
                    }
                }
            }
            if (snapshot?.outlookExtended == true) {
                item {
                    Text(
                        text = viewModel.tr("Days 4–10 · Open-Meteo/ECMWF"),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(horizontal = 8.dp, vertical = 4.dp),
                    )
                }
            }
            item { Spacer(modifier = Modifier.height(24.dp)) }
        }
    }
}

@Composable
private fun MeasurementsPage(
    viewModel: WearViewModel,
    snapshot: FfiDashboardSnapshot?,
    onTile: (FfiMetricKind) -> Unit,
) {
    val listState = rememberScalingLazyListState()
    ScreenScaffold(scrollState = listState) { contentPadding ->
        ScalingLazyColumn(
            state = listState,
            modifier = Modifier.fillMaxSize(),
            contentPadding = contentPadding,
        ) {
            item { ListHeader { Text(viewModel.tr("Measurements")) } }
            val tiles = snapshot?.tiles.orEmpty()
            if (tiles.isEmpty()) {
                item { Text(viewModel.tr("No data")) }
            } else {
                items(tiles) { tile ->
                    val baseColor = MaterialTheme.colorScheme.surfaceContainerHigh
                    val tone = remember(tile.toneHex) { tileToneColor(tile) }
                    val background = remember(tile.toneHex, tile.toneAlpha, baseColor) {
                        tileContainerColor(tile, baseColor)
                    }
                    val accent = tone ?: MaterialTheme.colorScheme.primary
                    Card(
                        onClick = { onTile(tile.kind) },
                        modifier = Modifier.fillMaxWidth(),
                        colors = CardDefaults.cardColors(
                            containerColor = background,
                            contentColor = MaterialTheme.colorScheme.onSurface,
                        ),
                        border = BorderStroke(
                            width = 1.dp,
                            color = tone?.copy(alpha = 0.45f)
                                ?: MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.45f),
                        ),
                    ) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Box(
                                modifier = Modifier
                                    .size(28.dp)
                                    .background(accent.copy(alpha = 0.16f), CircleShape),
                                contentAlignment = Alignment.Center,
                            ) {
                                Icon(
                                    painter = painterResource(metricIconRes(tile.kind)),
                                    contentDescription = null,
                                    tint = accent,
                                    modifier = Modifier.size(18.dp),
                                )
                            }
                            Spacer(modifier = Modifier.width(8.dp))
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = tile.title,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                Text(
                                    text = tile.value,
                                    style = MaterialTheme.typography.bodyMedium,
                                    fontWeight = FontWeight.Bold,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                tile.sub?.takeIf { it.isNotBlank() }?.let { sub ->
                                    Text(
                                        text = sub,
                                        style = MaterialTheme.typography.labelSmall,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                            }
                            Spacer(modifier = Modifier.width(4.dp))
                            Text(
                                text = "\u203A",
                                fontSize = 20.sp,
                                lineHeight = 20.sp,
                                color = accent,
                            )
                        }
                    }
                }
            }
            item { Spacer(modifier = Modifier.height(24.dp)) }
        }
    }
}

@Composable
private fun TileDetailOverlay(
    viewModel: WearViewModel,
    kind: FfiMetricKind,
    onDismiss: () -> Unit,
) {
    val listState = rememberScalingLazyListState()
    var detail by remember(kind) { mutableStateOf<uniffi.regenschirm_ffi.FfiMetricDetailModel?>(null) }
    var loading by remember(kind) { mutableStateOf(true) }
    LaunchedEffect(kind) {
        detail = withContext(Dispatchers.IO) { viewModel.metricDetail(kind) }
        loading = false
    }
    SwipeToDismissBox(onDismissed = onDismiss) {
        ScreenScaffold(scrollState = listState) { contentPadding ->
            ScalingLazyColumn(
                state = listState,
                modifier = Modifier.fillMaxSize(),
                contentPadding = contentPadding,
            ) {
                val model = detail
                if (loading) {
                    item { Text(viewModel.tr("Loading…")) }
                } else if (model == null) {
                    item { Text(viewModel.tr("No data")) }
                } else {
                    item {
                        Column {
                            Text(text = model.title, style = MaterialTheme.typography.titleMedium)
                            Text(
                                text = model.value,
                                style = MaterialTheme.typography.bodyLarge,
                                fontWeight = FontWeight.Bold,
                            )
                        }
                    }
                    items(model.currentRows) { row ->
                        Row(modifier = Modifier.fillMaxWidth()) {
                            Text(
                                text = row.label,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                modifier = Modifier.weight(1f),
                            )
                            Text(text = row.value, fontWeight = FontWeight.Bold)
                        }
                    }
                    val labelSections = buildList {
                        if (model.pollutants.isNotEmpty()) add(viewModel.tr("Pollutants") to model.pollutants)
                        if (model.dwdUvDays.isNotEmpty()) add(viewModel.tr("UV forecast") to model.dwdUvDays)
                        if (model.pollenRows.isNotEmpty()) add(viewModel.tr("Pollen") to model.pollenRows)
                        if (model.fireDangerDays.isNotEmpty()) {
                            add(viewModel.tr("Forest fire danger") to model.fireDangerDays)
                        }
                    }
                    labelSections.forEach { (title, rows) ->
                        item { Text(text = title, style = MaterialTheme.typography.titleSmall) }
                        items(rows) { row ->
                            Row(modifier = Modifier.fillMaxWidth()) {
                                Text(
                                    text = row.label,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    modifier = Modifier.weight(1f),
                                )
                                Text(text = row.value, fontWeight = FontWeight.Bold)
                            }
                        }
                    }
                    if (model.biowetterToday.isNotBlank()) {
                        item { Text(text = viewModel.tr("Bioweather"), style = MaterialTheme.typography.titleSmall) }
                        item { Text(text = model.biowetterToday, style = MaterialTheme.typography.bodySmall) }
                    }
                    if (model.biowetterRecomms.isNotEmpty()) {
                        item { Text(text = viewModel.tr("Recommendations"), style = MaterialTheme.typography.titleSmall) }
                        items(model.biowetterRecomms) { recommendation ->
                            Text(text = recommendation, style = MaterialTheme.typography.bodySmall)
                        }
                    }
                    if (model.biowetterOutlook.isNotEmpty()) {
                        item { Text(text = viewModel.tr("Outlook"), style = MaterialTheme.typography.titleSmall) }
                        items(model.biowetterOutlook) { line ->
                            Text(text = line, style = MaterialTheme.typography.bodySmall)
                        }
                    }
                    if (model.avalancheSummary.isNotBlank()) {
                        item { Text(text = viewModel.tr("Avalanche"), style = MaterialTheme.typography.titleSmall) }
                        item { Text(text = model.avalancheSummary, style = MaterialTheme.typography.bodySmall) }
                    }
                    if (model.avalancheElevations.isNotEmpty()) {
                        item { Text(text = viewModel.tr("Elevation ratings"), style = MaterialTheme.typography.titleSmall) }
                        items(model.avalancheElevations) { row ->
                            Row(modifier = Modifier.fillMaxWidth()) {
                                Text(
                                    text = row.label,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    modifier = Modifier.weight(1f),
                                )
                                Text(text = row.value, fontWeight = FontWeight.Bold)
                            }
                        }
                    }
                    if (model.avalancheProblems.isNotEmpty()) {
                        item { Text(text = viewModel.tr("Avalanche problems"), style = MaterialTheme.typography.titleSmall) }
                        items(model.avalancheProblems) { row ->
                            Column(modifier = Modifier.fillMaxWidth()) {
                                Text(text = row.label, fontWeight = FontWeight.Bold, style = MaterialTheme.typography.bodySmall)
                                if (row.value.isNotBlank()) {
                                    Text(text = row.value, style = MaterialTheme.typography.bodySmall)
                                }
                            }
                        }
                    }
                    if (model.avalancheOutlook.isNotEmpty()) {
                        item { Text(text = viewModel.tr("Outlook"), style = MaterialTheme.typography.titleSmall) }
                        items(model.avalancheOutlook) { row ->
                            Row(modifier = Modifier.fillMaxWidth()) {
                                Text(
                                    text = row.label,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    modifier = Modifier.weight(1f),
                                )
                                Text(text = row.value, fontWeight = FontWeight.Bold)
                            }
                        }
                    }
                    if (model.avalancheAdvices.isNotEmpty()) {
                        item { Text(text = viewModel.tr("Terrain and travel advice"), style = MaterialTheme.typography.titleSmall) }
                        items(model.avalancheAdvices) { advice ->
                            Text(text = advice, style = MaterialTheme.typography.bodySmall)
                        }
                    }
                    if (model.landslideHeadline.isNotBlank() || model.landslideDetails.isNotEmpty()) {
                        item { Text(text = viewModel.tr("Landslide"), style = MaterialTheme.typography.titleSmall) }
                    }
                    if (model.landslideHeadline.isNotBlank()) {
                        item { Text(text = model.landslideHeadline, style = MaterialTheme.typography.bodySmall) }
                    }
                    if (model.landslideDetails.isNotEmpty()) {
                        items(model.landslideDetails) { row ->
                            Column(modifier = Modifier.fillMaxWidth()) {
                                Text(
                                    text = row.label,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    style = MaterialTheme.typography.labelSmall,
                                )
                                if (row.value.isNotBlank()) {
                                    Text(text = row.value, style = MaterialTheme.typography.bodySmall)
                                }
                            }
                        }
                    }
                    if (model.scaleBands.isNotEmpty()) {
                        item { Text(text = viewModel.tr("Colors and limits"), style = MaterialTheme.typography.titleSmall) }
                        items(model.scaleBands) { band ->
                            Text(
                                text = listOf(band.range, band.meaning).filter { it.isNotBlank() }.joinToString(" · "),
                                style = MaterialTheme.typography.bodySmall,
                            )
                        }
                    }
                    if (model.description.isNotBlank()) {
                        item { Text(text = model.description, style = MaterialTheme.typography.bodySmall) }
                    }
                    if (model.goodToKnow.isNotBlank()) {
                        item { Text(text = viewModel.tr("Good to know"), style = MaterialTheme.typography.titleSmall) }
                        item { Text(text = model.goodToKnow, style = MaterialTheme.typography.bodySmall) }
                    }
                    if (model.source.isNotBlank()) {
                        item {
                            Text(
                                text = model.source,
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                    model.externalUrl?.takeIf { it.isNotBlank() }?.let { url ->
                        item {
                            Text(
                                text = url,
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                }
                item { Spacer(modifier = Modifier.height(24.dp)) }
            }
        }
    }
}

@Composable
private fun HistoryPage(viewModel: WearViewModel) {
    val listState = rememberScalingLazyListState()
    val state by viewModel.state.collectAsState()
    LaunchedEffect(state.lat, state.lon) {
        // Also load without a location: the fetch fails fast and shows the
        // retry button instead of an endless "Loading…".
        viewModel.loadHistoryIfNeeded()
    }
    ScreenScaffold(scrollState = listState) { contentPadding ->
        ScalingLazyColumn(
            state = listState,
            modifier = Modifier.fillMaxSize(),
            contentPadding = contentPadding,
        ) {
            item { ListHeader { Text(viewModel.tr("Past weather")) } }
            val model = state.history
            if (model == null && !state.historyFailed) {
                item { Text(viewModel.tr("Loading…")) }
            } else if (model == null) {
                item {
                    Column(horizontalAlignment = Alignment.CenterHorizontally) {
                        Text(
                            text = viewModel.tr("Could not load past weather"),
                            textAlign = TextAlign.Center,
                        )
                        Spacer(modifier = Modifier.height(8.dp))
                        Button(onClick = { viewModel.loadHistoryIfNeeded() }) {
                            Text(viewModel.tr("Refresh"))
                        }
                    }
                }
            } else if (model.daysWithData.toInt() == 0) {
                item { Text(viewModel.tr("No data")) }
            } else {
                if (model.avgTminText != null && model.avgTmaxText != null) {
                    item {
                        Text(
                            text = "${viewModel.tr("Temperature")}: " +
                                "${model.avgTminText} – ${model.avgTmaxText}",
                        )
                    }
                }
                item {
                    Text(
                        text = "${viewModel.tr("Rainy days")}: ${model.rainyDays} · ${model.avgPrecipText}",
                    )
                }
                items(model.rows) { row ->
                    Card(onClick = {}, modifier = Modifier.fillMaxWidth()) {
                        Row {
                            Text(text = row.date, modifier = Modifier.weight(1f))
                            Text(
                                text = listOfNotNull(row.tminText, row.tmaxText).joinToString(" – "),
                            )
                        }
                    }
                }
            }
            item { Spacer(modifier = Modifier.height(24.dp)) }
        }
    }
}

@Composable
private fun SettingsPage(viewModel: WearViewModel, onBackToStart: () -> Unit) {
    val listState = rememberScalingLazyListState()
    val state by viewModel.state.collectAsState()
    val settings = state.settings
    val results by viewModel.searchResults.collectAsState()
    val searchFailed by viewModel.searchFailed.collectAsState()
    val context = LocalContext.current
    var waitingForLocation by remember { mutableStateOf(false) }
    LaunchedEffect(settings, state.lat, state.lon, state.dataVersion) {
        waitingForLocation = settings != null && withContext(Dispatchers.IO) {
            backgroundCheckWaitingForLocation(context, settings)
        }
    }
    val voiceLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        val texts = result.data?.getStringArrayListExtra(RecognizerIntent.EXTRA_RESULTS)
        val query = texts?.firstOrNull()
        if (result.resultCode == Activity.RESULT_OK && !query.isNullOrBlank()) {
            viewModel.searchCity(query)
        }
    }
    // The switch only turns on after the system prompt was granted.
    var pendingNotify by remember { mutableStateOf<((FfiAppSettings) -> FfiAppSettings)?>(null) }
    var promptOpen by remember { mutableStateOf(false) }
    val notificationPermission = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        promptOpen = false
        val apply = pendingNotify
        pendingNotify = null
        if (granted && apply != null) viewModel.applySettings(apply)
    }
    fun setNotify(on: Boolean, change: (FfiAppSettings) -> FfiAppSettings) {
        // One system prompt at a time: a second toggle while it is open must
        // not overwrite the pending change.
        if (promptOpen) return
        val needsPermission = on && Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(
                context,
                Manifest.permission.POST_NOTIFICATIONS,
            ) != android.content.pm.PackageManager.PERMISSION_GRANTED
        if (needsPermission) {
            promptOpen = true
            pendingNotify = change
            runCatching { notificationPermission.launch(Manifest.permission.POST_NOTIFICATIONS) }
                .onFailure { promptOpen = false; pendingNotify = null }
        } else {
            viewModel.applySettings(change)
        }
    }

    ScreenScaffold(scrollState = listState) { contentPadding ->
        ScalingLazyColumn(
            state = listState,
            modifier = Modifier.fillMaxSize(),
            contentPadding = contentPadding,
        ) {
            item { ListHeader { Text(viewModel.tr("Settings")) } }
            if (settings == null) {
                item { Text(viewModel.tr("Loading…")) }
            } else {
                item {
                    SwitchRow(
                        title = viewModel.tr("Automatic"),
                        checked = settings.locationMode != "city",
                        onChecked = { on ->
                            if (on) {
                                viewModel.setAutomaticLocation()
                            } else {
                                viewModel.setManualLocation()
                            }
                        },
                    )
                }
                if (settings.locationMode == "city") {
                    item {
                        Button(onClick = {
                            val intent = Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH).apply {
                                putExtra(
                                    RecognizerIntent.EXTRA_LANGUAGE_MODEL,
                                    RecognizerIntent.LANGUAGE_MODEL_FREE_FORM,
                                )
                                putExtra(RecognizerIntent.EXTRA_PROMPT, viewModel.tr("City"))
                            }
                            runCatching { voiceLauncher.launch(intent) }
                                .onFailure { viewModel.voiceSearchFailed() }
                        }) {
                            Text(viewModel.tr("Search city (voice)"))
                        }
                    }
                    if (searchFailed) {
                        item {
                            Text(
                                text = viewModel.tr("Search failed. Check your connection."),
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.error,
                                textAlign = TextAlign.Center,
                                modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp),
                            )
                        }
                    }
                    items(results) { place ->
                        Card(onClick = { viewModel.setCity(place) }, modifier = Modifier.fillMaxWidth()) {
                            Text(text = place.name)
                        }
                    }
                }
                item {
                    SwitchRow(
                        title = viewModel.tr("Show state or region"),
                        checked = settings.showState,
                        onChecked = { on -> viewModel.applySettings { it.copy(showState = on) } },
                    )
                }
                item {
                    SwitchRow(
                        title = viewModel.tr("Show country"),
                        checked = settings.showCountry,
                        onChecked = { on -> viewModel.applySettings { it.copy(showCountry = on) } },
                    )
                }
                item {
                    CycleRow(
                        title = viewModel.tr("Language"),
                        valueLabel = when (settings.language) {
                            "de" -> viewModel.tr("Deutsch")
                            "en" -> viewModel.tr("English")
                            "es" -> viewModel.tr("Español")
                            "fr" -> viewModel.tr("Français")
                            "sv" -> viewModel.tr("Svenska")
                            "nb" -> viewModel.tr("Norsk")
                            "da" -> viewModel.tr("Dansk")
                            "fi" -> viewModel.tr("Suomi")
                            "pl" -> viewModel.tr("Polski")
                            else -> viewModel.tr("System")
                        },
                        onClick = {
                            val languages = listOf("system", "de", "en", "es", "fr", "sv", "nb", "da", "fi", "pl")
                            val current = languages.indexOf(settings.language).let { if (it < 0) 0 else it }
                            val next = languages[(current + 1) % languages.size]
                            viewModel.applySettings { it.copy(language = next) }
                        },
                    )
                }
                item {
                    CycleRow(
                        title = viewModel.tr("Temperature"),
                        valueLabel = settings.unitTemperature.uppercase(),
                        onClick = {
                            val next = when (settings.unitTemperature) {
                                "c" -> "f"
                                "f" -> "k"
                                else -> "c"
                            }
                            viewModel.applySettings { it.copy(unitTemperature = next) }
                        },
                    )
                }
                item {
                    CycleRow(
                        title = viewModel.tr("Wind"),
                        valueLabel = when (settings.unitWind) {
                            "ms" -> "m/s"
                            "mph" -> "mph"
                            "kn" -> "kn"
                            "bft" -> "Bft"
                            else -> "km/h"
                        },
                        onClick = {
                            val values = listOf("kmh", "ms", "mph", "kn", "bft")
                            val next = values[(values.indexOf(settings.unitWind) + 1) % values.size]
                            viewModel.applySettings { it.copy(unitWind = next) }
                        },
                    )
                }
                item {
                    CycleRow(
                        title = viewModel.tr("Pressure"),
                        valueLabel = when (settings.unitPressure) {
                            "mmhg" -> "mmHg"
                            "inhg" -> "inHg"
                            else -> "hPa"
                        },
                        onClick = {
                            val values = listOf("hpa", "mmhg", "inhg")
                            val next = values[(values.indexOf(settings.unitPressure) + 1) % values.size]
                            viewModel.applySettings { it.copy(unitPressure = next) }
                        },
                    )
                }
                item {
                    CycleRow(
                        title = viewModel.tr("Precipitation"),
                        valueLabel = if (settings.unitPrecipitation == "in") "in" else "mm",
                        onClick = {
                            viewModel.applySettings {
                                it.copy(
                                    unitPrecipitation = if (settings.unitPrecipitation == "mm") "in" else "mm",
                                )
                            }
                        },
                    )
                }
                item {
                    CycleRow(
                        title = viewModel.tr("Visibility"),
                        valueLabel = if (settings.unitVisibility == "km") "km" else "m",
                        onClick = {
                            viewModel.applySettings {
                                it.copy(
                                    unitVisibility = if (settings.unitVisibility == "m") "km" else "m",
                                )
                            }
                        },
                    )
                }
                item {
                    SwitchRow(
                        title = viewModel.tr("Autoplay"),
                        checked = settings.autoplay,
                        onChecked = { on -> viewModel.applySettings { it.copy(autoplay = on) } },
                    )
                }
                item {
                    SwitchRow(
                        title = viewModel.tr("Weather warnings"),
                        checked = settings.notifyWarnings,
                        onChecked = { on -> setNotify(on) { it.copy(notifyWarnings = on) } },
                    )
                }
                item {
                    SwitchRow(
                        title = viewModel.tr("Rain in the next hour"),
                        checked = settings.notifyRain,
                        onChecked = { on -> setNotify(on) { it.copy(notifyRain = on) } },
                    )
                }
                item {
                    SwitchRow(
                        title = viewModel.tr("Thunderstorm nearby"),
                        checked = settings.notifyStorms,
                        onChecked = { on -> setNotify(on) { it.copy(notifyStorms = on) } },
                    )
                }
                item {
                    SwitchRow(
                        title = viewModel.tr("Pollen"),
                        checked = settings.notifyPollen,
                        onChecked = { on -> setNotify(on) { it.copy(notifyPollen = on) } },
                    )
                }
                item {
                    SwitchRow(
                        title = viewModel.tr("Aurora"),
                        checked = settings.notifyAurora,
                        onChecked = { on -> setNotify(on) { it.copy(notifyAurora = on) } },
                    )
                }
                val notificationsOn = settings.notificationsEnabled()
                val permissionMissing = Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
                    ContextCompat.checkSelfPermission(
                        context,
                        Manifest.permission.POST_NOTIFICATIONS,
                    ) != android.content.pm.PackageManager.PERMISSION_GRANTED
                if (notificationsOn && permissionMissing) {
                    item {
                        Text(
                            text = viewModel.tr("Notifications are blocked in system settings"),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.error,
                            textAlign = TextAlign.Center,
                            modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp),
                        )
                    }
                }
                if (notificationsOn && waitingForLocation) {
                    item {
                        Text(
                            text = viewModel.tr("Background checks for your current location are paused until the app has a current location."),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            textAlign = TextAlign.Center,
                            modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp),
                        )
                    }
                }
                item {
                    Card(onClick = onBackToStart, modifier = Modifier.fillMaxWidth()) {
                        Text(text = viewModel.tr("Back to start"), style = MaterialTheme.typography.titleSmall)
                    }
                }
            }
            item { Spacer(modifier = Modifier.height(24.dp)) }
        }
    }
}

// --- Warnings & DWD report ---------------------------------------------------

@Composable
private fun WarningsOverlay(
    viewModel: WearViewModel,
    snapshot: FfiDashboardSnapshot?,
    reportOnly: Boolean,
    onDismiss: () -> Unit,
) {
    val listState = rememberScalingLazyListState()
    var report by remember { mutableStateOf<FfiReport?>(null) }
    LaunchedEffect(snapshot?.reportIssued) {
        report = withContext(Dispatchers.IO) { viewModel.report() }
    }
    SwipeToDismissBox(onDismissed = onDismiss) {
        ScreenScaffold(scrollState = listState) { contentPadding ->
            ScalingLazyColumn(
                state = listState,
                modifier = Modifier.fillMaxSize(),
                contentPadding = contentPadding,
            ) {
                item {
                    ListHeader {
                        Text(viewModel.tr(if (reportOnly) "Weather report" else "Warnings"))
                    }
                }
                if (!reportOnly) {
                    val alerts = snapshot?.alerts.orEmpty()
                    val note = snapshot?.alertsNote
                    if (note != null) {
                        item {
                            Text(
                                text = note,
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                textAlign = TextAlign.Center,
                            )
                        }
                    }
                    if (alerts.isEmpty()) {
                        if (note == null) {
                            item { Text(viewModel.tr("No warnings in your region")) }
                        }
                    } else {
                        items(alerts) { alert ->
                            Card(onClick = {}, modifier = Modifier.fillMaxWidth()) {
                                Column {
                                    Text(
                                        text = if (alert.isCancel) {
                                            viewModel.tr("All-clear")
                                        } else {
                                            alert.sourceLabel
                                        },
                                        style = MaterialTheme.typography.labelSmall,
                                        color = if (alert.isCancel) {
                                            MaterialTheme.colorScheme.onSurfaceVariant
                                        } else {
                                            MaterialTheme.colorScheme.error
                                        },
                                    )
                                    alert.areaDesc?.let { area ->
                                        Text(text = area, style = MaterialTheme.typography.labelSmall)
                                    }
                                    Text(
                                        text = alert.headline.ifBlank { alert.event },
                                        style = MaterialTheme.typography.titleSmall,
                                    )
                                    if (alert.description.isNotBlank()) {
                                        Text(
                                            text = alert.description,
                                            style = MaterialTheme.typography.bodySmall,
                                        )
                                    }
                                    if (alert.instruction.isNullOrBlank().not()) {
                                        Text(
                                            text = alert.instruction.orEmpty(),
                                            style = MaterialTheme.typography.bodySmall,
                                        )
                                    }
                                    if (alert.validity.isNotBlank()) {
                                        Text(
                                            text = alert.validity,
                                            style = MaterialTheme.typography.labelSmall,
                                        )
                                    }
                                    alert.senderName?.let { sender ->
                                        Text(text = sender, style = MaterialTheme.typography.labelSmall)
                                    }
                                }
                            }
                        }
                    }
                } else {
                    val headline = snapshot?.reportHeadline
                    val model = report
                    if (headline.isNullOrBlank() && model == null) {
                        item { Text(viewModel.tr("No data")) }
                    }
                    headline?.takeIf { it.isNotBlank() }?.let { text ->
                        item {
                            Card(onClick = {}, modifier = Modifier.fillMaxWidth()) {
                                Text(text = text, style = MaterialTheme.typography.bodyMedium)
                            }
                        }
                    }
                    model?.let { reportModel ->
                        if (reportModel.synoptic.isNotBlank()) {
                            item { ListHeader { Text(viewModel.tr("Synoptic situation")) } }
                            item {
                                Text(text = reportModel.synoptic, style = MaterialTheme.typography.bodySmall)
                            }
                        }
                        if (reportModel.warnShort.isNotBlank()) {
                            item { ListHeader { Text(viewModel.tr("Warnings (short term)")) } }
                            item {
                                Text(text = reportModel.warnShort, style = MaterialTheme.typography.bodySmall)
                            }
                        }
                        if (reportModel.warnMedium.isNotBlank()) {
                            item { ListHeader { Text(viewModel.tr("Warnings (medium term)")) } }
                            item {
                                Text(text = reportModel.warnMedium, style = MaterialTheme.typography.bodySmall)
                            }
                        }
                        items(reportModel.forecasts) { forecast ->
                            Column {
                                Text(text = forecast.label, style = MaterialTheme.typography.titleSmall)
                                Text(text = forecast.value, style = MaterialTheme.typography.bodySmall)
                            }
                        }
                    }
                }
                item { Spacer(modifier = Modifier.height(24.dp)) }
            }
        }
    }
}

@Composable
private fun RadarPage(viewModel: WearViewModel) {
    val state by viewModel.state.collectAsState()
    val frames = state.radarFrames
    var index by remember(frames) { mutableIntStateOf(initialFrameIndex(frames)) }
    var playing by remember { mutableStateOf(state.settings?.autoplay ?: false) }
    var zoom by remember { mutableStateOf(RADAR_DEFAULT_ZOOM) }
    val focusRequester = remember { FocusRequester() }
    val rotaryBehavior = remember {
        object : RotaryScrollableBehavior {
            override suspend fun kotlinx.coroutines.CoroutineScope.performScroll(
                timestampMillis: Long,
                delta: Float,
                inputDeviceId: Int,
                orientation: Orientation,
            ) {
                zoom = nextRadarZoom(zoom, delta)
            }
        }
    }
    val lifecycleOwner = LocalLifecycleOwner.current

    DisposableEffect(lifecycleOwner, state.settings?.autoplay) {
        val autoplay = state.settings?.autoplay ?: false
        val observer = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_PAUSE -> playing = false
                Lifecycle.Event.ON_RESUME -> playing = autoplay
                else -> Unit
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }

    LaunchedEffect(state.settings?.autoplay) {
        playing = state.settings?.autoplay ?: false
    }

    // Keyed by the frames: new frames also create a new `index` state.
    LaunchedEffect(playing, frames) {
        while (playing && frames.size > 1) {
            delay(500)
            index = (index + 1) % frames.size
        }
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .requestFocusOnHierarchyActive()
            .rotaryScrollable(
                behavior = rotaryBehavior,
                focusRequester = focusRequester,
            )
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
            ) { playing = !playing },
    ) {
        WearRadarMap(
            viewModel = viewModel,
            lat = state.lat,
            lon = state.lon,
            frameIndex = index,
            dataVersion = state.dataVersion,
            zoom = zoom,
            modifier = Modifier.fillMaxSize(),
        )
        val label = frameLabel(frames.getOrNull(index), viewModel::formatClock, viewModel::tr)
        if (label.isNotBlank()) {
            Text(
                text = label,
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .padding(top = 40.dp)
                    .background(Color.Black.copy(alpha = 0.45f), CircleShape)
                    .padding(horizontal = 10.dp, vertical = 3.dp),
                style = MaterialTheme.typography.labelSmall,
                color = Color.White,
            )
        }
        Text(
            text = "OpenFreeMap · © OpenMapTiles · Data from OpenStreetMap",
            style = MaterialTheme.typography.labelSmall.copy(fontSize = 9.sp, lineHeight = 11.sp),
            color = Color.White,
            textAlign = TextAlign.Center,
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .padding(bottom = 32.dp)
                .widthIn(max = 150.dp)
                .background(Color.Black.copy(alpha = 0.3f), CircleShape)
                .padding(horizontal = 8.dp, vertical = 2.dp),
        )
    }
}
