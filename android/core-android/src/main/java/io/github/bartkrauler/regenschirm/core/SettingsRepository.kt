/**
 * Persistence bridge between DataStore and the Rust core's [FfiAppSettings].
 * Display, unit and notification preferences live in `regenschirm_settings`;
 * device-local notification bookkeeping lives in the backup-excluded
 * `regenschirm_state` store. Tile and pollen mutations are delegated to the
 * Rust core so Android and Linux share the same storage-key rules.
 */
package io.github.bartkrauler.regenschirm.core

import android.content.Context
import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.MutablePreferences
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.booleanPreferencesKey
import androidx.datastore.preferences.core.doublePreferencesKey
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.longPreferencesKey
import androidx.datastore.preferences.core.stringPreferencesKey
import androidx.datastore.preferences.preferencesDataStore
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.emitAll
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.flow
import uniffi.regenschirm_ffi.FfiAppSettings
import uniffi.regenschirm_ffi.defaultSettings
import uniffi.regenschirm_ffi.resetTiles as ffiResetTiles
import uniffi.regenschirm_ffi.togglePollenFilter as ffiTogglePollenFilter
import uniffi.regenschirm_ffi.toggleTilePin as ffiToggleTilePin
import uniffi.regenschirm_ffi.toggleTileVisibility as ffiToggleTileVisibility

/** User-visible settings; backed up like the rest of the app's preferences. */
val Context.settingsDataStore: DataStore<Preferences> by preferencesDataStore(
    name = "regenschirm_settings",
)

/**
 * Device-local notification bookkeeping (seen alerts, cooldown stamps). Kept
 * in its own file, which the backup rules leave out: this state must never
 * leave the device.
 */
val Context.stateDataStore: DataStore<Preferences> by preferencesDataStore(
    name = "regenschirm_state",
)

private const val LIST_SEP = "\u0001"

private fun List<String>.encode(): String = joinToString(LIST_SEP)
private fun String?.decodeList(): List<String> =
    this?.split(LIST_SEP)?.filter { it.isNotEmpty() } ?: emptyList()

/** Defaults come from `regenschirm_core::settings::AppSettings::default` via FFI. */
fun defaultFfiSettings(): FfiAppSettings = defaultSettings()

/**
 * Whether moving from this settings snapshot to [other] affects rendering.
 * Background notification bookkeeping changes must not trigger a full redraw.
 */
fun FfiAppSettings.changedForDisplay(other: FfiAppSettings): Boolean {
    fun stripped(s: FfiAppSettings) = s.copy(
        notifiedAlerts = emptyList(),
        lastRainNotify = 0L,
        lastStormNotify = 0L,
        lastPollenNotifyDate = "",
        lastAuroraNotify = 0L,
    )
    return stripped(this) != stripped(other)
}

/**
 * Whether moving to [other] changes the text of the home-screen widgets. A new
 * place is not covered: it updates the widgets once its data has arrived.
 */
fun FfiAppSettings.changedForWidgets(other: FfiAppSettings): Boolean =
    language != other.language ||
        unitTemperature != other.unitTemperature ||
        unitWind != other.unitWind ||
        unitPrecipitation != other.unitPrecipitation ||
        showState != other.showState ||
        showCountry != other.showCountry ||
        pollenFilter != other.pollenFilter

internal object Keys {
    val locationMode = stringPreferencesKey("location_mode")
    val cityName = stringPreferencesKey("city_name")
    val cityLat = doublePreferencesKey("city_lat")
    val cityLon = doublePreferencesKey("city_lon")
    val savedLocations = stringPreferencesKey("saved_locations")
    val showState = booleanPreferencesKey("show_state")
    val showCountry = booleanPreferencesKey("show_country")
    val language = stringPreferencesKey("language")
    val unitTemperature = stringPreferencesKey("unit_temperature")
    val unitWind = stringPreferencesKey("unit_wind")
    val unitPressure = stringPreferencesKey("unit_pressure")
    val unitPrecipitation = stringPreferencesKey("unit_precipitation")
    val unitVisibility = stringPreferencesKey("unit_visibility")
    val colorScheme = stringPreferencesKey("color_scheme")
    val weatherBackground = booleanPreferencesKey("weather_background")
    val autoplay = booleanPreferencesKey("autoplay")
    val radarCoverage = stringPreferencesKey("radar_coverage")
    val notifyWarnings = booleanPreferencesKey("notify_warnings")
    val notifyWarningMinSeverity = stringPreferencesKey("notify_warning_min_severity")
    val notifySavedPlaces = booleanPreferencesKey("notify_saved_places")
    val notifyRain = booleanPreferencesKey("notify_rain")
    val notifyStorms = booleanPreferencesKey("notify_storms")
    val notifyPollen = booleanPreferencesKey("notify_pollen")
    val notifyAurora = booleanPreferencesKey("notify_aurora")
    val pollenFilter = stringPreferencesKey("pollen_filter")
    val hiddenTiles = stringPreferencesKey("hidden_tiles")
    val pinnedTiles = stringPreferencesKey("pinned_tiles")
    val mapShowWarnings = booleanPreferencesKey("map_show_warnings")
    val horizonExtend = booleanPreferencesKey("horizon_extend")
    val confidenceBand = booleanPreferencesKey("confidence_band")
    val notifiedAlerts = stringPreferencesKey("notified_alerts")
    val lastRainNotify = longPreferencesKey("last_rain_notify")
    val lastStormNotify = longPreferencesKey("last_storm_notify")
    val lastPollenNotifyDate = stringPreferencesKey("last_pollen_notify_date")
    val lastAuroraNotify = longPreferencesKey("last_aurora_notify")
}

fun FfiAppSettings.toPreferences(): Preferences {
    val prefs = androidx.datastore.preferences.core.mutablePreferencesOf(
        Keys.locationMode to locationMode,
        Keys.cityName to cityName,
        Keys.cityLat to cityLat,
        Keys.cityLon to cityLon,
        Keys.savedLocations to savedLocations,
        Keys.showState to showState,
        Keys.showCountry to showCountry,
        Keys.language to language,
        Keys.unitTemperature to unitTemperature,
        Keys.unitWind to unitWind,
        Keys.unitPressure to unitPressure,
        Keys.unitPrecipitation to unitPrecipitation,
        Keys.unitVisibility to unitVisibility,
        Keys.colorScheme to colorScheme,
        Keys.weatherBackground to weatherBackground,
        Keys.autoplay to autoplay,
        Keys.radarCoverage to radarCoverage,
        Keys.notifyWarnings to notifyWarnings,
        Keys.notifyWarningMinSeverity to notifyWarningMinSeverity,
        Keys.notifySavedPlaces to notifySavedPlaces,
        Keys.notifyRain to notifyRain,
        Keys.notifyStorms to notifyStorms,
        Keys.notifyPollen to notifyPollen,
        Keys.notifyAurora to notifyAurora,
        Keys.pollenFilter to pollenFilter.encode(),
        Keys.hiddenTiles to hiddenTiles.encode(),
        Keys.pinnedTiles to pinnedTiles.encode(),
        Keys.mapShowWarnings to mapShowWarnings,
        Keys.horizonExtend to horizonExtend,
        Keys.confidenceBand to confidenceBand,
        Keys.notifiedAlerts to notifiedAlerts.encode(),
        Keys.lastRainNotify to lastRainNotify,
        Keys.lastStormNotify to lastStormNotify,
        Keys.lastPollenNotifyDate to lastPollenNotifyDate,
        Keys.lastAuroraNotify to lastAuroraNotify,
    )
    return prefs
}

fun ffiSettingsFrom(prefs: Preferences): FfiAppSettings {
    val d = defaultFfiSettings()
    return FfiAppSettings(
        locationMode = prefs[Keys.locationMode] ?: d.locationMode,
        cityName = prefs[Keys.cityName] ?: d.cityName,
        cityLat = prefs[Keys.cityLat] ?: d.cityLat,
        cityLon = prefs[Keys.cityLon] ?: d.cityLon,
        savedLocations = prefs[Keys.savedLocations] ?: d.savedLocations,
        showState = prefs[Keys.showState] ?: d.showState,
        showCountry = prefs[Keys.showCountry] ?: d.showCountry,
        language = prefs[Keys.language] ?: d.language,
        unitTemperature = prefs[Keys.unitTemperature] ?: d.unitTemperature,
        unitWind = prefs[Keys.unitWind] ?: d.unitWind,
        unitPressure = prefs[Keys.unitPressure] ?: d.unitPressure,
        unitPrecipitation = prefs[Keys.unitPrecipitation] ?: d.unitPrecipitation,
        unitVisibility = prefs[Keys.unitVisibility] ?: d.unitVisibility,
        colorScheme = prefs[Keys.colorScheme] ?: d.colorScheme,
        weatherBackground = prefs[Keys.weatherBackground] ?: d.weatherBackground,
        autoplay = prefs[Keys.autoplay] ?: d.autoplay,
        radarCoverage = prefs[Keys.radarCoverage] ?: d.radarCoverage,
        notifyWarnings = prefs[Keys.notifyWarnings] ?: d.notifyWarnings,
        notifyWarningMinSeverity = prefs[Keys.notifyWarningMinSeverity] ?: d.notifyWarningMinSeverity,
        notifySavedPlaces = prefs[Keys.notifySavedPlaces] ?: d.notifySavedPlaces,
        notifyRain = prefs[Keys.notifyRain] ?: d.notifyRain,
        notifyStorms = prefs[Keys.notifyStorms] ?: d.notifyStorms,
        notifyPollen = prefs[Keys.notifyPollen] ?: d.notifyPollen,
        notifyAurora = prefs[Keys.notifyAurora] ?: d.notifyAurora,
        pollenFilter = prefs[Keys.pollenFilter]?.decodeList() ?: d.pollenFilter,
        hiddenTiles = prefs[Keys.hiddenTiles]?.decodeList() ?: d.hiddenTiles,
        pinnedTiles = prefs[Keys.pinnedTiles]?.decodeList() ?: d.pinnedTiles,
        mapShowWarnings = prefs[Keys.mapShowWarnings] ?: d.mapShowWarnings,
        horizonExtend = prefs[Keys.horizonExtend] ?: d.horizonExtend,
        confidenceBand = prefs[Keys.confidenceBand] ?: d.confidenceBand,
        notifiedAlerts = prefs[Keys.notifiedAlerts].decodeList(),
        lastRainNotify = prefs[Keys.lastRainNotify] ?: d.lastRainNotify,
        lastStormNotify = prefs[Keys.lastStormNotify] ?: d.lastStormNotify,
        lastPollenNotifyDate = prefs[Keys.lastPollenNotifyDate] ?: d.lastPollenNotifyDate,
        lastAuroraNotify = prefs[Keys.lastAuroraNotify] ?: d.lastAuroraNotify,
    )
}

/** The five device-local bookkeeping keys live in their own DataStore (not backed up). */
private val bookkeepingKeys: Set<Preferences.Key<*>> = setOf(
    Keys.notifiedAlerts,
    Keys.lastRainNotify,
    Keys.lastStormNotify,
    Keys.lastPollenNotifyDate,
    Keys.lastAuroraNotify,
)

/** Overlay the device-local notification bookkeeping from [state] onto settings from the main store. */
internal fun FfiAppSettings.withBookkeeping(state: Preferences): FfiAppSettings = copy(
    notifiedAlerts = state[Keys.notifiedAlerts].decodeList(),
    lastRainNotify = state[Keys.lastRainNotify] ?: lastRainNotify,
    lastStormNotify = state[Keys.lastStormNotify] ?: lastStormNotify,
    lastPollenNotifyDate = state[Keys.lastPollenNotifyDate] ?: lastPollenNotifyDate,
    lastAuroraNotify = state[Keys.lastAuroraNotify] ?: lastAuroraNotify,
)

/** Copy preferences between stores, writing either only bookkeeping or only visible settings. */
internal fun writePrefs(
    target: MutablePreferences,
    source: Preferences,
    includeBookkeeping: Boolean,
) {
    source.asMap().forEach { (key, value) ->
        if ((key in bookkeepingKeys) != includeBookkeeping) return@forEach
        @Suppress("UNCHECKED_CAST")
        target[key as Preferences.Key<Any>] = value as Any
    }
}

/** Copy legacy bookkeeping keys that the new state store does not have yet. */
@Suppress("UNCHECKED_CAST")
internal fun copyMissingBookkeeping(target: MutablePreferences, source: Preferences) {
    source.asMap().forEach { (key, value) ->
        if (key in bookkeepingKeys && !target.asMap().containsKey(key)) {
            target[key as Preferences.Key<Any>] = value as Any
        }
    }
}

@Suppress("UNCHECKED_CAST")
private fun MutablePreferences.removeBookkeeping() {
    bookkeepingKeys.forEach { key ->
        remove(key as Preferences.Key<Any>)
    }
}

/** DataStore-backed settings; tile/pollen mutations go through the Rust core. */
class SettingsRepository(private val context: Context) {
    private val store: DataStore<Preferences> = context.settingsDataStore
    private val stateStore: DataStore<Preferences> = context.stateDataStore

    /**
     * v1.5.1 stored notification bookkeeping in `regenschirm_settings`. Move it
     * once into the backup-excluded state store before any read or edit can
     * strip the old keys.
     */
    private suspend fun migrateLegacyBookkeeping() {
        val legacy = store.data.first()
        if (bookkeepingKeys.none { it in legacy.asMap() }) return
        stateStore.edit { state -> copyMissingBookkeeping(state, legacy) }
        store.edit { prefs -> prefs.removeBookkeeping() }
    }

    val settings: Flow<FfiAppSettings> = flow {
        migrateLegacyBookkeeping()
        emitAll(combine(store.data, stateStore.data) { prefs, state ->
            ffiSettingsFrom(prefs).withBookkeeping(state)
        })
    }

    suspend fun update(transform: (FfiAppSettings) -> FfiAppSettings) {
        migrateLegacyBookkeeping()
        val stateBefore = stateStore.data.first()
        // Read and transform inside the DataStore edit so a concurrent write
        // from another process (worker, app) is never clobbered by a stale
        // snapshot.
        var before: FfiAppSettings? = null
        var after: FfiAppSettings? = null
        store.edit { prefs ->
            val current = ffiSettingsFrom(prefs).withBookkeeping(stateBefore)
            val updated = transform(current)
            prefs.clear()
            writePrefs(prefs, updated.toPreferences(), includeBookkeeping = false)
            before = current
            after = updated
        }
        val current = before ?: return
        val updated = after ?: return
        // Only touch the bookkeeping file when the transform actually changed it,
        // so a settings edit never races another writer of the state file.
        if (updated.notifiedAlerts != current.notifiedAlerts ||
            updated.lastRainNotify != current.lastRainNotify ||
            updated.lastStormNotify != current.lastStormNotify ||
            updated.lastPollenNotifyDate != current.lastPollenNotifyDate ||
            updated.lastAuroraNotify != current.lastAuroraNotify
        ) {
            val all = updated.toPreferences()
            stateStore.edit { state ->
                state.clear()
                writePrefs(state, all, includeBookkeeping = true)
            }
        }
    }

    suspend fun toggleTileVisibility(key: String) =
        update { ffiToggleTileVisibility(it, key) }

    suspend fun toggleTilePin(key: String) =
        update { ffiToggleTilePin(it, key) }

    suspend fun togglePollenFilter(kindKey: String) =
        update { ffiTogglePollenFilter(it, kindKey) }

    suspend fun resetTiles() = update { ffiResetTiles(it) }

    suspend fun setMapShowWarnings(value: Boolean) = update { it.copy(mapShowWarnings = value) }
}
