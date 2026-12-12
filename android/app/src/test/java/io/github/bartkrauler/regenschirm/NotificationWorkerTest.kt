package io.github.bartkrauler.regenschirm

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import androidx.work.ListenableWorker
import androidx.work.testing.TestListenableWorkerBuilder
import androidx.work.testing.WorkManagerTestInitHelper
import org.junit.Before
import io.github.bartkrauler.regenschirm.core.NotificationScheduler
import io.github.bartkrauler.regenschirm.core.WeatherCheckWorker
import io.github.bartkrauler.regenschirm.core.defaultFfiSettings
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class NotificationWorkerTest {

    @Before
    fun setUp() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        WorkManagerTestInitHelper.initializeTestWorkManager(context)
    }

    @Test
    fun scheduleDecisionFollowsSwitches() {
        val off = defaultFfiSettings()
        assertFalse(NotificationScheduler.shouldSchedule(off))
        assertTrue(NotificationScheduler.shouldSchedule(off.copy(notifyWarnings = true)))
        assertTrue(NotificationScheduler.shouldSchedule(off.copy(notifyPollen = true)))
    }

    @Test
    fun doWorkSucceedsWhenNotificationsAreOff() = runBlocking {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val worker = TestListenableWorkerBuilder<WeatherCheckWorker>(context).build()
        val result = worker.doWork()
        assertEquals(ListenableWorker.Result.success(), result)
    }
}
