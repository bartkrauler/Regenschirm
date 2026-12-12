package io.github.bartkrauler.regenschirm

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import io.github.bartkrauler.regenschirm.widget.WidgetDataCache
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import uniffi.regenschirm_ffi.FfiWidgetSnapshot

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class WidgetDataCacheTest {

    private lateinit var context: Context

    @Before
    fun setUp() {
        context = ApplicationProvider.getApplicationContext()
        WidgetDataCache.invalidate()
    }

    private fun fakeSnapshot(place: String) = FfiWidgetSnapshot(
        place = place, tempC = 15.0, tempText = "15,0 °C", icon = "clear-day",
        condition = "Dry", todayMinC = 10.0, todayMaxC = 18.0,
        todayMinText = "10,0 °C", todayMaxText = "18,0 °C",
        windKmh = 10.0, gustKmh = null, windText = "10 km/h", gustText = null,
        warning = null, rainNowcast = null, stormNowcast = null,
        nextHours = emptyList(), sunrise = null, sunset = null,
        sunriseText = null, sunsetText = null, uvIndex = null,
        pollenLabel = null, aqi = null, hasActiveCivilAlert = false,
        civilAlertHeadline = null, next24h = emptyList(), hourlySummary = "",
        daily = emptyList(), aqiLabel = null, aqiPrimary = null,
        aqiToneHex = null, radarNow = null, radarFrames = emptyList(),
    )

    @Test
    fun cachesWithinTtlAndUpgradesForRadar() = runBlocking {
        var clock = 1_000L
        var calls = 0
        val fetch: suspend (Boolean) -> FfiWidgetSnapshot? = { radar ->
            calls++
            fakeSnapshot(if (radar) "Berlin-Radar" else "Berlin")
        }

        assertEquals("Berlin", WidgetDataCache.get(context, 30_000L, false, { clock }, fetch)?.place)
        assertEquals("Berlin", WidgetDataCache.get(context, 30_000L, false, { clock }, fetch)?.place)
        assertEquals(1, calls)

        // Radar request upgrades the cache; plain widgets then reuse it.
        assertEquals("Berlin-Radar", WidgetDataCache.get(context, 30_000L, true, { clock }, fetch)?.place)
        assertEquals(2, calls)
        assertEquals("Berlin-Radar", WidgetDataCache.get(context, 30_000L, false, { clock }, fetch)?.place)
        assertEquals(2, calls)

        // Past TTL refetches; an offline null falls back to the last snapshot.
        clock += 31_000L
        assertEquals("Berlin-Radar", WidgetDataCache.get(context, 30_000L, false, { clock }) { null }?.place)
    }

    @Test
    fun retriesOnceWhenInvalidatedMidFetch() = runBlocking {
        var clock = 1_000L
        var calls = 0
        val result = WidgetDataCache.get(context, 30_000L, false, { clock }) {
            calls++
            if (calls == 1) {
                WidgetDataCache.invalidate()
                fakeSnapshot("OldCity")
            } else {
                fakeSnapshot("NewCity")
            }
        }
        assertEquals("NewCity", result?.place)
        assertEquals(2, calls)
        // NewCity is now cached; OldCity must not have overwritten it.
        assertEquals("NewCity", WidgetDataCache.get(context, 30_000L, false, { clock }) {
            error("must hit cache")
        }?.place)
    }
}
