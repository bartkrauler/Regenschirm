/**
 * Single-activity phone UI. Hosts the Compose dashboard, resolves widget
 * deep links (metric detail sheet / radar focus via intent extras) and asks
 * for coarse location permission only while automatic location is active.
 * All state, FFI access and background scheduling live in [WeatherViewModel].
 */
package io.github.bartkrauler.regenschirm

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.CalendarMonth
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.MyLocation
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import kotlinx.coroutines.launch
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import uniffi.regenschirm_ffi.FfiBriefingTarget
import uniffi.regenschirm_ffi.FfiMetricKind
import uniffi.regenschirm_ffi.FfiSource
import io.github.bartkrauler.regenschirm.ui.AlertsSection
import io.github.bartkrauler.regenschirm.ui.DailyCard
import io.github.bartkrauler.regenschirm.ui.HistorySheet
import io.github.bartkrauler.regenschirm.ui.MetricDetailSheet
import io.github.bartkrauler.regenschirm.ui.MetricsGrid
import io.github.bartkrauler.regenschirm.ui.storageKey
import io.github.bartkrauler.regenschirm.ui.ReportSheet
import io.github.bartkrauler.regenschirm.ui.SettingsScreen
import io.github.bartkrauler.regenschirm.ui.HeroCard
import io.github.bartkrauler.regenschirm.ui.HourlyCard
import io.github.bartkrauler.regenschirm.ui.LocationSheet
import io.github.bartkrauler.regenschirm.ui.RadarCard
import io.github.bartkrauler.regenschirm.ui.WeatherViewModel
import io.github.bartkrauler.regenschirm.ui.theme.RegenschirmTheme
import io.github.bartkrauler.regenschirm.ui.theme.isHighContrast

class MainActivity : ComponentActivity() {

    private val viewModel: WeatherViewModel by viewModels()
    private val deepLinkMetric = mutableStateOf<FfiMetricKind?>(null)
    private val focusRadarToken = mutableIntStateOf(0)

    companion object {
        const val EXTRA_METRIC_KIND = "io.github.bartkrauler.regenschirm.EXTRA_METRIC_KIND"
        const val EXTRA_FOCUS_RADAR = "io.github.bartkrauler.regenschirm.EXTRA_FOCUS_RADAR"
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        handleDeepLinks(intent)
        setContent {
            RegenschirmApp(viewModel, deepLinkMetric, focusRadarToken)
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handleDeepLinks(intent)
    }

    // Widgets use openAppAction()/radarRemoteViews() to pass these extras; both
    // cold starts and taps into an existing task arrive here (or onNewIntent).
    private fun handleDeepLinks(intent: Intent?) {
        if (intent == null) return
        intent.getStringExtra(EXTRA_METRIC_KIND)?.let { key ->
            metricKindFromKey(key)?.let { deepLinkMetric.value = it }
        }
        if (intent.getBooleanExtra(EXTRA_FOCUS_RADAR, false)) {
            focusRadarToken.value += 1
        }
    }

    private fun metricKindFromKey(key: String): FfiMetricKind? =
        FfiMetricKind.entries.firstOrNull { it.storageKey() == key }

    override fun onResume() {
        super.onResume()
        viewModel.onResume()
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun RegenschirmApp(
    viewModel: WeatherViewModel,
    externalDetail: MutableState<FfiMetricKind?>,
    externalRadarFocus: MutableState<Int>,
) {
    val state by viewModel.state.collectAsState()
    val settings = state.settings
    val snapshot = state.snapshot
    // Ask for location only when automatic location is actually used, never in
    // manual-city mode. Keyed on the mode so a later switch to auto asks too.
    val context = LocalContext.current
    val locationPermission = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted -> if (granted) viewModel.onPermissionGranted() }
    LaunchedEffect(settings?.locationMode) {
        val mode = settings?.locationMode ?: return@LaunchedEffect
        val granted = ContextCompat.checkSelfPermission(
            context, Manifest.permission.ACCESS_COARSE_LOCATION,
        ) == PackageManager.PERMISSION_GRANTED
        if (mode != "city" && !granted) {
            locationPermission.launch(Manifest.permission.ACCESS_COARSE_LOCATION)
        }
    }
    var showLocationSheet by remember { mutableStateOf(false) }
    var showHistory by remember { mutableStateOf(false) }
    var showReport by remember { mutableStateOf(false) }
    var showSettings by remember { mutableStateOf(false) }
    var settingsTab by remember { mutableIntStateOf(0) }
    var detailKind by remember { mutableStateOf<uniffi.regenschirm_ffi.FfiMetricKind?>(null) }
    val uriHandler = LocalUriHandler.current
    val openTile: (uniffi.regenschirm_ffi.FfiMetricTile) -> Unit = { tile ->
        val link = tile.linkUrl
        if (link != null) {
            runCatching { uriHandler.openUri(link) }
        } else {
            detailKind = tile.kind
        }
    }
    var radarFocusToken by remember { mutableStateOf(0) }
    var wideLayout by remember { mutableStateOf(false) }
    val radarRequester = remember { androidx.compose.foundation.relocation.BringIntoViewRequester() }
    val hourlyRequester = remember { androidx.compose.foundation.relocation.BringIntoViewRequester() }
    val alertsRequester = remember { androidx.compose.foundation.relocation.BringIntoViewRequester() }
    var hourlyFocusToken by remember { mutableIntStateOf(0) }
    val coroutineScope = androidx.compose.runtime.rememberCoroutineScope()
    val snackbarHostState = remember { SnackbarHostState() }
    LaunchedEffect(state.error) {
        state.error?.let {
            snackbarHostState.showSnackbar(it)
            viewModel.clearError()
        }
    }
    val focusRadar: () -> Unit = {
        radarFocusToken++
        if (!wideLayout) {
            coroutineScope.launch { radarRequester.bringIntoView() }
        }
    }
    val focusPrecipitation: () -> Unit = {
        hourlyFocusToken++
        if (!wideLayout) {
            coroutineScope.launch { hourlyRequester.bringIntoView() }
        }
    }
    LaunchedEffect(externalDetail.value) {
        externalDetail.value?.let {
            detailKind = it
            externalDetail.value = null
        }
    }
    LaunchedEffect(externalRadarFocus.value, snapshot != null) {
        if (externalRadarFocus.value > 0 && snapshot != null) {
            focusRadar()
            externalRadarFocus.value = 0
        }
    }
    val highContrast = isHighContrast(androidx.compose.ui.platform.LocalContext.current)

    RegenschirmTheme(
        colorSchemeSetting = settings?.colorScheme ?: "system",
        weatherBackground = settings?.weatherBackground ?: true,
        backdropIcon = snapshot?.icon,
        hasActiveCivilAlert = snapshot?.hasActiveCivilAlert == true,
    ) {
        Scaffold(
            containerColor = Color.Transparent,
            contentColor = MaterialTheme.colorScheme.onBackground,
            snackbarHost = { SnackbarHost(snackbarHostState) },
            topBar = {
                Column {
                    TopAppBar(
                        colors = TopAppBarDefaults.topAppBarColors(containerColor = Color.Transparent),
                        title = {
                            Row(
                                modifier = Modifier
                                    .clip(RoundedCornerShape(12.dp))
                                    .clickable(
                                        role = Role.Button,
                                        onClickLabel = viewModel.tr("Choose location"),
                                        onClick = { showLocationSheet = true },
                                    )
                                    .padding(horizontal = 4.dp, vertical = 10.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                if (settings?.locationMode != "city") {
                                    Icon(
                                        imageVector = Icons.Filled.MyLocation,
                                        contentDescription = viewModel.tr("Automatic"),
                                        tint = MaterialTheme.colorScheme.onSurfaceVariant,
                                        modifier = Modifier.size(18.dp),
                                    )
                                    Spacer(modifier = Modifier.width(4.dp))
                                }
                                Text(
                                    text = snapshot?.place?.ifBlank { viewModel.tr("Regenschirm") }
                                        ?: viewModel.tr("Regenschirm"),
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                    modifier = Modifier.weight(1f, fill = false),
                                )
                                Spacer(modifier = Modifier.width(4.dp))
                                Icon(
                                    imageVector = Icons.Filled.KeyboardArrowDown,
                                    contentDescription = null,
                                    tint = MaterialTheme.colorScheme.onSurfaceVariant,
                                    modifier = Modifier.size(22.dp),
                                )
                            }
                        },
                        actions = {
                            if (snapshot?.capabilities?.history != false) {
                                IconButton(onClick = { showHistory = true }) {
                                    Icon(
                                        Icons.Filled.CalendarMonth,
                                        contentDescription = viewModel.tr("Past weather"),
                                    )
                                }
                            }
                            IconButton(
                                onClick = {
                                    settingsTab = 0
                                    showSettings = true
                                },
                            ) {
                                Icon(
                                    Icons.Filled.Settings,
                                    contentDescription = viewModel.tr("Settings"),
                                )
                            }
                        },
                    )
                }
            },
        ) { padding ->
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(padding),
            ) {
                PullToRefreshBox(
                    isRefreshing = state.refreshing,
                    onRefresh = { viewModel.refreshAll() },
                    modifier = Modifier.fillMaxSize(),
                ) {
                    if (state.loading && snapshot == null) {
                        Box(modifier = Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                            CircularProgressIndicator()
                        }
                    } else if (snapshot == null) {
                        Box(
                            modifier = Modifier
                                .fillMaxSize()
                                .padding(24.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                                Text(
                                    text = state.error ?: viewModel.tr("Could not load current weather"),
                                    style = MaterialTheme.typography.bodyLarge,
                                )
                                Spacer(modifier = Modifier.height(12.dp))
                                androidx.compose.material3.Button(onClick = { viewModel.refreshAll() }) {
                                    Text(viewModel.tr("Refresh"))
                                }
                            }
                        }
                    } else {
                        val heroItem: @Composable () -> Unit = {
                            Spacer(modifier = Modifier.height(4.dp))
                            HeroCard(
                                snapshot = snapshot,
                                tr = viewModel::tr,
                                trFmt = { id, pair -> viewModel.trFmt(id, pair) },
                                onBriefingClick = { target ->
                                    when (target) {
                                        FfiBriefingTarget.Alerts ->
                                            coroutineScope.launch { alertsRequester.bringIntoView() }
                                        FfiBriefingTarget.Radar -> focusRadar()
                                        FfiBriefingTarget.Precipitation -> focusPrecipitation()
                                        is FfiBriefingTarget.Metric -> detailKind = target.kind
                                        FfiBriefingTarget.Report -> showReport = true
                                    }
                                },
                                onTileClick = openTile,
                                onTileTogglePin = { viewModel.toggleTilePinKey(it.storageKey()) },
                            )
                        }
                        val civilBanner: @Composable () -> Unit = {
                            // Only in high contrast: normally the red backdrop,
                            // briefing pill and alert card already carry it.
                            if (snapshot.hasActiveCivilAlert && highContrast) {
                                Row(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clip(RoundedCornerShape(16.dp))
                                        .background(MaterialTheme.colorScheme.errorContainer)
                                        .padding(horizontal = 14.dp, vertical = 12.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    Icon(
                                        Icons.Filled.Warning,
                                        contentDescription = null,
                                        tint = MaterialTheme.colorScheme.onErrorContainer,
                                        modifier = Modifier.size(22.dp),
                                    )
                                    Spacer(modifier = Modifier.width(10.dp))
                                    Text(
                                        text = snapshot.briefing?.text
                                            ?: viewModel.tr("Warnings"),
                                        style = MaterialTheme.typography.bodyMedium,
                                        fontWeight = androidx.compose.ui.text.font.FontWeight.SemiBold,
                                        color = MaterialTheme.colorScheme.onErrorContainer,
                                    )
                                }
                            }
                        }
                        val hourlySection: @Composable () -> Unit = {
                            Column(modifier = Modifier.bringIntoViewRequester(hourlyRequester)) {
                                SectionTitle(viewModel.tr("Next 48 hours"))
                                Spacer(modifier = Modifier.height(6.dp))
                                HourlyCard(
                                    snapshot = snapshot,
                                    tangents = state.tangents,
                                    overviewWeather = state.overviewWeather,
                                    overviewWind = state.overviewWind,
                                    hourSummaries = state.hourSummaries,
                                    tr = viewModel::tr,
                                    precipitationFocusToken = hourlyFocusToken,
                                )
                            }
                        }
                        val radarSection: @Composable () -> Unit = {
                            Column {
                                SectionTitle(
                                    viewModel.tr(
                                        if (snapshot.capabilities.radar) "Precipitation radar" else "Weather map",
                                    ),
                                )
                                Spacer(modifier = Modifier.height(6.dp))
                                val darkTheme = when (settings?.colorScheme) {
                                    "dark" -> true
                                    "light" -> false
                                    else -> isSystemInDarkTheme()
                                }
                                RadarCard(
                                    viewModel = viewModel,
                                    lat = state.lat,
                                    lon = state.lon,
                                    radarFrames = state.radarFrames,
                                    radarLoading = state.radarLoading,
                                    decimalComma = snapshot.decimalComma,
                                    dark = darkTheme,
                                    autoplay = settings?.autoplay ?: false,
                                    mapShowWarnings = settings?.mapShowWarnings ?: true,
                                    hasRadar = snapshot.capabilities.radar,
                                    hasStorms = snapshot.capabilities.storms,
                                    hasWarnings = snapshot.capabilities.warningMap,
                                    hasSatellite = snapshot.capabilities.mapLayers,
                                    hasStations = snapshot.capabilities.station,
                                    hasRoadWeather = snapshot.capabilities.roadWeather,
                                    hasPrecipType = snapshot.capabilities.precipTypeRadar,
                                    radarCoverage = settings?.radarCoverage.orEmpty(),
                                    hasWindFlow = snapshot.capabilities.windParticles,
                                    quotaNote = snapshot.radarQuotaNote,
                                    focusToken = radarFocusToken,
                                    dataVersion = state.dataVersion,
                                    tr = viewModel::tr,
                                    modifier = Modifier.bringIntoViewRequester(radarRequester),
                                )
                            }
                        }
                        val dailyItem: @Composable () -> Unit = {
                            Column {
                                SectionTitle(viewModel.tr("Next days"))
                                Spacer(modifier = Modifier.height(6.dp))
                                DailyCard(
                                    daily = snapshot.daily,
                                    tr = viewModel::tr,
                                    extended = snapshot.outlookExtended,
                                )
                            }
                        }
                        val alertsItem: @Composable () -> Unit = {
                            Box(modifier = Modifier.bringIntoViewRequester(alertsRequester)) {
                                AlertsSection(
                                    alerts = snapshot.alerts,
                                    advisories = snapshot.externalAdvisories,
                                    tr = viewModel::tr,
                                    note = snapshot.alertsNote,
                                )
                            }
                        }
                        val detailsItem: @Composable () -> Unit = {
                            Column {
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    horizontalArrangement = Arrangement.SpaceBetween,
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    Text(
                                        text = viewModel.tr("Details"),
                                        style = MaterialTheme.typography.titleMedium,
                                        fontWeight = androidx.compose.ui.text.font.FontWeight.SemiBold,
                                        color = MaterialTheme.colorScheme.onBackground,
                                        modifier = Modifier.padding(start = 4.dp),
                                    )
                                    TextButton(
                                        onClick = {
                                            settingsTab = 1
                                            showSettings = true
                                        },
                                    ) {
                                        Text(viewModel.tr("Customize"))
                                    }
                                }
                                MetricsGrid(
                                    snapshot = snapshot,
                                    onTileClick = openTile,
                                    onTileTogglePin = { viewModel.toggleTilePinKey(it.storageKey()) },
                                )
                            }
                        }
                        val sourcesItem: @Composable () -> Unit = {
                            SourcesFooter(snapshot.sources, viewModel::tr)
                        }
                        BoxWithConstraints(modifier = Modifier.fillMaxSize()) {
                            val wide = maxWidth >= 600.dp
                            LaunchedEffect(wide) { wideLayout = wide }
                            if (wide) {
                                Column(
                                    modifier = Modifier
                                        .fillMaxSize()
                                        .verticalScroll(rememberScrollState())
                                        .padding(horizontal = 12.dp),
                                    verticalArrangement = Arrangement.spacedBy(12.dp),
                                ) {
                                    civilBanner()
                                    heroItem()
                                    if (snapshot.alerts.isNotEmpty() || snapshot.alertsNote != null || snapshot.externalAdvisories.isNotEmpty()) alertsItem()
                                    Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                                        Column(
                                            modifier = Modifier.weight(1f),
                                            verticalArrangement = Arrangement.spacedBy(12.dp),
                                        ) {
                                            hourlySection()
                                            dailyItem()
                                        }
                                        Column(
                                            modifier = Modifier.weight(1f),
                                            verticalArrangement = Arrangement.spacedBy(12.dp),
                                        ) {
                                            if (snapshot.capabilities.hasMap) {
                                                radarSection()
                                            }
                                        }
                                    }
                                    detailsItem()
                                    sourcesItem()
                                }
                            } else {
                                Column(
                                    modifier = Modifier
                                        .fillMaxSize()
                                        .verticalScroll(rememberScrollState())
                                        .padding(horizontal = 12.dp),
                                    verticalArrangement = Arrangement.spacedBy(12.dp),
                                ) {
                                    civilBanner()
                                    heroItem()
                                    if (snapshot.alerts.isNotEmpty() || snapshot.alertsNote != null || snapshot.externalAdvisories.isNotEmpty()) alertsItem()
                                    hourlySection()
                                    if (snapshot.capabilities.hasMap) {
                                        radarSection()
                                    }
                                    dailyItem()
                                    detailsItem()
                                    sourcesItem()
                                }
                            }
                        }
                    }
                }
            }
        }

        if (showLocationSheet) {
            LocationSheet(
                viewModel = viewModel,
                onDismiss = { showLocationSheet = false },
            )
        }

        if (showHistory) {
            HistorySheet(
                viewModel = viewModel,
                onDismiss = { showHistory = false },
            )
        }
        if (showReport) {
            ReportSheet(viewModel = viewModel, onDismiss = { showReport = false })
        }
        if (showSettings) {
            SettingsScreen(
                viewModel = viewModel,
                initialTab = settingsTab,
                onClose = { showSettings = false },
            )
        }
        detailKind?.let { kind ->
            MetricDetailSheet(
                viewModel = viewModel,
                kind = kind,
                onDismiss = { detailKind = null },
            )
        }
    }
}

@Composable
private fun SectionTitle(text: String) {
    Text(
        text = text,
        style = MaterialTheme.typography.titleMedium,
        fontWeight = androidx.compose.ui.text.font.FontWeight.SemiBold,
        color = MaterialTheme.colorScheme.onBackground,
        modifier = Modifier.padding(start = 4.dp),
    )
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun SourcesFooter(
    sources: List<FfiSource>,
    tr: (String) -> String,
) {
    if (sources.isEmpty()) return
    val uriHandler = LocalUriHandler.current
    Column(modifier = Modifier.fillMaxWidth().padding(vertical = 8.dp)) {
        Text(
            text = tr("Sources: {links}").replace("{links}", "").trimEnd(),
            style = MaterialTheme.typography.labelSmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            sources.forEach { source ->
                Text(
                    text = source.name,
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.primary,
                    modifier = Modifier.clickable {
                        // Throws when no app can open the link.
                        runCatching { uriHandler.openUri(source.url) }
                    },
                )
            }
        }
    }
}
