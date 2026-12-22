package io.github.bartkrauler.regenschirm.core

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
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
            showCountry = true,
            pinnedTiles = listOf("wind", "uv-index", "moon", "pollen"),
            pollenFilter = listOf("Hasel", "Birke"),
            notifiedAlerts = listOf("1:minor", "2:severe"),
            lastRainNotify = 42L,
            notifyWarnings = true,
            notifySavedPlaces = true,
            horizonExtend = true,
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

    @Test
    fun legacyBookkeepingMigratesWithoutOverwritingExistingState() {
        val legacy = defaultFfiSettings().copy(
            notifiedAlerts = listOf("52.52,13.41|nina:x:severe:false"),
            lastRainNotify = 42L,
            lastAuroraNotify = 7L,
        ).toPreferences()
        val state = androidx.datastore.preferences.core.mutablePreferencesOf()
        copyMissingBookkeeping(state, legacy)
        val restored = ffiSettingsFrom(legacy).withBookkeeping(state)
        assertEquals(legacy.asMap()[Keys.notifiedAlerts], restored.notifiedAlerts.joinToString("\u0001"))
        assertEquals(42L, restored.lastRainNotify)
        // Running again never overwrites newer state values.
        state[Keys.lastRainNotify] = 99L
        copyMissingBookkeeping(state, legacy)
        assertEquals(99L, state[Keys.lastRainNotify])
    }

    @Test
    fun bookkeepingLivesInItsOwnStore() {
        val original = defaultFfiSettings().copy(
            cityName = "Berlin",
            notifiedAlerts = listOf("1:minor"),
            lastRainNotify = 42L,
            lastAuroraNotify = 7L,
        )
        val all = original.toPreferences()
        val settingsPrefs = androidx.datastore.preferences.core.mutablePreferencesOf()
        val statePrefs = androidx.datastore.preferences.core.mutablePreferencesOf()
        writePrefs(settingsPrefs, all, includeBookkeeping = false)
        writePrefs(statePrefs, all, includeBookkeeping = true)
        // The backup-excluded state file holds exactly the five stamps, and the
        // main settings file holds none of them.
        assertEquals(5, statePrefs.asMap().size)
        assertEquals(original.toPreferences().asMap().size - 5, settingsPrefs.asMap().size)
        val restored = ffiSettingsFrom(settingsPrefs).withBookkeeping(statePrefs)
        assertEquals(original, restored)
    }

    @Test
    fun widgetsRefreshOnlyForSettingsTheyShow() {
        val settings = defaultFfiSettings().copy(language = "en", unitTemperature = "c")
        assertTrue(settings.changedForWidgets(settings.copy(language = "de")))
        assertTrue(settings.changedForWidgets(settings.copy(unitTemperature = "f")))
        assertTrue(settings.changedForWidgets(settings.copy(pollenFilter = listOf("Birke"))))
        assertFalse(settings.changedForWidgets(settings.copy(hiddenTiles = listOf("wind"))))
        // A new place updates the widgets after its data has been fetched.
        assertFalse(settings.changedForWidgets(settings.copy(cityLat = 48.14, cityLon = 11.58)))
    }
}
