package io.github.bartkrauler.regenschirm.wear

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.graphics.Bitmap
import android.os.Build
import android.speech.RecognizerIntent
import android.view.MotionEvent
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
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
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.rotary.onRotaryScrollEvent
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.wear.compose.foundation.lazy.ScalingLazyColumn
import androidx.wear.compose.foundation.lazy.items
import androidx.wear.compose.foundation.lazy.itemsIndexed
import androidx.wear.compose.foundation.lazy.rememberScalingLazyListState
import androidx.wear.compose.foundation.pager.HorizontalPager
import androidx.wear.compose.foundation.pager.rememberPagerState
import androidx.wear.compose.foundation.requestFocusOnHierarchyActive
import androidx.wear.compose.material3.AnimatedPage
import androidx.wear.compose.material3.AppScaffold
import androidx.wear.compose.material3.Button
import androidx.wear.compose.material3.Card
import androidx.wear.compose.material3.CircularProgressIndicator
import androidx.wear.compose.material3.HorizontalPageIndicator
import androidx.wear.compose.material3.HorizontalPagerScaffold
import androidx.wear.compose.material3.ListHeader
import androidx.wear.compose.material3.MaterialTheme
import androidx.wear.compose.material3.PagerScaffoldDefaults
import androidx.wear.compose.material3.ScreenScaffold
import androidx.wear.compose.material3.SwipeToDismissBox
import androidx.wear.compose.material3.Text
import androidx.wear.compose.material3.TimeText
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import okhttp3.Cache
import okhttp3.OkHttpClient
import org.maplibre.android.MapLibre
import org.maplibre.android.camera.CameraPosition
import org.maplibre.android.geometry.LatLng
import org.maplibre.android.geometry.LatLngQuad
import org.maplibre.android.maps.MapLibreMapOptions
import org.maplibre.android.maps.MapView
import org.maplibre.android.maps.Style
import org.maplibre.android.style.layers.PropertyFactory
import org.maplibre.android.style.layers.RasterLayer
import org.maplibre.android.style.sources.ImageSource
import uniffi.regenschirm_ffi.FfiDashboardSnapshot
import uniffi.regenschirm_ffi.FfiMetricKind
import uniffi.regenschirm_ffi.FfiReport
import java.io.File
import java.time.Instant
import java.time.OffsetDateTime
import io.github.bartkrauler.regenschirm.core.conditionMsgid
import io.github.bartkrauler.regenschirm.core.metricIconRes
import io.github.bartkrauler.regenschirm.core.rgbaToBitmap
import io.github.bartkrauler.regenschirm.core.weatherIconRes

internal enum class WearPage { Now, Hourly, Daily, Measurements, Radar, History, Settings }

private sealed interface WearOverlay {
    data object Warnings : WearOverlay
    data class TileDetail(val kind: FfiMetricKind) : WearOverlay
}

@Composable
fun RegenschirmWearApp(viewModel: WearViewModel) {
    val state by viewModel.state.collectAsState()
    val snapshot = state.snapshot
    val pagerState = rememberPagerState(pageCount = { WearPage.entries.size })
    val scope = rememberCoroutineScope()
    var overlay by remember { mutableStateOf<WearOverlay?>(null) }

    BackHandler(enabled = overlay != null) { overlay = null }

    MaterialTheme {
        AppScaffold(timeText = { TimeText() }) {
            HorizontalPagerScaffold(
                pagerState = pagerState,
                pageIndicator = {
                    // The full-bleed radar reads better without dots over its controls.
                    if (overlay == null && pagerState.currentPage != WearPage.Radar.ordinal) {
                        HorizontalPageIndicator(pagerState = pagerState)
                    }
                },
            ) {
                HorizontalPager(
                    state = pagerState,
                    flingBehavior = PagerScaffoldDefaults.snapWithSpringFlingBehavior(
                        state = pagerState,
                    ),
                ) { page ->
                    AnimatedPage(pageIndex = page, pagerState = pagerState) {
                        when (WearPage.entries[page]) {
                            WearPage.Now -> NowPage(
                                viewModel = viewModel,
                                snapshot = snapshot,
                                loading = state.loading,
                                onWarnings = { overlay = WearOverlay.Warnings },
                            )
                            WearPage.Hourly -> HourlyPage(viewModel, snapshot)
                            WearPage.Daily -> DailyPage(viewModel, snapshot)
                            WearPage.Measurements -> MeasurementsPage(
                                viewModel = viewModel,
                                snapshot = snapshot,
                                onTile = { overlay = WearOverlay.TileDetail(it) },
                            )
                            WearPage.Radar -> RadarPage(
                                viewModel = viewModel,
                                isActive = pagerState.settledPage == page,
                            )
                            WearPage.History -> HistoryPage(
                                viewModel = viewModel,
                                isActive = pagerState.settledPage == page,
                            )
                            WearPage.Settings -> SettingsPage(viewModel) {
                                scope.launch {
                                    pagerState.animateScrollToPage(WearPage.Now.ordinal)
                                }
                            }
                        }
                    }
                }
            }
            overlay?.let { current ->
                when (current) {
                    WearOverlay.Warnings -> WarningsOverlay(
                        viewModel = viewModel,
                        snapshot = snapshot,
                    ) { overlay = null }
                    is WearOverlay.TileDetail -> TileDetailOverlay(
                        viewModel = viewModel,
                        kind = current.kind,
                    ) { overlay = null }
                }
            }
        }
    }
}

@Composable
private fun NowPage(
    viewModel: WearViewModel,
    snapshot: FfiDashboardSnapshot?,
    loading: Boolean,
    onWarnings: () -> Unit,
) {
    val listState = rememberScalingLazyListState()
    ScreenScaffold(scrollState = listState) { contentPadding ->
        ScalingLazyColumn(
            state = listState,
            modifier = Modifier.fillMaxSize(),
            contentPadding = contentPadding,
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            if (loading && snapshot == null) {
                item { CircularProgressIndicator() }
            } else if (snapshot == null) {
                item {
                    Column(horizontalAlignment = Alignment.CenterHorizontally) {
                        Text(
                            text = viewModel.tr("Could not load current weather"),
                            textAlign = TextAlign.Center,
                        )
                        Spacer(modifier = Modifier.height(8.dp))
                        Button(onClick = { viewModel.refresh() }) {
                            Text(viewModel.tr("Refresh"))
                        }
                    }
                }
            } else {
                item {
                    ListHeader {
                        Text(snapshot.place.ifBlank { viewModel.tr("Automatic") })
                    }
                }
                item {
                    Column(horizontalAlignment = Alignment.CenterHorizontally) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Image(
                                painter = painterResource(weatherIconRes(snapshot.icon)),
                                contentDescription = null,
                                modifier = Modifier.size(32.dp),
                            )
                            Spacer(modifier = Modifier.width(6.dp))
                            Text(
                                text = snapshot.tempText ?: "–",
                                style = MaterialTheme.typography.titleLarge,
                                fontWeight = FontWeight.Bold,
                            )
                        }
                        snapshot.condition?.let {
                            Text(
                                text = viewModel.tr(conditionMsgid(it)),
                                style = MaterialTheme.typography.bodySmall,
                            )
                        }
                    }
                }
                val activeAlerts = snapshot.alerts.filterNot { it.isCancel }
                val warning = activeAlerts.firstOrNull()
                if (warning != null) {
                    item {
                        Card(onClick = onWarnings, modifier = Modifier.fillMaxWidth()) {
                            Column {
                                Text(
                                    text = "⚠ ${warning.event.ifBlank { warning.headline }}",
                                    color = MaterialTheme.colorScheme.error,
                                    fontWeight = FontWeight.Bold,
                                )
                                if (activeAlerts.size > 1) {
                                    Text(
                                        text = "+${activeAlerts.size - 1}",
                                        style = MaterialTheme.typography.labelSmall,
                                    )
                                }
                            }
                        }
                    }
                } else {
                    item {
                        Card(onClick = onWarnings, modifier = Modifier.fillMaxWidth()) {
                            Text(
                                text = viewModel.tr("Weather report"),
                                style = MaterialTheme.typography.titleSmall,
                            )
                        }
                    }
                }
                item {
                    Column(horizontalAlignment = Alignment.CenterHorizontally) {
                        snapshot.feelsLikeText?.let { feels ->
                            Text(text = viewModel.tr("Feels like {temp}").replace("{temp}", feels))
                        }
                        val minMax = listOfNotNull(snapshot.todayMinText, snapshot.todayMaxText)
                        if (minMax.size == 2) {
                            Text(text = "${snapshot.todayMaxText} / ${snapshot.todayMinText}")
                        }
                        val wind = listOfNotNull(snapshot.windText, snapshot.gustText?.let { "($it)" })
                            .joinToString(" ")
                        if (wind.isNotBlank()) Text(text = wind)
                    }
                }
                if (!snapshot.rainNowcast.isNullOrBlank() || !snapshot.stormNowcast.isNullOrBlank()) {
                    item {
                        Column(horizontalAlignment = Alignment.CenterHorizontally) {
                            snapshot.rainNowcast?.let { Text(it) }
                            snapshot.stormNowcast?.let { Text(it) }
                        }
                    }
                }
                item {
                    Button(onClick = { viewModel.refresh() }) {
                        Text(viewModel.tr("Refresh"))
                    }
                }
            }
            item { Spacer(modifier = Modifier.height(24.dp)) }
        }
    }
}

@Composable
private fun HourlyPage(viewModel: WearViewModel, snapshot: FfiDashboardSnapshot?) {
    val listState = rememberScalingLazyListState()
    var selectedHour by remember { mutableStateOf<Int?>(null) }
    val state by viewModel.state.collectAsState()
    val hourSummaries = state.hourSummaries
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
                            val summary = hourSummaries.getOrNull(index).orEmpty()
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
                    Card(onClick = { onTile(tile.kind) }, modifier = Modifier.fillMaxWidth()) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Image(
                                painter = painterResource(metricIconRes(tile.kind)),
                                contentDescription = null,
                                modifier = Modifier.size(24.dp),
                            )
                            Spacer(modifier = Modifier.width(8.dp))
                            Column {
                                Text(text = tile.title, style = MaterialTheme.typography.bodySmall)
                                Text(text = tile.value, fontWeight = FontWeight.Bold)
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
                }
                item { Spacer(modifier = Modifier.height(24.dp)) }
            }
        }
    }
}

@Composable
private fun HistoryPage(viewModel: WearViewModel, isActive: Boolean) {
    val listState = rememberScalingLazyListState()
    val state by viewModel.state.collectAsState()
    LaunchedEffect(isActive, state.lat, state.lon) {
        if (isActive && state.lat != null) viewModel.loadHistoryIfNeeded()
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
    val voiceLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        val texts = result.data?.getStringArrayListExtra(RecognizerIntent.EXTRA_RESULTS)
        val query = texts?.firstOrNull()
        if (result.resultCode == Activity.RESULT_OK && !query.isNullOrBlank()) {
            viewModel.searchCity(query)
        }
    }
    val notificationPermission = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { }
    val askNotificationPermission = {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            notificationPermission.launch(Manifest.permission.POST_NOTIFICATIONS)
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
                        }) {
                            Text(viewModel.tr("Search city (voice)"))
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
                        title = viewModel.tr("Show state"),
                        checked = settings.showState,
                        onChecked = { on -> viewModel.applySettings { it.copy(showState = on) } },
                    )
                }
                item {
                    CycleRow(
                        title = viewModel.tr("Language"),
                        valueLabel = when (settings.language) {
                            "de" -> viewModel.tr("Deutsch")
                            "en" -> viewModel.tr("English")
                            else -> viewModel.tr("System")
                        },
                        onClick = {
                            val next = when (settings.language) {
                                "system" -> "de"
                                "de" -> "en"
                                else -> "system"
                            }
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
                        onChecked = { on ->
                            if (on) askNotificationPermission()
                            viewModel.applySettings { it.copy(notifyWarnings = on) }
                        },
                    )
                }
                item {
                    SwitchRow(
                        title = viewModel.tr("Rain in the next hour"),
                        checked = settings.notifyRain,
                        onChecked = { on ->
                            if (on) askNotificationPermission()
                            viewModel.applySettings { it.copy(notifyRain = on) }
                        },
                    )
                }
                item {
                    SwitchRow(
                        title = viewModel.tr("Thunderstorm nearby"),
                        checked = settings.notifyStorms,
                        onChecked = { on ->
                            if (on) askNotificationPermission()
                            viewModel.applySettings { it.copy(notifyStorms = on) }
                        },
                    )
                }
                item {
                    SwitchRow(
                        title = viewModel.tr("Pollen"),
                        checked = settings.notifyPollen,
                        onChecked = { on ->
                            if (on) askNotificationPermission()
                            viewModel.applySettings { it.copy(notifyPollen = on) }
                        },
                    )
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

@Composable
private fun SwitchRow(title: String, checked: Boolean, onChecked: (Boolean) -> Unit) {
    Card(onClick = { onChecked(!checked) }, modifier = Modifier.fillMaxWidth()) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(text = title, modifier = Modifier.weight(1f))
            Text(
                text = if (checked) "On" else "Off",
                fontWeight = FontWeight.Bold,
                color = if (checked) {
                    MaterialTheme.colorScheme.primary
                } else {
                    MaterialTheme.colorScheme.onSurfaceVariant
                },
            )
        }
    }
}

@Composable
private fun CycleRow(title: String, valueLabel: String, onClick: () -> Unit) {
    Card(onClick = onClick, modifier = Modifier.fillMaxWidth()) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(text = title, modifier = Modifier.weight(1f))
            Text(text = valueLabel, fontWeight = FontWeight.Bold)
        }
    }
}

// --- Warnings & DWD report ---------------------------------------------------

@Composable
private fun WarningsOverlay(
    viewModel: WearViewModel,
    snapshot: FfiDashboardSnapshot?,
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
                item { ListHeader { Text(viewModel.tr("Warnings")) } }
                val alerts = snapshot?.alerts.orEmpty()
                if (alerts.isEmpty()) {
                    item { Text(viewModel.tr("No warnings in your region")) }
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
                                alert.senderName?.let { sender ->
                                    Text(text = sender, style = MaterialTheme.typography.labelSmall)
                                }
                            }
                        }
                    }
                }
                snapshot?.reportHeadline?.let { headline ->
                    item {
                        Card(onClick = {}, modifier = Modifier.fillMaxWidth()) {
                            Text(text = headline, style = MaterialTheme.typography.bodyMedium)
                        }
                    }
                }
                report?.let { model ->
                    if (model.synoptic.isNotBlank()) {
                        item { ListHeader { Text(viewModel.tr("Synoptic situation")) } }
                        item { Text(text = model.synoptic, style = MaterialTheme.typography.bodySmall) }
                    }
                    if (model.warnShort.isNotBlank()) {
                        item { ListHeader { Text(viewModel.tr("Warnings (short term)")) } }
                        item { Text(text = model.warnShort, style = MaterialTheme.typography.bodySmall) }
                    }
                    if (model.warnMedium.isNotBlank()) {
                        item { ListHeader { Text(viewModel.tr("Warnings (medium term)")) } }
                        item { Text(text = model.warnMedium, style = MaterialTheme.typography.bodySmall) }
                    }
                    items(model.forecasts) { forecast ->
                        Column {
                            Text(text = forecast.label, style = MaterialTheme.typography.titleSmall)
                            Text(text = forecast.value, style = MaterialTheme.typography.bodySmall)
                        }
                    }
                }
                item { Spacer(modifier = Modifier.height(24.dp)) }
            }
        }
    }
}

// --- Compact radar -----------------------------------------------------------

internal const val RADAR_DEFAULT_ZOOM = 9.0
internal const val RADAR_MIN_ZOOM = 7.0
internal const val RADAR_MAX_ZOOM = 11.5

/** Maps rotary crown movement onto a clamped radar zoom step. */
internal fun nextRadarZoom(currentZoom: Double, verticalScrollPixels: Float): Double =
    (currentZoom + verticalScrollPixels / 200.0).coerceIn(RADAR_MIN_ZOOM, RADAR_MAX_ZOOM)

@Volatile
private var wearMapLibreInitialized = false

private fun initWearMapLibre(context: android.content.Context) {
    synchronized(WearScreensKtLock) {
        if (wearMapLibreInitialized) return
        MapLibre.getInstance(context.applicationContext)
        val client = OkHttpClient.Builder()
            .addInterceptor { chain ->
                chain.proceed(
                    chain.request().newBuilder()
                        .header(
                            "User-Agent",
                            "Regenschirm/1.4.0 (+https://github.com/bartkrauler/Regenschirm)",
                        )
                        .build(),
                )
            }
            .cache(Cache(File(context.cacheDir, "maplibre-cache"), 10L * 1024 * 1024))
            .build()
        org.maplibre.android.module.http.HttpRequestUtil.setOkHttpClient(client)
        wearMapLibreInitialized = true
    }
}

private val WearScreensKtLock = Any()

@Composable
private fun RadarPage(viewModel: WearViewModel, isActive: Boolean) {
    val state by viewModel.state.collectAsState()
    val frames = state.radarFrames
    var index by remember(frames) { mutableIntStateOf(initialFrameIndex(frames)) }
    var playing by remember { mutableStateOf(state.settings?.autoplay ?: false) }
    var zoom by remember { mutableStateOf(RADAR_DEFAULT_ZOOM) }
    val lifecycleOwner = LocalLifecycleOwner.current

    DisposableEffect(lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_PAUSE) playing = false
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }

    LaunchedEffect(isActive, state.settings?.autoplay) {
        playing = isActive && (state.settings?.autoplay ?: false)
    }

    LaunchedEffect(playing, isActive, frames.size) {
        while (playing && isActive && frames.size > 1) {
            delay(500)
            index = (index + 1) % frames.size
        }
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .requestFocusOnHierarchyActive()
            .onRotaryScrollEvent { event ->
                zoom = nextRadarZoom(zoom, event.verticalScrollPixels)
                true
            }
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
            ) { playing = !playing },
    ) {
        WearRadarMap(
            viewModel = viewModel,
            lat = state.lat,
            lon = state.lon,
            frames = frames,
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

internal fun initialFrameIndex(timestamps: List<String>): Int {
    if (timestamps.isEmpty()) return 0
    val now = Instant.now()
    var index = 0
    timestamps.forEachIndexed { i, ts ->
        runCatching {
            if (!OffsetDateTime.parse(ts).toInstant().isAfter(now)) index = i
        }
    }
    return index
}

internal fun frameLabel(
    timestamp: String?,
    clock: (String) -> String,
    tr: (String) -> String,
): String {
    if (timestamp == null) return ""
    val parsed = runCatching { OffsetDateTime.parse(timestamp) }.getOrNull() ?: return timestamp
    val time = clock(timestamp)
    val diffMin = (parsed.toInstant().epochSecond - Instant.now().epochSecond) / 60
    return if (diffMin > 0) {
        "$time · +$diffMin ${tr("min")}"
    } else if (diffMin < 0) {
        "$time · -${-diffMin} ${tr("min")}"
    } else {
        "$time · ${tr("now")}"
    }
}

private data class WearRadarFrame(
    val bitmap: Bitmap,
    val north: Double,
    val east: Double,
    val south: Double,
    val west: Double,
)

@Composable
private fun WearRadarMap(
    viewModel: WearViewModel,
    lat: Double?,
    lon: Double?,
    frames: List<String>,
    frameIndex: Int,
    dataVersion: Int,
    zoom: Double,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    var mapView by remember { mutableStateOf<MapView?>(null) }
    var mapLibreMap by remember { mutableStateOf<org.maplibre.android.maps.MapLibreMap?>(null) }
    var style by remember { mutableStateOf<Style?>(null) }
    // Replaced views must not receive lifecycle or async map callbacks anymore.
    val destroyedViews = remember {
        java.util.Collections.newSetFromMap(java.util.WeakHashMap<MapView, Boolean>())
    }
    fun destroyOnce(view: MapView) {
        if (destroyedViews.add(view)) {
            view.onPause()
            view.onStop()
            view.onDestroy()
        }
    }
    // Playback at 2 fps would otherwise re-decode and reproject every frame.
    val bitmapCache = remember(lat, lon, frames) { object : LinkedHashMap<Int, WearRadarFrame>(8, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<Int, WearRadarFrame>) = size > 8
    } }

    DisposableEffect(mapView, lifecycleOwner) {
        val view = mapView
        if (view == null || view in destroyedViews) {
            onDispose { }
        } else {
            view.onStart()
            view.onResume()
            val observer = LifecycleEventObserver { _, event ->
                when (event) {
                    Lifecycle.Event.ON_START -> if (view !in destroyedViews) view.onStart()
                    Lifecycle.Event.ON_RESUME -> if (view !in destroyedViews) view.onResume()
                    Lifecycle.Event.ON_PAUSE -> if (view !in destroyedViews) view.onPause()
                    Lifecycle.Event.ON_STOP -> if (view !in destroyedViews) view.onStop()
                    Lifecycle.Event.ON_DESTROY -> destroyOnce(view)
                    else -> Unit
                }
            }
            lifecycleOwner.lifecycle.addObserver(observer)
            onDispose {
                lifecycleOwner.lifecycle.removeObserver(observer)
                if (view !in destroyedViews) {
                    view.onPause()
                    view.onStop()
                }
            }
        }
    }

    LaunchedEffect(style, frameIndex, dataVersion) {
        val cached = synchronized(bitmapCache) { bitmapCache[frameIndex] }
        val frame = cached ?: withContext(Dispatchers.IO) {
            viewModel.renderRadarFrame(frameIndex)?.let { o ->
                rgbaToBitmap(o.rgba, o.width.toInt(), o.height.toInt())?.let { bitmap ->
                    WearRadarFrame(
                        bitmap = bitmap,
                        north = o.north, east = o.east, south = o.south, west = o.west,
                    )
                }
            }
        }?.also { decoded -> synchronized(bitmapCache) { bitmapCache[frameIndex] = decoded } }
        val current = style ?: return@LaunchedEffect
        val layer = current.getLayer("wear-radar-layer")
        if (frame == null) {
            // No frame (outside radar coverage) must also hide the old overlay.
            layer?.setProperties(
                PropertyFactory.visibility(org.maplibre.android.style.layers.Property.NONE),
            )
            return@LaunchedEffect
        }
        val quad = LatLngQuad(
            LatLng(frame.north, frame.west),
            LatLng(frame.north, frame.east),
            LatLng(frame.south, frame.east),
            LatLng(frame.south, frame.west),
        )
        @Suppress("UNCHECKED_CAST")
        var source = current.getSourceAs<ImageSource>("wear-radar")
        if (source == null) {
            source = ImageSource("wear-radar", quad, frame.bitmap)
            current.addSource(source)
            val belowId = current.layers.firstOrNull {
                it.id.contains("label") || it.id.contains("place")
            }?.id
            val raster = RasterLayer("wear-radar-layer", "wear-radar").apply {
                setProperties(PropertyFactory.rasterOpacity(0.92f))
            }
            if (belowId != null && current.getLayer(belowId) != null) {
                current.addLayerBelow(raster, belowId)
            } else {
                current.addLayer(raster)
            }
        } else {
            source.setCoordinates(quad)
            source.setImage(frame.bitmap)
        }
        current.getLayer("wear-radar-layer")?.setProperties(
            PropertyFactory.visibility(org.maplibre.android.style.layers.Property.VISIBLE),
        )
    }

    LaunchedEffect(mapLibreMap, lat, lon, zoom) {
        val map = mapLibreMap ?: return@LaunchedEffect
        if (lat != null && lon != null) {
            map.cameraPosition = CameraPosition.Builder()
                .target(LatLng(lat, lon))
                .zoom(zoom)
                .build()
        }
    }

    Box(modifier = modifier) {
        AndroidView(
            factory = { ctx ->
                initWearMapLibre(ctx)
                val options = MapLibreMapOptions.createFromAttributes(ctx).textureMode(true)
                object : MapView(ctx, options) {
                    // Radar is zoom-only: never pan, rotate or tilt, and let the
                    // pager handle horizontal swipes over the map.
                    override fun dispatchTouchEvent(ev: MotionEvent?): Boolean = false
                }.also { view ->
                    mapView = view
                    view.addOnDidFailLoadingMapListener { error ->
                        android.util.Log.e("RegenschirmWear", "map load failed: $error")
                    }
                    @Suppress("DEPRECATION")
                    view.onCreate(null)
                    view.getMapAsync { map ->
                        if (view in destroyedViews || mapView !== view) return@getMapAsync
                        mapLibreMap = map
                        // The attribution line below the map replaces these.
                        map.uiSettings.isLogoEnabled = false
                        map.uiSettings.isAttributionEnabled = false
                        map.uiSettings.setAllGesturesEnabled(false)
                        map.setMinZoomPreference(RADAR_MIN_ZOOM)
                        map.setMaxZoomPreference(RADAR_MAX_ZOOM)
                        if (lat != null && lon != null) {
                            map.cameraPosition = CameraPosition.Builder()
                                .target(LatLng(lat, lon))
                                .zoom(zoom)
                                .build()
                        }
                        map.setStyle(
                            Style.Builder().fromUri("https://tiles.openfreemap.org/styles/fiord"),
                        ) { loadedStyle ->
                            if (view in destroyedViews || mapView !== view) return@setStyle
                            style = loadedStyle
                        }
                    }
                }
            },
            onRelease = { view ->
                destroyOnce(view)
                if (mapView === view) {
                    mapView = null
                    mapLibreMap = null
                    style = null
                }
            },
            modifier = Modifier.fillMaxSize(),
        )
    }
}
