package io.github.bartkrauler.regenschirm.wear

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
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
    fun wearPagesKeepNavigationOrder() {
        assertEquals(
            listOf(
                WearPage.Now,
                WearPage.Hourly,
                WearPage.Daily,
                WearPage.Measurements,
                WearPage.Radar,
                WearPage.History,
                WearPage.Settings,
            ),
            WearPage.entries,
        )
    }
}
