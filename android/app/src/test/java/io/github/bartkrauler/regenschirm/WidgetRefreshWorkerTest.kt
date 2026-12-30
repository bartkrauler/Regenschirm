package io.github.bartkrauler.regenschirm

import android.appwidget.AppWidgetManager
import android.content.Context
import androidx.test.core.app.ApplicationProvider
import androidx.work.NetworkType
import androidx.work.WorkInfo
import androidx.work.WorkManager
import androidx.work.testing.WorkManagerTestInitHelper
import io.github.bartkrauler.regenschirm.ui.placedWidgetIds
import io.github.bartkrauler.regenschirm.ui.scheduleWidgetRefresh
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class WidgetRefreshWorkerTest {

    private lateinit var context: Context

    @Before
    fun setUp() {
        context = ApplicationProvider.getApplicationContext()
        WorkManagerTestInitHelper.initializeTestWorkManager(context)
    }

    private fun networkOf(name: String): List<NetworkType> =
        WorkManager.getInstance(context).getWorkInfosForUniqueWork(name).get()
            .filterNot { it.state == WorkInfo.State.CANCELLED }
            .map { it.constraints.requiredNetworkType }

    @Test
    fun widgetsAreAlsoRedrawnWithoutAConnection() {
        scheduleWidgetRefresh(context)
        assertEquals(listOf(NetworkType.CONNECTED), networkOf("widget-refresh"))
        assertEquals(listOf(NetworkType.NOT_REQUIRED), networkOf("widget-redraw"))

        // Every widget update schedules again; the jobs must not pile up.
        scheduleWidgetRefresh(context)
        assertEquals(1, networkOf("widget-refresh").size)
        assertEquals(1, networkOf("widget-redraw").size)
    }

    @Test
    fun placedWidgetIdsMapsEachReceiverToItsOwnWidgetType() {
        val manager = AppWidgetManager.getInstance(context)
        val shadow = shadowOf(manager)
        val fullId = shadow.createWidget(ForecastFullWidgetReceiver::class.java, R.layout.widget_initial)
        val nowId = shadow.createWidget(RegenschirmWidgetReceiver::class.java, R.layout.widget_initial)

        val placed = placedWidgetIds(context, manager)
        assertEquals(
            mapOf(
                RegenschirmWidget::class.java to listOf(nowId),
                ForecastFullWidget::class.java to listOf(fullId),
            ),
            placed.associate { (widget, ids) -> widget.javaClass to ids },
        )
    }
}
