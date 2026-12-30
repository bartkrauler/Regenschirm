/**
 * WorkManager jobs for the home-screen widgets. The shared "widget-refresh"
 * periodic job (30 min, network required) updates only widget types currently
 * placed on a launcher; [BaseRegenschirmWidgetReceiver] reschedules it on
 * widget enable/update and cancels it only when the last widget is removed.
 * App refreshes also call [updatePlacedWidgets] after fetching fresh data.
 * A second job, "widget-redraw", covers the time without a connection.
 */
package io.github.bartkrauler.regenschirm.ui

import android.appwidget.AppWidgetManager
import android.content.ComponentName
import android.content.Context
import androidx.glance.appwidget.GlanceAppWidgetReceiver
import androidx.glance.appwidget.GlanceAppWidgetManager
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.NetworkType
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import androidx.work.workDataOf
import io.github.bartkrauler.regenschirm.AirQualityWidget
import io.github.bartkrauler.regenschirm.Forecast24hWidget
import io.github.bartkrauler.regenschirm.ForecastFullWidget
import io.github.bartkrauler.regenschirm.ForecastWeekWidget
import io.github.bartkrauler.regenschirm.RadarWidget
import io.github.bartkrauler.regenschirm.RadarWidgetConfigStore
import io.github.bartkrauler.regenschirm.RegenschirmWidget
import io.github.bartkrauler.regenschirm.widget.WidgetDataCache
import java.util.concurrent.TimeUnit

private const val REFRESH_WORK = "widget-refresh"
private const val REDRAW_WORK = "widget-redraw"
private const val KEY_OFFLINE_ONLY = "offline-only"

/** Refreshes only the widget types actually placed on a homescreen. */
class WidgetRefreshWorker(
    context: Context,
    params: WorkerParameters,
) : CoroutineWorker(context, params) {
    override suspend fun doWork(): Result {
        if (inputData.getBoolean(KEY_OFFLINE_ONLY, false) && isOnline(applicationContext)) {
            return Result.success()
        }
        return try {
            updatePlacedWidgets(applicationContext)
            Result.success()
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            Result.retry()
        }
    }
}

suspend fun updatePlacedWidgets(context: Context) {
    val manager = GlanceAppWidgetManager(context)
    val placed = listOf(
        RadarWidget(),
        RegenschirmWidget(),
        Forecast24hWidget(),
        ForecastWeekWidget(),
        ForecastFullWidget(),
        AirQualityWidget(),
    ).associateWith { widget ->
        runCatching { manager.getGlanceIds(widget.javaClass) }.getOrDefault(emptyList())
    }.filterValues { it.isNotEmpty() }
    if (placed.isEmpty()) return
    // Load before the updates: a widget whose Glance session is still open only
    // recomposes and would not fetch anything itself. Distinct radar configs
    // fetch their own frame windows; animated ones run before static ones so
    // static widgets can reuse the fresh snapshot without a second call.
    val radarEntry = placed.entries.firstOrNull { it.key is RadarWidget }
    if (radarEntry != null) {
        val requests = radarEntry.value
            .map { glanceId ->
                val appWidgetId = runCatching { manager.getAppWidgetId(glanceId) }
                    .getOrDefault(AppWidgetManager.INVALID_APPWIDGET_ID)
                RadarWidgetConfigStore.get(context, appWidgetId).toFfiRequest()
            }
            .distinct()
            .sortedByDescending { it.maxFrames }
        for (req in requests) {
            WidgetDataCache.getForRequest(context, radarRequest = req)
        }
    } else {
        WidgetDataCache.get(context, includeRadarImage = false)
    }
    placed.forEach { (widget, ids) ->
        ids.forEach { id -> runCatching { widget.update(context, id) } }
    }
}

/** All widget receivers: refresh on enable/update, cancel the shared job only when none remain. */
val ALL_WIDGET_RECEIVERS: List<Class<out GlanceAppWidgetReceiver>> = listOf(
    io.github.bartkrauler.regenschirm.RegenschirmWidgetReceiver::class.java,
    io.github.bartkrauler.regenschirm.Forecast24hWidgetReceiver::class.java,
    io.github.bartkrauler.regenschirm.ForecastWeekWidgetReceiver::class.java,
    io.github.bartkrauler.regenschirm.ForecastFullWidgetReceiver::class.java,
    io.github.bartkrauler.regenschirm.AirQualityWidgetReceiver::class.java,
    io.github.bartkrauler.regenschirm.RadarWidgetReceiver::class.java,
)

/**
 * Shared receiver lifecycle: (re)schedule the periodic refresh on enable and
 * update, and cancel the shared jobs only once the last of the six widgets is
 * removed from the homescreen.
 */
abstract class BaseRegenschirmWidgetReceiver : GlanceAppWidgetReceiver() {
    override fun onEnabled(context: Context) {
        super.onEnabled(context)
        scheduleWidgetRefresh(context)
    }

    override fun onUpdate(
        context: Context,
        appWidgetManager: AppWidgetManager,
        appWidgetIds: IntArray,
    ) {
        super.onUpdate(context, appWidgetManager, appWidgetIds)
        scheduleWidgetRefresh(context)
    }

    override fun onDisabled(context: Context) {
        super.onDisabled(context)
        val manager = AppWidgetManager.getInstance(context)
        val anyLeft = ALL_WIDGET_RECEIVERS.any { receiver ->
            manager.getAppWidgetIds(ComponentName(context, receiver)).isNotEmpty()
        }
        if (!anyLeft) {
            WorkManager.getInstance(context).cancelUniqueWork(REFRESH_WORK)
            WorkManager.getInstance(context).cancelUniqueWork(REDRAW_WORK)
        }
    }
}

fun scheduleWidgetRefresh(context: Context) {
    val refresh = PeriodicWorkRequestBuilder<WidgetRefreshWorker>(30, TimeUnit.MINUTES)
        .setConstraints(
            Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build(),
        )
        .build()
    // The refresh waits for a connection. Without one, this job redraws from
    // the cache, so that ended warnings disappear and old data gets its date.
    val redraw = PeriodicWorkRequestBuilder<WidgetRefreshWorker>(30, TimeUnit.MINUTES)
        .setInputData(workDataOf(KEY_OFFLINE_ONLY to true))
        .build()
    WorkManager.getInstance(context).run {
        enqueueUniquePeriodicWork(REFRESH_WORK, ExistingPeriodicWorkPolicy.UPDATE, refresh)
        enqueueUniquePeriodicWork(REDRAW_WORK, ExistingPeriodicWorkPolicy.UPDATE, redraw)
    }
}

private fun isOnline(context: Context): Boolean {
    val manager = context.getSystemService(android.net.ConnectivityManager::class.java)
    return manager?.getNetworkCapabilities(manager.activeNetwork)
        ?.hasCapability(android.net.NetworkCapabilities.NET_CAPABILITY_VALIDATED) == true
}
