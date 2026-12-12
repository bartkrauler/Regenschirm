package io.github.bartkrauler.regenschirm.core

import org.junit.Assert.assertEquals
import org.junit.Test

class SettingsMappingTest {
    @Test
    fun defaultsRoundTrip() {
        val original = defaultFfiSettings()
        val restored = ffiSettingsFrom(original.toPreferences())
        assertEquals(original, restored)
        assertEquals(listOf("wind", "humidity", "uv-index"), restored.pinnedTiles)
    }

    @Test
    fun mutatedValuesRoundTrip() {
        val mutated = defaultFfiSettings().copy(
            language = "de",
            cityName = "Berlin",
            cityLat = 52.52,
            cityLon = 13.405,
            showState = true,
            pinnedTiles = listOf("wind", "uv-index", "moon", "pollen"),
            pollenFilter = listOf("Hasel", "Birke"),
            notifiedAlerts = listOf("1:minor", "2:severe"),
            lastRainNotify = 42L,
            notifyWarnings = true,
        )
        val restored = ffiSettingsFrom(mutated.toPreferences())
        assertEquals(mutated, restored)
    }

    @Test
    fun missingKeysFallBackToDefaults() {
        val restored = ffiSettingsFrom(
            androidx.datastore.preferences.core.mutablePreferencesOf(),
        )
        assertEquals(defaultFfiSettings(), restored)
    }
}
