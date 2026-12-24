package io.github.bartkrauler.regenschirm

import io.github.bartkrauler.regenschirm.ui.hourIndexAt
import io.github.bartkrauler.regenschirm.ui.nearestPointIndexAt
import io.github.bartkrauler.regenschirm.ui.nowMarkerX
import io.github.bartkrauler.regenschirm.ui.nowPillX
import io.github.bartkrauler.regenschirm.ui.toggleHourSelection
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class HourlyCardTest {
    @Test
    fun tapInsideAnHourColumnSelectsThatHour() {
        val hour = 56f
        assertEquals(0, hourIndexAt(0f, hour, 47))
        assertEquals(0, hourIndexAt(27f, hour, 47))
        assertEquals(0, hourIndexAt(55f, hour, 47))
        assertEquals(1, hourIndexAt(56f, hour, 47))
        assertEquals(3, hourIndexAt(3.5f * hour, hour, 47))
        // Out-of-range taps clamp instead of crashing.
        assertEquals(47, hourIndexAt(100f * hour, hour, 47))
        assertEquals(0, hourIndexAt(-10f, hour, 47))
    }

    @Test
    fun tappingSelectedHourUnpinsIt() {
        assertEquals(3, toggleHourSelection(null, 3))
        assertEquals(5, toggleHourSelection(3, 5))
        assertNull(toggleHourSelection(5, 5))
    }

    @Test
    fun nowMarkerIsCentredOnTheCurrentHourColumn() {
        val first = "2026-12-02T14:00:00+01:00"
        val now = java.time.OffsetDateTime.parse("2026-12-02T14:35:00+01:00")
        // Half a column plus the 35 minutes already elapsed in the 14:00 hour.
        assertEquals(28f + 56f * 35f / 60f, nowMarkerX(first, 56f, 1000f, now), 0.01f)
        assertEquals(28f, nowMarkerX(null, 56f, 1000f, now), 0.01f)
        // Clamped at the right edge instead of leaving the chart.
        val late = java.time.OffsetDateTime.parse("2026-12-02T23:00:00+01:00")
        assertEquals(100f, nowMarkerX(first, 56f, 100f, late), 0.01f)
    }

    @Test
    fun nowPillStaysInsideTheChart() {
        val margin = 2.75f
        assertEquals(460f, nowPillX(500f, 80f, 1000f, margin), 0.01f)
        // Kept inside at both edges.
        assertEquals(margin, nowPillX(10f, 80f, 1000f, margin), 0.01f)
        assertEquals(1000f - 80f - margin, nowPillX(1000f, 80f, 1000f, margin), 0.01f)
        // One hour left: the label is wider than the chart (the old crash).
        assertEquals(margin, nowPillX(77f, 160f, 154f, margin), 0.01f)
    }

    @Test
    fun nearestPrecipitationPointFollowsColumnUnits() {
        val xs = listOf(0.5, 1.0, 3.5, 4.5)
        assertEquals(0, nearestPointIndexAt(25f, 56f, xs))
        assertEquals(1, nearestPointIndexAt(60f, 56f, xs))
        assertEquals(2, nearestPointIndexAt(190f, 56f, xs))
        assertEquals(3, nearestPointIndexAt(260f, 56f, xs))
        assertNull(nearestPointIndexAt(10f, 56f, emptyList()))
    }
}
