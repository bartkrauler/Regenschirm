package io.github.bartkrauler.regenschirm.wear

import android.app.Application
import android.os.SystemClock
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import io.github.bartkrauler.regenschirm.core.AndroidLocationProvider
import io.github.bartkrauler.regenschirm.core.DeviceLocation
import io.github.bartkrauler.regenschirm.core.NotificationScheduler
import io.github.bartkrauler.regenschirm.core.SettingsRepository
import io.github.bartkrauler.regenschirm.core.SystemLocale
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.regenschirm_ffi.FfiAppSettings
import uniffi.regenschirm_ffi.FfiDashboardSnapshot
import uniffi.regenschirm_ffi.FfiHistoryModel
import uniffi.regenschirm_ffi.FfiMetricDetailModel
import uniffi.regenschirm_ffi.FfiMetricKind
import uniffi.regenschirm_ffi.FfiPlace
import uniffi.regenschirm_ffi.FfiRadarOverlayImage
import uniffi.regenschirm_ffi.FfiStaleFlags
import uniffi.regenschirm_ffi.RegenschirmClient
import uniffi.regenschirm_ffi.addSavedPlace
import java.time.LocalDate
import java.util.concurrent.atomic.AtomicLong

data class WearUiState(
    val loading: Boolean = true,
    val snapshot: FfiDashboardSnapshot? = null,
    val settings: FfiAppSettings? = null,
    val error: String? = null,
    val radarFrames: List<String> = emptyList(),
    val hourSummaries: List<String> = emptyList(),
    val dataVersion: Int = 0,
    val lat: Double? = null,
    val lon: Double? = null,
    val history: FfiHistoryModel? = null,
    val historyLoading: Boolean = false,
    val historyLoaded: Boolean = false,
    val historyFailed: Boolean = false,
)

/** Lean watch client: same Rust core, fewer parallel fetches than the phone. */
class WearViewModel(application: Application) : AndroidViewModel(application) {

    private val repo = SettingsRepository(application)
    private val provider = AndroidLocationProvider(application)
    private val client = RegenschirmClient(
        application.cacheDir.resolve("regenschirm").absolutePath,
    )

    private val _state = MutableStateFlow(WearUiState())
    val state: StateFlow<WearUiState> = _state

    private val _searchResults = MutableStateFlow<List<FfiPlace>>(emptyList())
    val searchResults: StateFlow<List<FfiPlace>> = _searchResults

    private val generation = AtomicLong(0)
    private var initialResolved = false
    private var lastLocateAt = 0L
    private var searchJob: kotlinx.coroutines.Job? = null

    private companion object {
        /** A resume within this window reuses the fix from the last resolution. */
        const val LOCATE_INTERVAL_MS = 3 * 60 * 1000L
    }

    fun tr(msgid: String): String = client.tr(msgid)

    init {
        viewModelScope.launch {
            repo.settings.collect { settings ->
                withContext(Dispatchers.IO) {
                    client.updateSettings(
                        // The watch radar stays compact regardless of the phone setting.
                        settings.copy(radarCoverage = "100km"),
                        SystemLocale.systemIsGerman(getApplication()),
                        SystemLocale.isClock12h(getApplication()),
                    )
                }
                _state.update { it.copy(settings = settings) }
                NotificationScheduler.sync(getApplication(), settings)
                if (!initialResolved) {
                    initialResolved = true
                    resolveInitial(settings)
                } else if (_state.value.snapshot != null) {
                    publishSnapshot()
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
                    error = tr("Location unavailable. Choose a city in the settings."),
                )
            }
        } else {
            viewModelScope.launch { resolveDevice() }
        }
    }

    fun onPermissionGranted() {
        if (_state.value.settings?.locationMode != "city") {
            viewModelScope.launch { resolveDevice() }
        }
    }

    /**
     * Resolve the device fix. Whatever the system already has is rendered
     * immediately so the cached dashboard is visible while a fresh fix is
     * still running. Returns true when the dashboard moved and a refresh
     * already started.
     */
    private suspend fun resolveDevice(): Boolean {
        lastLocateAt = SystemClock.elapsedRealtime()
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
            withContext(Dispatchers.IO) { runCatching { client.ipLocation() }.getOrNull() }
        }
        if (generation.get() != gen || _state.value.settings?.locationMode == "city") {
            return rendered
        }
        if (loc == null) {
            if (immediate == null) {
                val settings = _state.value.settings
                if (settings != null && (settings.cityLat != 0.0 || settings.cityLon != 0.0)) {
                    setPlaceInternal(settings.cityLat, settings.cityLon, settings.cityName, automatic = false)
                } else {
                    _state.update {
                        it.copy(loading = false, error = tr("Could not determine location"))
                    }
                }
            }
        } else if (immediate == null ||
            kotlin.math.abs(loc.lat - immediate.lat) > 0.01 ||
            kotlin.math.abs(loc.lon - immediate.lon) > 0.01
        ) {
            // Automatic fixes are stored by AndroidLocationProvider; never
            // overwrite the saved manual city coordinates.
            setPlaceInternal(loc.lat, loc.lon, loc.place ?: "", automatic = true)
            return true
        }
        return rendered
    }

    private fun locateDue(): Boolean =
        SystemClock.elapsedRealtime() - lastLocateAt > LOCATE_INTERVAL_MS

    /** Refresh stale sources when the watch screen comes back to the foreground. */
    fun onResume() {
        viewModelScope.launch {
            val settings = _state.value.settings
            if (settings != null && settings.locationMode != "city" && locateDue() && resolveDevice()) {
                return@launch
            }
            val stale = withContext(Dispatchers.IO) {
                runCatching { client.staleSources() }.getOrNull()
            } ?: return@launch
            if (_state.value.snapshot != null) refetchStale(stale)
        }
    }

    private fun refetchStale(stale: FfiStaleFlags) {
        val gen = generation.get()
        viewModelScope.launch {
            val jobs = mutableListOf<kotlinx.coroutines.Deferred<Result<Unit>>>()
            fun add(staleFlag: Boolean, block: () -> Unit) {
                if (staleFlag) jobs += async(Dispatchers.IO) { runCatching(block) }
            }
            add(stale.current) { client.fetchCurrent() }
            add(stale.weather) { client.fetchWeather() }
            add(stale.alerts) { client.fetchAlerts() }
            add(stale.radar) { client.fetchRadar() }
            add(stale.storms) { client.fetchStormsLocal() }
            add(stale.air) { client.fetchAir() }
            add(stale.uv) { client.fetchUv() }
            add(stale.sun) { client.fetchSun() }
            add(stale.pressure) { client.fetchPressure() }
            add(stale.pollen) { client.fetchPollen() }
            add(stale.biowetter) { client.fetchBiowetter() }
            add(stale.fireDanger) { client.fetchFireDanger() }
            add(stale.report) { client.fetchReport() }
            if (jobs.isEmpty()) return@launch
            jobs.awaitAll()
            if (gen == generation.get()) publishSnapshot()
        }
    }

    fun refresh() {
        val current = _state.value
        // Cold start without a location: retrying fetches would fail with
        // "no location set", so resolve the location again instead.
        if (current.lat == null) {
            current.settings?.let { resolveInitial(it) }
            return
        }
        viewModelScope.launch {
            // Under way a refresh must follow the user, not just reload the
            // weather at the old coordinates.
            if (current.settings?.locationMode != "city" && resolveDevice()) return@launch
            refreshSources(generation.get())
        }
    }

    private fun refreshSources(gen: Long) {
        viewModelScope.launch {
            coroutineScope {
                listOf(
                    async(Dispatchers.IO) { runCatching { client.fetchCurrent() } },
                    async(Dispatchers.IO) { runCatching { client.fetchWeather() } },
                    async(Dispatchers.IO) { runCatching { client.fetchAlerts() } },
                ).awaitAll()
            }
            if (gen == generation.get()) publishSnapshot()
            coroutineScope {
                listOf(
                    async(Dispatchers.IO) { runCatching { client.fetchRadar() } },
                    async(Dispatchers.IO) { runCatching { client.fetchSun() } },
                    async(Dispatchers.IO) { runCatching { client.fetchAir() } },
                    async(Dispatchers.IO) { runCatching { client.fetchUv() } },
                    async(Dispatchers.IO) { runCatching { client.fetchPollen() } },
                    async(Dispatchers.IO) { runCatching { client.fetchStormsLocal() } },
                    async(Dispatchers.IO) { runCatching { client.fetchPressure() } },
                    async(Dispatchers.IO) { runCatching { client.fetchBiowetter() } },
                    async(Dispatchers.IO) { runCatching { client.fetchFireDanger() } },
                    async(Dispatchers.IO) { runCatching { client.fetchReport() } },
                ).awaitAll()
            }
            if (gen == generation.get()) publishSnapshot()
        }
    }

    private fun setPlaceInternal(lat: Double, lon: Double, place: String, automatic: Boolean) {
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
                        history = null,
                        historyLoaded = false,
                        historyLoading = false,
                        historyFailed = false,
                    )
                }
                // Skip the location check: this place is the fix we just resolved.
                refreshSources(gen)
            }
        }
    }

    private suspend fun publishSnapshot() {
        val snapshot = withContext(Dispatchers.IO) { client.snapshot() }
        val frames = withContext(Dispatchers.IO) {
            runCatching { client.radarFrames() }.getOrDefault(emptyList())
        }
        val hourSummaries = snapshot.hourly.map { it.summary }
        _state.update {
            it.copy(
                snapshot = snapshot,
                loading = false,
                radarFrames = frames,
                hourSummaries = hourSummaries,
                dataVersion = it.dataVersion + 1,
                error = if (snapshot.tempC == null && it.snapshot?.tempC == null) {
                    tr("Could not load current weather")
                } else {
                    null
                },
            )
        }
    }

    fun formatClock(timestamp: String): String =
        runCatching { client.formatClock(timestamp) }.getOrDefault(timestamp)

    fun report(): uniffi.regenschirm_ffi.FfiReport? =
        runCatching { client.report() }.getOrNull()

    fun metricDetail(kind: FfiMetricKind): FfiMetricDetailModel? =
        runCatching { client.metricDetail(kind) }.getOrNull()

    fun renderRadarFrame(index: Int): FfiRadarOverlayImage? =
        runCatching { client.renderRadarFrame(index.toUInt(), 256u) }.getOrNull()

    /** Loads the history once, and only when its pager page is actually settled. */
    fun loadHistoryIfNeeded() {
        val current = _state.value
        if (current.historyLoaded || current.historyLoading) return
        val gen = generation.get()
        _state.update { it.copy(historyLoading = true, historyFailed = false) }
        viewModelScope.launch {
            val history = historySummary()
            if (gen != generation.get()) return@launch
            _state.update {
                it.copy(
                    history = history,
                    historyLoading = false,
                    historyLoaded = history != null,
                    historyFailed = history == null,
                )
            }
        }
    }

    private suspend fun historySummary(): FfiHistoryModel? {
        val today = LocalDate.now()
        return withContext(Dispatchers.IO) {
            runCatching {
                client.fetchHistory(today.monthValue.toUInt(), today.dayOfMonth.toUInt(), 0)
            }.getOrNull()
        }
    }

    fun applySettings(transform: (FfiAppSettings) -> FfiAppSettings) {
        viewModelScope.launch { repo.update(transform) }
    }

    fun searchCity(query: String) {
        searchJob?.cancel()
        searchJob = viewModelScope.launch {
            _searchResults.value = try {
                withContext(Dispatchers.IO) { client.searchCity(query) }
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (e: Exception) {
                emptyList()
            }
        }
    }

    fun setCity(place: FfiPlace) {
        _searchResults.value = emptyList()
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
        setPlaceInternal(place.lat, place.lon, place.name, automatic = false)
    }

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

    private fun rememberSavedJson(json: String, place: FfiPlace): String =
        addSavedPlace(json, place.name, place.lat, place.lon)
}
