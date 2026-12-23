package io.github.bartkrauler.regenschirm

import io.github.bartkrauler.regenschirm.core.runRefreshPhases
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class WeatherRefreshPhasesTest {
    @Test
    fun cachedWeatherPublishesBeforeAutomaticPlaceLookupCompletes() = runBlocking {
        val placeLookup = CompletableDeferred<Result<Unit>>()
        var cachedTemp: Double? = null
        var resolvedPlace: String? = null
        var publishedPlace: String? = null
        val job = async {
            runRefreshPhases(
                placeJobFactory = { async { placeLookup.await() } },
                mainFetch = {},
                publishFirst = { cachedTemp = 12.5 },
                loadRest = { placeJob ->
                    placeJob?.await()
                    resolvedPlace = "Berlin"
                },
                publishFinal = { publishedPlace = resolvedPlace },
            )
        }
        delay(50)
        assertEquals(12.5, cachedTemp)
        assertNull("place lookup must not block the cached snapshot", resolvedPlace)
        assertNull(publishedPlace)
        placeLookup.complete(Result.success(Unit))
        job.await()
        assertEquals("Berlin", resolvedPlace)
        assertEquals("Berlin", publishedPlace)
    }
}
