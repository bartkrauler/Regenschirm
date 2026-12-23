package io.github.bartkrauler.regenschirm

import android.content.Context
import android.location.Location
import android.location.LocationManager
import android.Manifest
import androidx.test.core.app.ApplicationProvider
import io.github.bartkrauler.regenschirm.core.AndroidLocationProvider
import io.github.bartkrauler.regenschirm.core.DeviceLocation
import io.github.bartkrauler.regenschirm.core.backgroundCheckWaitingForLocation
import io.github.bartkrauler.regenschirm.core.defaultFfiSettings
import io.github.bartkrauler.regenschirm.core.hasLocationMoved
import io.github.bartkrauler.regenschirm.core.resolveSnapshotCoords
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class LocationResolutionTest {

    @Test
    fun manualCityWinsWithoutTouchingDeviceStorage() = runBlocking {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val settings = defaultFfiSettings().copy(
            locationMode = "city",
            cityName = "Berlin",
            cityLat = 52.52,
            cityLon = 13.405,
        )
        assertEquals(52.52 to 13.405, resolveSnapshotCoords(context, settings))
    }

    @Test
    fun autoModeFallsBackToStoredCityWithoutDeviceFix() = runBlocking {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val settings = defaultFfiSettings().copy(
            locationMode = "auto",
            cityName = "München",
            cityLat = 48.14,
            cityLon = 11.58,
        )
        assertEquals(48.14 to 11.58, resolveSnapshotCoords(context, settings))
    }

    @Test
    fun manualModeWithoutCityNeverUsesTheDevice() = runBlocking {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val manager = context.getSystemService(Context.LOCATION_SERVICE) as LocationManager
        Shadows.shadowOf(manager).setLastKnownLocation(
            LocationManager.GPS_PROVIDER,
            Location("gps").apply { latitude = 52.0; longitude = 8.0; time = 1_000 },
        )
        val settings = defaultFfiSettings().copy(
            locationMode = "city",
            cityLat = 0.0,
            cityLon = 0.0,
        )
        assertNull(resolveSnapshotCoords(context, settings))
    }

    @Test
    fun backgroundCheckReportsWaitingForAutomaticLocation() = runBlocking {
        val app = ApplicationProvider.getApplicationContext<android.app.Application>()
        // Make sure no recent stored fix from another test can hide the wait.
        AndroidLocationProvider(app).saveLast(
            DeviceLocation(1.0, 1.0),
            System.currentTimeMillis() - 25 * 60 * 60 * 1000L,
        )
        val auto = defaultFfiSettings().copy(
            locationMode = "auto",
            notifyWarnings = true,
            notifySavedPlaces = false,
            notifyRain = false,
            notifyStorms = false,
            notifyPollen = false,
            notifyAurora = false,
            cityName = "",
            cityLat = 0.0,
            cityLon = 0.0,
        )
        assertTrue(backgroundCheckWaitingForLocation(app, auto))
        assertFalse(backgroundCheckWaitingForLocation(app, auto.copy(notifyWarnings = false)))
        val city = auto.copy(
            locationMode = "city", cityName = "Berlin", cityLat = 52.52, cityLon = 13.405,
        )
        assertFalse(backgroundCheckWaitingForLocation(app, city))

        // A fresh fix in the foreground ends the wait.
        Shadows.shadowOf(app).grantPermissions(Manifest.permission.ACCESS_COARSE_LOCATION)
        val manager = app.getSystemService(Context.LOCATION_SERVICE) as LocationManager
        Shadows.shadowOf(manager).setLastKnownLocation(
            LocationManager.GPS_PROVIDER,
            Location("gps").apply {
                latitude = 52.0
                longitude = 8.0
                time = System.currentTimeMillis()
            },
        )
        assertFalse(backgroundCheckWaitingForLocation(app, auto))
    }

    @Test
    fun newestSystemFixWinsAcrossProviders() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val manager = context.getSystemService(Context.LOCATION_SERVICE) as LocationManager
        val shadow = Shadows.shadowOf(manager)
        val now = System.currentTimeMillis()
        shadow.setLastKnownLocation(
            LocationManager.GPS_PROVIDER,
            Location("gps").apply { latitude = 52.0; longitude = 8.0; time = now - 1_000 },
        )
        shadow.setLastKnownLocation(
            LocationManager.NETWORK_PROVIDER,
            Location("network").apply { latitude = 48.0; longitude = 11.0; time = now },
        )
        val fix = AndroidLocationProvider(context).lastKnownFix()
        assertEquals(48.0, fix?.lat ?: Double.NaN, 0.0001)
        assertEquals(11.0, fix?.lon ?: Double.NaN, 0.0001)
    }

    @Test
    fun recentSystemFixIsReturnedWithoutWaitingForAFreshOne() = runBlocking {
        val app = ApplicationProvider.getApplicationContext<android.app.Application>()
        Shadows.shadowOf(app).grantPermissions(Manifest.permission.ACCESS_COARSE_LOCATION)
        val manager = app.getSystemService(Context.LOCATION_SERVICE) as LocationManager
        Shadows.shadowOf(manager).setLastKnownLocation(
            LocationManager.FUSED_PROVIDER,
            Location("fused").apply {
                latitude = 52.02
                longitude = 8.53
                time = System.currentTimeMillis()
            },
        )
        val started = System.currentTimeMillis()
        val fix = AndroidLocationProvider(app).currentLocation()
        val elapsed = System.currentTimeMillis() - started
        assertEquals(52.02, fix?.lat ?: Double.NaN, 0.0001)
        assertEquals(8.53, fix?.lon ?: Double.NaN, 0.0001)
        assertTrue("a recent fix must not wait for the fresh-fix timeout", elapsed < 2_000)
    }

    @Test
    fun startupFixOnlyCountsAsMovedBeyondCacheRounding() {
        val cached = DeviceLocation(52.02, 8.53)
        val at = { lat: Double, lon: Double, ip: Boolean -> DeviceLocation(lat, lon, ip = ip) }
        assertFalse("coarse drift within ~2 km is the same place", hasLocationMoved(cached, at(52.035, 8.545, false)))
        assertTrue("a different place refetches", hasLocationMoved(cached, at(52.06, 8.53, false)))
        assertTrue("no stored fix yet", hasLocationMoved(null, at(52.02, 8.53, false)))
        // Upgrading from IP estimate to a system fix should happen quickly.
        val ip = DeviceLocation(52.02, 8.53, ip = true)
        assertTrue("system fix replaces IP estimate beyond 0.5 km", hasLocationMoved(ip, at(52.03, 8.53, false)))
        assertFalse("IP jitter inside 0.5 km stays", hasLocationMoved(ip, at(52.021, 8.531, false)))
    }
}
