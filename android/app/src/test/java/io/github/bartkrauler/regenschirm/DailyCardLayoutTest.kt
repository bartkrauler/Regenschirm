package io.github.bartkrauler.regenschirm

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import io.github.bartkrauler.regenschirm.ui.DailyCard
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import uniffi.regenschirm_ffi.FfiDailyRow

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w412dp-h915dp-xxhdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class DailyCardLayoutTest {
    @get:Rule
    val compose = createComposeRule()

    private fun sampleDay(
        date: String,
        weekday: String,
        tmin: Double,
        tmax: Double,
        tminText: String,
        tmaxText: String,
        probText: String,
        precipSum: Double,
        precipText: String,
    ) = FfiDailyRow(
        date = date,
        weekday = weekday,
        tmin = tmin,
        tmax = tmax,
        precipSum = precipSum,
        probMax = if (precipSum > 0.0) 80.0 else 0.0,
        probText = probText,
        tminText = tminText,
        tmaxText = tmaxText,
        precipText = precipText,
        windText = null,
        gustText = null,
        sunshineText = null,
        icon = null,
        windMax = null,
        gustMax = null,
        sunshineMin = null,
        periods = emptyList(),
        precipQ10 = null,
        precipQ90 = null,
        precipRangeText = null,
    )

    private fun measureBarWidthAndCheckAlignment(cardWidth: Dp, fontScale: Float): Float {
        var density = 1f
        compose.setContent {
            val current = LocalDensity.current
            density = current.density
            CompositionLocalProvider(LocalDensity provides Density(current.density, fontScale)) {
                MaterialTheme {
                    Box(modifier = Modifier.width(cardWidth)) {
                        DailyCard(
                            daily = listOf(
                                sampleDay(
                                    date = "2026-12-27",
                                    weekday = "Sun",
                                    tmin = -2.4,
                                    tmax = 5.8,
                                    tminText = "-2,4 °C",
                                    tmaxText = "5,8 °C",
                                    probText = "80 %",
                                    precipSum = 4.2,
                                    precipText = "4,2 mm",
                                ),
                                sampleDay(
                                    date = "2026-12-28",
                                    weekday = "Mon",
                                    tmin = 1.0,
                                    tmax = 9.5,
                                    tminText = "1,0 °C",
                                    tmaxText = "9,5 °C",
                                    probText = "10 %",
                                    precipSum = 0.0,
                                    precipText = "0,0 mm",
                                ),
                            ),
                            tr = { it },
                        )
                    }
                }
            }
        }
        val rainHeader = compose.onNodeWithText("Rain").fetchSemanticsNode().boundsInRoot
        val minHeader = compose.onNodeWithText("Min").fetchSemanticsNode().boundsInRoot
        val maxHeader = compose.onNodeWithText("Max").fetchSemanticsNode().boundsInRoot
        val minValue = compose.onNodeWithText("-2,4 °C").fetchSemanticsNode().boundsInRoot
        val maxValue = compose.onNodeWithText("5,8 °C").fetchSemanticsNode().boundsInRoot

        // Headings and row values share the exact same dynamic column edges.
        assertEquals(minHeader.right, minValue.right, 1f)
        assertEquals(maxHeader.right, maxValue.right, 1f)
        assertTrue("Max column must stay inside card", maxHeader.right <= cardWidth.value * density + 1f)

        // Spacers around the bar: 8.dp (Rain->Bar) + 8.dp (Bar->Min).
        return (minHeader.left - rainHeader.right) / density - 16f
    }

    @Test
    fun barExpandsWithCardWidthAndStaysAligned() {
        val barWidthDp = measureBarWidthAndCheckAlignment(cardWidth = 388.dp, fontScale = 1.0f)
        assertTrue("Expected wide bar on 412dp phone, got ${barWidthDp}dp", barWidthDp >= 100f)
    }

    @Test
    fun barKeepsMinimumWidthAtLargeFontScale() {
        val barWidthDp = measureBarWidthAndCheckAlignment(cardWidth = 336.dp, fontScale = 2.0f)
        assertTrue("Expected bar >= 40dp at 2x fontScale, got ${barWidthDp}dp", barWidthDp >= 39f)
    }
}
