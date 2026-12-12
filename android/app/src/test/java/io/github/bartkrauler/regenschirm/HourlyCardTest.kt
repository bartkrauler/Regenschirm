package io.github.bartkrauler.regenschirm

import io.github.bartkrauler.regenschirm.ui.hourIndexAt
import io.github.bartkrauler.regenschirm.ui.nowMarkerX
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
}
