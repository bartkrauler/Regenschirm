package io.github.bartkrauler.regenschirm

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Text
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.unit.dp
import io.github.bartkrauler.regenschirm.ui.RadarMapSlot
import io.github.bartkrauler.regenschirm.ui.RadarMapVisibility
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class RadarMapSlotUiTest {
    @get:Rule
    val compose = createComposeRule()

    private enum class SlotPosition { BELOW, VISIBLE, ABOVE }

    @Test
    fun mapSlotBuildsOnceOnOverlapAndSurvivesScrollingAway() {
        var position by mutableStateOf(SlotPosition.BELOW)
        var mapCreations = 0
        var mapDisposals = 0
        lateinit var visibility: RadarMapVisibility
        compose.setContent {
            visibility = remember { RadarMapVisibility() }
            val viewHeightPx = LocalView.current.height.takeIf { it > 0 } ?: 2000
            val viewHeight = with(LocalDensity.current) { viewHeightPx.toDp() }
            val y = when (position) {
                SlotPosition.BELOW -> viewHeight + 100.dp
                SlotPosition.VISIBLE -> 0.dp
                SlotPosition.ABOVE -> -viewHeight - 500.dp
            }
            Box(Modifier.fillMaxSize()) {
                RadarMapSlot(
                    visibility = visibility,
                    modifier = Modifier.offset(x = 0.dp, y = y).size(300.dp, 360.dp),
                ) {
                    DisposableEffect(Unit) {
                        mapCreations++
                        onDispose { mapDisposals++ }
                    }
                    Text("Fake map")
                }
                Text(
                    "Controls visible",
                    modifier = Modifier.align(Alignment.BottomCenter),
                )
            }
        }
        compose.waitForIdle()
        assertEquals(0, mapCreations)
        assertFalse(visibility.built)
        assertFalse(visibility.visible)
        compose.onNodeWithText("Controls visible").assertIsDisplayed()

        compose.runOnIdle { position = SlotPosition.VISIBLE }
        compose.waitForIdle()
        assertEquals(1, mapCreations)
        assertTrue(visibility.built)
        assertTrue(visibility.visible)
        compose.onNodeWithText("Fake map").assertIsDisplayed()

        compose.runOnIdle { position = SlotPosition.ABOVE }
        compose.waitForIdle()
        assertEquals("scrolling away must keep the map", 1, mapCreations)
        assertEquals("scrolling away must not dispose the map", 0, mapDisposals)
        assertTrue(visibility.built)
        assertFalse(visibility.visible)
        compose.onNodeWithText("Controls visible").assertIsDisplayed()

        compose.runOnIdle { position = SlotPosition.VISIBLE }
        compose.waitForIdle()
        assertEquals(1, mapCreations)
        assertEquals(0, mapDisposals)
        assertTrue(visibility.visible)
    }
}
