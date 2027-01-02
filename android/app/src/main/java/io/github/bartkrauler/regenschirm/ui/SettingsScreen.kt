/**
 * Settings overlay with General / Tiles / Notifications tabs, backed by the
 * core's [FfiAppSettings] and [SettingsRepository] mutations. Notification
 * toggles wait for the Android 13+ POST_NOTIFICATIONS prompt before switching
 * on; tile keys match the core's storage keys (see MetricKeys.kt).
 */
package io.github.bartkrauler.regenschirm.ui

import android.Manifest
import android.content.pm.PackageManager
import android.os.Build
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.PushPin
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.outlined.PushPin
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExposedDropdownMenuBox
import androidx.compose.material3.ExposedDropdownMenuDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedIconToggleButton
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Switch
import androidx.compose.material3.Tab
import androidx.compose.material3.TabRow
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import io.github.bartkrauler.regenschirm.BuildConfig
import io.github.bartkrauler.regenschirm.core.backgroundCheckWaitingForLocation
import io.github.bartkrauler.regenschirm.core.notificationsEnabled
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.regenschirm_ffi.FfiMetricKind
import uniffi.regenschirm_ffi.formatPlaceName
import io.github.bartkrauler.regenschirm.core.metricIconRes

private val tileGroups: List<Pair<String, List<Pair<FfiMetricKind, String>>>> = listOf(
    "Weather" to listOf(
        FfiMetricKind.WIND to "wind",
        FfiMetricKind.HUMIDITY to "humidity",
        FfiMetricKind.PRESSURE to "pressure",
        FfiMetricKind.VISIBILITY to "visibility",
        FfiMetricKind.CLOUD_COVER to "cloud-cover",
        FfiMetricKind.PRECIPITATION to "precipitation",
        FfiMetricKind.SUNSHINE to "sunshine",
    ),
    "Sun and moon" to listOf(
        FfiMetricKind.SUN to "sun",
        FfiMetricKind.MOON to "moon",
    ),
    "Air quality" to listOf(
        FfiMetricKind.AIR_QUALITY to "air-quality",
        FfiMetricKind.UV_INDEX to "uv-index",
    ),
    "Health and hazards" to listOf(
        FfiMetricKind.POLLEN to "pollen",
        FfiMetricKind.BIOWETTER to "biowetter",
        FfiMetricKind.FIRE_DANGER to "fire-danger",
        FfiMetricKind.FLOOD to "flood",
        FfiMetricKind.AURORA to "aurora",
        FfiMetricKind.AVALANCHE to "avalanche",
    ),
)

// Msgids identical to the core `kind_title_key` table.
private val kindTitleMsgids: Map<FfiMetricKind, String> = mapOf(
    FfiMetricKind.WIND to "Wind",
    FfiMetricKind.PRESSURE to "Pressure",
    FfiMetricKind.VISIBILITY to "Visibility",
    FfiMetricKind.HUMIDITY to "Humidity",
    FfiMetricKind.CLOUD_COVER to "Cloud cover",
    FfiMetricKind.PRECIPITATION to "Precipitation (1 h)",
    FfiMetricKind.SUNSHINE to "Sunshine (1 h)",
    FfiMetricKind.SUN to "Sun times",
    FfiMetricKind.AIR_QUALITY to "Air quality",
    FfiMetricKind.UV_INDEX to "UV index",
    FfiMetricKind.MOON to "Moon",
    FfiMetricKind.POLLEN to "Pollen",
    FfiMetricKind.BIOWETTER to "Bioweather",
    FfiMetricKind.FIRE_DANGER to "Forest fire danger",
    FfiMetricKind.FLOOD to "River level",
    FfiMetricKind.AURORA to "Aurora",
    FfiMetricKind.AVALANCHE to "Avalanche",
)

private val kindNotes: Map<FfiMetricKind, String> = mapOf(
    FfiMetricKind.FIRE_DANGER to "Only appears at danger level 3 and above.",
    FfiMetricKind.BIOWETTER to "Only appears when a hazard is forecast.",
    FfiMetricKind.POLLEN to "Uses your personal pollen filter.",
    FfiMetricKind.FLOOD to "Only appears when the nearest gauge reports high water.",
    FfiMetricKind.AURORA to "Only appears when aurora may be visible.",
    FfiMetricKind.AVALANCHE to "Only appears in covered mountain regions when a bulletin is active.",
)

private val alertFilterCategories: List<Pair<String, String>> = listOf(
    "wind" to "Wind",
    "thunderstorm" to "Thunderstorm",
    "rain" to "Rain",
    "snow_ice" to "Snow / Ice",
    "frost" to "Frost",
    "heat" to "Heat",
    "fog" to "Fog",
    "flood_coastal" to "Flood / Coastal",
    "other" to "Other",
)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SettingsScreen(
    viewModel: WeatherViewModel,
    initialTab: Int = 0,
    onClose: () -> Unit,
) {
    val state by viewModel.state.collectAsState()
    val settings = state.settings
    var tab by remember(initialTab) { mutableIntStateOf(initialTab.coerceIn(0, 2)) }
    var showAbout by remember { mutableStateOf(false) }
    val tr = viewModel::tr
    val context = LocalContext.current
    var waitingForLocation by remember { mutableStateOf(false) }
    LaunchedEffect(settings, state.lat, state.lon, state.dataVersion) {
        waitingForLocation = settings != null && withContext(Dispatchers.IO) {
            backgroundCheckWaitingForLocation(context, settings)
        }
    }

    BackHandler(onBack = onClose)

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text(tr("Settings")) },
                navigationIcon = {
                    IconButton(onClick = onClose) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = tr("Back"))
                    }
                },
            )
        },
    ) { padding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding),
        ) {
            TabRow(selectedTabIndex = tab) {
                listOf(tr("General"), tr("Tiles"), tr("Notifications")).forEachIndexed { index, title ->
                    Tab(
                        selected = tab == index,
                        onClick = { tab = index },
                        text = {
                            Text(
                                text = title,
                                style = MaterialTheme.typography.labelMedium,
                                maxLines = 1,
                                softWrap = false,
                                overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
                            )
                        },
                    )
                }
            }
            if (settings == null) {
                Text(
                    text = tr("Loading…"),
                    modifier = Modifier.padding(20.dp),
                )
                return@Column
            }
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 16.dp, vertical = 12.dp),
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                when (tab) {
                    0 -> GeneralTab(
                        viewModel,
                        settings,
                        horizonShort = state.snapshot?.capabilities?.horizonExtend == true,
                        onAbout = { showAbout = true },
                    )
                    1 -> TilesTab(viewModel, settings)
                    2 -> NotificationsTab(viewModel, settings, waitingForLocation)
                }
            }
        }
    }

    if (showAbout) {
        AboutDialog(
            sources = state.snapshot?.sources ?: emptyList(),
            tr = tr,
            onDismiss = { showAbout = false },
        )
    }
}

@Composable
private fun GeneralTab(
    viewModel: WeatherViewModel,
    settings: uniffi.regenschirm_ffi.FfiAppSettings,
    horizonShort: Boolean,
    onAbout: () -> Unit,
) {
    val tr = viewModel::tr
    val results by viewModel.searchResults.collectAsState()
    val searchLoading by viewModel.searchLoading.collectAsState()
    val searchFailed by viewModel.searchFailed.collectAsState()
    var query by remember { mutableStateOf("") }
    var searched by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) { viewModel.clearSearch() }
    val automatic = settings.locationMode != "city"

    SectionTitle(tr("Location"))
    SwitchRow(
        title = tr("Automatic"),
        subtitle = tr("Use the device location"),
        checked = automatic,
        onChecked = { on ->
            if (on) {
                viewModel.setAutomaticLocation()
            } else {
                viewModel.setManualLocation()
            }
        },
    )
    if (!automatic) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            OutlinedTextField(
                value = query,
                onValueChange = {
                    query = it
                    searched = false
                    viewModel.clearSearch()
                },
                label = { Text(tr("City")) },
                singleLine = true,
                modifier = Modifier.weight(1f),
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
            IconButton(onClick = {
                if (query.isNotBlank()) {
                    searched = true
                    viewModel.searchCity(query.trim())
                }
            }) {
                Icon(Icons.Filled.Search, contentDescription = tr("Search"))
            }
        }
        when {
            results.isNotEmpty() -> results.forEach { place ->
                Text(
                    text = place.name,
                    style = MaterialTheme.typography.bodyLarge,
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable {
                            searched = false
                            viewModel.setCity(place)
                        }
                        .padding(vertical = 10.dp),
                )
            }
            searchLoading -> Text(
                text = tr("Loading…"),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(vertical = 8.dp),
            )
            searchFailed -> Text(
                text = tr("Search failed. Check your connection."),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(vertical = 8.dp),
            )
            searched -> Text(
                text = tr("No results"),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(vertical = 8.dp),
            )
        }
        if (settings.cityName.isNotBlank()) {
            Text(
                text = formatPlaceName(settings.cityName, settings.showState, settings.showCountry),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
    SwitchRow(
        title = tr("Show state or region"),
        subtitle = tr("Append the state, province or region to the city name"),
        checked = settings.showState,
        onChecked = { on -> viewModel.applySettings { it.copy(showState = on) } },
    )
    SwitchRow(
        title = tr("Show country"),
        subtitle = tr("Append the country to the city name"),
        checked = settings.showCountry,
        onChecked = { on -> viewModel.applySettings { it.copy(showCountry = on) } },
    )

    SectionTitle(tr("Language"))
    ChoiceRow(
        title = tr("Language"),
        selectedValue = settings.language,
        options = listOf("system" to tr("System"), "de" to tr("Deutsch"), "en" to tr("English"), "es" to tr("Español"), "fr" to tr("Français"), "sv" to tr("Svenska"), "nb" to tr("Norsk"), "da" to tr("Dansk"), "fi" to tr("Suomi"), "pl" to tr("Polski")),
        onSelect = { value -> viewModel.applySettings { it.copy(language = value) } },
    )

    SectionTitle(tr("Units"))
    ChoiceRow(
        title = tr("Temperature"),
        selectedValue = settings.unitTemperature,
        options = listOf("c" to "°C", "f" to "°F", "k" to "K"),
        onSelect = { value -> viewModel.applySettings { it.copy(unitTemperature = value) } },
    )
    ChoiceRow(
        title = tr("Wind"),
        selectedValue = settings.unitWind,
        options = listOf(
            "kmh" to "km/h", "ms" to "m/s", "mph" to "mph", "kn" to "kn", "bft" to "Bft",
        ),
        onSelect = { value -> viewModel.applySettings { it.copy(unitWind = value) } },
    )
    ChoiceRow(
        title = tr("Pressure"),
        selectedValue = settings.unitPressure,
        options = listOf("hpa" to "hPa", "mmhg" to "mmHg", "inhg" to "inHg"),
        onSelect = { value -> viewModel.applySettings { it.copy(unitPressure = value) } },
    )
    ChoiceRow(
        title = tr("Precipitation"),
        selectedValue = settings.unitPrecipitation,
        options = listOf("mm" to "mm", "in" to "in"),
        onSelect = { value -> viewModel.applySettings { it.copy(unitPrecipitation = value) } },
    )
    ChoiceRow(
        title = tr("Visibility"),
        selectedValue = settings.unitVisibility,
        options = listOf("m" to "m", "km" to "km"),
        onSelect = { value -> viewModel.applySettings { it.copy(unitVisibility = value) } },
    )

    SectionTitle(tr("Appearance"))
    ChoiceRow(
        title = tr("Color scheme"),
        selectedValue = settings.colorScheme,
        options = listOf("system" to tr("System"), "light" to tr("Light"), "dark" to tr("Dark")),
        onSelect = { value -> viewModel.applySettings { it.copy(colorScheme = value) } },
    )
    SwitchRow(
        title = tr("Weather background"),
        subtitle = tr("Tint the window to match the current weather"),
        checked = settings.weatherBackground,
        onChecked = { on -> viewModel.applySettings { it.copy(weatherBackground = on) } },
    )

    if (horizonShort) {
        SectionTitle(tr("Outlook"))
        SwitchRow(
            title = tr("Extend short outlooks"),
            subtitle = tr("Fill days 4–10 from Open-Meteo where the national horizon is short"),
            checked = settings.horizonExtend,
            onChecked = { on -> viewModel.applySettings { it.copy(horizonExtend = on) } },
        )
    }

    SectionTitle(tr("Forecast"))
    SwitchRow(
        title = tr("Confidence band"),
        subtitle = tr("Show the 10–90 % ensemble temperature range in the 48-hour chart"),
        checked = settings.confidenceBand,
        onChecked = { on -> viewModel.applySettings { it.copy(confidenceBand = on) } },
    )

    SectionTitle(tr("Radar"))
    ChoiceRow(
        title = tr("Coverage"),
        selectedValue = if (settings.radarCoverage == "germany") "500km" else settings.radarCoverage,
        options = listOf(
            "100km" to tr("Small (100 km)"),
            "150km" to tr("Medium (150 km)"),
            "200km" to tr("Large (200 km)"),
            "500km" to tr("Maximum (500 km)"),
        ),
        onSelect = { value -> viewModel.applySettings { it.copy(radarCoverage = value) } },
    )
    SwitchRow(
        title = tr("Autoplay"),
        subtitle = tr("Start the radar loop automatically"),
        checked = settings.autoplay,
        onChecked = { on -> viewModel.applySettings { it.copy(autoplay = on) } },
    )

    SectionTitle(tr("About"))
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clickable(onClick = onAbout)
            .padding(vertical = 10.dp),
    ) {
        Text(text = tr("About Regenschirm"), style = MaterialTheme.typography.bodyLarge)
        Text(
            text = BuildConfig.VERSION_NAME,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
    Spacer(modifier = Modifier.height(12.dp))
}

@Composable
private fun TilesTab(
    viewModel: WeatherViewModel,
    settings: uniffi.regenschirm_ffi.FfiAppSettings,
) {
    val tr = viewModel::tr
    Text(
        text = tr("Pinned favourites appear at the top of the current weather card. Up to four fit; a fifth replaces the oldest."),
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.padding(bottom = 8.dp),
    )
    tileGroups.forEach { (groupTitle, kinds) ->
        SectionTitle(tr(groupTitle))
        kinds.forEach { (kind, key) ->
            val hidden = settings.hiddenTiles.contains(key)
            val pinned = settings.pinnedTiles.contains(key)
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(vertical = 6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(
                    painter = painterResource(metricIconRes(kind)),
                    contentDescription = null,
                    modifier = Modifier.size(22.dp),
                    tint = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Spacer(modifier = Modifier.width(10.dp))
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = tr(kindTitleMsgids[kind] ?: kind.name),
                        style = MaterialTheme.typography.bodyLarge,
                    )
                    kindNotes[kind]?.let { note ->
                        Text(
                            text = tr(note),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
                val pinLabel = if (pinned) tr("Unpin") else tr("Pin to the top")
                OutlinedIconToggleButton(
                    checked = pinned,
                    onCheckedChange = { viewModel.toggleTilePinKey(key) },
                    enabled = !hidden,
                    colors = IconButtonDefaults.iconToggleButtonColors(
                        containerColor = MaterialTheme.colorScheme.surface,
                        contentColor = MaterialTheme.colorScheme.onSurfaceVariant,
                        checkedContainerColor = MaterialTheme.colorScheme.primary,
                        checkedContentColor = MaterialTheme.colorScheme.onPrimary,
                    ),
                ) {
                    Icon(
                        if (pinned) Icons.Filled.PushPin else Icons.Outlined.PushPin,
                        contentDescription = pinLabel,
                        modifier = if (pinned) Modifier.size(20.dp) else Modifier.size(20.dp).rotate(45f),
                    )
                }
                Switch(
                    checked = !hidden,
                    onCheckedChange = { viewModel.toggleTileVisibilityKey(key) },
                )
            }
        }
    }
    Spacer(modifier = Modifier.height(12.dp))
    OutlinedButton(
        onClick = { viewModel.resetTilesSettings() },
        modifier = Modifier.fillMaxWidth(),
    ) {
        Text(tr("Reset to defaults"))
    }
    Spacer(modifier = Modifier.height(12.dp))
}

@Composable
private fun NotificationsTab(
    viewModel: WeatherViewModel,
    settings: uniffi.regenschirm_ffi.FfiAppSettings,
    waitingForLocation: Boolean,
) {
    val tr = viewModel::tr
    val context = androidx.compose.ui.platform.LocalContext.current
    // The switch only turns on after the system prompt was granted.
    var pendingNotify by remember {
        mutableStateOf<((uniffi.regenschirm_ffi.FfiAppSettings) -> uniffi.regenschirm_ffi.FfiAppSettings)?>(null)
    }
    var promptOpen by remember { mutableStateOf(false) }
    val permissionLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        promptOpen = false
        val apply = pendingNotify
        pendingNotify = null
        if (granted && apply != null) viewModel.applySettings(apply)
    }
    fun setNotify(
        on: Boolean,
        change: (uniffi.regenschirm_ffi.FfiAppSettings) -> uniffi.regenschirm_ffi.FfiAppSettings,
    ) {
        // One system prompt at a time: a second toggle while it is open must
        // not overwrite the pending change.
        if (promptOpen) return
        val needsPermission = on && Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(
                context,
                Manifest.permission.POST_NOTIFICATIONS,
            ) != PackageManager.PERMISSION_GRANTED
        if (needsPermission) {
            promptOpen = true
            pendingNotify = change
            runCatching { permissionLauncher.launch(Manifest.permission.POST_NOTIFICATIONS) }
                .onFailure { promptOpen = false; pendingNotify = null }
        } else {
            viewModel.applySettings(change)
        }
    }

    val enabled = settings.notificationsEnabled()
    val permissionMissing = Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
        ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.POST_NOTIFICATIONS,
        ) != PackageManager.PERMISSION_GRANTED
    Text(
        text = if (enabled) tr("Active") else tr("Off"),
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.padding(vertical = 8.dp),
    )
    if (enabled && permissionMissing) {
        Text(
            text = tr("Notifications are blocked in system settings"),
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.error,
            modifier = Modifier.padding(bottom = 8.dp),
        )
    }
    if (enabled && waitingForLocation) {
        Text(
            text = tr("Background checks for your current location are paused until the app has a current location."),
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(bottom = 8.dp),
        )
    }

    SwitchRow(
        title = tr("Weather warnings"),
        subtitle = tr("Notify me about new weather warnings"),
        checked = settings.notifyWarnings,
        onChecked = { on -> setNotify(on) { it.copy(notifyWarnings = on) } },
    )
    ChoiceRow(
        title = tr("Minimum warning level"),
        selectedValue = settings.notifyWarningMinSeverity,
        enabled = settings.notifyWarnings,
        options = listOf(
            "minor" to tr("All (Minor and above)"),
            "moderate" to tr("Moderate and above"),
            "severe" to tr("Severe and above"),
            "extreme" to tr("Extreme only"),
        ),
        onSelect = { value -> viewModel.applySettings { it.copy(notifyWarningMinSeverity = value) } },
    )
    SwitchRow(
        title = tr("Saved places"),
        subtitle = tr("Also notify me about warnings at saved places"),
        checked = settings.notifySavedPlaces,
        enabled = settings.notifyWarnings,
        onChecked = { on -> setNotify(on) { it.copy(notifySavedPlaces = on) } },
    )
    SavedPlaceFilters(viewModel, settings)
    SwitchRow(
        title = tr("Rain in the next hour"),
        subtitle = tr("Notify me when rain is expected within the next hour"),
        checked = settings.notifyRain,
        onChecked = { on -> setNotify(on) { it.copy(notifyRain = on) } },
    )
    SwitchRow(
        title = tr("Thunderstorm nearby"),
        subtitle = tr("Notify me when a thunderstorm is active or approaching within an hour"),
        checked = settings.notifyStorms,
        onChecked = { on -> setNotify(on) { it.copy(notifyStorms = on) } },
    )
    SwitchRow(
        title = tr("Pollen"),
        subtitle = tr("Notify me about high pollen loads"),
        checked = settings.notifyPollen,
        onChecked = { on -> setNotify(on) { it.copy(notifyPollen = on) } },
    )
    SwitchRow(
        title = tr("Aurora"),
        subtitle = tr("Notify me when aurora may be visible"),
        checked = settings.notifyAurora,
        onChecked = { on -> setNotify(on) { it.copy(notifyAurora = on) } },
    )
    Spacer(modifier = Modifier.height(8.dp))
    Text(
        text = tr("Regenschirm checks every 15 minutes while it runs in the background. Warnings, radar, thunderstorms, aurora and pollen depend on the national service covering your location."),
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
    Spacer(modifier = Modifier.height(12.dp))
}

@Composable
private fun SectionTitle(text: String) {
    Text(
        text = text,
        style = MaterialTheme.typography.titleSmall,
        color = MaterialTheme.colorScheme.primary,
        modifier = Modifier.padding(top = 16.dp, bottom = 6.dp),
    )
}

@Composable
private fun SwitchRow(
    title: String,
    checked: Boolean,
    onChecked: (Boolean) -> Unit,
    subtitle: String? = null,
    enabled: Boolean = true,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = title,
                style = MaterialTheme.typography.bodyLarge,
                color = if (enabled) Color.Unspecified else MaterialTheme.colorScheme.onSurfaceVariant,
            )
            if (subtitle != null) {
                Text(
                    text = subtitle,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        Switch(checked = checked, onCheckedChange = onChecked, enabled = enabled)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ChoiceRow(
    title: String,
    selectedValue: String,
    options: List<Pair<String, String>>,
    enabled: Boolean = true,
    onSelect: (String) -> Unit,
) {
    var expanded by remember { mutableStateOf(false) }
    val selectedLabel = options.firstOrNull { it.first == selectedValue }?.second ?: selectedValue
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = title,
            style = MaterialTheme.typography.bodyLarge,
            color = if (enabled) Color.Unspecified else MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.weight(1f),
        )
        ExposedDropdownMenuBox(
            expanded = expanded && enabled,
            onExpandedChange = { if (enabled) expanded = it },
        ) {
            OutlinedTextField(
                value = selectedLabel,
                onValueChange = {},
                readOnly = true,
                enabled = enabled,
                trailingIcon = { ExposedDropdownMenuDefaults.TrailingIcon(expanded = expanded) },
                modifier = Modifier
                    .width(170.dp)
                    .menuAnchor(),
            )
            ExposedDropdownMenu(
                expanded = expanded && enabled,
                onDismissRequest = { expanded = false },
            ) {
                options.forEach { (value, label) ->
                    DropdownMenuItem(
                        text = { Text(label) },
                        onClick = {
                            onSelect(value)
                            expanded = false
                        },
                    )
                }
            }
        }
    }
}


@Composable
private fun SavedPlaceFilters(
    viewModel: WeatherViewModel,
    settings: uniffi.regenschirm_ffi.FfiAppSettings,
) {
    val tr = viewModel::tr
    val saved by viewModel.savedPreviews.collectAsState()
    LaunchedEffect(Unit) { viewModel.loadSavedPreviews() }
    if (saved.isEmpty()) return
    Text(
        text = tr("Saved place warning filters"),
        style = MaterialTheme.typography.titleSmall,
        color = MaterialTheme.colorScheme.primary,
        modifier = Modifier.padding(top = 12.dp, bottom = 2.dp),
    )
    Text(
        text = tr("Override the minimum warning level or mute individual categories per saved place."),
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.padding(bottom = 4.dp),
    )
    val choices = listOf(
        "" to tr("Default"),
        "off" to tr("Off"),
        "minor" to tr("All (Minor and above)"),
        "moderate" to tr("Moderate and above"),
        "severe" to tr("Severe and above"),
        "extreme" to tr("Extreme only"),
    )
    saved.forEach { preview ->
        var expanded by remember(preview.lat, preview.lon) { mutableStateOf(false) }
        Text(
            text = (if (expanded) "▾ " else "▸ ") +
                formatPlaceName(preview.name, settings.showState, settings.showCountry),
            style = MaterialTheme.typography.bodyLarge,
            modifier = Modifier
                .fillMaxWidth()
                .clickable { expanded = !expanded }
                .padding(vertical = 8.dp),
        )
        if (expanded) {
            alertFilterCategories.forEach { (key, msgid) ->
                ChoiceRow(
                    title = tr(msgid),
                    selectedValue = preview.alertFilter[key] ?: "",
                    options = choices,
                    onSelect = { value ->
                        viewModel.setSavedAlertFilter(preview, key, value.ifEmpty { null })
                    },
                )
            }
        }
    }
}
