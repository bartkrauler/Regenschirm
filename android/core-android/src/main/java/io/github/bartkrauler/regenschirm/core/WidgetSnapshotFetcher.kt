package io.github.bartkrauler.regenschirm.core

import android.content.Context
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withContext
import uniffi.regenschirm_ffi.FfiWidgetSnapshot
import uniffi.regenschirm_ffi.RegenschirmClient

/**
 * Shared widget/tile/complication snapshot fetch for phone and watch: manual
 * city or the last stored device fix, then the Rust core renders all texts.
 */
suspend fun fetchWidgetSnapshot(context: Context, includeRadarImage: Boolean = false): FfiWidgetSnapshot? {
    val repo = SettingsRepository(context)
    val settings = repo.settings.first()
    val coords = resolveSnapshotCoords(context, settings) ?: return null
    val place = if (settings.locationMode == "city") settings.cityName else ""
    return withContext(Dispatchers.IO) {
        runCatching {
            RegenschirmClient(context.cacheDir.resolve("regenschirm").absolutePath).use { client ->
                client.widgetSnapshot(
                    coords.first, coords.second, place,
                    SystemLocale.localTimezoneId(),
                    settings,
                    SystemLocale.systemIsGerman(context),
                    SystemLocale.isClock12h(context),
                    includeRadarImage,
                )
            }
        }.getOrNull()
    }
}
