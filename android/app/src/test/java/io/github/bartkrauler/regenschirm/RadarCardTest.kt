package io.github.bartkrauler.regenschirm

import io.github.bartkrauler.regenschirm.ui.earliestWarningExpiryMillis
import io.github.bartkrauler.regenschirm.ui.frameLabel
import io.github.bartkrauler.regenschirm.ui.frameLabelWidthCandidates
import io.github.bartkrauler.regenschirm.ui.nowFrameIndex
import io.github.bartkrauler.regenschirm.ui.radarCardVisible
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.time.Instant

class RadarCardTest {
    @Test
    fun radarCardVisibilityOnlyCountsOverlapWithTheWindow() {
        assertFalse(radarCardVisible(top = 900f, bottom = 1260f, viewportHeight = 800))
        assertFalse(radarCardVisible(top = -360f, bottom = 0f, viewportHeight = 800))
        assertTrue(radarCardVisible(top = 500f, bottom = 860f, viewportHeight = 800))
        assertTrue(radarCardVisible(top = -100f, bottom = 260f, viewportHeight = 800))
        assertFalse(radarCardVisible(top = 0f, bottom = 360f, viewportHeight = 0))
    }

    @Test
    fun nowFrameIndexPicksClosestFrame() {
        assertEquals(0, nowFrameIndex(emptyList()))
        val frames = listOf("2026-01-01T14:00:00Z", "2026-01-01T14:05:00Z")
        assertEquals(1, nowFrameIndex(frames, Instant.parse("2026-01-01T14:04:00Z")))
        // A tie keeps the earlier frame.
        assertEquals(0, nowFrameIndex(frames, Instant.parse("2026-01-01T14:02:30Z")))
        assertEquals(0, nowFrameIndex(listOf("not a timestamp"), Instant.parse("2026-01-01T14:04:00Z")))
    }

    @Test
    fun earliestWarningExpiryIncludesExpiredWarnings() {
        val geo = """{"features":[
            {"properties":{"expires":"2026-12-17T18:00:00+01:00"}},
            {"properties":{"expires":"2026-12-17T20:00:00+01:00"}},
            {"properties":{"expires":null}}
        ]}"""
        assertEquals(
            Instant.parse("2026-12-17T17:00:00Z").toEpochMilli(),
            earliestWarningExpiryMillis(geo),
        )
        assertEquals(null, earliestWarningExpiryMillis("""{"features":[]}"""))
    }

    @Test
    fun frameLabelMarksNowWithinThreeMinutes() {
        val now = Instant.parse("2026-01-01T14:04:00Z")
        assertTrue(frameLabel("2026-01-01T14:05:00Z", { it }, { it }, now).contains("now"))
        assertTrue(frameLabel("2026-01-01T14:09:00Z", { it }, { it }, now).contains("+5"))
        assertTrue(frameLabel("2026-01-01T13:59:00Z", { it }, { it }, now).contains("-5"))
        assertEquals("", frameLabel(null, { it }, { it }, now))
    }

    @Test
    fun frameLabelWidthCandidatesCoverActualFramesAndBounds() {
        val now = Instant.parse("2026-01-01T11:00:00Z")
        assertTrue(frameLabelWidthCandidates(emptyList(), { it }, { it }, now).isEmpty())

        val frames = listOf(
            "2026-01-01T09:00:00Z",
            "2026-01-01T11:00:00Z",
            "2026-01-01T13:00:00Z",
        )
        val clock: (String) -> String = { ts ->
            when (ts) {
                frames[0] -> "9:00 AM"
                frames[1] -> "11:00 AM"
                else -> "1:00 PM"
            }
        }
        val candidates = frameLabelWidthCandidates(frames, clock, { it }, now)
        // The real labels of every frame are covered.
        assertTrue(candidates.contains("9:00 AM · -120 min"))
        assertTrue(candidates.contains("11:00 AM · now"))
        assertTrue(candidates.contains("1:00 PM · +120 min"))
        // The widest clock (2-digit hour) bounds every reachable offset.
        assertTrue(candidates.contains("11:00 AM · +120 min"))
        assertTrue(candidates.contains("11:00 AM · -120 min"))
    }
}
