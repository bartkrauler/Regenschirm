package io.github.bartkrauler.regenschirm.core

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.NetworkType
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withContext
import uniffi.regenschirm_ffi.FfiAppSettings
import uniffi.regenschirm_ffi.FfiNotificationChannel
import uniffi.regenschirm_ffi.RegenschirmClient
import java.util.concurrent.TimeUnit

private const val UNIQUE_WORK_NAME = "weather-check"

/** Manual city from settings, else the newest system fix, else the stored fix. */
suspend fun resolveSnapshotCoords(
    context: Context,
    settings: FfiAppSettings,
): Pair<Double, Double>? {
    if (settings.locationMode == "city") {
        // Never locate behind the user's back in manual mode; no city means
        // no weather until one is chosen.
        return if (settings.cityLat != 0.0 || settings.cityLon != 0.0) {
            settings.cityLat to settings.cityLon
        } else {
            null
        }
    }
    val provider = AndroidLocationProvider(context)
    provider.lastKnownFix()?.let { return it.lat to it.lon }
    provider.lastKnownStored()?.let { return it.lat to it.lon }
    return if (settings.cityLat != 0.0 || settings.cityLon != 0.0) {
        settings.cityLat to settings.cityLon
    } else {
        null
    }
}

private fun FfiAppSettings.notificationsEnabled(): Boolean =
    notifyWarnings || notifyRain || notifyStorms || notifyPollen

/** Schedules the shared 15-minute notification check for phone and watch. */
object NotificationScheduler {
    fun sync(context: Context, settings: FfiAppSettings) {
        if (!settings.notificationsEnabled()) {
            WorkManager.getInstance(context).cancelUniqueWork(UNIQUE_WORK_NAME)
            return
        }
        val request = PeriodicWorkRequestBuilder<WeatherCheckWorker>(15, TimeUnit.MINUTES)
            .setConstraints(
                Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build(),
            )
            .build()
        WorkManager.getInstance(context).enqueueUniquePeriodicWork(
            UNIQUE_WORK_NAME,
            ExistingPeriodicWorkPolicy.UPDATE,
            request,
        )
    }

    /** Pure decision used by unit tests. */
    fun shouldSchedule(settings: FfiAppSettings): Boolean = settings.notificationsEnabled()
}

/**
 * Periodic background check: asks the Rust core for new notifications at the
 * last known/manual location, persists its state back to DataStore and posts
 * events on the four notification channels. No network on the main thread,
 * no Google services involved.
 */
class WeatherCheckWorker(
    context: Context,
    params: WorkerParameters,
) : CoroutineWorker(context, params) {

    override suspend fun doWork(): Result {
        val appContext = applicationContext
        val repo = SettingsRepository(appContext)
        val settings = repo.settings.first()
        if (!settings.notificationsEnabled()) {
            NotificationScheduler.sync(appContext, settings)
            return Result.success()
        }
        // Do not fetch anything when the user cannot receive notifications;
        // otherwise the warning would be silently marked as seen.
        if (!canPostNotifications(appContext)) return Result.success()
        return try {
            runCheck(appContext, repo, settings)
            Result.success()
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            Result.retry()
        }
    }

    private suspend fun runCheck(
        appContext: Context,
        repo: SettingsRepository,
        settings: FfiAppSettings,
    ) {
        val coords = resolveSnapshotCoords(appContext, settings) ?: return

        val german = SystemLocale.systemIsGerman(appContext)
        val clock12h = SystemLocale.isClock12h(appContext)
        val manager = appContext.getSystemService(NotificationManager::class.java)
        RegenschirmClient(
            appContext.cacheDir.resolve("regenschirm").absolutePath,
        ).use { client ->
            val result = withContext(Dispatchers.IO) {
                client.checkNotifications(
                    coords.first, coords.second, SystemLocale.localTimezoneId(),
                    settings, german, clock12h,
                )
            }
            repo.update { current ->
                current.copy(
                    notifiedAlerts = result.notifiedAlerts,
                    lastRainNotify = result.lastRainNotify,
                    lastStormNotify = result.lastStormNotify,
                    lastPollenNotifyDate = result.lastPollenNotifyDate,
                )
            }

            createChannels(manager, client)
            val launch = appContext.packageManager.getLaunchIntentForPackage(appContext.packageName)
            val openApp = launch?.let {
                PendingIntent.getActivity(
                    appContext,
                    0,
                    it.apply {
                        flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP
                    },
                    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
                )
            }
            result.events.forEach { event ->
                val channelId = when (event.channel) {
                    FfiNotificationChannel.WARNINGS -> "warnings"
                    FfiNotificationChannel.CIVIL_ALERTS -> "civil_alerts"
                    FfiNotificationChannel.RAIN -> "rain"
                    FfiNotificationChannel.STORMS -> "storms"
                    FfiNotificationChannel.POLLEN -> "pollen"
                }
                val priority = when {
                    event.channel == FfiNotificationChannel.POLLEN -> NotificationCompat.PRIORITY_LOW
                    event.highPriority -> NotificationCompat.PRIORITY_HIGH
                    else -> NotificationCompat.PRIORITY_DEFAULT
                }
                val notification = NotificationCompat.Builder(appContext, channelId)
                    .setSmallIcon(R.drawable.ic_umbrella)
                    .setContentTitle(event.title)
                    .setContentText(event.body)
                    .setStyle(NotificationCompat.BigTextStyle().bigText(event.body))
                    .setContentIntent(openApp)
                    .setAutoCancel(true)
                    .setPriority(priority)
                    .build()
                // The event id was designed as a notification tag; hashing it
                // could collide between two alerts.
                manager.notify(event.id, 0, notification)
            }
        }
    }

    private fun canPostNotifications(context: Context): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return true
        return ContextCompat.checkSelfPermission(
            context, Manifest.permission.POST_NOTIFICATIONS,
        ) == PackageManager.PERMISSION_GRANTED
    }

    private fun createChannels(manager: NotificationManager, client: RegenschirmClient) {
        fun channel(id: String, name: String, importance: Int) {
            manager.createNotificationChannel(NotificationChannel(id, name, importance))
        }
        channel("warnings", client.tr("Warnings"), NotificationManager.IMPORTANCE_HIGH)
        channel("civil_alerts", client.tr("Civil protection warnings"), NotificationManager.IMPORTANCE_HIGH)
        channel("rain", client.tr("Rain"), NotificationManager.IMPORTANCE_DEFAULT)
        channel("storms", client.tr("Thunderstorm"), NotificationManager.IMPORTANCE_HIGH)
        channel("pollen", client.tr("Pollen"), NotificationManager.IMPORTANCE_LOW)
    }
}
