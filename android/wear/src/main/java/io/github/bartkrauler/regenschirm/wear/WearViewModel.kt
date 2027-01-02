/**
 * Watch counterpart of the phone's WeatherViewModel. Owns its own Rust
 * [RegenschirmClient] in the same cache directory, forces compact 100 km radar
 * coverage, and fetches a leaner subset of sources. Shares the settings store
 * and notification worker from `core-android`; tiles/complications read
 * snapshots through core's WidgetSnapshotFetcher instead of this ViewModel.
 */
package io.github.bartkrauler.regenschirm.wear

import android.app.Application
import android.graphics.Bitmap
import android.os.SystemClock
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import io.github.bartkrauler.regenschirm.core.AndroidLocationProvider
import io.github.bartkrauler.regenschirm.core.DeviceLocation
import io.github.bartkrauler.regenschirm.core.NotificationScheduler
import io.github.bartkrauler.regenschirm.core.SettingsRepository
import io.github.bartkrauler.regenschirm.core.SystemLocale
import io.github.bartkrauler.regenschirm.core.changedForDisplay
import io.github.bartkrauler.regenschirm.core.hasLocationMoved
import io.github.bartkrauler.regenschirm.core.invalidateWidgetSnapshotCache
import io.github.bartkrauler.regenschirm.core.rgbaToBitmap
import io.github.bartkrauler.regenschirm.core.runRefreshPhases
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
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

internal data class RadarPreviewKey(
    val frames: List<String>,
    val lat: Double?,
    val lon: Double?,
)

internal fun shouldStopRefreshing(gen: Long, currentGen: Long, refreshing: Boolean): Boolean =
    gen == currentGen && refreshing

/** Small testable cache that ignores results from older or cleared requests. */
internal class RadarPreviewCache<T> {
    private val lock = Any()
    private var key: RadarPreviewKey? = null
    private var value: T? = null
    private var sequence = 0L
    private var committedSequence = 0L

    fun get(key: RadarPreviewKey): T? = synchronized(lock) {
        if (this.key == key) value else null
    }

    /** Returns 0 when [key] is already cached; otherwise a request token. */
    fun begin(key: RadarPreviewKey): Long = synchronized(lock) {
        if (this.key == key && value != null) 0L else ++sequence
    }

    fun commit(token: Long, key: RadarPreviewKey, newValue: T) {
        synchronized(lock) {
            if (token > committedSequence) {
                this.key = key
                value = newValue
                committedSequence = token
            }
        }
    }

    private val inFlight = mutableMapOf<RadarPreviewKey, Deferred<T?>>()

    fun clear() {
        val pending: List<Deferred<T?>>
        synchronized(lock) {
            key = null
            value = null
            committedSequence = ++sequence
            pending = inFlight.values.toList()
            inFlight.clear()
        }
        pending.forEach { (it as? CompletableDeferred<T?>)?.complete(null) }
    }

    /** Loads [key] once; concurrent callers for the same key await the same load. */
    suspend fun getOrLoad(key: RadarPreviewKey, loader: suspend () -> T?): T? {
        get(key)?.let { return it }
        var token = 0L
        var deferred: CompletableDeferred<T?>? = null
        val existing: Deferred<T?>? = synchronized(lock) {
            val found = inFlight[key]
            if (found != null) {
                found
            } else {
                token = begin(key)
                val created = CompletableDeferred<T?>()
                inFlight[key] = created
                deferred = created
                null
            }
        }
        if (existing != null) return existing.await()
        val mine = deferred
        if (token == 0L || mine == null) {
            val cached = get(key)
            if (mine != null) {
                synchronized(lock) { if (inFlight[key] === mine) inFlight.remove(key) }
                mine.complete(cached)
            }
            return cached
        }
        try {
            val loaded = loader()
            if (loaded != null) commit(token, key, loaded)
            mine.complete(loaded)
            return loaded
        } catch (e: Throwable) {
            mine.completeExceptionally(e)
            throw e
        } finally {
            synchronized(lock) { if (inFlight[key] === mine) inFlight.remove(key) }
        }
    }
}

data class WearUiState(
    val loading: Boolean = true,
    val snapshot: FfiDashboardSnapshot? = null,
    val settings: FfiAppSettings? = null,
    val error: String? = null,
    val refreshing: Boolean = false,
    val radarFrames: List<String> = emptyList(),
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
    private val _searchFailed = MutableStateFlow(false)
    val searchFailed: StateFlow<Boolean> = _searchFailed

    private val generation = AtomicLong(0)
    private val historyGeneration = AtomicLong(0)
    private val radarPreviewCache = RadarPreviewCache<Bitmap>()
    private var initialResolved = false
    private var lastLocateAt = 0L
    private val locateMutex = Mutex()
    private val placeMutex = Mutex()
    private var lastDisplayedIp = false
    private var lastEffectiveLanguage: String? = null
    private val trCache = java.util.concurrent.ConcurrentHashMap<String, String>()
    private val clockCache = java.util.concurrent.ConcurrentHashMap<String, String>()
    private var searchJob: kotlinx.coroutines.Job? = null
    private var refreshJob: kotlinx.coroutines.Job? = null

    private companion object {
        /** A resume within this window reuses the fix from the last resolution. */
        const val LOCATE_INTERVAL_MS = 3 * 60 * 1000L
    }

    fun tr(msgid: String): String = trCache.getOrPut(msgid) { client.tr(msgid) }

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
                            // The watch radar stays compact regardless of the phone setting.
                            settings.copy(radarCoverage = "100km"),
                            SystemLocale.systemLanguage(getApplication()),
                            SystemLocale.isClock12h(getApplication()),
                        )
                    }
                    if (languageChanged || firstLanguageLoad) {
                        trCache.clear()
                    }
                    clockCache.clear()
                    if (languageChanged && settings.locationMode != "city" &&
                        _state.value.snapshot?.automatic == true
                    ) {
                        // Core invalidated the resolved place on the language switch.
                        withContext(Dispatchers.IO) { runCatching { client.resolvePlace() } }
                    }
                    _state.update { it.copy(settings = settings) }
                    NotificationScheduler.sync(getApplication(), settings)
                    if (previous == null || previous.changedForDisplay(settings)) {
                        invalidateWidgetSnapshotCache()
                    }
                    if (!initialResolved) {
                        initialResolved = true
                        resolveInitial(settings)
                    } else if (_state.value.snapshot != null &&
                        (previous == null || previous.changedForDisplay(settings))
                    ) {
                        publishSnapshot()
                    }
                } catch (e: kotlinx.coroutines.CancellationException) {
                    throw e
                } catch (e: Exception) {
                    // One failed emission must not kill the settings collector.
                    android.util.Log.w("Regenschirm", "settings emission failed: ${e.message}", e)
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
    private suspend fun resolveDevice(): Boolean = locateMutex.withLock {
        lastLocateAt = SystemClock.elapsedRealtime()
        val initialGen = generation.get()
        val current = _state.value
        if (current.settings?.locationMode == "city") return@withLock false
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
        // A city picked or another place change while the fix was loading wins.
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
            withContext(Dispatchers.IO) { runCatching { client.ipLocation() }.getOrNull() }
        }
        if (generation.get() != gen || _state.value.settings?.locationMode == "city") {
            return@withLock rendered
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
        } else {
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
                // Automatic fixes are stored by AndroidLocationProvider; never
                // overwrite the saved manual city coordinates.
                setPlaceInternal(loc.lat, loc.lon, loc.place ?: "", automatic = true, isIp = loc.ip)
                return@withLock true
            }
        }
        rendered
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
        // A second resume during a running batch must not double every fetch.
        if (refreshJob?.isActive == true) return
        val gen = generation.get()
        refreshJob = viewModelScope.launch {
            val snapshot = _state.value.snapshot
            val needPlace = snapshot != null && snapshot.automatic && !snapshot.placeResolved
            var current: Result<Boolean>? = null
            var weather: Result<Unit>? = null
            var recovered = false
            var placeJobRef: kotlinx.coroutines.Deferred<Result<Unit>>? = null
            var didSecondary = false
            runRefreshPhases(
                placeJobFactory = {
                    val job = if (needPlace) {
                        async(Dispatchers.IO) { runCatching { client.resolvePlace() } }
                    } else null
                    placeJobRef = job
                    job
                },
                mainFetch = {
                    coroutineScope {
                        val currentJob = if (stale.current) {
                            async(Dispatchers.IO) { runCatching { client.fetchCurrent() } }
                        } else null
                        val weatherJob = if (stale.weather) {
                            async(Dispatchers.IO) { runCatching { client.fetchWeather() } }
                        } else null
                        current = currentJob?.await()
                        weather = weatherJob?.await()
                        recovered = current?.getOrNull() == true
                        if (recovered) {
                            withContext(Dispatchers.IO) {
                                val nowStale = runCatching { client.staleSources() }.getOrNull()
                                if (nowStale?.weather == true) runCatching { client.fetchWeather() }
                            }
                        }
                    }
                },
                publishFirst = {
                    if ((current != null || weather != null || placeJobRef != null) &&
                        gen == generation.get()
                    ) {
                        publishSnapshot()
                    }
                },
                loadRest = { placeJob ->
                    val nowStale = if (recovered) {
                        withContext(Dispatchers.IO) { runCatching { client.staleSources() }.getOrNull() }
                    } else null
                    val needAlerts = stale.alerts || nowStale?.alerts == true
                    val needRadar = stale.radar || nowStale?.radar == true
                    val jobs = mutableListOf<kotlinx.coroutines.Deferred<Result<*>>>()
                    val alertsJob = if (needAlerts) {
                        async(Dispatchers.IO) { runCatching { client.fetchAlerts() } }
                    } else null
                    // Report waits only for alerts (DWD region correction), not radar.
                    val reportJob = if (stale.report) {
                        async(Dispatchers.IO) {
                            alertsJob?.await()
                            runCatching { client.fetchReport() }
                        }
                    } else null
                    if (needRadar) jobs += async(Dispatchers.IO) { runCatching { client.fetchRadar() } }
                    if (stale.storms) jobs += async(Dispatchers.IO) { runCatching { client.fetchStormsLocal() } }
                    if (stale.air) jobs += async(Dispatchers.IO) { runCatching { client.fetchAir() } }
                    if (stale.uv) jobs += async(Dispatchers.IO) { runCatching { client.fetchUv() } }
                    if (stale.sun) jobs += async(Dispatchers.IO) { runCatching { client.fetchSun() } }
                    if (stale.pressure) jobs += async(Dispatchers.IO) { runCatching { client.fetchPressure() } }
                    if (stale.pollen) jobs += async(Dispatchers.IO) { runCatching { client.fetchPollen() } }
                    if (stale.biowetter) jobs += async(Dispatchers.IO) { runCatching { client.fetchBiowetter() } }
                    if (stale.fireDanger) jobs += async(Dispatchers.IO) { runCatching { client.fetchFireDanger() } }
                    if (stale.flood) jobs += async(Dispatchers.IO) { runCatching { client.fetchFlood() } }
                    if (stale.avalanche) {
                        jobs += async(Dispatchers.IO) { runCatching { client.fetchAvalanche() } }
                    }
                    if (stale.aurora) jobs += async(Dispatchers.IO) { runCatching { client.fetchAurora() } }
                    placeJob?.let { jobs += it }
                    didSecondary = jobs.isNotEmpty() || alertsJob != null || reportJob != null
                    if (didSecondary) {
                        if (reportJob != null) {
                            reportJob.await()
                        } else if (alertsJob?.await()?.getOrNull() == true) {
                            withContext(Dispatchers.IO) { runCatching { client.fetchReport() } }
                        }
                        jobs.awaitAll()
                    }
                },
                publishFinal = {
                    if (didSecondary && gen == generation.get()) publishSnapshot(gen)
                },
            )
        }
    }

    fun refresh() {
        val current = _state.value
        // Cold start without a location: retrying fetches would fail with
        // "no location set", so resolve the location again instead.
        if (current.lat == null) {
            viewModelScope.launch {
                withContext(Dispatchers.IO) { runCatching { client.resetProviderBackoff() } }
                current.settings?.let { resolveInitial(it) }
            }
            return
        }
        val gen = generation.incrementAndGet()
        _state.update { it.copy(refreshing = true) }
        viewModelScope.launch {
            try {
                withContext(Dispatchers.IO) { runCatching { client.resetProviderBackoff() } }
                // Under way a refresh must follow the user, not just reload the
                // weather at the old coordinates.
                if (current.settings?.locationMode != "city" && resolveDevice()) return@launch
                launchRefreshSources(gen)
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (e: Exception) {
                if (shouldStopRefreshing(gen, generation.get(), _state.value.refreshing)) {
                    _state.update { it.copy(refreshing = false) }
                }
            }
        }
    }

    /// Cancel any running source batch and start one for `gen`. Kept separate
    /// from the resolver coroutine: a place change started by `resolveDevice()`
    /// must not cancel the location lookup that triggered it.
    private fun launchRefreshSources(gen: Long) {
        refreshJob?.cancel()
        refreshJob = viewModelScope.launch {
            try {
                refreshSources(gen)
            } finally {
                if (shouldStopRefreshing(gen, generation.get(), _state.value.refreshing)) {
                    _state.update { it.copy(refreshing = false) }
                }
            }
        }
    }

    private suspend fun refreshSources(gen: Long) {
        val snapshot = _state.value.snapshot
        val needPlace = snapshot != null && snapshot.automatic && !snapshot.placeResolved
        runRefreshPhases(
            placeJobFactory = {
                if (needPlace) async(Dispatchers.IO) { runCatching { client.resolvePlace() } } else null
            },
            mainFetch = {
                var recovered = false
                coroutineScope {
                    val currentJob = async(Dispatchers.IO) { runCatching { client.fetchCurrent() } }
                    val weatherJob = async(Dispatchers.IO) { runCatching { client.fetchWeather() } }
                    recovered = currentJob.await().getOrNull() == true
                    weatherJob.await()
                    if (recovered) {
                        withContext(Dispatchers.IO) {
                            val nowStale = runCatching { client.staleSources() }.getOrNull()
                            if (nowStale?.weather == true) runCatching { client.fetchWeather() }
                        }
                    }
                }
            },
            publishFirst = {
                if (gen == generation.get()) publishSnapshot(gen)
                // The main weather is current now; secondary sources keep loading
                // without holding the pull-to-refresh spinner hostage.
                if (shouldStopRefreshing(gen, generation.get(), _state.value.refreshing)) {
                    _state.update { it.copy(refreshing = false) }
                }
            },
            loadRest = { placeJob ->
                val alertsJob = async(Dispatchers.IO) { runCatching { client.fetchAlerts() } }
                // Report waits only for alerts (DWD region correction), not radar.
                val reportJob = async(Dispatchers.IO) {
                    alertsJob.await()
                    runCatching { client.fetchReport() }
                }
                coroutineScope {
                    listOfNotNull(
                        async(Dispatchers.IO) { runCatching { client.fetchRadar() } },
                        placeJob,
                        async(Dispatchers.IO) { runCatching { client.fetchSun() } },
                        async(Dispatchers.IO) { runCatching { client.fetchAir() } },
                        async(Dispatchers.IO) { runCatching { client.fetchUv() } },
                        async(Dispatchers.IO) { runCatching { client.fetchPollen() } },
                        async(Dispatchers.IO) { runCatching { client.fetchStormsLocal() } },
                        async(Dispatchers.IO) { runCatching { client.fetchPressure() } },
                        async(Dispatchers.IO) { runCatching { client.fetchBiowetter() } },
                        async(Dispatchers.IO) { runCatching { client.fetchFireDanger() } },
                        async(Dispatchers.IO) { runCatching { client.fetchFlood() } },
                        async(Dispatchers.IO) { runCatching { client.fetchAvalanche() } },
                        async(Dispatchers.IO) { runCatching { client.fetchAurora() } },
                        reportJob,
                    ).awaitAll()
                }
            },
            publishFinal = {
                if (gen == generation.get()) publishSnapshot(gen)
            },
        )
    }

    private fun setPlaceInternal(
        lat: Double,
        lon: Double,
        place: String,
        automatic: Boolean,
        isIp: Boolean = false,
    ) {
        val gen = generation.incrementAndGet()
        historyGeneration.incrementAndGet()
        invalidateWidgetSnapshotCache()
        radarPreviewCache.clear()
        lastDisplayedIp = automatic && isIp
        refreshJob?.cancel()
        viewModelScope.launch {
            val snapshot = withContext(Dispatchers.IO) {
                placeMutex.withLock {
                    // A newer place change superseded this one while it waited.
                    if (gen != generation.get()) return@withLock null
                    client.setLocation(lat, lon, place, automatic, SystemLocale.localTimezoneId())
                }
            }
            if (snapshot != null && gen == generation.get()) {
                _state.update {
                    it.copy(
                        snapshot = snapshot,
                        loading = false,
                        lat = lat,
                        lon = lon,
                        radarFrames = emptyList(),
                        history = null,
                        historyLoaded = false,
                        historyLoading = false,
                        historyFailed = false,
                    )
                }
                // Skip the location check: this place is the fix we just resolved.
                launchRefreshSources(gen)
            }
        }
    }

    private suspend fun publishSnapshot(gen: Long = generation.get()) {
        val pair = withContext(Dispatchers.IO) {
            runCatching {
                val snap = client.snapshot()
                val frames = runCatching { client.radarFrames() }.getOrDefault(emptyList())
                snap to frames
            }.getOrNull()
        }
        // A location change during the IO reads supersedes this publish.
        if (gen != generation.get()) return
        if (pair == null) {
            _state.update {
                it.copy(loading = false, error = tr("Could not load current weather"))
            }
            return
        }
        val (snapshot, frames) = pair
        _state.update {
            it.copy(
                snapshot = snapshot,
                loading = false,
                radarFrames = frames,
                dataVersion = it.dataVersion + 1,
                error = if (snapshot.tempC == null && it.snapshot?.tempC == null) {
                    tr("Could not load current weather")
                } else {
                    null
                },
            )
        }
        // Warm the static radar preview off the scroll path so the pill only
        // has to draw an already-rendered bitmap when it enters the viewport.
        if (frames.isNotEmpty()) {
            val location = _state.value
            viewModelScope.launch(Dispatchers.IO) {
                try {
                    radarPreview(frames, location.lat, location.lon)
                } catch (e: kotlinx.coroutines.CancellationException) {
                    throw e
                } catch (_: Exception) {
                }
            }
        }
    }

    fun formatClock(timestamp: String): String =
        clockCache.getOrPut(timestamp) {
            runCatching { client.formatClock(timestamp) }.getOrDefault(timestamp)
        }

    fun report(): uniffi.regenschirm_ffi.FfiReport? =
        runCatching { client.report() }.getOrNull()

    fun metricDetail(kind: FfiMetricKind): FfiMetricDetailModel? =
        runCatching { client.metricDetail(kind) }.getOrNull()

    fun renderRadarFrame(index: Int): FfiRadarOverlayImage? =
        runCatching { client.renderRadarFrame(index.toUInt(), 256u) }.getOrNull()

    /** Cache-only lookup used while composing the home pill. */
    fun radarPreviewCached(frames: List<String>, lat: Double?, lon: Double?): Bitmap? {
        if (frames.isEmpty()) return null
        return radarPreviewCache.get(RadarPreviewKey(frames, lat, lon))
    }

    /** Static current-frame preview for the home radar pill, cached by frames and location. */
    suspend fun radarPreview(frames: List<String>, lat: Double?, lon: Double?): Bitmap? {
        if (frames.isEmpty()) return null
        val key = RadarPreviewKey(frames.toList(), lat, lon)
        return radarPreviewCache.getOrLoad(key) {
            val overlay = runCatching {
                client.renderRadarFrame(initialFrameIndex(key.frames).toUInt(), 512u)
            }.getOrNull()
            overlay?.let { rgbaToBitmap(it.rgba, it.width.toInt(), it.height.toInt()) }
        }
    }

    /** Loads the history once, and only when its pill/page is actually shown. */
    fun loadHistoryIfNeeded() {
        val current = _state.value
        if (current.historyLoaded || current.historyLoading) return
        val token = historyGeneration.incrementAndGet()
        _state.update { it.copy(historyLoading = true, historyFailed = false) }
        viewModelScope.launch {
            val history = historySummary()
            // A weather refresh does not own history; only a place change invalidates it.
            if (historyGeneration.get() != token) return@launch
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
        // Year 0 asks the core for the same "last 5 years" view the phone opens with.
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
            _searchFailed.value = false
            _searchResults.value = try {
                withContext(Dispatchers.IO) { client.searchCity(query) }
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (e: Exception) {
                _searchFailed.value = true
                emptyList()
            }
        }
    }

    /** The voice recognizer could not start (no handler, no mic, no permission). */
    fun voiceSearchFailed() {
        _searchResults.value = emptyList()
        _searchFailed.value = true
    }

    fun setCity(place: FfiPlace) {
        _searchResults.value = emptyList()
        _searchFailed.value = false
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
        // Invalidate any pending automatic resolution as soon as manual mode starts.
        generation.incrementAndGet()
        historyGeneration.incrementAndGet()
        // Entering city mode starts with a clean search section: no stale
        // results or a failed-search line from an earlier attempt.
        _searchResults.value = emptyList()
        _searchFailed.value = false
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

    override fun onCleared() {
        client.close()
    }
}
