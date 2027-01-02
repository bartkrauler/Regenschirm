package io.github.bartkrauler.regenschirm

import android.appwidget.AppWidgetManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.view.View
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.TextView
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.xmlpull.v1.XmlPullParser
import uniffi.regenschirm_ffi.FfiRadarOverlayImage
import uniffi.regenschirm_ffi.FfiRadarWidgetFrame
import uniffi.regenschirm_ffi.FfiWidgetSnapshot

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class RadarWidgetConfigTest {

    private lateinit var context: Context

    @Before
    fun setUp() {
        context = ApplicationProvider.getApplicationContext()
        context.getSharedPreferences("regenschirm_radar_widgets", Context.MODE_PRIVATE)
            .edit()
            .clear()
            .commit()
    }

    private fun overlay(wet: Boolean) = FfiRadarOverlayImage(
        width = 2u,
        height = 2u,
        north = 1.0,
        south = 0.0,
        west = 0.0,
        east = 1.0,
        rgba = ByteArray(16).also { if (wet) it[3] = 0x80.toByte() },
    )

    private fun snapshot(
        tempText: String = "12,5 °C",
        radarFrames: List<FfiRadarWidgetFrame> = emptyList(),
    ) = FfiWidgetSnapshot(
        place = "Berlin",
        tempC = 12.5,
        tempText = tempText,
        icon = "clear-day",
        condition = "Clear",
        todayMinC = 8.0,
        todayMaxC = 16.0,
        todayMinText = "8,0 °C",
        todayMaxText = "16,0 °C",
        windKmh = 5.0,
        gustKmh = null,
        windText = "5 km/h",
        gustText = null,
        warning = null,
        rainNowcast = null,
        hasRainNowcast = true,
        stormNowcast = null,
        rainNowcastShort = null,
        stormNowcastShort = null,
        nextHours = emptyList(),
        sunrise = null,
        sunset = null,
        sunriseText = null,
        sunsetText = null,
        uvIndex = null,
        pollenLabel = null,
        aqi = null,
        hasActiveCivilAlert = false,
        civilAlertHeadline = null,
        next24h = emptyList(),
        hourlySummary = "",
        daily = emptyList(),
        aqiLabel = null,
        aqiValue = null,
        aqiPrimary = null,
        aqiToneHex = null,
        radarNow = null,
        radarFrames = radarFrames,
        currentSavedAt = 0L,
    )

    @Test
    fun snapOffsetRoundsToFifteenMinuteStepsAndClamps() {
        assertEquals(0, RadarWidgetConfig.snapOffset(0))
        assertEquals(15, RadarWidgetConfig.snapOffset(22))
        assertEquals(30, RadarWidgetConfig.snapOffset(23))
        assertEquals(-30, RadarWidgetConfig.snapOffset(-23))
        assertEquals(-120, RadarWidgetConfig.snapOffset(-130))
        assertEquals(120, RadarWidgetConfig.snapOffset(200))
    }

    @Test
    fun configNormalizesAndBuildsFfiRequest() {
        val normalized = RadarWidgetConfig(
            animate = true,
            startOffsetMin = -300,
            endOffsetMin = 300,
            topOverlay = RadarTopOverlay.WEATHER,
        ).normalized()
        assertEquals(-120, normalized.startOffsetMin)
        assertEquals(120, normalized.endOffsetMin)
        assertEquals(RadarTopOverlay.WEATHER, normalized.topOverlay)

        val zeroSpan = RadarWidgetConfig(startOffsetMin = 0, endOffsetMin = 0).normalized()
        assertTrue(zeroSpan.startOffsetMin != 0 || zeroSpan.endOffsetMin != 0)

        val animated = RadarWidgetConfig(
            animate = true,
            startOffsetMin = -60,
            endOffsetMin = 60,
        ).toFfiRequest()
        assertEquals(-60, animated.startMin)
        assertEquals(60, animated.endMin)
        assertEquals(RadarWidgetConfig.MAX_FRAMES.toUInt(), animated.maxFrames)

        val still = RadarWidgetConfig(
            animate = false,
            startOffsetMin = -60,
            endOffsetMin = 120,
        ).toFfiRequest()
        assertEquals(0, still.startMin)
        assertEquals(0, still.endMin)
        assertEquals(1u, still.maxFrames)

        val clamped = RadarWidgetConfig(
            startOffsetMin = 200,
            endOffsetMin = -200,
        ).toFfiRequest()
        assertEquals(0, clamped.startMin)
        assertEquals(RadarWidgetConfig.DEFAULT_END_MIN, clamped.endMin)
    }

    @Test
    fun storeKeepsConfigsPerWidgetId() {
        val firstId = 41
        val secondId = 42
        val first = RadarWidgetConfig(
            animate = false,
            startOffsetMin = -120,
            endOffsetMin = 0,
            topOverlay = RadarTopOverlay.WEATHER,
        )
        val second = RadarWidgetConfig(
            animate = true,
            startOffsetMin = -30,
            endOffsetMin = 90,
            topOverlay = RadarTopOverlay.NORTH,
        )
        RadarWidgetConfigStore.save(context, firstId, first)
        RadarWidgetConfigStore.save(context, secondId, second)
        assertEquals(first.normalized(), RadarWidgetConfigStore.get(context, firstId))
        assertEquals(second.normalized(), RadarWidgetConfigStore.get(context, secondId))

        RadarWidgetConfigStore.delete(context, intArrayOf(firstId))
        assertEquals(RadarWidgetConfig(), RadarWidgetConfigStore.get(context, firstId))
        assertEquals(second.normalized(), RadarWidgetConfigStore.get(context, secondId))

        RadarWidgetConfigStore.delete(context, intArrayOf(secondId))
        assertEquals(RadarWidgetConfig(), RadarWidgetConfigStore.get(context, secondId))
    }

    @Test
    fun shouldAnimateRequiresEnabledMultipleFramesAndVisibleRain() {
        val wetFrame = FfiRadarWidgetFrame(label = "now", image = overlay(true))
        val dryFrame = FfiRadarWidgetFrame(label = "now", image = overlay(false))
        val enabled = RadarWidgetConfig(animate = true)

        assertFalse(shouldAnimateRadar(enabled, emptyList()))
        assertFalse(shouldAnimateRadar(enabled, listOf(wetFrame)))
        assertFalse(shouldAnimateRadar(enabled, listOf(dryFrame, dryFrame)))
        assertTrue(shouldAnimateRadar(enabled, listOf(dryFrame, wetFrame)))
        assertFalse(
            shouldAnimateRadar(RadarWidgetConfig(animate = false), listOf(wetFrame, wetFrame)),
        )
    }

    @Test
    fun weatherTopOverlayOnlyShownForWeatherModeWithTemperature() {
        val weather = RadarWidgetConfig(topOverlay = RadarTopOverlay.WEATHER)

        assertTrue(shouldShowWeatherTopOverlay(weather, snapshot()))
        assertFalse(shouldShowWeatherTopOverlay(RadarWidgetConfig(), snapshot()))
        assertFalse(shouldShowWeatherTopOverlay(weather, null))
        assertFalse(shouldShowWeatherTopOverlay(weather, snapshot(tempText = "–")))
        assertFalse(shouldShowWeatherTopOverlay(weather, snapshot(tempText = "")))
    }

    @Test
    fun formatHelpersProduceReadableOffsetsAndRanges() {
        assertEquals("Now", formatRadarOffset(0, "Now", "h", "min"))
        assertEquals("+2 h", formatRadarOffset(120, "Now", "h", "min"))
        assertEquals("-2 h", formatRadarOffset(-120, "Now", "h", "min"))
        assertEquals("+15 min", formatRadarOffset(15, "Now", "h", "min"))
        assertEquals("-1 h 15 min", formatRadarOffset(-75, "Now", "h", "min"))
        assertEquals("-2 h → Now", formatRadarRange(-120, 0, "Now", "h", "min"))
        assertEquals("-1 h → +1 h", formatRadarRange(-60, 60, "Now", "h", "min"))
        assertEquals("Now → +2 h", formatRadarRange(0, 120, "Now", "h", "min"))
        assertEquals("-2 h → +2 h", formatRadarRange(-120, 120, "Now", "h", "min"))
    }

    @Test
    fun rangeAdjustmentClampsThumbsAndKeepsFifteenMinuteSpan() {
        assertEquals(-120 to 0, adjustRadarRange(-130, -5, 0, 120))
        assertEquals(-15 to 0, adjustRadarRange(0, 0, -15, 0))
        assertEquals(0 to 15, adjustRadarRange(0, 0, 0, 15))
        assertEquals(0 to 15, adjustRadarRange(0, 0, 0, 0))
        assertEquals(0 to 30, adjustRadarRange(10, 25, 0, 0))
        assertEquals(-30 to 0, adjustRadarRange(-30, -20, -30, 0))
    }

    @Test
    fun radarWidgetInfoEnablesReconfigurationAndConfigActivityIsRegistered() {
        val parser = context.resources.getXml(R.xml.radar_widget_info)
        var event = parser.eventType
        while (event != XmlPullParser.END_DOCUMENT && event != XmlPullParser.START_TAG) {
            event = parser.next()
        }
        val attrs = mutableMapOf<String, String>()
        for (index in 0 until parser.attributeCount) {
            attrs[parser.getAttributeName(index)] = parser.getAttributeValue(index)
        }
        parser.close()
        assertEquals(RadarWidgetConfigActivity::class.java.name, attrs["configure"])
        // aapt compiles the reconfigurable widgetFeatures flag to 0x1.
        assertTrue(
            "widgetFeatures must include reconfigurable",
            attrs["widgetFeatures"] == "reconfigurable" || attrs["widgetFeatures"] == "0x1",
        )

        val info = context.packageManager.getActivityInfo(
            ComponentName(context, RadarWidgetConfigActivity::class.java),
            0,
        )
        assertTrue(info.exported)
        assertEquals(
            context.getString(R.string.widget_radar_config_title),
            info.loadLabel(context.packageManager).toString(),
        )
        val matches = context.packageManager.queryIntentActivities(
            Intent(AppWidgetManager.ACTION_APPWIDGET_CONFIGURE).setPackage(context.packageName),
            0,
        )
        assertTrue(
            matches.any {
                it.activityInfo.name == RadarWidgetConfigActivity::class.java.name
            },
        )
    }

    @Test
    fun radarRemoteViewsTogglesNorthAndWeatherOverlays() {
        val snap = snapshot(
            radarFrames = listOf(FfiRadarWidgetFrame(label = "now", image = overlay(true))),
        )
        val north = radarRemoteViews(
            context = context,
            snapshot = snap,
            config = RadarWidgetConfig(topOverlay = RadarTopOverlay.NORTH),
            dark = false,
            width = 160.dp,
            height = 160.dp,
            rectangular = false,
            cornerRadius = 0.dp,
        ).apply(context, FrameLayout(context))
        assertEquals(View.VISIBLE, north.findViewById<View>(R.id.radar_north_label).visibility)
        assertEquals(View.GONE, north.findViewById<View>(R.id.radar_weather_badge).visibility)

        val weather = radarRemoteViews(
            context = context,
            snapshot = snap,
            config = RadarWidgetConfig(topOverlay = RadarTopOverlay.WEATHER),
            dark = false,
            width = 160.dp,
            height = 160.dp,
            rectangular = false,
            cornerRadius = 0.dp,
        ).apply(context, FrameLayout(context))
        assertEquals(View.GONE, weather.findViewById<View>(R.id.radar_north_label).visibility)
        assertEquals(View.VISIBLE, weather.findViewById<View>(R.id.radar_weather_badge).visibility)
        assertEquals(
            "13°",
            weather.findViewById<TextView>(R.id.radar_weather_temp).text.toString(),
        )
        assertNotNull(weather.findViewById<ImageView>(R.id.radar_weather_icon).drawable)
    }
}
