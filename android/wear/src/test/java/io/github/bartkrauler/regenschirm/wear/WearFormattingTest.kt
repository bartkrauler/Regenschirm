package io.github.bartkrauler.regenschirm.wear

import androidx.compose.ui.graphics.Color
import io.github.bartkrauler.regenschirm.core.runRefreshPhases
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import org.junit.Test
import uniffi.regenschirm_ffi.FfiMetricKind
import uniffi.regenschirm_ffi.FfiMetricTile
import java.time.OffsetDateTime
import java.time.ZoneOffset

class WearFormattingTest {
    @Test
    fun initialFrameIndexPicksLastPastFrame() {
        val stamps = listOf(
            "2000-01-01T00:00:00Z",
            "2000-01-01T00:05:00Z",
            "2999-01-01T00:00:00Z",
        )
        assertEquals(1, initialFrameIndex(stamps))
        assertEquals(0, initialFrameIndex(emptyList()))
    }

    @Test
    fun frameLabelMarksPastAndFutureMinutes() {
        val now = OffsetDateTime.now(ZoneOffset.UTC)
        val past = frameLabel(now.minusHours(1).toString(), { it }, { it })
        val future = frameLabel(now.plusHours(1).toString(), { it }, { it })
        assertTrue(past, past.contains(" -"))
        assertTrue(future, future.contains(" +"))
        assertEquals("", frameLabel(null, { it }, { it }))
    }

    @Test
    fun complicationLabelNamesTheMetricItShows() {
        assertEquals("UV 7" to "UV", uvAqiPollenLabel(7.4, 42.0, "Birch: high"))
        assertEquals("AQI 42" to "AQI", uvAqiPollenLabel(null, 42.0, "Birch: high"))
        assertEquals("AQHI 7" to "AQHI", uvAqiPollenLabel(null, 75.0, "Birch: high", "7"))
        assertEquals("AQHI 10" to "AQHI", uvAqiPollenLabel(null, 105.0, "Birch: high", "10"))
        assertEquals("AQHI10+" to "AQHI", uvAqiPollenLabel(null, 105.0, "Birch: high", "10+"))
        assertEquals("Birch: high" to "Pollen", uvAqiPollenLabel(null, null, "Birch: high"))
        assertEquals("–" to "Pollen", uvAqiPollenLabel(null, null, null))
    }

    @Test
    fun radarZoomFollowsRotaryAndClamps() {
        assertEquals(RADAR_DEFAULT_ZOOM, nextRadarZoom(RADAR_DEFAULT_ZOOM, 0f), 0.0001)
        assertTrue(nextRadarZoom(RADAR_DEFAULT_ZOOM, 100f) > RADAR_DEFAULT_ZOOM)
        assertTrue(nextRadarZoom(RADAR_DEFAULT_ZOOM, -100f) < RADAR_DEFAULT_ZOOM)
        assertEquals(RADAR_MAX_ZOOM, nextRadarZoom(RADAR_MAX_ZOOM, 10_000f), 0.0001)
        assertEquals(RADAR_MIN_ZOOM, nextRadarZoom(RADAR_MIN_ZOOM, -10_000f), 0.0001)
    }

    @Test
    fun compactShortTextFitsTheSmallSlot() {
        assertEquals("UV 7", compactShortText("UV 7"))
        assertEquals("AQHI10+", compactShortText("AQHI10+"))
        assertEquals("AQHI 10", compactShortText("AQHI 10"))
        assertEquals("Birch", compactShortText("Birch: high"))
        assertEquals("Regen", compactShortText("Regen: hoch"))
    }

    @Test
    fun homeHeightsGiveHeroTheScreenAndPillsHalf() {
        val heights = homeItemHeights(240f, 8f)
        assertEquals(240f, heights.heroDp, 0.001f)
        assertEquals(116f, heights.pillDp, 0.001f)
    }

    @Test
    fun homeHeightsClampTinyViewports() {
        val heights = homeItemHeights(4f, 8f)
        assertEquals(4f, heights.heroDp, 0.001f)
        assertEquals(0f, heights.pillDp, 0.001f)
    }

    @Test
    fun pullRefreshProgressClamps() {
        assertEquals(0f, pullRefreshProgress(0f, 56f), 0.001f)
        assertEquals(0.5f, pullRefreshProgress(28f, 56f), 0.001f)
        assertEquals(1f, pullRefreshProgress(100f, 56f), 0.001f)
        assertEquals(0f, pullRefreshProgress(10f, 0f), 0.001f)
    }

    @Test
    fun nextPullOffsetAppliesResistanceAndCaps() {
        assertEquals(0f, nextPullOffset(0f, -20f, 50f), 0.001f)
        assertEquals(18f, nextPullOffset(0f, 40f, 50f), 0.001f)
        assertEquals(75f, nextPullOffset(70f, 100f, 50f), 0.001f)
        assertEquals(0f, nextPullOffset(0f, 40f, 0f), 0.001f)
    }

    @Test
    fun shouldTriggerRefreshNeedsThresholdAndIdle() {
        assertTrue(!shouldTriggerRefresh(49f, 50f, false))
        assertTrue(shouldTriggerRefresh(50f, 50f, false))
        assertTrue(!shouldTriggerRefresh(80f, 50f, true))
        assertTrue(!shouldTriggerRefresh(80f, 0f, false))
    }

    @Test
    fun radarPreviewCacheKeyIncludesLocation() {
        val cache = RadarPreviewCache<String>()
        val frames = listOf("2026-12-19T12:00:00Z")
        val bielefeld = RadarPreviewKey(frames, 52.02, 8.53)
        val berlin = RadarPreviewKey(frames, 52.52, 13.40)
        cache.commit(cache.begin(bielefeld), bielefeld, "old-place")
        assertEquals("old-place", cache.get(bielefeld))
        assertNull(cache.get(berlin))
    }

    @Test
    fun radarPreviewCacheRejectsOlderRenders() {
        val cache = RadarPreviewCache<String>()
        val frames = listOf("2026-12-19T12:00:00Z")
        val oldKey = RadarPreviewKey(frames, 52.02, 8.53)
        val newKey = RadarPreviewKey(frames + "2026-12-19T12:05:00Z", 52.02, 8.53)
        val oldToken = cache.begin(oldKey)
        val newToken = cache.begin(newKey)
        cache.commit(newToken, newKey, "new")
        cache.commit(oldToken, oldKey, "old")
        assertEquals("new", cache.get(newKey))
        assertNull(cache.get(oldKey))
    }

    @Test
    fun radarPreviewCacheClearInvalidatesPendingRender() {
        val cache = RadarPreviewCache<String>()
        val key = RadarPreviewKey(listOf("2026-12-19T12:00:00Z"), 52.02, 8.53)
        val token = cache.begin(key)
        cache.clear()
        cache.commit(token, key, "stale")
        assertNull(cache.get(key))
    }

    @Test
    fun refreshPhasesPublishFirstBeforePlaceJobCompletes() = runBlocking {
        val placeDeferred = CompletableDeferred<Result<Unit>>()
        var firstPublished = false
        var finalPublished = false
        val job = async {
            runRefreshPhases(
                placeJobFactory = { async { placeDeferred.await() } },
                mainFetch = {},
                publishFirst = { firstPublished = true },
                loadRest = { placeJob -> placeJob?.await() },
                publishFinal = { finalPublished = true },
            )
        }
        delay(50)
        assertTrue(firstPublished)
        assertTrue(!finalPublished)
        placeDeferred.complete(Result.success(Unit))
        job.await()
        assertTrue(finalPublished)
    }

    @Test
    fun radarPreviewCacheLoadsOnceForConcurrentCallers() = runBlocking {
        val cache = RadarPreviewCache<String>()
        val key = RadarPreviewKey(listOf("2026-12-19T12:00:00Z"), 52.02, 8.53)
        var loads = 0
        val first = async {
            cache.getOrLoad(key) {
                loads++
                delay(50)
                "img"
            }
        }
        val second = async {
            cache.getOrLoad(key) {
                loads++
                "other"
            }
        }
        assertEquals("img", first.await())
        assertEquals("img", second.await())
        assertEquals(1, loads)
        assertEquals("img", cache.getOrLoad(key) { loads++; "x" })
        assertEquals(1, loads)
    }

    @Test
    fun shouldStopRefreshingOnlyForCurrentGeneration() {
        assertTrue(shouldStopRefreshing(gen = 3L, currentGen = 3L, refreshing = true))
        assertTrue(!shouldStopRefreshing(gen = 2L, currentGen = 3L, refreshing = true))
        assertTrue(!shouldStopRefreshing(gen = 3L, currentGen = 3L, refreshing = false))
    }

    @Test
    fun metricTileToneColorsUseHexAndFallBack() {
        val base = Color(0xFF151C26)
        val tile = FfiMetricTile(
            kind = FfiMetricKind.WIND,
            title = "Wind",
            value = "10 km/h",
            sub = null,
            raw = null,
            toneHex = "#FF8800",
            toneAlpha = 0.2f,
            linkUrl = null,
            scaleSteps = null,
        )
        assertTrue(tileToneColor(tile) != null)
        assertTrue(tileContainerColor(tile, base) != base)
        val invalid = tile.copy(toneHex = "#zzzzzz")
        assertTrue(tileToneColor(invalid) == null)
        assertEquals(base, tileContainerColor(invalid, base))
    }
}
