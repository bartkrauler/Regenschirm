package io.github.bartkrauler.regenschirm

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import io.github.bartkrauler.regenschirm.core.snapshotExpired
import io.github.bartkrauler.regenschirm.widget.WidgetDataCache
import io.github.bartkrauler.regenschirm.widget.staleAsOfLabel
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import uniffi.regenschirm_ffi.FfiWidgetRadarRequest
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

    private fun fakeSnapshot(place: String, savedAt: Long = 0L) = FfiWidgetSnapshot(
        place = place, tempC = 15.0, tempText = "15,0 °C", icon = "clear-day",
        condition = "Dry", todayMinC = 10.0, todayMaxC = 18.0,
        todayMinText = "10,0 °C", todayMaxText = "18,0 °C",
        windKmh = 10.0, gustKmh = null, windText = "10 km/h", gustText = null,
        warning = null, rainNowcast = null, hasRainNowcast = true, stormNowcast = null,
        rainNowcastShort = null, stormNowcastShort = null,
        nextHours = emptyList(), sunrise = null, sunset = null,
        sunriseText = null, sunsetText = null, uvIndex = null,
        pollenLabel = null, aqi = null, hasActiveCivilAlert = false,
        civilAlertHeadline = null, next24h = emptyList(), hourlySummary = "",
        daily = emptyList(), aqiLabel = null, aqiValue = null, aqiPrimary = null,
        aqiToneHex = null, radarNow = null, radarFrames = emptyList(),
        currentSavedAt = savedAt,
    )

    @Test
    fun staleDataGetsADateLabelAndOldSnapshotsExpire() {
        val nowMs = 1_800_000_000_000L
        val fresh = fakeSnapshot("Berlin", savedAt = (nowMs - 30 * 60 * 1000L) / 1000L)
        assertNull(staleAsOfLabel(fresh, nowMs))
        assertFalse(snapshotExpired(fresh, nowMs))
        val stale = fakeSnapshot("Berlin", savedAt = (nowMs - 5 * 60 * 60 * 1000L) / 1000L)
        assertNotNull(staleAsOfLabel(stale, nowMs))
        assertFalse(snapshotExpired(stale, nowMs))
        val expired = fakeSnapshot("Berlin", savedAt = (nowMs - 25 * 60 * 60 * 1000L) / 1000L)
        assertTrue(snapshotExpired(expired, nowMs))
        // Unknown timestamps never hide the widget.
        assertNull(staleAsOfLabel(fakeSnapshot("Berlin"), nowMs))
        assertFalse(snapshotExpired(fakeSnapshot("Berlin"), nowMs))
    }

    @Test
    fun offlineNullFallsBackToFreshCachedSnapshot() = runBlocking {
        var clock = 1_000L
        val fresh = fakeSnapshot("Berlin", savedAt = System.currentTimeMillis() / 1000L)
        assertEquals("Berlin", WidgetDataCache.get(context, 30_000L, false, { clock }) { fresh }?.place)
        clock += 31_000L
        // Offline inside the 24 h limit: the cached snapshot stays visible.
        assertEquals("Berlin", WidgetDataCache.get(context, 30_000L, false, { clock }) { null }?.place)
    }

    @Test
    fun expiredSnapshotIsHiddenFreshAndCached() = runBlocking {
        var clock = 1_000L
        val expired = fakeSnapshot("Old", savedAt = System.currentTimeMillis() / 1000L - 25 * 3600)
        // Fresh path: an expired snapshot is not shown and must not be cached.
        assertNull(WidgetDataCache.get(context, 30_000L, false, { clock }) { expired })
        // Within the 30 s TTL a second call must still not serve the expired one.
        assertNull(WidgetDataCache.get(context, 30_000L, false, { clock }) { expired })
        clock += 31_000L
        // Cached path offline: still hidden.
        assertNull(WidgetDataCache.get(context, 30_000L, false, { clock }) { null })
    }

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
    fun distinctRadarRequestsAreCachedSeparatelyAndStaticReusesFreshAnimated() = runBlocking {
        var clock = 1_000L
        val calls = mutableListOf<FfiWidgetRadarRequest?>()
        val fetch: suspend (FfiWidgetRadarRequest?) -> FfiWidgetSnapshot? = { request ->
            calls += request
            fakeSnapshot("${request?.startMin}_${request?.endMin}_${request?.maxFrames}")
        }
        val past = FfiWidgetRadarRequest(startMin = -120, endMin = 0, maxFrames = 6u)
        val future = FfiWidgetRadarRequest(startMin = 0, endMin = 120, maxFrames = 6u)
        val still = FfiWidgetRadarRequest(startMin = -60, endMin = 60, maxFrames = 1u)

        assertEquals(
            "-120_0_6",
            WidgetDataCache.getForRequest(context, 30_000L, past, { clock }, fetch)?.place,
        )
        assertEquals(
            "0_120_6",
            WidgetDataCache.getForRequest(context, 30_000L, future, { clock }, fetch)?.place,
        )
        assertEquals(2, calls.size)

        // Exact requests hit their own cache entry within the TTL.
        assertEquals(
            "-120_0_6",
            WidgetDataCache.getForRequest(context, 30_000L, past, { clock }, fetch)?.place,
        )
        assertEquals(
            "0_120_6",
            WidgetDataCache.getForRequest(context, 30_000L, future, { clock }, fetch)?.place,
        )
        assertEquals(2, calls.size)

        // A static radar widget reuses a fresh animated snapshot without fetching.
        val staticSnapshot = WidgetDataCache.getForRequest(
            context, 30_000L, still, { clock }, fetch,
        )
        assertEquals(2, calls.size)
        assertNotNull(staticSnapshot)
        assertEquals("0_120_6", staticSnapshot?.place)
    }

    @Test
    fun openWidgetSessionsSeeEveryNewSnapshot() = runBlocking {
        var clock = 1_000L
        WidgetDataCache.get(context, 30_000L, true, { clock }) { fakeSnapshot("Radar") }
        assertEquals("Radar", WidgetDataCache.latest.value?.place)
        assertEquals("Radar", WidgetDataCache.latestWithRadar.value?.place)

        // A widget without radar must not take the frames from the radar widget.
        clock += 31_000L
        WidgetDataCache.get(context, 30_000L, false, { clock }) { fakeSnapshot("Plain") }
        assertEquals("Plain", WidgetDataCache.latest.value?.place)
        assertEquals("Radar", WidgetDataCache.latestWithRadar.value?.place)

        // Invalidating alone keeps the old content until new data is there.
        WidgetDataCache.invalidate()
        assertEquals("Plain", WidgetDataCache.latest.value?.place)
        WidgetDataCache.get(context, 30_000L, false, { clock }) { fakeSnapshot("NewUnits") }
        assertEquals("NewUnits", WidgetDataCache.latest.value?.place)
    }

    @Test
    fun nullOrExpiredRadarSnapshotClearsRequestEntry() = runBlocking {
        var clock = 1_000L
        val req = FfiWidgetRadarRequest(startMin = -120, endMin = 0, maxFrames = 6u)
        WidgetDataCache.getForRequest(context, 30_000L, req, { clock }) {
            fakeSnapshot("Berlin", savedAt = System.currentTimeMillis() / 1000L)
        }
        assertEquals("Berlin", WidgetDataCache.latestByRadar.value[req]?.place)

        // A null fetch with no cached fallback drops the stale entry.
        WidgetDataCache.invalidate()
        assertNull(WidgetDataCache.getForRequest(context, 30_000L, req, { clock }) { null })
        assertNull(WidgetDataCache.latestByRadar.value[req])

        // Same for a fetch that only returns an over-a-day-old snapshot.
        WidgetDataCache.invalidate()
        assertNull(
            WidgetDataCache.getForRequest(context, 30_000L, req, { clock }) {
                fakeSnapshot("Old", savedAt = System.currentTimeMillis() / 1000L - 25 * 3600)
            },
        )
        assertNull(WidgetDataCache.latestByRadar.value[req])
    }

    @Test
    fun latestByRadarDropsStaleGenerationAndCapsToFour() = runBlocking {
        var clock = 1_000L
        val reqs = (0 until 5).map {
            FfiWidgetRadarRequest(startMin = -it * 15, endMin = 0, maxFrames = 6u)
        }
        reqs.forEach { req ->
            WidgetDataCache.getForRequest(context, 30_000L, req, { clock }) {
                fakeSnapshot("city-${req.startMin}", savedAt = System.currentTimeMillis() / 1000L)
            }
        }
        assertEquals(4, WidgetDataCache.latestByRadar.value.size)
        assertNull(WidgetDataCache.latestByRadar.value[reqs[0]])

        // invalidate() + a fresh publish for a new request drops the old city.
        WidgetDataCache.invalidate()
        val freshReq = FfiWidgetRadarRequest(startMin = 0, endMin = 120, maxFrames = 6u)
        WidgetDataCache.getForRequest(context, 30_000L, freshReq, { clock }) {
            fakeSnapshot("NewCity", savedAt = System.currentTimeMillis() / 1000L)
        }
        assertEquals(1, WidgetDataCache.latestByRadar.value.size)
        assertEquals("NewCity", WidgetDataCache.latestByRadar.value[freshReq]?.place)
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
