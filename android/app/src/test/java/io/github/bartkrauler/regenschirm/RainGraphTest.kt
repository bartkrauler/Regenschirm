package io.github.bartkrauler.regenschirm

import io.github.bartkrauler.regenschirm.ui.HourlyAmount
import io.github.bartkrauler.regenschirm.ui.RainPoint
import io.github.bartkrauler.regenschirm.ui.currentRainPoint
import io.github.bartkrauler.regenschirm.ui.hourlyRainPoints
import io.github.bartkrauler.regenschirm.ui.isRadarStale
import io.github.bartkrauler.regenschirm.ui.isRainTick
import io.github.bartkrauler.regenschirm.ui.rainFraction
import io.github.bartkrauler.regenschirm.ui.rainPointAt
import io.github.bartkrauler.regenschirm.ui.rainWindow
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class RainGraphTest {
    private fun point(secs: Long, rate: Double = 0.0) = RainPoint(secs, rate, "", "")
    private val points = listOf(0L, 300L, 600L, 900L).map { point(it) }

    @Test
    fun windowKeepsOneNeighbourOnEachSide() {
        assertEquals(points.subList(0, 3), rainWindow(points, 100, 500))
        assertEquals(points, rainWindow(points, 100, 5000))
        assertEquals(points, rainWindow(points, -50, 900))
    }

    @Test
    fun windowIsEmptyWithoutOverlap() {
        assertTrue(rainWindow(emptyList(), 0, 100).isEmpty())
        assertTrue(rainWindow(points, 900, 2000).isEmpty())
        assertTrue(rainWindow(points, -200, -100).isEmpty())
    }

    @Test
    fun scaleOrdersTheBandsAndNeverOverflows() {
        assertEquals(0f, rainFraction(0.0, 0.0), 0f)
        val light = rainFraction(0.5, 0.0)
        val moderate = rainFraction(2.0, 0.0)
        assertTrue(0f < light && light < moderate && moderate < 1f)
        assertEquals(1f, rainFraction(80.0, 80.0), 0f)
    }

    @Test
    fun currentPointIsTheLatestThatHasBegun() {
        assertEquals(300L, currentRainPoint(points, 599)?.epochSecs)
        assertEquals(0L, currentRainPoint(points, -10)?.epochSecs)
        assertNull(currentRainPoint(emptyList(), 0))
    }

    @Test
    fun hourlyAmountsBelongToTheHourBeforeTheirTimestamp() {
        fun record(hour: Int, amount: Double?) = HourlyAmount(hour * 3600L, "$hour:00", 0, amount, "$amount")
        val hours = hourlyRainPoints(listOf(record(21, 3.1), record(22, 0.0), record(23, 1.5), record(24, null)))
        assertEquals(listOf("21:00" to 0.0, "22:00" to 1.5), hours.map { it.timeText to it.mmPerHour })
        // 21:45 lies in the hour that ends at 22:00.
        assertEquals(0.0, currentRainPoint(hours, 21 * 3600L + 45 * 60)?.mmPerHour)
        // A gap hides which hour the amount belongs to.
        assertTrue(hourlyRainPoints(listOf(record(1, 1.0), record(3, 1.0))).isEmpty())
    }

    @Test
    fun radarExpiresAfterFifteenMinutes() {
        assertFalse(isRadarStale(points, 900))
        assertTrue(isRadarStale(points, 901))
        assertTrue(isRadarStale(emptyList(), 0))
    }

    @Test
    fun ticksFollowLocalTime() {
        // 18:00 and 19:00 at UTC+1.
        assertTrue(isRainTick(RainPoint(17 * 3600L, 0.0, "", "", 3600), 6 * 3600L))
        assertFalse(isRainTick(RainPoint(18 * 3600L, 0.0, "", "", 3600), 6 * 3600L))
    }

    @Test
    fun touchSnapsToTheNearestVisiblePoint() {
        assertEquals(300L, rainPointAt(points, 40f, 100f, 0, 900)?.epochSecs)
        // The clipped neighbour left of the window cannot be selected.
        assertEquals(300L, rainPointAt(points, 0f, 100f, 100, 900)?.epochSecs)
        assertEquals(900L, rainPointAt(points, 500f, 100f, 0, 900)?.epochSecs)
        assertNull(rainPointAt(points, 10f, 0f, 0, 900))
    }
}
