package io.github.bartkrauler.regenschirm

import io.github.bartkrauler.regenschirm.ui.fitDailyColumnWidths
import io.github.bartkrauler.regenschirm.ui.tempBarFractions
import org.junit.Assert.assertEquals
import org.junit.Test

class TempBarTest {
    @Test
    fun flatRangeAtTheTopStaysInsideTheBar() {
        // Late-evening row at the weekly maximum: the start clamps to 1.0 and
        // the width range would become empty (the old crash).
        val (start, width) = tempBarFractions(20.0, 20.0, 0.0, 20.0)
        assertEquals(0.95f, start, 0.0001f)
        assertEquals(0.05f, width, 0.0001f)
        assertEquals(true, start + width <= 1.0f + 0.0001f)
    }

    @Test
    fun normalRangeKeepsItsShare() {
        val (start, width) = tempBarFractions(5.0, 10.0, 0.0, 20.0)
        assertEquals(0.25f, start, 0.0001f)
        assertEquals(0.25f, width, 0.0001f)

        val (fullStart, fullWidth) = tempBarFractions(0.0, 20.0, 0.0, 20.0)
        assertEquals(0f, fullStart, 0.0001f)
        assertEquals(1f, fullWidth, 0.0001f)
    }

    @Test
    fun tinyRangeStillGetsAMinimumWidth() {
        val (start, width) = tempBarFractions(19.9, 20.0, 0.0, 20.0)
        assertEquals(0.95f, start, 0.0001f)
        assertEquals(0.05f, width, 0.0001f)
        assertEquals(true, start + width <= 1.0f + 0.0001f)
    }

    @Test
    fun columnWidthsStayUntouchedWhenBarHasEnoughRoom() {
        val (rain, min, max) = fitDailyColumnWidths(
            rain = 40f,
            min = 38f,
            max = 42f,
            available = 200f,
            minBarWidth = 40f,
        )
        assertEquals(40f, rain, 0.0001f)
        assertEquals(38f, min, 0.0001f)
        assertEquals(42f, max, 0.0001f)
    }

    @Test
    fun columnWidthsScaleProportionallyToKeepMinimumBarWidth() {
        val (rain, min, max) = fitDailyColumnWidths(
            rain = 80f,
            min = 60f,
            max = 60f,
            available = 140f,
            minBarWidth = 40f,
        )
        assertEquals(40f, rain, 0.0001f)
        assertEquals(30f, min, 0.0001f)
        assertEquals(30f, max, 0.0001f)
        assertEquals(100f, rain + min + max, 0.0001f)
    }

    @Test
    fun columnWidthsCollapseCleanlyWhenAvailableIsSmallerThanMinBar() {
        val (rain, min, max) = fitDailyColumnWidths(
            rain = 40f,
            min = 40f,
            max = 40f,
            available = 20f,
            minBarWidth = 40f,
        )
        assertEquals(0f, rain, 0.0001f)
        assertEquals(0f, min, 0.0001f)
        assertEquals(0f, max, 0.0001f)
    }
}
