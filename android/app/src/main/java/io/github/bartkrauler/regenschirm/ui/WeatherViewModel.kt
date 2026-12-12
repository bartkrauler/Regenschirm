package io.github.bartkrauler.regenschirm.ui

import android.app.Application
import android.os.SystemClock
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import io.github.bartkrauler.regenschirm.core.AndroidLocationProvider
import io.github.bartkrauler.regenschirm.core.DeviceLocation
import io.github.bartkrauler.regenschirm.core.NotificationScheduler
import io.github.bartkrauler.regenschirm.core.SettingsRepository
import io.github.bartkrauler.regenschirm.core.SystemLocale
import io.github.bartkrauler.regenschirm.widget.WidgetDataCache
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.regenschirm_ffi.FfiAppSettings
import uniffi.regenschirm_ffi.FfiDashboardSnapshot
import uniffi.regenschirm_ffi.FfiPlace
import uniffi.regenschirm_ffi.FfiSavedPlacePreview
import uniffi.regenschirm_ffi.RegenschirmClient
import uniffi.regenschirm_ffi.addSavedPlace
import uniffi.regenschirm_ffi.removeSavedPlace
import java.util.concurrent.atomic.AtomicLong

data class DashboardUiState(
    val loading: Boolean = true,
    val refreshing: Boolean = false,
    val snapshot: FfiDashboardSnapshot? = null,
    val settings: FfiAppSettings? = null,
    val error: String? = null,
    val overviewWeather: String = "",
    val overviewWind: String = "",
    val tangents: List<Double> = emptyList(),
    val hourSummaries: List<String> = emptyList(),
    val radarFrames: List<String> = emptyList(),
    val radarLoading: Boolean = true,
    val radarVersion: Int = 0,
    val lat: Double? = null,
    val lon: Double? = null,
    val dataVersion: Int = 0,
)

/**
 * Holds the Rust [RegenschirmClient]; every fetch runs on [Dispatchers.IO] in
 * parallel and publishes a fresh snapshot. A generation guard (like the Linux
 * `FetchGen`) drops results of superseded location changes.
 */
class WeatherViewModel(application: Application) : AndroidViewModel(application) {

    private val repo = SettingsRepository(application)
    private val provider = AndroidLocationProvider(application)
    private val client = RegenschirmClient(
        application.cacheDir.resolve("regenschirm").absolutePath,
    )

    private val _state = MutableStateFlow(DashboardUiState())
    val state: StateFlow<DashboardUiState> = _state

    private val _searchResults = MutableStateFlow<List<FfiPlace>>(emptyList())
    val searchResults: StateFlow<List<FfiPlace>> = _searchResults

    private val _savedPreviews = MutableStateFlow<List<FfiSavedPlacePreview>>(emptyList())
    val savedPreviews: StateFlow<List<FfiSavedPlacePreview>> = _savedPreviews

    private val generation = AtomicLong(0)
    private var initialResolved = false
    private var lastRadarCoverage: String? = null
    private var lastLocateAt = 0L
    private var searchJob: kotlinx.coroutines.Job? = null
    private val _searchLoading = MutableStateFlow(false)
    val searchLoading: StateFlow<Boolean> = _searchLoading
    private val _searchFailed = MutableStateFlow(false)
    val searchFailed: StateFlow<Boolean> = _searchFailed

    private companion object {
        /** A resume within this window reuses the fix from the last resolution. */
        const val LOCATE_INTERVAL_MS = 3 * 60 * 1000L
    }

    fun tr(msgid: String): String = client.tr(msgid)

    fun trFmt(msgid: String, vararg args: Pair<String, String>): String {
        var text = client.tr(msgid)
        for ((key, value) in args) {
            text = text.replace("{$key}", value)
        }
        return text
    }

    init {
        viewModelScope.launch {
            repo.settings.collect { settings ->
                withContext(Dispatchers.IO) {
                    client.updateSettings(
                        settings,
                        SystemLocale.systemIsGerman(getApplication()),
                        SystemLocale.isClock12h(getApplication()),
                    )
                }
                _state.update { it.copy(settings = settings) }
                NotificationScheduler.sync(getApplication(), settings)
                if (!initialResolved) {
                    initialResolved = true
                    lastRadarCoverage = settings.radarCoverage
                    resolveInitial(settings)
                } else if (_state.value.snapshot != null) {
                    if (settings.radarCoverage != lastRadarCoverage) {
                        val coverage = settings.radarCoverage
                        lastRadarCoverage = coverage
                        val gen = generation.get()
                        viewModelScope.launch {
                            withContext(Dispatchers.IO) { runCatching { client.fetchRadar() } }
                            if (gen == generation.get() &&
                                _state.value.settings?.radarCoverage == coverage
                            ) {
                                _state.update { it.copy(radarVersion = it.radarVersion + 1) }
                                publishSnapshot()
                            }
                        }
                    } else {
                        // Settings changed (units, tiles, pollen filter): re-render from core.
                        WidgetDataCache.invalidate()
                        publishSnapshot()
                    }
                }
            }
        }
    }

    private fun resolveInitial(settings: FfiAppSettings) {
        val citySet = settings.cityLat != 0.0 || settings.cityLon != 0.0 ||
            settings.cityName.isNotBlank()
        if (settings.locationMode == "city" && citySet) {
            setPlaceInternal(settings.cityLat, settings.cityLon, settings.cityName, automatic = false)
        } else if (settings.locationMode == "city") {
            // Manual mode without a city: never locate behind the user's back.
            _state.update {
                it.copy(
                    loading = false,
                    refreshing = false,
                    error = tr("Location unavailable. Choose a city in the settings."),
                )
            }
        } else {
            viewModelScope.launch { resolveDevice() }
        }
    }

    fun onPermissionGranted() {
        // The IP fallback may already have filled the snapshot; still replace it
        // with the real device fix once the user grants permission.
        if (_state.value.settings?.locationMode != "city") {
            viewModelScope.launch { resolveDevice() }
        }
    }

    private fun locateDue(): Boolean =
        SystemClock.elapsedRealtime() - lastLocateAt > LOCATE_INTERVAL_MS

    /**
     * Resolve the device fix. Whatever the system already has is rendered
     * immediately so the cached dashboard is visible while a fresh fix is
     * still running. Returns true when the dashboard moved and a full refresh
     * already started.
     */
    private suspend fun resolveDevice(): Boolean {
        lastLocateAt = SystemClock.elapsedRealtime()
        // The fix already on screen only counts when it is an automatic one;
        // after a manual city it must be replaced by the device location.
        val current = _state.value
        val displayedAuto = if (current.snapshot?.automatic == true &&
            current.lat != null && current.lon != null
        ) {
            DeviceLocation(current.lat, current.lon)
        } else {
            null
        }
        val immediate = displayedAuto ?: provider.lastKnownFix() ?: provider.lastKnownStored()
        var rendered = false
        if (displayedAuto == null && immediate != null) {
            setPlaceInternal(immediate.lat, immediate.lon, "", automatic = true)
            rendered = true
        }
        // Any location change made while the fix was resolving (a picked city,
        // another refresh) bumps the generation and must win.
        val gen = generation.get()
        val loc = provider.currentLocation {
            withContext(Dispatchers.IO) {
                runCatching { client.ipLocation() }.getOrNull()
            }
        }
        if (generation.get() != gen || _state.value.settings?.locationMode == "city") {
            return rendered
        }
        if (loc != null && locationMoved(immediate, loc.lat, loc.lon)) {
            setPlaceInternal(loc.lat, loc.lon, loc.place ?: "", automatic = true)
            return true
        }
        if (loc == null && immediate == null) {
            val settings = _state.value.settings
            if (settings != null && (settings.cityLat != 0.0 || settings.cityLon != 0.0)) {
                setPlaceInternal(settings.cityLat, settings.cityLon, settings.cityName, automatic = false)
            } else {
                _state.update {
                    it.copy(
                        loading = false,
                        refreshing = false,
                        error = tr("Could not determine location"),
                    )
                }
            }
        }
        return rendered
    }

    fun onResume() {
        viewModelScope.launch {
            // Under way the fix goes stale while the app sits in the
            // background; re-resolve before refreshing the dashboard.
            val settings = _state.value.settings
            val automatic = settings != null && settings.locationMode != "city"
            if (automatic && locateDue() && resolveDevice()) return@launch
            val stale = withContext(Dispatchers.IO) { runCatching { client.staleSources() }.getOrNull() }
                ?: return@launch
            val anyStale = stale.current || stale.weather || stale.alerts || stale.radar ||
                stale.storms || stale.warningMap || stale.air || stale.uv || stale.sun ||
                stale.pressure || stale.pollen || stale.biowetter || stale.fireDanger || stale.report
            if (anyStale && _state.value.snapshot != null) {
                refetchStale(stale)
            }
        }
    }

    private fun refetchStale(stale: uniffi.regenschirm_ffi.FfiStaleFlags) {
        val gen = generation.get()
        viewModelScope.launch {
            val core = mutableListOf<kotlinx.coroutines.Deferred<Result<Unit>>>()
            val optional = mutableListOf<kotlinx.coroutines.Deferred<Result<Unit>>>()
            fun add(staleFlag: Boolean, coreSource: Boolean = false, block: () -> Unit) {
                if (!staleFlag) return
                val job = async(Dispatchers.IO) { runCatching(block) }
                if (coreSource) core += job else optional += job
            }
            add(stale.current, coreSource = true) { client.fetchCurrent() }
            add(stale.weather, coreSource = true) { client.fetchWeather() }
            add(stale.alerts, coreSource = true) {
                if (client.fetchAlerts()) client.fetchReport()
            }
            add(stale.radar) { client.fetchRadar() }
            add(stale.storms) { client.fetchStorms() }
            add(stale.warningMap) { client.fetchWarningMap() }
            add(stale.air) { client.fetchAir() }
            add(stale.uv) { client.fetchUv() }
            add(stale.sun) { client.fetchSun() }
            add(stale.pressure) { client.fetchPressure() }
            add(stale.pollen) { client.fetchPollen() }
            add(stale.biowetter) { client.fetchBiowetter() }
            add(stale.fireDanger) { client.fetchFireDanger() }
            add(stale.report) { client.fetchReport() }
            val coreResults = core.awaitAll()
            optional.awaitAll()
            if (gen == generation.get() && stale.radar) {
                _state.update {
                    it.copy(radarLoading = false, radarVersion = it.radarVersion + 1)
                }
            }
            // Only a failed core source is an offline/current-weather problem;
            // a failed optional DWD feed must not claim the weather is missing.
            val coreFailed = coreResults.isNotEmpty() && coreResults.all { it.isFailure }
            if (gen == generation.get()) publishSnapshot(coreFailed)
            if (gen == generation.get()) {
                viewModelScope.launch(Dispatchers.IO) {
                    runCatching { updatePlacedWidgets(getApplication()) }
                }
            }
        }
    }

    fun refreshAll() {
        val current = _state.value
        val settings = current.settings
        // Cold start without a location: retrying the fetches would fail with
        // "no location set", so resolve the location again instead.
        if (current.lat == null && settings != null) {
            _state.update { it.copy(refreshing = true) }
            resolveInitial(settings)
            return
        }
        val gen = generation.incrementAndGet()
        _state.update { it.copy(refreshing = true) }
        if (settings != null && settings.locationMode != "city") {
            viewModelScope.launch {
                // Pull-to-refresh after a trip must follow the user, not just
                // reload the weather at the old coordinates.
                if (!resolveDevice() && gen == generation.get()) fetchAll(gen)
            }
        } else {
            fetchAll(gen)
        }
    }

    private fun setPlaceInternal(lat: Double, lon: Double, place: String, automatic: Boolean) {
        WidgetDataCache.invalidate()
        val gen = generation.incrementAndGet()
        viewModelScope.launch {
            val snapshot = withContext(Dispatchers.IO) {
                client.setLocation(lat, lon, place, automatic, SystemLocale.localTimezoneId())
            }
            if (gen == generation.get()) {
                _state.update {
                    it.copy(
                        snapshot = snapshot,
                        loading = false,
                        lat = lat,
                        lon = lon,
                        radarLoading = true,
                        radarVersion = it.radarVersion + 1,
                    )
                }
                fetchAll(gen)
                if (automatic) {
                    // The homescreen widgets read the stored fix; refresh them
                    // instead of waiting for their next 30-minute slot.
                    viewModelScope.launch {
                        runCatching { updatePlacedWidgets(getApplication()) }
                    }
                }
            }
        }
    }

    private fun fetchAll(gen: Long) {
        viewModelScope.launch {
            // Phase 1: core dashboard data first so the UI is usable quickly.
            // The DWD report waits for phase 2; it is slow and not needed for
            // the first snapshot.
            val (firstFailures, needReport) = coroutineScope {
                val currentJob = async(Dispatchers.IO) { runCatching { client.fetchCurrent() } }
                val weatherJob = async(Dispatchers.IO) { runCatching { client.fetchWeather() } }
                val alertsJob = async(Dispatchers.IO) { runCatching { client.fetchAlerts() } }
                val results = listOf(currentJob.await(), weatherJob.await(), alertsJob.await())
                results.count { it.isFailure } to (alertsJob.await().getOrNull() == true)
            }
            if (gen == generation.get()) publishSnapshot(firstFailures >= 3)
            // Phase 2: the slower/optional sources. Radar runs on its own so a
            // slow whole-Germany answer does not hide air, sun, pollen or report.
            coroutineScope {
                val radar = async(Dispatchers.IO) { runCatching { client.fetchRadar() } }
                val jobs = listOf(
                    async(Dispatchers.IO) { runCatching { client.fetchStorms() } },
                    async(Dispatchers.IO) { runCatching { client.fetchWarningMap() } },
                    async(Dispatchers.IO) { runCatching { client.fetchAir() } },
                    async(Dispatchers.IO) { runCatching { client.fetchUv() } },
                    async(Dispatchers.IO) { runCatching { client.fetchSun() } },
                    async(Dispatchers.IO) { runCatching { client.fetchPressure() } },
                    async(Dispatchers.IO) { runCatching { client.fetchPollen() } },
                    async(Dispatchers.IO) { runCatching { client.fetchBiowetter() } },
                    async(Dispatchers.IO) { runCatching { client.fetchFireDanger() } },
                    async(Dispatchers.IO) {
                        runCatching {
                            if (needReport || client.report() == null) client.fetchReport()
                        }
                    },
                )
                jobs.awaitAll()
                if (gen == generation.get()) publishSnapshot(firstFailures >= 3)
                val radarResult = radar.await()
                if (gen == generation.get()) {
                    _state.update {
                        it.copy(
                            radarLoading = false,
                            radarVersion = if (radarResult.isSuccess) {
                                it.radarVersion + 1
                            } else {
                                it.radarVersion
                            },
                        )
                    }
                }
            }
            if (gen == generation.get()) publishSnapshot(firstFailures >= 3)
            if (gen == generation.get()) {
                viewModelScope.launch(Dispatchers.IO) {
                    runCatching { updatePlacedWidgets(getApplication()) }
                }
            }
        }
    }

    private suspend fun publishSnapshot(coreFailed: Boolean = false) {
        val snapshot = withContext(Dispatchers.IO) { client.snapshot() }
        val overviewWeather = withContext(Dispatchers.IO) { client.hourlyOverview(false) }
        val overviewWind = withContext(Dispatchers.IO) { client.hourlyOverview(true) }
        val tangents = withContext(Dispatchers.IO) { client.hourlyTangents() }
        val hourSummaries = snapshot.hourly.map { it.summary }
        val radarFrames = withContext(Dispatchers.IO) {
            runCatching { client.radarFrames() }.getOrDefault(emptyList())
        }
        _state.update {
            it.copy(
                snapshot = snapshot,
                loading = false,
                refreshing = false,
                overviewWeather = overviewWeather,
                overviewWind = overviewWind,
                tangents = tangents,
                hourSummaries = hourSummaries,
                radarFrames = radarFrames,
                dataVersion = it.dataVersion + 1,
                error = when {
                    coreFailed -> tr("Could not load current weather")
                    snapshot.tempC != null -> null
                    else -> it.error
                },
            )
        }
    }

    fun formatClock(timestamp: String): String =
        runCatching { client.formatClock(timestamp) }.getOrDefault(timestamp)

    fun metricDetail(kind: uniffi.regenschirm_ffi.FfiMetricKind): uniffi.regenschirm_ffi.FfiMetricDetailModel? =
        runCatching { client.metricDetail(kind) }.getOrNull()

    fun report(): uniffi.regenschirm_ffi.FfiReport? =
        runCatching { client.report() }.getOrNull()

    suspend fun fetchHistory(month: Int, day: Int, year: Int): uniffi.regenschirm_ffi.FfiHistoryModel? =
        withContext(Dispatchers.IO) {
            runCatching { client.fetchHistory(month.toUInt(), day.toUInt(), year) }.getOrNull()
        }

    fun applySettings(transform: (FfiAppSettings) -> FfiAppSettings) {
        viewModelScope.launch { repo.update(transform) }
    }

    fun toggleTileVisibilityKey(key: String) {
        viewModelScope.launch { repo.toggleTileVisibility(key) }
    }

    fun toggleTilePinKey(key: String) {
        viewModelScope.launch { repo.toggleTilePin(key) }
    }

    fun resetTilesSettings() {
        viewModelScope.launch { repo.resetTiles() }
    }

    fun setCity(place: FfiPlace) = pickPlace(place)

    fun setAutomaticLocation() {
        // Update state immediately so resolveDevice() does not see stale "city"
        // while init's DataStore collector is still running on Dispatchers.IO.
        _state.update { s -> s.copy(settings = s.settings?.copy(locationMode = "auto")) }
        viewModelScope.launch {
            repo.update { it.copy(locationMode = "auto") }
            resolveDevice()
        }
    }

    /** Back to the stored manual city; keeps the auto fix until a city is picked. */
    fun setManualLocation() {
        val settings = _state.value.settings
        _state.update { s -> s.copy(settings = s.settings?.copy(locationMode = "city")) }
        viewModelScope.launch {
            repo.update { it.copy(locationMode = "city") }
            if (settings != null &&
                (settings.cityLat != 0.0 || settings.cityLon != 0.0 || settings.cityName.isNotBlank())
            ) {
                setPlaceInternal(settings.cityLat, settings.cityLon, settings.cityName, automatic = false)
            }
        }
    }

    fun togglePollenFilter(kindKey: String) {
        viewModelScope.launch { repo.togglePollenFilter(kindKey) }
    }

    fun setMapShowWarnings(value: Boolean) {
        viewModelScope.launch { repo.setMapShowWarnings(value) }
    }

    fun hitTestWarning(lat: Double, lon: Double, onResult: (uniffi.regenschirm_ffi.FfiWarningPopup?) -> Unit) {
        viewModelScope.launch {
            val popup = withContext(Dispatchers.IO) {
                runCatching { client.hitTestWarning(lat, lon) }.getOrNull()
            }
            onResult(popup)
        }
    }

    fun warningMapGeojson(): String =
        runCatching { client.warningMapGeojson() }.getOrDefault("")

    fun stormsGeojson(frameIndex: Int): uniffi.regenschirm_ffi.FfiStormGeoJson =
        runCatching { client.stormsGeojson(frameIndex.toUInt()) }
            .getOrDefault(
                uniffi.regenschirm_ffi.FfiStormGeoJson(
                    polygons = """{"type":"FeatureCollection","features":[]}""",
                    points = """{"type":"FeatureCollection","features":[]}""",
                ),
            )

    fun renderRadarFrame(index: Int, maxDim: Int): uniffi.regenschirm_ffi.FfiRadarOverlayImage? =
        runCatching { client.renderRadarFrame(index.toUInt(), maxDim.toUInt()) }.getOrNull()

    // --- Location sheet -------------------------------------------------------

    fun searchCity(query: String) {
        searchJob?.cancel()
        _searchResults.value = emptyList()
        _searchLoading.value = true
        _searchFailed.value = false
        searchJob = viewModelScope.launch {
            val results = try {
                withContext(Dispatchers.IO) { client.searchCity(query) }
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (e: Exception) {
                _searchResults.value = emptyList()
                _searchFailed.value = true
                _searchLoading.value = false
                return@launch
            }
            _searchResults.value = results
            _searchLoading.value = false
        }
    }

    /** Drop search state when the picker opens or the query changes. */
    fun clearSearch() {
        searchJob?.cancel()
        _searchResults.value = emptyList()
        _searchLoading.value = false
        _searchFailed.value = false
    }

    fun pickPlace(place: FfiPlace) {
        _searchResults.value = emptyList()
        setPlaceInternal(place.lat, place.lon, place.name, automatic = false)
        viewModelScope.launch {
            repo.update { settings ->
                settings.copy(
                    locationMode = "city",
                    cityName = place.name,
                    cityLat = place.lat,
                    cityLon = place.lon,
                    savedLocations = rememberSavedJson(settings.savedLocations, place),
                )
            }
        }
    }

    fun pickSaved(preview: FfiSavedPlacePreview) {
        setPlaceInternal(preview.lat, preview.lon, preview.name, automatic = false)
        viewModelScope.launch {
            repo.update {
                it.copy(
                    locationMode = "city",
                    cityName = preview.name,
                    cityLat = preview.lat,
                    cityLon = preview.lon,
                )
            }
        }
    }

    fun removeSaved(preview: FfiSavedPlacePreview) {
        viewModelScope.launch {
            repo.update { settings ->
                settings.copy(
                    savedLocations = removeSavedJson(
                        settings.savedLocations, preview.lat, preview.lon,
                    ),
                )
            }
            loadSavedPreviews()
        }
    }

    fun loadSavedPreviews() {
        viewModelScope.launch {
            val settings = repo.settings.first()
            withContext(Dispatchers.IO) {
                client.updateSettings(
                    settings,
                    SystemLocale.systemIsGerman(getApplication()),
                    SystemLocale.isClock12h(getApplication()),
                )
            }
            _savedPreviews.value = withContext(Dispatchers.IO) {
                runCatching { client.savedPlacesPreview(true) }.getOrDefault(emptyList())
            }
        }
    }

    // Saved places are a JSON string shared with the Rust core (same format as
    // the Linux GSettings key): newest first, duplicates move to the top, max 10.
    private fun rememberSavedJson(json: String, place: FfiPlace): String =
        addSavedPlace(json, place.name, place.lat, place.lon)

    private fun removeSavedJson(json: String, lat: Double, lon: Double): String =
        removeSavedPlace(json, lat, lon)
}

/**
 * A fix within the cache's ~1 km coordinate rounding is the same place, so a
 * startup fix must not trigger a second full fetch.
 */
internal fun locationMoved(cached: DeviceLocation?, lat: Double, lon: Double): Boolean =
    cached == null ||
        kotlin.math.abs(lat - cached.lat) > 0.01 ||
        kotlin.math.abs(lon - cached.lon) > 0.01
