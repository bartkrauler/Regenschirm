package io.github.bartkrauler.regenschirm

import io.github.bartkrauler.regenschirm.ui.DashboardUiState
import io.github.bartkrauler.regenschirm.ui.snapshotBundle
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.regenschirm_ffi.RegenschirmClient

class DashboardUiStateTest {
    @get:Rule
    val cacheDir = TemporaryFolder()

    @Test
    fun aNewPlaceReplacesEverythingDerivedFromTheOldOne() {
        val berlin = DashboardUiState(
            overviewWeather = "Rain from 14:00",
            overviewWind = "Gusts up to 60 km/h",
            tangents = listOf(0.5, -0.5),
            hourSummaries = listOf("14:00 · Rain", "15:00 · Rain"),
            radarFrames = listOf("2026-12-02T14:00:00+01:00"),
            dataVersion = 3,
        )
        // Nothing is cached for the new place yet.
        val bundle = RegenschirmClient(cacheDir.root.absolutePath).use { client ->
            client.setLocation(48.14, 11.58, "Munich", false, "Europe/Berlin")
            client.snapshotBundle()
        }
        val munich = berlin.withBundle(bundle)
        assertEquals("Munich", munich.snapshot?.place)
        assertFalse(munich.loading)
        assertEquals("", munich.overviewWeather)
        assertEquals("", munich.overviewWind)
        assertTrue(munich.tangents.isEmpty())
        assertTrue(munich.hourSummaries.isEmpty())
        assertTrue(munich.radarFrames.isEmpty())
        assertEquals(4, munich.dataVersion)
    }
}
