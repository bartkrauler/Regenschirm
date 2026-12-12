package io.github.bartkrauler.regenschirm.core

import android.location.LocationManager
import android.os.Build
import org.junit.Assert.assertEquals
import org.junit.Test

class LocationProviderSelectionTest {

    private val all = setOf(
        LocationManager.FUSED_PROVIDER,
        LocationManager.NETWORK_PROVIDER,
        LocationManager.GPS_PROVIDER,
    )

    @Test
    fun prefersFusedAndNetworkOverGps() {
        assertEquals(
            listOf(LocationManager.FUSED_PROVIDER, LocationManager.NETWORK_PROVIDER),
            freshFixProviders(Build.VERSION_CODES.S) { it in all },
        )
        assertEquals(
            listOf(LocationManager.NETWORK_PROVIDER),
            freshFixProviders(Build.VERSION_CODES.S) {
                it != LocationManager.FUSED_PROVIDER
            },
        )
    }

    @Test
    fun gpsOnlyWhenNothingElseIsAvailable() {
        assertEquals(
            listOf(LocationManager.GPS_PROVIDER),
            freshFixProviders(Build.VERSION_CODES.S) {
                it == LocationManager.GPS_PROVIDER
            },
        )
        assertEquals(
            listOf(LocationManager.NETWORK_PROVIDER),
            freshFixProviders(Build.VERSION_CODES.S) {
                it == LocationManager.NETWORK_PROVIDER || it == LocationManager.GPS_PROVIDER
            },
        )
        assertEquals(emptyList<String>(), freshFixProviders(Build.VERSION_CODES.S) { false })
    }

    @Test
    fun preAndroid12NeverAsksForFused() {
        assertEquals(
            listOf(LocationManager.NETWORK_PROVIDER),
            freshFixProviders(Build.VERSION_CODES.R) { it in all },
        )
        assertEquals(
            listOf(LocationManager.GPS_PROVIDER),
            freshFixProviders(Build.VERSION_CODES.R) {
                it == LocationManager.GPS_PROVIDER
            },
        )
    }
}
