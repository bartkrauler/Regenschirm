/**
 * ViewModel for the phone dashboard. Owns the Rust [RegenschirmClient] (closed
 * in [onCleared]) and the shared [SettingsRepository]; coordinates location
 * resolution, settings changes, two-phase fetches and widget/notification side
 * effects. Every UniFFI call runs on [Dispatchers.IO] because the bridge is
 * blocking and network-bound.
 */
package io.github.bartkrauler.regenschirm.ui

import android.app.Application
import android.os.SystemClock
import android.util.Log
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import io.github.bartkrauler.regenschirm.core.AndroidLocationProvider
import io.github.bartkrauler.regenschirm.core.DeviceLocation
import io.github.bartkrauler.regenschirm.core.NotificationScheduler
import io.github.bartkrauler.regenschirm.core.SettingsRepository
import io.github.bartkrauler.regenschirm.core.SystemLocale
import io.github.bartkrauler.regenschirm.core.changedForDisplay
import io.github.bartkrauler.regenschirm.core.changedForWidgets
import io.github.bartkrauler.regenschirm.core.hasLocationMoved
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
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import uniffi.regenschirm_ffi.FfiAppSettings
import uniffi.regenschirm_ffi.FfiDashboardSnapshot
import uniffi.regenschirm_ffi.FfiPlace
import uniffi.regenschirm_ffi.FfiPlaceComparison
import uniffi.regenschirm_ffi.FfiSavedPlacePreview
import uniffi.regenschirm_ffi.RegenschirmClient
import uniffi.regenschirm_ffi.addSavedPlace
import uniffi.regenschirm_ffi.removeSavedPlace
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong

/** A snapshot and the values the core derives from the same data. */
internal data class SnapshotBundle(
    val snapshot: FfiDashboardSnapshot,
    val overviewWeather: String,
    val overviewWind: String,
    val tangents: List<Double>,
    val radarFrames: List<String>,
)

internal fun RegenschirmClient.snapshotBundle(): SnapshotBundle = SnapshotBundle(
    snapshot = snapshot(),
    overviewWeather = hourlyOverview(false),
    overviewWind = hourlyOverview(true),
    tangents = hourlyTangents(),
    radarFrames = radarFrames(),
)

/** True when a source should be fetched; unreadable flags fall back to fetching. */
internal fun needsFetch(force: Boolean, stale: Boolean?): Boolean = force || stale != false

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
) {
    /** Replaces the snapshot together with everything derived from it. */
    internal fun withBundle(bundle: SnapshotBundle): DashboardUiState = copy(
        snapshot = bundle.snapshot,
        loading = false,
        overviewWeather = bundle.overviewWeather,
        overviewWind = bundle.overviewWind,
        tangents = bundle.tangents,
        hourSummaries = bundle.snapshot.hourly.map { it.summary },
        radarFrames = bundle.radarFrames,
        dataVersion = dataVersion + 1,
    )
}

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

    private val _comparisons = MutableStateFlow<List<FfiPlaceComparison>?>(null)
    val comparisons: StateFlow<List<FfiPlaceComparison>?> = _comparisons
    private val _compareLoading = MutableStateFlow(false)
    val compareLoading: StateFlow<Boolean> = _compareLoading

    private val generation = AtomicLong(0)
    private var initialResolved = false
    private var lastRadarCoverage: String? = null
    private var lastHorizonExtend: Boolean? = null
    private var lastConfidenceBand: Boolean? = null
    private var lastLocateAt = 0L
    private val locateMutex = Mutex()
    private val placeMutex = Mutex()
    private var lastDisplayedIp = false
    private var lastEffectiveLanguage: String? = null
    private val trCache = ConcurrentHashMap<String, String>()
    private val clockCache = ConcurrentHashMap<String, String>()
    private var searchJob: kotlinx.coroutines.Job? = null
    private val _searchLoading = MutableStateFlow(false)
    val searchLoading: StateFlow<Boolean> = _searchLoading
    private val _searchFailed = MutableStateFlow(false)
    val searchFailed: StateFlow<Boolean> = _searchFailed

    private companion object {
        /** A resume within this window reuses the fix from the last resolution. */
        const val LOCATE_INTERVAL_MS = 3 * 60 * 1000L
    }

    // Localized strings come from the Rust core; cache per msgid and clear on language change.
    fun tr(msgid: String): String = trCache.getOrPut(msgid) { client.tr(msgid) }

    fun trFmt(msgid: String, vararg args: Pair<String, String>): String {
        var text = tr(msgid)
        for ((key, value) in args) {
            text = text.replace("{$key}", value)
        }
        return text
    }

    private fun effectiveLanguage(settings: FfiAppSettings): String =
        if (settings.language == "system" || settings.language.isEmpty()) {
            SystemLocale.systemLanguage(getApplication())
        } else {
            settings.language
        }

    init {
        viewModelScope.launch {
            repo.settings.collect { settings ->
                try {
                    val previous = _state.value.settings
                    val effectiveLang = effectiveLanguage(settings)
                    val languageChanged =
                        lastEffectiveLanguage != null && lastEffectiveLanguage != effectiveLang
                    val firstLanguageLoad = lastEffectiveLanguage == null
                    lastEffectiveLanguage = effectiveLang
                    withContext(Dispatchers.IO) {
                        client.updateSettings(
                            settings,
                            SystemLocale.systemLanguage(getApplication()),
                            SystemLocale.isClock12h(getApplication()),
                        )
                    }
                    if (languageChanged || firstLanguageLoad) {
                        trCache.clear()
                    }
                    clockCache.clear()
                    _state.update { it.copy(settings = settings) }
                    NotificationScheduler.sync(getApplication(), settings)
                    if (!initialResolved) {
                        initialResolved = true
                        lastRadarCoverage = settings.radarCoverage
                        lastHorizonExtend = settings.horizonExtend
                        lastConfidenceBand = settings.confidenceBand
                        resolveInitial(settings)
                    } else if (_state.value.snapshot != null &&
                        (previous == null || previous.changedForDisplay(settings))
                    ) {
                        val radarChanged = settings.radarCoverage != lastRadarCoverage
                        val horizonChanged = settings.horizonExtend != lastHorizonExtend
                        val confidenceChanged = settings.confidenceBand != lastConfidenceBand
                        if (radarChanged) {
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
                        }
                        if (horizonChanged) {
                            val horizon = settings.horizonExtend
                            lastHorizonExtend = horizon
                            val gen = generation.get()
                            viewModelScope.launch {
                                withContext(Dispatchers.IO) { runCatching { client.fetchWeather() } }
                                if (gen == generation.get() &&
                                    _state.value.settings?.horizonExtend == horizon
                                ) {
                                    publishSnapshot()
                                }
                            }
                        }
                        if (confidenceChanged) {
                            val confidence = settings.confidenceBand
                            lastConfidenceBand = confidence
                            val gen = generation.get()
                            viewModelScope.launch {
                                withContext(Dispatchers.IO) { runCatching { client.fetchWeather() } }
                                if (gen == generation.get() &&
                                    _state.value.settings?.confidenceBand == confidence
                                ) {
                                    publishSnapshot()
                                }
                            }
                        }
                        if (!radarChanged && !horizonChanged && !confidenceChanged) {
                            // Settings changed (units, tiles, pollen filter, place
                            // name options, language): re-render from core. A new
                            // language also resolves the localized place again.
                            if (languageChanged && settings.locationMode != "city" &&
                                _state.value.snapshot?.automatic == true
                            ) {
                                withContext(Dispatchers.IO) { runCatching { client.resolvePlace() } }
                            }
                            WidgetDataCache.invalidate()
                            publishSnapshot()
                            if (previous?.changedForWidgets(settings) == true) updateWidgets()
                        }
                    }
                } catch (e: kotlinx.coroutines.CancellationException) {
                    throw e
                } catch (e: Exception) {
                    // One failed emission must not kill the settings collector.
                    Log.w("Regenschirm", "settings emission failed: ${e.message}", e)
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
    private suspend fun resolveDevice(): Boolean = locateMutex.withLock {
        lastLocateAt = SystemClock.elapsedRealtime()
        val initialGen = generation.get()
        val current = _state.value
        if (current.settings?.locationMode == "city") return@withLock false
        // The fix already on screen only counts when it is an automatic one;
        // after a manual city it must be replaced by the device location.
        val displayedAuto = if (current.snapshot?.automatic == true &&
            current.lat != null && current.lon != null
        ) {
            DeviceLocation(current.lat, current.lon, ip = lastDisplayedIp)
        } else {
            null
        }
        val immediate = displayedAuto ?: withContext(Dispatchers.IO) {
            provider.lastKnownFix() ?: provider.lastKnownStored()
        }
        // A city picked or another place change while reading the fix wins.
        if (generation.get() != initialGen || _state.value.settings?.locationMode == "city") {
            return@withLock false
        }
        var rendered = false
        if (displayedAuto == null && immediate != null) {
            setPlaceInternal(immediate.lat, immediate.lon, "", automatic = true, isIp = immediate.ip)
            rendered = true
        }
        // Any location change made while the fix was resolving (a picked city,
        // another refresh) bumps the generation and must win.
        val gen = generation.get()
        if (_state.value.settings?.locationMode == "city") return@withLock rendered
        val loc = provider.currentLocation {
            withContext(Dispatchers.IO) {
                runCatching { client.ipLocation() }.getOrNull()
            }
        }
        if (generation.get() != gen || _state.value.settings?.locationMode == "city") {
            return@withLock rendered
        }
        if (loc != null) {
            val fresh = DeviceLocation(loc.lat, loc.lon, ip = loc.ip)
            var moved = hasLocationMoved(immediate, fresh)
            if (!moved && immediate != null &&
                (loc.lat != immediate.lat || loc.lon != immediate.lon)
            ) {
                val regionChanged = withContext(Dispatchers.IO) {
                    runCatching {
                        client.warningRegionChanged(immediate.lat, immediate.lon, fresh.lat, fresh.lon)
                    }.getOrDefault(false)
                }
                moved = regionChanged && generation.get() == gen &&
                    _state.value.settings?.locationMode != "city"
            }
            if (moved) {
                setPlaceInternal(loc.lat, loc.lon, loc.place ?: "", automatic = true, isIp = loc.ip)
                return@withLock true
            }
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
        rendered
    }

    fun clearError() {
        _state.update { it.copy(error = null) }
    }

    fun onResume() {
        viewModelScope.launch {
            if (_state.value.refreshing) return@launch
            // Under way the fix goes stale while the app sits in the
            // background; re-resolve before refreshing the dashboard.
            val settings = _state.value.settings
            val automatic = settings != null && settings.locationMode != "city"
            if (automatic && locateDue() && resolveDevice()) return@launch
            val stale = withContext(Dispatchers.IO) { runCatching { client.staleSources() }.getOrNull() }
                ?: return@launch
            val anyStale = stale.current || stale.weather || stale.alerts || stale.radar ||
                stale.storms || stale.warningMap || stale.air || stale.uv || stale.sun ||
                stale.pressure || stale.pollen || stale.biowetter || stale.fireDanger ||
                stale.flood || stale.report || stale.aurora || stale.climate
            if (anyStale && _state.value.snapshot != null) {
                refetchStale(stale)
            } else if (automatic && _state.value.snapshot?.let { it.automatic && !it.placeResolved } == true) {
                val gen = generation.get()
                val ok = withContext(Dispatchers.IO) { runCatching { client.resolvePlace() }.isSuccess }
                if (ok && gen == generation.get()) publishSnapshot()
            }
        }
    }

    private fun refetchStale(stale: uniffi.regenschirm_ffi.FfiStaleFlags) {
        val gen = generation.get()
        viewModelScope.launch {
            val snapshot = _state.value.snapshot
            val needPlace = snapshot != null && snapshot.automatic && !snapshot.placeResolved
            // Phase 1: core sources first; a stalled alert or radar request must
            // not hold back the visible dashboard update.
            val (coreResults, recovered) = coroutineScope {
                val currentJob = if (stale.current) {
                    async(Dispatchers.IO) { runCatching { client.fetchCurrent() } }
                } else null
                val weatherJob = if (stale.weather) {
                    async(Dispatchers.IO) { runCatching { client.fetchWeather() } }
                } else null
                val placeJob = if (needPlace) {
                    async(Dispatchers.IO) { runCatching { client.resolvePlace() } }
                } else null
                val current = currentJob?.await()
                val weather = weatherJob?.await()
                val rec = current?.getOrNull() == true
                if (rec) {
                    withContext(Dispatchers.IO) {
                        val nowStale = runCatching { client.staleSources() }.getOrNull()
                        if (nowStale?.weather == true) runCatching { client.fetchWeather() }
                    }
                }
                placeJob?.await()
                buildList {
                    current?.let { add(it.isFailure) }
                    weather?.let { add(it.isFailure) }
                } to rec
            }
            // Only a failed core source is an offline/current-weather problem;
            // a failed optional DWD feed must not claim the weather is missing.
            val coreFailed = coreResults.isNotEmpty() && coreResults.all { it }
            if (gen == generation.get()) publishSnapshot(coreFailed, gen)
            val nowStale = if (recovered) {
                withContext(Dispatchers.IO) { runCatching { client.staleSources() }.getOrNull() }
            } else null
            val needAlerts = stale.alerts || nowStale?.alerts == true
            val needRadar = stale.radar || nowStale?.radar == true
            coroutineScope {
                val optional = mutableListOf<kotlinx.coroutines.Deferred<Result<*>>>()
                fun add(flag: Boolean, block: () -> Unit) {
                    if (flag) optional += async(Dispatchers.IO) { runCatching(block) }
                }
                add(needAlerts) {
                    if (client.fetchAlerts()) client.fetchReport()
                }
                add(stale.storms) { client.fetchStorms() }
                add(stale.warningMap) { client.fetchWarningMap() }
                add(stale.air) { client.fetchAir() }
                add(stale.uv) { client.fetchUv() }
                add(stale.sun) { client.fetchSun() }
                add(stale.pressure) { client.fetchPressure() }
                add(stale.pollen) { client.fetchPollen() }
                add(stale.biowetter) { client.fetchBiowetter() }
                add(stale.fireDanger) { client.fetchFireDanger() }
                add(stale.flood) { client.fetchFlood() }
                add(stale.aurora) { client.fetchAurora() }
                add(stale.climate) { client.fetchClimate() }
                add(stale.report) { client.fetchReport() }
                val radarJob = if (needRadar) {
                    async(Dispatchers.IO) { runCatching { client.fetchRadar() } }
                } else null
                optional.awaitAll()
                if (gen == generation.get()) publishSnapshot(coreFailed, gen)
                if (radarJob != null) {
                    val radarResult = radarJob.await()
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
            }
            if (gen == generation.get()) publishSnapshot(coreFailed, gen)
            if (gen == generation.get()) updateWidgets()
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
                // A manual refresh also re-tries a provider that was backed off.
                withContext(Dispatchers.IO) { runCatching { client.resetProviderBackoff() } }
                // Pull-to-refresh after a trip must follow the user, not just
                // reload the weather at the old coordinates.
                if (!resolveDevice() && gen == generation.get()) fetchAll(gen, force = true)
            }
        } else {
            viewModelScope.launch {
                withContext(Dispatchers.IO) { runCatching { client.resetProviderBackoff() } }
                if (gen == generation.get()) fetchAll(gen, force = true)
            }
        }
    }

    private fun setPlaceInternal(
        lat: Double,
        lon: Double,
        place: String,
        automatic: Boolean,
        isIp: Boolean = false,
    ) {
        WidgetDataCache.invalidate()
        val gen = generation.incrementAndGet()
        lastDisplayedIp = automatic && isIp
        viewModelScope.launch {
            val bundle = withContext(Dispatchers.IO) {
                placeMutex.withLock {
                    // A newer place change superseded this one while it waited.
                    if (gen != generation.get()) return@withLock null
                    val snap = client.setLocation(lat, lon, place, automatic, SystemLocale.localTimezoneId())
                    if (automatic && !snap.placeResolved) {
                        // Resolve the main place name independently of weather providers.
                        runCatching { client.resolvePlace() }
                    }
                    client.snapshotBundle()
                }
            }
            if (bundle != null && gen == generation.get()) {
                _state.update {
                    it.withBundle(bundle).copy(
                        lat = lat,
                        lon = lon,
                        radarLoading = true,
                        radarVersion = it.radarVersion + 1,
                    )
                }
                fetchAll(gen)
            }
        }
    }

    private fun <T> logged(what: String, block: () -> T): Result<T> =
        runCatching(block).onFailure { Log.w("Regenschirm", "$what failed: ${it.message}", it) }

    private fun fetchAll(gen: Long, force: Boolean = false) {
        viewModelScope.launch {
            val snapshot = _state.value.snapshot
            val needPlace = snapshot != null && snapshot.automatic && !snapshot.placeResolved
            // Reuse cached sources still inside their TTLs; null fetches everything.
            val stale = if (force) null else withContext(Dispatchers.IO) {
                runCatching { client.staleSources() }.getOrNull()
            }
            fun due(source: (uniffi.regenschirm_ffi.FfiStaleFlags) -> Boolean): Boolean =
                needsFetch(force, stale?.let(source))
            var recovered = false
            // Alerts never blocks the first snapshot: launch it outside the Phase 1
            // coroutineScope so a stalled Bright Sky alert request cannot delay
            // weather data that already arrived via the fallback.
            val alertsJob = if (due { it.alerts }) {
                async(Dispatchers.IO) { logged("fetchAlerts") { client.fetchAlerts() } }
            } else null
            // Phase 1: core dashboard data first so the UI is usable quickly.
            val firstFailures = coroutineScope {
                val currentJob = if (due { it.current }) {
                    async(Dispatchers.IO) { logged("fetchCurrent") { client.fetchCurrent() } }
                } else null
                val weatherJob = if (due { it.weather }) {
                    async(Dispatchers.IO) { logged("fetchWeather") { client.fetchWeather() } }
                } else null
                val current = currentJob?.await()
                val weather = weatherJob?.await()
                recovered = current?.getOrNull() == true
                var weatherFailed = weather?.isFailure == true
                if (recovered) {
                    withContext(Dispatchers.IO) {
                        val nowStale = runCatching { client.staleSources() }.getOrNull()
                        if (nowStale?.weather == true && runCatching { client.fetchWeather() }.isFailure) {
                            weatherFailed = true
                        }
                    }
                }
                if (needPlace) {
                    withContext(Dispatchers.IO) { runCatching { client.resolvePlace() } }
                }
                // Alerts return Ok(false) where no provider has warnings, so
                // only current weather and the forecast decide "offline".
                listOf(current?.isFailure == true, weatherFailed).count { it }
            }
            if (gen == generation.get()) publishSnapshot(firstFailures >= 2, gen)
            var reportChanged = alertsJob?.await()?.getOrNull() == true
            if (recovered && gen == generation.get()) {
                reportChanged = withContext(Dispatchers.IO) {
                    runCatching { client.fetchAlerts() }.getOrNull() == true || reportChanged
                }
                publishSnapshot(firstFailures >= 2, gen)
            }
            // Phase 2: the slower/optional sources. Radar runs on its own so a
            // slow 500 km answer does not hide air, sun, pollen or report.
            coroutineScope {
                val radar = if (due { it.radar }) {
                    async(Dispatchers.IO) { runCatching { client.fetchRadar() } }
                } else null
                val jobs = buildList {
                    if (due { it.storms }) add(async(Dispatchers.IO) { runCatching { client.fetchStorms() } })
                    if (due { it.warningMap }) add(async(Dispatchers.IO) { runCatching { client.fetchWarningMap() } })
                    if (due { it.air }) add(async(Dispatchers.IO) { runCatching { client.fetchAir() } })
                    if (due { it.uv }) add(async(Dispatchers.IO) { runCatching { client.fetchUv() } })
                    if (due { it.sun }) add(async(Dispatchers.IO) { runCatching { client.fetchSun() } })
                    if (due { it.pressure }) add(async(Dispatchers.IO) { runCatching { client.fetchPressure() } })
                    if (due { it.pollen }) add(async(Dispatchers.IO) { runCatching { client.fetchPollen() } })
                    if (due { it.biowetter }) add(async(Dispatchers.IO) { runCatching { client.fetchBiowetter() } })
                    if (due { it.fireDanger }) add(async(Dispatchers.IO) { runCatching { client.fetchFireDanger() } })
                    if (due { it.flood }) add(async(Dispatchers.IO) { runCatching { client.fetchFlood() } })
                    if (due { it.aurora }) add(async(Dispatchers.IO) { runCatching { client.fetchAurora() } })
                    if (due { it.climate }) add(async(Dispatchers.IO) { runCatching { client.fetchClimate() } })
                    if (due { it.report } || reportChanged) {
                        add(async(Dispatchers.IO) { runCatching { client.fetchReport() } })
                    }
                }
                jobs.awaitAll()
                if (gen == generation.get()) publishSnapshot(firstFailures >= 2, gen)
                val radarResult = radar?.await()
                if (gen == generation.get()) {
                    _state.update {
                        it.copy(
                            radarLoading = false,
                            radarVersion = if (radarResult?.isSuccess == true) {
                                it.radarVersion + 1
                            } else {
                                it.radarVersion
                            },
                        )
                    }
                }
            }
            if (gen == generation.get()) publishSnapshot(firstFailures >= 2, gen)
            if (gen == generation.get()) updateWidgets()
        }
    }

    private fun updateWidgets() {
        viewModelScope.launch(Dispatchers.IO) {
            runCatching { updatePlacedWidgets(getApplication()) }
        }
    }

    private suspend fun publishSnapshot(coreFailed: Boolean = false, gen: Long = generation.get()) {
        val bundle = withContext(Dispatchers.IO) {
            runCatching { client.snapshotBundle() }.getOrNull()
        }
        // A location change during the IO reads supersedes this publish.
        if (gen != generation.get()) return
        if (bundle == null) {
            _state.update {
                it.copy(
                    loading = false,
                    refreshing = false,
                    error = tr("Could not load current weather"),
                )
            }
            return
        }
        _state.update {
            it.withBundle(bundle).copy(
                refreshing = false,
                error = when {
                    coreFailed -> tr("Could not load current weather")
                    bundle.snapshot.tempC != null -> null
                    else -> it.error
                },
            )
        }
    }

    fun formatClock(timestamp: String): String =
        clockCache.getOrPut(timestamp) {
            runCatching { client.formatClock(timestamp) }.getOrDefault(timestamp)
        }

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
        // Invalidate any pending automatic resolution as soon as manual mode starts.
        generation.incrementAndGet()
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
                    hasAreas = false,
                ),
            )

    fun renderRadarFrame(index: Int, maxDim: Int): uniffi.regenschirm_ffi.FfiRadarOverlayImage? =
        runCatching { client.renderRadarFrame(index.toUInt(), maxDim.toUInt()) }.getOrNull()

    fun loadMapLayer(id: String): uniffi.regenschirm_ffi.FfiMapLayerImage? =
        runCatching { client.fetchMapLayer(id) }.getOrNull()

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

    fun loadComparisons() {
        viewModelScope.launch {
            _compareLoading.value = true
            val settings = repo.settings.first()
            // Push settings explicitly: this sheet may open before the init
            // collector has delivered its latest emission to the client.
            withContext(Dispatchers.IO) {
                client.updateSettings(
                    settings,
                    SystemLocale.systemLanguage(getApplication()),
                    SystemLocale.isClock12h(getApplication()),
                )
            }
            _comparisons.value = withContext(Dispatchers.IO) {
                runCatching { client.comparePlaces(true) }.getOrNull()
            }
            _compareLoading.value = false
        }
    }

    fun loadSavedPreviews() {
        viewModelScope.launch {
            val settings = repo.settings.first()
            // Same explicit settings push as loadComparisons(): the client is shared with the collector.
            withContext(Dispatchers.IO) {
                client.updateSettings(
                    settings,
                    SystemLocale.systemLanguage(getApplication()),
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

    override fun onCleared() {
        client.close()
    }
}
