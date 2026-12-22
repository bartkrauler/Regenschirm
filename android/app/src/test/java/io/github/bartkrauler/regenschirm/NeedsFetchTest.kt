package io.github.bartkrauler.regenschirm

import io.github.bartkrauler.regenschirm.ui.needsFetch
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class NeedsFetchTest {
    @Test
    fun fetchesOnlyStaleOrForcedSources() {
        assertTrue(needsFetch(force = false, stale = true))
        assertFalse(needsFetch(force = false, stale = false))
        // Unknown flags fall back to fetching.
        assertTrue(needsFetch(force = false, stale = null))
        assertTrue(needsFetch(force = true, stale = false))
    }
}
