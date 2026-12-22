package io.github.bartkrauler.regenschirm

import io.github.bartkrauler.regenschirm.ui.allCoreFetchesFailed
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class CoreFetchStatusTest {
    @Test
    fun coreFailureNeedsAFetchedSourceAndAllFetchedSourcesFailing() {
        // No core source was stale: nothing was fetched, so not an offline error.
        assertFalse(allCoreFetchesFailed(null, null))
        // Only one of the two sources was stale and failed.
        assertTrue(allCoreFetchesFailed(true, null))
        assertTrue(allCoreFetchesFailed(null, true))
        // Only one was stale and succeeded.
        assertFalse(allCoreFetchesFailed(false, null))
        assertFalse(allCoreFetchesFailed(null, false))
        // Both were fetched: only both failing counts as core failure.
        assertTrue(allCoreFetchesFailed(true, true))
        assertFalse(allCoreFetchesFailed(true, false))
        assertFalse(allCoreFetchesFailed(false, true))
        assertFalse(allCoreFetchesFailed(false, false))
    }
}
