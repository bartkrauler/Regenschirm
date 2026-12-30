/**
 * Shared widget snapshot pipeline for the six Glance widgets and the Wear
 * tile/complication services. Fetches run through the Rust core and share a
 * keyed 60 s cache with single-flight refresh; snapshots older than
 * [MAX_SNAPSHOT_AGE_MS] are rejected so offline data never renders as live.
 * Watch callers use [awaitWidgetSnapshot] with a soft timeout and an
 * `onTimeout` redraw hook instead of blocking the tile/complication reply.
 */
package io.github.bartkrauler.regenschirm.core

import android.content.Context
import android.os.SystemClock
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.regenschirm_ffi.FfiAppSettings
import uniffi.regenschirm_ffi.FfiWidgetRadarRequest
import uniffi.regenschirm_ffi.FfiWidgetSnapshot
import uniffi.regenschirm_ffi.RegenschirmClient

/** Default radar widget fetch window: now to +2 h (mirrors to past on past-only radars). */
fun defaultRadarWidgetRequest(): FfiWidgetRadarRequest = FfiWidgetRadarRequest(
    startMin = 0,
    endMin = 120,
    maxFrames = 6u,
)

private data class WidgetSnapshotKey(
    val radarRequest: FfiWidgetRadarRequest?,
    val lat: Double,
    val lon: Double,
    val place: String,
    val settings: FfiAppSettings,
    val language: String,
    val clock12h: Boolean,
)

/** Phone widgets and watch tiles/complications share one request: 60 s TTL, also serializes calls. */
private val snapshotMutex = Mutex()
private const val CACHE_TTL_MS = 60_000L
private const val MAX_SNAPSHOT_AGE_MS = 24 * 60 * 60 * 1000L
private const val MAX_CACHED_KEYS = 4
private val cachedEntries = LinkedHashMap<WidgetSnapshotKey, Pair<Long, FfiWidgetSnapshot>>()
@Volatile private var cachedAt = 0L
@Volatile private var cachedSnapshot: FfiWidgetSnapshot? = null
private val cacheGeneration = java.util.concurrent.atomic.AtomicLong(0)
@Volatile private var cachedGeneration = -1L
private val refreshScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
private const val REFRESH_TIMEOUT_MS = 8_000L
private val refreshCoordinator = SingleFlightRefresh()

/** Coalesces concurrent refreshes and notifies listeners only when data actually changed. */
internal class SingleFlightRefresh {
    private val lock = Any()
    private var inFlight: Deferred<Boolean>? = null
    private val doneListeners = mutableListOf<() -> Unit>()

    fun start(scope: CoroutineScope, work: suspend () -> Boolean): Deferred<Boolean> {
        synchronized(lock) {
            inFlight?.let { if (!it.isCompleted) return it }
            val done = CompletableDeferred<Boolean>()
            inFlight = done
            scope.launch {
                var updated = false
                try {
                    updated = work()
                } finally {
                    val listeners = synchronized(lock) {
                        if (inFlight === done) inFlight = null
                        doneListeners.toList().also { doneListeners.clear() }
                    }
                    if (updated) listeners.forEach { runCatching { it() } }
                    done.complete(updated)
                }
            }
            return done
        }
    }

    fun addIfInFlight(listener: () -> Unit) {
        synchronized(lock) {
            val current = inFlight
            if (current != null && !current.isCompleted) doneListeners += listener
        }
    }
}

internal suspend fun <T> awaitSnapshotValue(
    timeoutMs: Long,
    onTimeout: (() -> Unit)?,
    cached: () -> T?,
    isFresh: () -> Boolean,
    scope: CoroutineScope,
    coordinator: SingleFlightRefresh,
    load: suspend () -> Pair<T?, Boolean>,
): T? {
    cached()?.let { if (isFresh()) return it }
    val refresh = coordinator.start(scope) { load().second }
    val updated = withTimeoutOrNull(timeoutMs) { refresh.await() }
    if (updated == null && onTimeout != null) coordinator.addIfInFlight(onTimeout)
    return cached()
}

/** True when the snapshot's saved current conditions (`currentSavedAt`, epoch seconds) are over a day old. */
fun snapshotExpired(snapshot: FfiWidgetSnapshot, nowMs: Long = System.currentTimeMillis()): Boolean {
    val savedMs = snapshot.currentSavedAt * 1000L
    return savedMs > 0L && nowMs - savedMs > MAX_SNAPSHOT_AGE_MS
}

/** Drop the 60 s cache, e.g. after the app refreshed or invalidated widgets. */
fun invalidateWidgetSnapshotCache() {
    cacheGeneration.incrementAndGet()
}

/** Last usable snapshot held in memory for fast tile/complication replies. */
private fun cachedWidgetSnapshot(): FfiWidgetSnapshot? {
    val snapshot = cachedSnapshot ?: return null
    if (cachedGeneration != cacheGeneration.get()) return null
    if (snapshotExpired(snapshot)) return null
    return snapshot
}

/**
 * Returns a fresh snapshot, waiting up to [timeoutMs] for the shared refresh
 * when the cache is missing or older than 60 s. If the fetch exceeds the
 * timeout, returns the last usable snapshot and calls [onTimeout] after the
 * refresh finishes so the caller can request a redraw.
 */
suspend fun awaitWidgetSnapshot(
    context: Context,
    includeRadarImage: Boolean = false,
    timeoutMs: Long = REFRESH_TIMEOUT_MS,
    onTimeout: (() -> Unit)? = null,
    radarRequest: FfiWidgetRadarRequest? = if (includeRadarImage) defaultRadarWidgetRequest() else null,
): FfiWidgetSnapshot? {
    val appContext = context.applicationContext
    return awaitSnapshotValue(
        timeoutMs = timeoutMs,
        onTimeout = onTimeout,
        cached = { cachedWidgetSnapshot() },
        isFresh = { SystemClock.elapsedRealtime() - cachedAt < CACHE_TTL_MS },
        scope = refreshScope,
        coordinator = refreshCoordinator,
    ) { fetchWidgetSnapshotResult(appContext, radarRequest) }
}

/**
 * Shared widget/tile/complication snapshot fetch for phone and watch: manual
 * city or the last stored device fix, then the Rust core renders all texts.
 */
suspend fun fetchWidgetSnapshot(
    context: Context,
    includeRadarImage: Boolean = false,
    radarRequest: FfiWidgetRadarRequest? = if (includeRadarImage) defaultRadarWidgetRequest() else null,
): FfiWidgetSnapshot? =
    fetchWidgetSnapshotResult(context, radarRequest).first

private suspend fun fetchWidgetSnapshotResult(
    context: Context,
    radarRequest: FfiWidgetRadarRequest?,
): Pair<FfiWidgetSnapshot?, Boolean> {
    val repo = SettingsRepository(context)
    val settings = runCatching { repo.settings.first() }.getOrNull() ?: return null to false
    val coords = resolveSnapshotCoords(context, settings) ?: return null to false
    val place = if (settings.locationMode == "city") settings.cityName else ""
    val language = SystemLocale.systemLanguage(context)
    val clock12h = SystemLocale.isClock12h(context)
    val key = WidgetSnapshotKey(
        radarRequest, coords.first, coords.second, place, settings, language, clock12h,
    )
    val cacheGen = cacheGeneration.get()
    return snapshotMutex.withLock {
        val nowElapsed = SystemClock.elapsedRealtime()
        if (cachedGeneration != cacheGen) {
            cachedEntries.clear()
        }
        val hit = cachedEntries[key]
        if (hit != null &&
            nowElapsed - hit.first < CACHE_TTL_MS && !snapshotExpired(hit.second)
        ) {
            return@withLock hit.second to false
        }
        val snapshot = withContext(Dispatchers.IO) {
            runCatching {
                RegenschirmClient(context.cacheDir.resolve("regenschirm").absolutePath).use { client ->
                    client.widgetSnapshot(
                        coords.first, coords.second, place,
                        SystemLocale.localTimezoneId(),
                        settings,
                        language,
                        clock12h,
                        radarRequest,
                    )
                }
            }.getOrNull()
        }
        val usable = snapshot?.takeUnless { snapshotExpired(it) }
        if (usable != null && cacheGeneration.get() == cacheGen) {
            val storedAt = SystemClock.elapsedRealtime()
            cachedEntries.remove(key)
            cachedEntries[key] = storedAt to usable
            while (cachedEntries.size > MAX_CACHED_KEYS) {
                val oldestKey = cachedEntries.keys.firstOrNull() ?: break
                cachedEntries.remove(oldestKey)
            }
            cachedGeneration = cacheGen
            cachedAt = storedAt
            cachedSnapshot = usable
            return@withLock usable to true
        }
        usable to false
    }
}
