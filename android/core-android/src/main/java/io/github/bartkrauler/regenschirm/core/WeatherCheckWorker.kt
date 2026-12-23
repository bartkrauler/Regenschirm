/**
 * Background notification pipeline shared by phone and watch. [NotificationScheduler]
 * registers a 15-minute WorkManager job when any channel is enabled;
 * [WeatherCheckWorker] asks the Rust core for new events at the current or
 * manual location, re-validates place and switches mid-flight, posts events to
 * the six notification channels and only then persists seen/cooldown state.
 */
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
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withContext
import uniffi.regenschirm_ffi.FfiAppSettings
import uniffi.regenschirm_ffi.FfiNotificationChannel
import uniffi.regenschirm_ffi.FfiNotificationCheckResult
import uniffi.regenschirm_ffi.FfiNotificationEvent
import uniffi.regenschirm_ffi.RegenschirmClient
import java.util.concurrent.TimeUnit

private const val UNIQUE_WORK_NAME = "weather-check"

/**
 * Quick retries after a failed check. WorkManager doubles the delay from 30 s
 * each time, so four retries take 7.5 minutes and fit into one period.
 */
private const val MAX_QUICK_RETRIES = 4

/**
 * A failed check retries soon, but only a few times. WorkManager's backoff
 * replaces the 15-minute period and grows up to five hours, so retrying for as
 * long as one feed is down would delay the warnings of every other feed.
 */
internal fun shouldRetrySoon(runAttemptCount: Int): Boolean = runAttemptCount < MAX_QUICK_RETRIES

/** Manual city from settings, else the newest system fix, else the stored fix. */
suspend fun resolveSnapshotCoords(
    context: Context,
    settings: FfiAppSettings,
): Pair<Double, Double>? {
    if (settings.locationMode == "city") {
        // Never locate behind the user's back in manual mode; no city means
        // no weather until one is chosen. Same "set" rule as WeatherViewModel:
        // a non-blank name counts even with 0.0/0.0 coordinates.
        val citySet = settings.cityLat != 0.0 || settings.cityLon != 0.0 ||
            settings.cityName.isNotBlank()
        return if (citySet) settings.cityLat to settings.cityLon else null
    }
    val provider = AndroidLocationProvider(context)
    // Whichever fix is newer wins: a fresh system fix beats an old stored one,
    // and a newer stored fix survives after the system fix goes stale.
    val best = listOfNotNull(provider.lastKnownFixTimed(), provider.lastKnownStoredTimed())
        .maxByOrNull { it.second }
    best?.let { return it.first.lat to it.first.lon }
    return if (settings.cityLat != 0.0 || settings.cityLon != 0.0) {
        settings.cityLat to settings.cityLon
    } else {
        null
    }
}

fun FfiAppSettings.notificationsEnabled(): Boolean =
    notifyWarnings || notifyRain || notifyStorms || notifyPollen || notifyAurora

/**
 * True while the background check has notifications enabled but no usable
 * position for the active place: the same rule the worker applies, so the
 * settings can show why the check is paused.
 */
suspend fun backgroundCheckWaitingForLocation(
    context: Context,
    settings: FfiAppSettings,
): Boolean =
    settings.locationMode != "city" &&
        settings.notificationsEnabled() &&
        resolveSnapshotCoords(context, settings) == null

/** The saved places have their own coordinates, so they need no device fix. */
internal fun FfiAppSettings.watchesSavedPlaces(): Boolean = notifyWarnings && notifySavedPlaces

/**
 * True when the place and notification-settings snapshot a check ran for
 * still matches the fresh read: otherwise its events belong to the old place
 * or the old switches and must be dropped. Null coordinates mean that only the
 * saved places were checked.
 */
internal fun sameCheckPlace(
    settings: FfiAppSettings,
    coords: Pair<Double, Double>?,
    fresh: FfiAppSettings,
    freshCoords: Pair<Double, Double>?,
): Boolean {
    // Manual cities stay exact; automatic fixes jitter a few metres between
    // checks and must not discard a valid warning as a "place change".
    val sameCoords = if (coords == null || freshCoords == null || fresh.locationMode == "city") {
        freshCoords == coords
    } else {
        !hasLocationMoved(
            DeviceLocation(coords.first, coords.second),
            DeviceLocation(freshCoords.first, freshCoords.second),
        )
    }
    return fresh.locationMode == settings.locationMode &&
        fresh.cityLat == settings.cityLat &&
        fresh.cityLon == settings.cityLon &&
        sameCoords &&
        fresh.notifyWarnings == settings.notifyWarnings &&
        fresh.notifySavedPlaces == settings.notifySavedPlaces &&
        fresh.notifyRain == settings.notifyRain &&
        fresh.notifyStorms == settings.notifyStorms &&
        fresh.notifyPollen == settings.notifyPollen &&
        fresh.notifyAurora == settings.notifyAurora &&
        fresh.notifyWarningMinSeverity == settings.notifyWarningMinSeverity &&
        fresh.pollenFilter == settings.pollenFilter &&
        fresh.radarCoverage == settings.radarCoverage
}

/**
 * Merges fresh "seen" bookkeeping with the previous state: alerts on blocked
 * channels and individually dropped alert notifications stay unseen so they
 * are re-posted later.
 */
internal fun notifyStateAfterBlocked(
    result: FfiNotificationCheckResult,
    settings: FfiAppSettings,
    blockedChannels: Set<FfiNotificationChannel>,
    droppedEventIds: Set<String> = emptySet(),
): List<String> {
    val blockedAlertIds = result.events
        .filter {
            (it.channel == FfiNotificationChannel.WARNINGS ||
                it.channel == FfiNotificationChannel.CIVIL_ALERTS) &&
                (it.channel in blockedChannels || it.id in droppedEventIds)
        }
        .map { it.id }
        .toSet()
    val oldSeen = settings.notifiedAlerts.toSet()
    return result.notifiedAlerts.filter { key ->
        if (key in oldSeen) return@filter true
        // Seen keys may carry a "~region" scope suffix; notification tags only
        // use the base place id. Rebuild the event tag to match blocked/dropped alerts.
        val placeBase = key.substringBefore('|').substringBefore('~')
        val alertSuffix = key.substringAfter('|')
        "alert-$placeBase-$alertSuffix" !in blockedAlertIds
    }
}

/**
 * Tags of existing warning notifications that no active warning backs anymore.
 * Only tags with the alert prefix are considered; other channels keep theirs.
 */
internal fun staleAlertTags(activeIds: Set<String>, existingTags: List<String?>): List<String> =
    existingTags.filterNotNull().filter { it.startsWith("alert-") && it !in activeIds }

/**
 * Posts all events first and persists the "seen" bookkeeping only afterwards:
 * a dropped or failed post must leave the state untouched so the WorkManager
 * retry still delivers the warning.
 */
internal suspend fun deliverThenPersist(
    events: List<FfiNotificationEvent>,
    post: suspend (FfiNotificationEvent) -> Unit,
    persist: suspend () -> Unit,
) {
    events.forEach { post(it) }
    persist()
}

/** Bounded wait for the asynchronous post to show up in activeNotifications. */
private suspend fun notificationPosted(manager: NotificationManager, tag: String): Boolean {
    repeat(POST_CHECK_ATTEMPTS) { attempt ->
        if (manager.activeNotifications.any { it.tag == tag && it.id == 0 }) return true
        if (attempt < POST_CHECK_ATTEMPTS - 1) delay(POST_CHECK_DELAY_MS)
    }
    return false
}

private const val POST_CHECK_ATTEMPTS = 10
private const val POST_CHECK_DELAY_MS = 50L

/**
 * Schedules the shared 15-minute notification check for phone and watch.
 * `UPDATE` keeps the existing schedule while applying changed settings and
 * cancels the unique job when all notification switches are off.
 */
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
}

/**
 * Periodic background check: asks the Rust core for new notifications at the
 * last known/manual location (or only for the saved places while no location is
 * known), persists its state back to DataStore and posts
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
        return try {
            val settings = repo.settings.first()
            if (!settings.notificationsEnabled()) {
                NotificationScheduler.sync(appContext, settings)
                return Result.success()
            }
            // Do not fetch anything when the user cannot receive notifications;
            // otherwise the warning would be silently marked as seen.
            if (!canPostNotifications(appContext)) return Result.success()
            if (runCheck(appContext, repo, settings)) failedCheckResult() else Result.success()
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            failedCheckResult()
        }
    }

    /** Reporting success only ends the retries; the next period checks again. */
    private fun failedCheckResult(): Result =
        if (shouldRetrySoon(runAttemptCount)) Result.retry() else Result.success()

    /** Returns true when a feed failed and WorkManager should retry later. */
    private suspend fun runCheck(
        appContext: Context,
        repo: SettingsRepository,
        settings: FfiAppSettings,
    ): Boolean {
        val coords = resolveSnapshotCoords(appContext, settings)
        if (coords == null && !settings.watchesSavedPlaces()) return false

        val systemLanguage = SystemLocale.systemLanguage(appContext)
        val clock12h = SystemLocale.isClock12h(appContext)
        val manager = appContext.getSystemService(NotificationManager::class.java)
        RegenschirmClient(
            appContext.cacheDir.resolve("regenschirm").absolutePath,
        ).use { client ->
            val result = withContext(Dispatchers.IO) {
                val timezone = SystemLocale.localTimezoneId()
                if (coords == null) {
                    client.checkSavedPlaceNotifications(timezone, settings, systemLanguage, clock12h)
                } else {
                    client.checkNotifications(
                        coords.first, coords.second, timezone,
                        settings, systemLanguage, clock12h,
                    )
                }
            }
            // The user may have switched place while the check ran; those
            // alerts belong to the old place.
            val fresh = repo.settings.first()
            val freshCoords = resolveSnapshotCoords(appContext, fresh)
            if (!sameCheckPlace(settings, coords, fresh, freshCoords)) return false

            createChannels(manager, client)
            // Remove notifications of warnings that ended or were cancelled,
            // but only from a complete, successful warning check.
            result.activeAlertIds?.let { activeIds ->
                val stale = staleAlertTags(
                    activeIds.toSet(),
                    manager.activeNotifications.map { it.tag },
                ).toSet()
                if (stale.isNotEmpty()) {
                    for (notification in manager.activeNotifications) {
                        val tag = notification.tag ?: continue
                        if (tag in stale) manager.cancel(tag, notification.id)
                    }
                }
            }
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
            val blockedChannels = mutableSetOf<FfiNotificationChannel>()
            val droppedEventIds = mutableSetOf<String>()
            deliverThenPersist(
                result.events,
                post = { event ->
                    val channelId = when (event.channel) {
                        FfiNotificationChannel.WARNINGS -> "warnings"
                        FfiNotificationChannel.CIVIL_ALERTS -> "civil_alerts"
                        FfiNotificationChannel.RAIN -> "rain"
                        FfiNotificationChannel.STORMS -> "storms"
                        FfiNotificationChannel.POLLEN -> "pollen"
                        FfiNotificationChannel.AURORA -> "aurora"
                    }
                    if (!canDeliverOnChannel(manager, channelId)) {
                        // A blocked channel silently drops notify(); do not mark
                        // the event as seen so it still arrives once re-enabled.
                        blockedChannels += event.channel
                        return@deliverThenPersist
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
                    // Android silently drops notifications above the per-app limit.
                    // Posting is asynchronous, so wait briefly before treating a
                    // missing notification as dropped and keeping only it unseen.
                    if (!notificationPosted(manager, event.id)) {
                        droppedEventIds += event.id
                    }
                },
                persist = {
                    // Keep already-seen keys; only persist new keys/cooldowns for
                    // events that actually posted.
                    val failedChannels = blockedChannels + result.events
                        .filter { it.id in droppedEventIds }
                        .map { it.channel }
                    val notified = notifyStateAfterBlocked(
                        result, settings, blockedChannels, droppedEventIds,
                    )
                    repo.update { current ->
                        current.copy(
                            notifiedAlerts = notified,
                            lastRainNotify = if (FfiNotificationChannel.RAIN in failedChannels) {
                                settings.lastRainNotify
                            } else {
                                result.lastRainNotify
                            },
                            lastStormNotify = if (FfiNotificationChannel.STORMS in failedChannels) {
                                settings.lastStormNotify
                            } else {
                                result.lastStormNotify
                            },
                            lastPollenNotifyDate = if (FfiNotificationChannel.POLLEN in failedChannels) {
                                settings.lastPollenNotifyDate
                            } else {
                                result.lastPollenNotifyDate
                            },
                            lastAuroraNotify = if (FfiNotificationChannel.AURORA in failedChannels) {
                                settings.lastAuroraNotify
                            } else {
                                result.lastAuroraNotify
                            },
                        )
                    }
                },
            )
            return result.shouldRetry
        }
    }

    private fun canPostNotifications(context: Context): Boolean {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(
                context,
                Manifest.permission.POST_NOTIFICATIONS,
            ) != PackageManager.PERMISSION_GRANTED
        ) {
            return false
        }
        val manager = context.getSystemService(NotificationManager::class.java)
        return manager?.areNotificationsEnabled() != false
    }

    private fun canDeliverOnChannel(manager: NotificationManager, channelId: String): Boolean {
        if (!manager.areNotificationsEnabled()) return false
        val channel = manager.getNotificationChannel(channelId) ?: return true
        return channel.importance != NotificationManager.IMPORTANCE_NONE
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
        channel("aurora", client.tr("Aurora"), NotificationManager.IMPORTANCE_DEFAULT)
    }
}
