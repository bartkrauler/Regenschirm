package io.github.bartkrauler.regenschirm

import android.app.Application
import androidx.lifecycle.viewModelScope
import androidx.test.core.app.ApplicationProvider
import io.github.bartkrauler.regenschirm.ui.WeatherViewModel
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import uniffi.regenschirm_ffi.FfiDashboardSnapshot
import uniffi.regenschirm_ffi.FfiStaleFlags
import uniffi.regenschirm_ffi.NoPointer
import uniffi.regenschirm_ffi.RegenschirmClient
import java.io.File

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class WeatherViewModelRefreshTest {

    private class FakeClient(private val delegate: RegenschirmClient) : RegenschirmClient(NoPointer) {
        val placeStarted = CompletableDeferred<Unit>()
        val placeGate = CompletableDeferred<Unit>()
        val alertsStarted = CompletableDeferred<Unit>()
        val alertsGate = CompletableDeferred<Unit>()
        @Volatile private var resolved = false

        override fun setLocation(
            lat: Double,
            lon: Double,
            place: String,
            automatic: Boolean,
            tz: String,
        ): FfiDashboardSnapshot = delegate.setLocation(lat, lon, place, automatic, tz)

        override fun staleSources(): FfiStaleFlags = delegate.staleSources()

        override fun snapshot(): FfiDashboardSnapshot {
            val snapshot = delegate.snapshot()
            return if (resolved) snapshot.copy(place = "Berlin", placeResolved = true) else snapshot
        }

        override fun hourlyOverview(windMode: Boolean): String = delegate.hourlyOverview(windMode)
        override fun hourlyTangents(): List<Double> = delegate.hourlyTangents()
        override fun radarFrames(): List<String> = delegate.radarFrames()

        override fun resolvePlace() {
            placeStarted.complete(Unit)
            runBlocking { placeGate.await() }
            resolved = true
        }

        override fun fetchAlerts(): Boolean {
            alertsStarted.complete(Unit)
            runBlocking { alertsGate.await() }
            return false
        }

        override fun fetchCurrent(): Boolean = false
        override fun fetchWeather() {}
        override fun fetchRadar() {}
        override fun fetchStorms() {}
        override fun fetchWarningMap() {}
        override fun fetchAir() {}
        override fun fetchUv() {}
        override fun fetchSun() {}
        override fun fetchPressure() {}
        override fun fetchPollen() {}
        override fun fetchBiowetter() {}
        override fun fetchFireDanger() {}
        override fun fetchFlood() {}
        override fun fetchAvalanche() {}
        override fun fetchAurora() {}
        override fun fetchClimate() {}
        override fun fetchReport() {}
    }

    @Test
    fun cachedWeatherPublishesBeforePlaceAndAlertsAndPlacePublishesBeforeAlerts() = runBlocking {
        val app = ApplicationProvider.getApplicationContext<Application>()
        val cacheDir = File(app.cacheDir, "regenschirm/data").apply { mkdirs() }
        val savedAt = System.currentTimeMillis() / 1000
        File(cacheDir, "current_52.50_13.40.json").writeText(
            """{"saved_at":$savedAt,"data":{"weather":{"timestamp":"2026-12-23T08:00:00+01:00","temperature":12.5},"sources":[],"fallback":false}}""",
        )
        File(cacheDir, "weather_e1_c0_52.50_13.40.json").writeText(
            """{"saved_at":$savedAt,"data":{"weather":[{"timestamp":"2026-12-23T08:00:00+01:00","temperature":12.5}]}}""",
        )
        val delegate = RegenschirmClient(File(app.cacheDir, "regenschirm").absolutePath)
        val client = FakeClient(delegate)
        val viewModel = WeatherViewModel(app, client, startCollector = false)
        val refresh = async {
            viewModel.loadPlaceNow(52.5, 13.4, "", automatic = true, force = false, forceAlerts = false)
        }
        try {
            withTimeout(5_000) {
                while (viewModel.state.value.snapshot?.tempC != 12.5) delay(10)
            }
            withTimeout(5_000) {
                while (!client.placeStarted.isCompleted || !client.alertsStarted.isCompleted) delay(10)
            }
            val cached = viewModel.state.value.snapshot!!
            assertEquals(12.5, cached.tempC)
            assertTrue(cached.automatic)
            assertFalse("place must stay unresolved while geocoding is blocked", cached.placeResolved)

            client.placeGate.complete(Unit)
            withTimeout(5_000) {
                while (viewModel.state.value.snapshot?.place != "Berlin") delay(10)
            }
            assertEquals("Berlin", viewModel.state.value.snapshot?.place)
            assertTrue(viewModel.state.value.snapshot?.placeResolved == true)
            assertFalse("geocoding must publish without waiting for alerts", client.alertsGate.isCompleted)

            client.alertsGate.complete(Unit)
            withTimeout(5_000) { refresh.await() }
        } finally {
            client.placeGate.complete(Unit)
            client.alertsGate.complete(Unit)
            viewModel.viewModelScope.cancel()
            client.close()
            delegate.close()
        }
    }
}
