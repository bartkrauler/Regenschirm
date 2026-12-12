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
import kotlinx.coroutines.flow.map
import uniffi.regenschirm_ffi.FfiAppSettings
import uniffi.regenschirm_ffi.defaultSettings
import uniffi.regenschirm_ffi.resetTiles as ffiResetTiles
import uniffi.regenschirm_ffi.togglePollenFilter as ffiTogglePollenFilter
import uniffi.regenschirm_ffi.toggleTilePin as ffiToggleTilePin
import uniffi.regenschirm_ffi.toggleTileVisibility as ffiToggleTileVisibility

val Context.settingsDataStore: DataStore<Preferences> by preferencesDataStore(
    name = "regenschirm_settings",
)

private const val LIST_SEP = "\u0001"

private fun List<String>.encode(): String = joinToString(LIST_SEP)
private fun String?.decodeList(): List<String> =
    this?.split(LIST_SEP)?.filter { it.isNotEmpty() } ?: emptyList()

/** Defaults come from `regenschirm_core::settings::AppSettings::default` via FFI. */
fun defaultFfiSettings(): FfiAppSettings = defaultSettings()

private object Keys {
    val locationMode = stringPreferencesKey("location_mode")
    val cityName = stringPreferencesKey("city_name")
    val cityLat = doublePreferencesKey("city_lat")
    val cityLon = doublePreferencesKey("city_lon")
    val savedLocations = stringPreferencesKey("saved_locations")
    val showState = booleanPreferencesKey("show_state")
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
    val notifyRain = booleanPreferencesKey("notify_rain")
    val notifyStorms = booleanPreferencesKey("notify_storms")
    val notifyPollen = booleanPreferencesKey("notify_pollen")
    val pollenFilter = stringPreferencesKey("pollen_filter")
    val hiddenTiles = stringPreferencesKey("hidden_tiles")
    val pinnedTiles = stringPreferencesKey("pinned_tiles")
    val mapShowWarnings = booleanPreferencesKey("map_show_warnings")
    val notifiedAlerts = stringPreferencesKey("notified_alerts")
    val lastRainNotify = longPreferencesKey("last_rain_notify")
    val lastStormNotify = longPreferencesKey("last_storm_notify")
    val lastPollenNotifyDate = stringPreferencesKey("last_pollen_notify_date")
}

fun FfiAppSettings.toPreferences(): Preferences {
    val prefs = androidx.datastore.preferences.core.mutablePreferencesOf(
        Keys.locationMode to locationMode,
        Keys.cityName to cityName,
        Keys.cityLat to cityLat,
        Keys.cityLon to cityLon,
        Keys.savedLocations to savedLocations,
        Keys.showState to showState,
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
        Keys.notifyRain to notifyRain,
        Keys.notifyStorms to notifyStorms,
        Keys.notifyPollen to notifyPollen,
        Keys.pollenFilter to pollenFilter.encode(),
        Keys.hiddenTiles to hiddenTiles.encode(),
        Keys.pinnedTiles to pinnedTiles.encode(),
        Keys.mapShowWarnings to mapShowWarnings,
        Keys.notifiedAlerts to notifiedAlerts.encode(),
        Keys.lastRainNotify to lastRainNotify,
        Keys.lastStormNotify to lastStormNotify,
        Keys.lastPollenNotifyDate to lastPollenNotifyDate,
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
        notifyRain = prefs[Keys.notifyRain] ?: d.notifyRain,
        notifyStorms = prefs[Keys.notifyStorms] ?: d.notifyStorms,
        notifyPollen = prefs[Keys.notifyPollen] ?: d.notifyPollen,
        pollenFilter = prefs[Keys.pollenFilter]?.decodeList() ?: d.pollenFilter,
        hiddenTiles = prefs[Keys.hiddenTiles]?.decodeList() ?: d.hiddenTiles,
        pinnedTiles = prefs[Keys.pinnedTiles]?.decodeList() ?: d.pinnedTiles,
        mapShowWarnings = prefs[Keys.mapShowWarnings] ?: d.mapShowWarnings,
        notifiedAlerts = prefs[Keys.notifiedAlerts].decodeList(),
        lastRainNotify = prefs[Keys.lastRainNotify] ?: d.lastRainNotify,
        lastStormNotify = prefs[Keys.lastStormNotify] ?: d.lastStormNotify,
        lastPollenNotifyDate = prefs[Keys.lastPollenNotifyDate] ?: d.lastPollenNotifyDate,
    )
}

/** DataStore-backed settings; tile/pollen mutations go through the Rust core. */
class SettingsRepository(private val context: Context) {
    private val store: DataStore<Preferences> = context.settingsDataStore

    val settings: Flow<FfiAppSettings> = store.data.map { ffiSettingsFrom(it) }

    suspend fun update(transform: (FfiAppSettings) -> FfiAppSettings) {
        store.edit { prefs ->
            val updated = transform(ffiSettingsFrom(prefs))
            prefs.clear()
            @Suppress("UNCHECKED_CAST")
            updated.toPreferences().asMap().forEach { (key, value) ->
                (prefs as MutablePreferences)[key as Preferences.Key<Any>] = value as Any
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
