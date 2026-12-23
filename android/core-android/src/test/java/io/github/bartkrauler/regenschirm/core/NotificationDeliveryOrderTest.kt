package io.github.bartkrauler.regenschirm.core

import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.regenschirm_ffi.FfiNotificationChannel
import uniffi.regenschirm_ffi.FfiNotificationCheckResult
import uniffi.regenschirm_ffi.FfiNotificationEvent

class NotificationDeliveryOrderTest {
    private fun event(id: String) = FfiNotificationEvent(
        channel = FfiNotificationChannel.RAIN,
        id = id,
        title = "Rain",
        body = "",
        highPriority = false,
    )

    @Test
    fun postsBeforePersisting() = runBlocking {
        val calls = mutableListOf<String>()
        deliverThenPersist(
            listOf(event("rain")),
            post = { calls += "post:${it.id}" },
            persist = { calls += "persist" },
        )
        assertEquals(listOf("post:rain", "persist"), calls)
    }

    @Test
    fun placeRecheckDropsChecksFromTheOldPlace() {
        val settings = defaultFfiSettings().copy(
            locationMode = "city", cityName = "Berlin", cityLat = 52.52, cityLon = 13.405,
        )
        val coords = 52.52 to 13.405
        assertTrue(sameCheckPlace(settings, coords, settings, coords))
        // City changed while the check ran.
        assertFalse(sameCheckPlace(settings, coords, settings.copy(cityLat = 48.14, cityLon = 11.58), 48.14 to 11.58))
        // Device mode changed while the check ran.
        assertFalse(sameCheckPlace(settings, coords, settings.copy(locationMode = "auto"), coords))
        // Auto location fix moved while the check ran.
        assertFalse(sameCheckPlace(settings, coords, settings, 48.14 to 11.58))
        // A few metres of GPS drift in automatic mode keep the same check.
        val auto = settings.copy(locationMode = "auto")
        assertTrue(sameCheckPlace(auto, coords, auto, 52.525 to 13.41))
        // A notification setting changed while the check ran (flip vs. defaults).
        assertFalse(sameCheckPlace(settings, coords, settings.copy(notifyRain = !settings.notifyRain), coords))
        assertFalse(sameCheckPlace(settings, coords, settings.copy(notifyWarnings = !settings.notifyWarnings), coords))
        val otherSeverity = if (settings.notifyWarningMinSeverity == "minor") "extreme" else "minor"
        assertFalse(sameCheckPlace(settings, coords, settings.copy(notifyWarningMinSeverity = otherSeverity), coords))
        assertFalse(sameCheckPlace(settings, coords, settings.copy(pollenFilter = listOf("Birke")), coords))
        val otherCoverage = if (settings.radarCoverage == "500km") "100km" else "500km"
        assertFalse(sameCheckPlace(settings, coords, settings.copy(radarCoverage = otherCoverage), coords))
        assertTrue(sameCheckPlace(settings, coords, settings.copy(unitTemperature = "f"), coords))
    }

    @Test
    fun placeRecheckAcceptsChecksWithoutADeviceFix() {
        val auto = defaultFfiSettings().copy(locationMode = "auto")
        // Only the saved places were checked, and there is still no fix.
        assertTrue(sameCheckPlace(auto, null, auto, null))
        // A fix arrived or expired while the check ran.
        assertFalse(sameCheckPlace(auto, null, auto, 52.52 to 13.405))
        assertFalse(sameCheckPlace(auto, 52.52 to 13.405, auto, null))
    }

    @Test
    fun savedPlacesAreWatchedOnlyWithBothSwitchesOn() {
        val off = defaultFfiSettings().copy(notifyWarnings = false, notifySavedPlaces = false)
        assertFalse(off.watchesSavedPlaces())
        assertFalse(off.copy(notifyWarnings = true).watchesSavedPlaces())
        assertFalse(off.copy(notifySavedPlaces = true).watchesSavedPlaces())
        assertTrue(off.copy(notifyWarnings = true, notifySavedPlaces = true).watchesSavedPlaces())
    }

    @Test
    fun blockedSavedPlaceAlertIsNotMarkedAsSeen() {
        val savedEvent = FfiNotificationEvent(
            channel = FfiNotificationChannel.WARNINGS,
            id = "alert-53.55,9.99-warn:severe",
            title = "Hamburg: Wind",
            body = "",
            highPriority = true,
        )
        val prev = "52.52,13.41|old:minor"
        val result = FfiNotificationCheckResult(
            events = listOf(savedEvent),
            notifiedAlerts = listOf(prev, "53.55,9.99|warn:severe"),
            lastRainNotify = 0L,
            lastStormNotify = 0L,
            lastPollenNotifyDate = "",
            lastAuroraNotify = 0L,
            shouldRetry = false,
            activeAlertIds = null,
        )
        val settings = defaultFfiSettings().copy(notifiedAlerts = listOf(prev))
        val notified = notifyStateAfterBlocked(
            result, settings, setOf(FfiNotificationChannel.WARNINGS),
        )
        assertEquals(listOf(prev), notified)
    }

    @Test
    fun blockedChannelEventsAreNotMarkedAsSeen() {
        val warningEvent = FfiNotificationEvent(
            channel = FfiNotificationChannel.WARNINGS,
            id = "alert-52.52,13.41-warn:severe",
            title = "Warning",
            body = "",
            highPriority = true,
        )
        val civilEvent = FfiNotificationEvent(
            channel = FfiNotificationChannel.CIVIL_ALERTS,
            id = "alert-52.52,13.41-nina:x:extreme:false",
            title = "Civil",
            body = "",
            highPriority = true,
        )
        val result = FfiNotificationCheckResult(
            events = listOf(warningEvent, civilEvent),
            notifiedAlerts = listOf(
                "52.52,13.41|old:minor",
                "52.52,13.41|warn:severe",
                "52.52,13.41|nina:x:extreme:false",
            ),
            lastRainNotify = 0L,
            lastStormNotify = 0L,
            lastPollenNotifyDate = "",
            lastAuroraNotify = 0L,
            shouldRetry = false,
            activeAlertIds = null,
        )
        val settings = defaultFfiSettings().copy(
            notifiedAlerts = listOf("52.52,13.41|old:minor"),
        )
        val notified = notifyStateAfterBlocked(
            result, settings, setOf(FfiNotificationChannel.WARNINGS),
        )
        // Old keys survive, the blocked warning is not marked, civil alert is kept.
        assertEquals(
            listOf(
                "52.52,13.41|old:minor",
                "52.52,13.41|nina:x:extreme:false",
            ),
            notified,
        )
    }

    @Test
    fun blockedRegionScopedAlertIsNotMarkedAsSeen() {
        val warningEvent = FfiNotificationEvent(
            channel = FfiNotificationChannel.WARNINGS,
            id = "alert-41.90,12.50-warn:severe",
            title = "Warning",
            body = "",
            highPriority = true,
        )
        val old = "41.90,12.50~IT:IT010|old:minor"
        val blockedKey = "41.90,12.50~IT:IT010|warn:severe"
        val result = FfiNotificationCheckResult(
            events = listOf(warningEvent),
            notifiedAlerts = listOf(old, blockedKey),
            lastRainNotify = 0L,
            lastStormNotify = 0L,
            lastPollenNotifyDate = "",
            lastAuroraNotify = 0L,
            shouldRetry = false,
            activeAlertIds = null,
        )
        val settings = defaultFfiSettings().copy(notifiedAlerts = listOf(old))
        val notified = notifyStateAfterBlocked(
            result, settings, setOf(FfiNotificationChannel.WARNINGS),
        )
        assertEquals(listOf(old), notified)
    }

    @Test
    fun droppedWarningDoesNotKeepDeliveredWarningsUnseen() {
        val delivered = FfiNotificationEvent(
            channel = FfiNotificationChannel.WARNINGS,
            id = "alert-52.52,13.41-warn:moderate",
            title = "Delivered",
            body = "",
            highPriority = false,
        )
        val dropped = FfiNotificationEvent(
            channel = FfiNotificationChannel.WARNINGS,
            id = "alert-52.52,13.41-warn:severe",
            title = "Dropped",
            body = "",
            highPriority = true,
        )
        val result = FfiNotificationCheckResult(
            events = listOf(delivered, dropped),
            notifiedAlerts = listOf(
                "52.52,13.41|old:minor",
                "52.52,13.41|warn:moderate",
                "52.52,13.41|warn:severe",
            ),
            lastRainNotify = 0L,
            lastStormNotify = 0L,
            lastPollenNotifyDate = "",
            lastAuroraNotify = 0L,
            shouldRetry = false,
            activeAlertIds = null,
        )
        val settings = defaultFfiSettings().copy(
            notifiedAlerts = listOf("52.52,13.41|old:minor"),
        )
        // Only the dropped event is kept unseen; the delivered warning stays seen.
        val notified = notifyStateAfterBlocked(
            result, settings, emptySet(), setOf(dropped.id),
        )
        assertEquals(
            listOf("52.52,13.41|old:minor", "52.52,13.41|warn:moderate"),
            notified,
        )
    }

    @Test
    fun droppedActiveWarningDoesNotUnseeDeliveredSavedWarning() {
        val active = FfiNotificationEvent(
            channel = FfiNotificationChannel.WARNINGS,
            id = "alert-52.52,13.41-warn:moderate",
            title = "Berlin: Warning",
            body = "",
            highPriority = false,
        )
        val saved = FfiNotificationEvent(
            channel = FfiNotificationChannel.WARNINGS,
            id = "alert-53.55,9.99-warn:moderate",
            title = "Hamburg: Warning",
            body = "",
            highPriority = false,
        )
        val result = FfiNotificationCheckResult(
            events = listOf(active, saved),
            notifiedAlerts = listOf(
                "52.52,13.41|old:minor",
                "52.52,13.41|warn:moderate",
                "53.55,9.99|warn:moderate",
            ),
            lastRainNotify = 0L,
            lastStormNotify = 0L,
            lastPollenNotifyDate = "",
            lastAuroraNotify = 0L,
            shouldRetry = false,
            activeAlertIds = null,
        )
        val settings = defaultFfiSettings().copy(
            notifiedAlerts = listOf("52.52,13.41|old:minor"),
        )
        val notified = notifyStateAfterBlocked(
            result, settings, emptySet(), setOf(active.id),
        )
        // Only the dropped active-place key stays unseen; the delivered saved
        // place key with the same alert suffix stays seen.
        assertEquals(
            listOf("52.52,13.41|old:minor", "53.55,9.99|warn:moderate"),
            notified,
        )
    }

    @Test
    fun staleAlertTagsIncludeOnlyUnbackedWarningNotifications() {
        val active = setOf("alert-warn:severe", "alert-53.55,9.99-warn:minor")
        val existing = listOf(
            "alert-warn:severe",
            "alert-53.55,9.99-warn:minor",
            "alert-old:moderate",
            "alert-53.55,9.99-old:minor",
            "rain",
            "storm",
            null,
        )
        assertEquals(
            listOf("alert-old:moderate", "alert-53.55,9.99-old:minor"),
            staleAlertTags(active, existing),
        )
        // No active warning IDs (e.g. all warnings ended): every alert tag goes.
        assertEquals(
            listOf(
                "alert-warn:severe",
                "alert-53.55,9.99-warn:minor",
                "alert-old:moderate",
                "alert-53.55,9.99-old:minor",
            ),
            staleAlertTags(emptySet(), existing),
        )
    }

    @Test
    fun failedPostLeavesStateUnpersisted() = runBlocking {
        var persisted = false
        val failure = runCatching {
            deliverThenPersist(
                listOf(event("rain")),
                post = { throw IllegalStateException("permission revoked") },
                persist = { persisted = true },
            )
        }
        assertFalse(persisted)
        assertEquals("permission revoked", failure.exceptionOrNull()?.message)
    }

    @Test
    fun failedChecksReturnToThePeriodAfterAFewRetries() {
        assertEquals(
            listOf(true, true, true, true, false, false),
            (0..5).map(::shouldRetrySoon),
        )
    }
}
