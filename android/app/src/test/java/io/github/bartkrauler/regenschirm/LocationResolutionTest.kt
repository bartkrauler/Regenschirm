package io.github.bartkrauler.regenschirm

import android.content.Context
import android.location.Location
import android.location.LocationManager
import android.Manifest
import androidx.test.core.app.ApplicationProvider
import io.github.bartkrauler.regenschirm.core.AndroidLocationProvider
import io.github.bartkrauler.regenschirm.core.DeviceLocation
import io.github.bartkrauler.regenschirm.core.defaultFfiSettings
import io.github.bartkrauler.regenschirm.core.resolveSnapshotCoords
import io.github.bartkrauler.regenschirm.ui.locationMoved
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
    fun newestSystemFixWinsAcrossProviders() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val manager = context.getSystemService(Context.LOCATION_SERVICE) as LocationManager
        val shadow = Shadows.shadowOf(manager)
        shadow.setLastKnownLocation(
            LocationManager.GPS_PROVIDER,
            Location("gps").apply { latitude = 52.0; longitude = 8.0; time = 1_000 },
        )
        shadow.setLastKnownLocation(
            LocationManager.NETWORK_PROVIDER,
            Location("network").apply { latitude = 48.0; longitude = 11.0; time = 2_000 },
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
        assertFalse("GPS drift within ~1 km is the same place", locationMoved(cached, 52.025, 8.535))
        assertTrue("a different place refetches", locationMoved(cached, 52.04, 8.53))
        assertTrue("no stored fix yet", locationMoved(null, 52.02, 8.53))
    }
}
