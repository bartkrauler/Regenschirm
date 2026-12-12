package io.github.bartkrauler.regenschirm.core

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.location.Location
import android.location.LocationManager
import android.location.LocationRequest
import android.os.Build
import android.os.CancellationSignal
import android.os.Looper
import android.os.SystemClock
import androidx.core.content.ContextCompat
import androidx.core.location.LocationListenerCompat
import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.doublePreferencesKey
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.preferencesDataStore
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.regenschirm_ffi.FfiLocation
import kotlin.coroutines.resume

val Context.locationDataStore: DataStore<Preferences> by preferencesDataStore(
    name = "regenschirm_location",
)

data class DeviceLocation(
    val lat: Double,
    val lon: Double,
    val place: String? = null,
    val ip: Boolean = false,
)

/** Reuse a system fix at most this old; older fixes trigger a fresh request. */
private const val MAX_LAST_KNOWN_AGE_MS = 5 * 60 * 1000L
/** Coarse-permission fused requests are throttled, so do not wait longer. */
private const val FRESH_FIX_TIMEOUT_MS = 4_000L

/**
 * Providers to ask for a fresh fix, best first. GPS is slow indoors, so it
 * only runs when neither fused nor network location is available.
 */
internal fun freshFixProviders(
    apiLevel: Int,
    enabled: (String) -> Boolean,
): List<String> = buildList {
    val fused = apiLevel >= Build.VERSION_CODES.S &&
        enabled(LocationManager.FUSED_PROVIDER)
    if (fused) add(LocationManager.FUSED_PROVIDER)
    val network = enabled(LocationManager.NETWORK_PROVIDER)
    if (network) add(LocationManager.NETWORK_PROVIDER)
    if (!fused && !network && enabled(LocationManager.GPS_PROVIDER)) {
        add(LocationManager.GPS_PROVIDER)
    }
}

/**
 * Pure framework location (no Play Services): a recent system fix first, then
 * all providers raced, last-known and stored fixes as fallbacks, and finally
 * the Rust core's IP estimate. Only coarse permission is used.
 */
class AndroidLocationProvider(private val context: Context) {
    private val locationManager =
        context.getSystemService(Context.LOCATION_SERVICE) as LocationManager

    private object LastKeys {
        val lat = doublePreferencesKey("last_lat")
        val lon = doublePreferencesKey("last_lon")
    }

    suspend fun saveLast(location: DeviceLocation) {
        context.locationDataStore.edit { prefs ->
            prefs[LastKeys.lat] = location.lat
            prefs[LastKeys.lon] = location.lon
        }
    }

    suspend fun lastKnownStored(): DeviceLocation? {
        val prefs = context.locationDataStore.data.first()
        val lat = prefs[LastKeys.lat]
        val lon = prefs[LastKeys.lon]
        return if (lat != null && lon != null) DeviceLocation(lat, lon) else null
    }

    private fun hasCoarsePermission(): Boolean =
        ContextCompat.checkSelfPermission(
            context, Manifest.permission.ACCESS_COARSE_LOCATION,
        ) == PackageManager.PERMISSION_GRANTED

    private fun Location.toDevice(): DeviceLocation = DeviceLocation(latitude, longitude)

    /**
     * Age of a fix, using the monotonic clock the system filled in. Robolectric
     * and a few providers only set `time`, so that is the fallback.
     */
    private fun locationAgeMs(location: Location): Long {
        val elapsed = location.elapsedRealtimeNanos
        if (elapsed > 0L) {
            val age = (SystemClock.elapsedRealtimeNanos() - elapsed) / 1_000_000L
            if (age >= 0L) return age
        }
        if (location.time > 0L) {
            val age = System.currentTimeMillis() - location.time
            if (age >= 0L) return age
        }
        return Long.MAX_VALUE
    }

    private fun providerEnabled(provider: String): Boolean =
        runCatching { locationManager.isProviderEnabled(provider) }.getOrDefault(false)

    /**
     * Ask every usable provider in parallel; the first fix wins and aborts the
     * rest. A coarse-permission fused request is throttled by the system, so
     * waiting for it alone used to burn the whole timeout on every start.
     */
    private suspend fun freshFix(timeoutMs: Long = FRESH_FIX_TIMEOUT_MS): DeviceLocation? =
        withTimeoutOrNull(timeoutMs) {
            suspendCancellableCoroutine { cont ->
                val lock = Any()
                var done = false
                // One slot for the request loop itself; each requested provider
                // adds one. Without it, a provider failing immediately would
                // end the race before the later providers are even asked.
                var pending = 1
                val signals = mutableListOf<CancellationSignal>()
                val listeners = mutableListOf<LocationListenerCompat>()

                fun cleanup() {
                    val pendingSignals: List<CancellationSignal>
                    val pendingListeners: List<LocationListenerCompat>
                    synchronized(lock) {
                        pendingSignals = signals.toList()
                        pendingListeners = listeners.toList()
                        signals.clear()
                        listeners.clear()
                    }
                    pendingSignals.forEach { runCatching { it.cancel() } }
                    pendingListeners.forEach { listener ->
                        runCatching {
                            @Suppress("DEPRECATION")
                            locationManager.removeUpdates(listener)
                        }
                    }
                }

                fun deliver(location: Location?) {
                    var finished = false
                    var winner: DeviceLocation? = null
                    synchronized(lock) {
                        if (done) return
                        if (location != null) {
                            done = true
                            finished = true
                            winner = location.toDevice()
                        } else {
                            pending -= 1
                            if (pending <= 0) {
                                done = true
                                finished = true
                            }
                        }
                    }
                    if (!finished) return
                    cleanup()
                    if (cont.isActive) cont.resume(winner)
                }

                fun request(provider: String) {
                    if (!providerEnabled(provider)) return
                    try {
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                            val cancellation = CancellationSignal()
                            // Register the request under the same lock as the
                            // done check so cleanup cannot miss it.
                            synchronized(lock) {
                                if (done) return
                                pending += 1
                                signals += cancellation
                            }
                            val request = LocationRequest.Builder(0L)
                                .setQuality(LocationRequest.QUALITY_LOW_POWER)
                                .setDurationMillis(timeoutMs)
                                .build()
                            locationManager.getCurrentLocation(
                                provider,
                                request,
                                cancellation,
                                ContextCompat.getMainExecutor(context),
                            ) { fix -> deliver(fix) }
                        } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                            val cancellation = CancellationSignal()
                            synchronized(lock) {
                                if (done) return
                                pending += 1
                                signals += cancellation
                            }
                            locationManager.getCurrentLocation(
                                provider,
                                cancellation,
                                ContextCompat.getMainExecutor(context),
                            ) { fix -> deliver(fix) }
                        } else {
                            val listener = object : LocationListenerCompat {
                                override fun onLocationChanged(location: Location) {
                                    deliver(location)
                                }
                            }
                            synchronized(lock) {
                                if (done) return
                                pending += 1
                                listeners += listener
                            }
                            @Suppress("DEPRECATION")
                            locationManager.requestSingleUpdate(provider, listener, Looper.getMainLooper())
                            // A winner may have cleaned up between the check
                            // above and the registration; drop the late listener.
                            synchronized(lock) {
                                if (done) {
                                    listeners.remove(listener)
                                    runCatching {
                                        @Suppress("DEPRECATION")
                                        locationManager.removeUpdates(listener)
                                    }
                                }
                            }
                        }
                    } catch (_: Exception) {
                        deliver(null)
                    }
                }

                cont.invokeOnCancellation {
                    synchronized(lock) { done = true }
                    cleanup()
                }

                val candidates = freshFixProviders(Build.VERSION.SDK_INT) { providerEnabled(it) }
                for (provider in candidates) request(provider)
                deliver(null)
            }
        }

    /** Newest fix the system already has, across all providers. */
    private fun bestSystemLocation(): Location? {
        val providers = listOf(
            LocationManager.FUSED_PROVIDER,
            LocationManager.NETWORK_PROVIDER,
            LocationManager.GPS_PROVIDER,
        )
        var best: Location? = null
        for (provider in providers) {
            try {
                val fix = locationManager.getLastKnownLocation(provider) ?: continue
                if (best == null || fix.time > best.time) best = fix
            } catch (_: SecurityException) {
                // This provider is locked down; the others may still answer.
                continue
            } catch (_: IllegalArgumentException) {
                // Provider missing on this device; try the next one.
            }
        }
        return best
    }

    /**
     * Newest fix the system already has, across all providers. Picking the
     * first provider would return a stale cell-tower fix while GPS has a newer
     * one. Null when the provider is missing or permission is missing.
     */
    fun lastKnownFix(): DeviceLocation? = bestSystemLocation()?.toDevice()

    /**
     * Best-effort current location. A fix younger than [MAX_LAST_KNOWN_AGE_MS]
     * is returned immediately; otherwise all providers are raced for a fresh
     * one. [ipFallback] supplies the Rust core's IP estimate when everything
     * else fails. The stored fix is the last resort (offline), so an old fix
     * from another town cannot hide a fresh IP estimate after a move.
     */
    suspend fun currentLocation(
        ipFallback: (suspend () -> FfiLocation?)? = null,
    ): DeviceLocation? {
        if (hasCoarsePermission()) {
            val last = bestSystemLocation()
            if (last != null && locationAgeMs(last) <= MAX_LAST_KNOWN_AGE_MS) {
                val fix = last.toDevice()
                saveLast(fix)
                return fix
            }
            freshFix()?.let { fix ->
                saveLast(fix)
                return fix
            }
            if (last != null) {
                val fix = last.toDevice()
                saveLast(fix)
                return fix
            }
        }
        ipFallback?.invoke()?.let {
            val fix = DeviceLocation(it.lat, it.lon, it.city, ip = true)
            saveLast(fix)
            return fix
        }
        return lastKnownStored()
    }
}
