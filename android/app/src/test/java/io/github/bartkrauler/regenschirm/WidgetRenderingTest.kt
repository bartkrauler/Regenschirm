package io.github.bartkrauler.regenschirm

import android.content.ComponentName
import android.view.LayoutInflater
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.TextView
import android.widget.ViewFlipper
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.xmlpull.v1.XmlPullParser
import uniffi.regenschirm_ffi.FfiRadarOverlayImage

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class WidgetRenderingTest {

    @Test
    fun radarScopeRendersWithoutAFrame() {
        val bitmap = WidgetRadarRenderer.render(snapshot = null, dark = false)
        assertEquals(320, bitmap.width)
        assertEquals(320, bitmap.height)
        assertEquals(android.graphics.Bitmap.Config.ARGB_8888, bitmap.config)
        // Transparent corners: the scope blends into the M3 container.
        assertEquals(0, bitmap.getPixel(2, 2))
    }

    @Test
    fun radarScopeRadiusFollowsTheOverlayBbox() {
        val fifty = FfiRadarOverlayImage(
            width = 1u, height = 1u, north = 0.45, south = -0.45,
            west = -0.7, east = 0.7, rgba = ByteArray(4),
        )
        assertEquals(50, WidgetRadarRenderer.scopeRadiusKm(fifty))
        assertEquals(100, WidgetRadarRenderer.scopeRadiusKm(fifty.copy(north = 0.9, south = -0.9)))
        assertEquals(50, WidgetRadarRenderer.scopeRadiusKm(null))
    }

    @Test
    fun radarScopeDrawsAMockOverlay() {
        val overlay = FfiRadarOverlayImage(
            width = 8u,
            height = 4u,
            north = 1.0,
            south = 0.0,
            west = 0.0,
            east = 1.0,
            rgba = ByteArray(8 * 4 * 4) { 0x80.toByte() },
        )
        val bitmap = WidgetRadarRenderer.renderOverlay(overlay, dark = true)
        assertEquals(320, bitmap.width)
        assertEquals(320, bitmap.height)
        assertTrue(bitmap.byteCount > 0)
        assertEquals(0, bitmap.getPixel(2, 2))
    }

    @Test
    fun allSixWidgetReceiversAreRegistered() {
        val context = androidx.test.core.app.ApplicationProvider.getApplicationContext<android.content.Context>()
        val receivers = listOf(
            RegenschirmWidgetReceiver::class.java,
            Forecast24hWidgetReceiver::class.java,
            ForecastWeekWidgetReceiver::class.java,
            ForecastFullWidgetReceiver::class.java,
            AirQualityWidgetReceiver::class.java,
            RadarWidgetReceiver::class.java,
        )
        for (receiver in receivers) {
            val info = context.packageManager.getReceiverInfo(
                ComponentName(context, receiver),
                android.content.pm.PackageManager.GET_META_DATA,
            )
            assertNotNull(info)
            assertTrue("${receiver.simpleName} must be exported", info.exported)
            assertNotNull(
                "${receiver.simpleName} needs widget metadata",
                info.metaData?.get(android.appwidget.AppWidgetManager.META_DATA_APPWIDGET_PROVIDER),
            )
        }
    }

    @Test
    fun airQualityBarHasFiveSegments() {
        val bitmap = WidgetAqiBar.render(65.0)
        assertEquals(320, bitmap.width)
        assertEquals(28, bitmap.height)
        assertEquals(3, WidgetAqiBar.level(65.0))
    }

    @Test
    fun shortPlaceDropsRegionAndCountry() {
        assertEquals(
            "Bielefeld",
            io.github.bartkrauler.regenschirm.widget.shortPlace(
                "Bielefeld, Nordrhein-Westfalen, Deutschland",
            ),
        )
        assertEquals("Berlin", io.github.bartkrauler.regenschirm.widget.shortPlace("Berlin"))
        assertEquals("", io.github.bartkrauler.regenschirm.widget.shortPlace(""))
        assertEquals("", io.github.bartkrauler.regenschirm.widget.shortPlace(null))
    }

    @Test
    fun airQualityBarHandlesBoundaryValues() {
        for (value in listOf(0.0, 100.0)) {
            val bitmap = WidgetAqiBar.render(value)
            assertEquals(320, bitmap.width)
            assertEquals(28, bitmap.height)
        }
        val empty = WidgetAqiBar.render(null)
        assertEquals(320, empty.width)
        assertEquals(28, empty.height)
    }

    @Test
    fun shortTempFormatsWholeDegrees() {
        assertEquals("13°", io.github.bartkrauler.regenschirm.widget.shortTemp("12,5 °C"))
        assertEquals("12°", io.github.bartkrauler.regenschirm.widget.shortTemp("12.4 °C"))
        assertEquals("278 K", io.github.bartkrauler.regenschirm.widget.shortTemp("277,6 K"))
        assertEquals("-3°", io.github.bartkrauler.regenschirm.widget.shortTemp("-2,6 °C"))
        assertEquals("–", io.github.bartkrauler.regenschirm.widget.shortTemp(null))
        assertEquals("–", io.github.bartkrauler.regenschirm.widget.shortTemp(""))
    }

    @Test
    fun radarLayersStaySmallAndTransparentAsPngIcons() {
        val backdrop = WidgetRadarRenderer.renderBackdrop(dark = true)
        val frame = WidgetRadarRenderer.renderRainFrame(null)
        val foreground = WidgetRadarRenderer.renderForeground()
        assertEquals(320, backdrop.width)
        assertEquals(200, frame.width)
        assertEquals(320, foreground.width)
        // No baked-in text anywhere: the old time pill sat near the top of
        // the frame, and the old "N" near the top of the foreground.
        val framePixels = IntArray(frame.width * frame.height)
        frame.getPixels(framePixels, 0, frame.width, 0, 0, frame.width, frame.height)
        assertTrue("empty frame must be fully transparent", framePixels.all { it == 0 })
        assertEquals(0, foreground.getPixel(160, 20))
        for (bitmap in listOf(backdrop, frame, foreground)) {
            assertEquals(0, bitmap.getPixel(2, 2))
            val png = WidgetRadarRenderer.toPngBytes(bitmap)
            assertEquals(0x89.toByte(), png[0])
            assertEquals('P'.code.toByte(), png[1])
            // Robolectric's PNG encoder is uncompressed, so this only guards
            // against oversized layers; the real binder payload is checked on
            // the device (dumpsys appwidget / TransactionTooLargeException).
            assertTrue("PNG must not exceed its raw bitmap", png.size <= bitmap.byteCount + 1024)
        }
    }

    @Test
    fun hasVisibleRainIgnoresTransparentFrames() {
        val clear = FfiRadarOverlayImage(
            width = 2u, height = 2u, north = 1.0, south = 0.0, west = 0.0, east = 1.0,
            rgba = ByteArray(16),
        )
        assertFalse(WidgetRadarRenderer.hasVisibleRain(clear))
        assertFalse(WidgetRadarRenderer.hasVisibleRain(null))
        val wet = clear.copy(rgba = ByteArray(16).also { it[7] = 0x80.toByte() })
        assertTrue(WidgetRadarRenderer.hasVisibleRain(wet))
    }

    @Test
    fun selectEvenlyHandlesEdgeCases() {
        assertEquals(emptyList<Int>(), selectEvenly(emptyList<Int>(), 5))
        assertEquals(emptyList<Int>(), selectEvenly(listOf(1, 2, 3), 0))
        assertEquals(listOf(1, 2, 3), selectEvenly(listOf(1, 2, 3), 5))
        assertEquals(listOf(0, 23), selectEvenly((0 until 24).toList(), 2))
        assertEquals(listOf(0, 5, 9, 14, 18, 23), selectEvenly((0 until 24).toList(), 6))
        assertEquals((0 until 10).toList(), selectEvenly((0 until 10).toList(), 10))
    }

    @Test
    fun umbrellaShapeInflates() {
        val context = androidx.test.core.app.ApplicationProvider
            .getApplicationContext<android.content.Context>()
        assertNotNull(context.getDrawable(R.drawable.widget_shape_umbrella))
    }

    @Test
    fun animatedRadarLayoutHasSixFrames() {
        val context = androidx.test.core.app.ApplicationProvider
            .getApplicationContext<android.content.Context>()
        val view = LayoutInflater.from(context).inflate(R.layout.widget_radar_animated, null)
        val flipper = view.findViewById<ViewFlipper>(R.id.radar_flipper)
        assertNotNull(flipper)
        assertEquals(6, flipper.childCount)
        for (index in 0 until 6) {
            val child = flipper.getChildAt(index) as FrameLayout
            assertEquals("frame $index needs image and label", 2, child.childCount)
            assertTrue(child.getChildAt(0) is ImageView)
            assertTrue(child.getChildAt(1) is TextView)
        }
        val frameIds = intArrayOf(
            R.id.radar_frame_0, R.id.radar_frame_1, R.id.radar_frame_2,
            R.id.radar_frame_3, R.id.radar_frame_4, R.id.radar_frame_5,
        )
        val labelIds = intArrayOf(
            R.id.radar_frame_label_0, R.id.radar_frame_label_1, R.id.radar_frame_label_2,
            R.id.radar_frame_label_3, R.id.radar_frame_label_4, R.id.radar_frame_label_5,
        )
        for (id in frameIds) assertNotNull(view.findViewById<ImageView>(id))
        for (id in labelIds) assertNotNull(view.findViewById<TextView>(id))
        assertNotNull(view.findViewById<TextView>(R.id.radar_north_label))
        assertNotNull(view.findViewById<ImageView>(R.id.radar_backdrop))
        assertNotNull(view.findViewById<ImageView>(R.id.radar_foreground))
        assertNotNull(view.findViewById<android.view.View>(R.id.radar_weather_badge))
        assertNotNull(view.findViewById<ImageView>(R.id.radar_weather_icon))
        assertNotNull(view.findViewById<TextView>(R.id.radar_weather_temp))
    }

    @Test
    fun fullForecastKeepsDailyColumnsOnWideSizes() {
        assertFalse(useFullDailyRows(DpSize(320.dp, 360.dp)))
        assertFalse(useFullDailyRows(DpSize(250.dp, 340.dp)))
        assertTrue(useFullDailyRows(DpSize(200.dp, 360.dp)))
        assertFalse(useFullDailyRows(DpSize(200.dp, 280.dp)))
    }

    @Test
    fun radarLayoutAdaptsToWidgetSize() {
        assertEquals(RadarLayoutMode.CIRCLE, radarLayoutMode(DpSize(160.dp, 160.dp)))
        assertEquals(RadarLayoutMode.CIRCLE, radarLayoutMode(DpSize(180.dp, 210.dp)))
        assertEquals(RadarLayoutMode.WIDE, radarLayoutMode(DpSize(320.dp, 160.dp)))
        assertEquals(RadarLayoutMode.RECTANGULAR, radarLayoutMode(DpSize(240.dp, 240.dp)))
        assertEquals(RadarLayoutMode.RECTANGULAR, radarLayoutMode(DpSize(320.dp, 240.dp)))
        assertEquals(RadarLayoutMode.RECTANGULAR, radarLayoutMode(DpSize(160.dp, 260.dp)))
    }

    @Test
    fun radarLayersKeepTheirAspectRatioOnExtremeSizes() {
        val (backdropW, backdropH) = radarLayerPx(110.dp, 420.dp, 640, density = 3f)
        val (frameW, frameH) = radarLayerPx(
            110.dp, 420.dp, WidgetRadarRenderer.FRAME_PX, density = 3f,
        )
        assertEquals(168 to 640, backdropW to backdropH)
        assertEquals(52 to 200, frameW to frameH)
        val backdropRatio = backdropW.toDouble() / backdropH
        val frameRatio = frameW.toDouble() / frameH
        assertTrue(kotlin.math.abs(backdropRatio - frameRatio) < 0.01)
        val frame = WidgetRadarRenderer.renderRainFrame(
            null,
            widthPx = frameW,
            heightPx = frameH,
            rectangular = true,
            cornerRadiusPx = 10f,
        )
        assertEquals(52, frame.width)
        assertEquals(200, frame.height)
    }

    @Test
    fun radarCornerRadiusScalesWithTheLayerBitmap() {
        val backdrop = radarCornerRadiusPx(
            cornerRadius = 28.dp,
            width = 110.dp,
            height = 420.dp,
            bitmapWidth = 168,
            bitmapHeight = 640,
            density = 3f,
            rectangular = true,
        )
        val frame = radarCornerRadiusPx(
            cornerRadius = 28.dp,
            width = 110.dp,
            height = 420.dp,
            bitmapWidth = 52,
            bitmapHeight = 200,
            density = 3f,
            rectangular = true,
        )
        assertTrue(kotlin.math.abs(backdrop / 168f - frame / 52f) < 0.01f)
        assertEquals(
            0f,
            radarCornerRadiusPx(
                cornerRadius = 28.dp,
                width = 160.dp,
                height = 160.dp,
                bitmapWidth = 320,
                bitmapHeight = 320,
                density = 2f,
                rectangular = false,
            ),
        )
    }

    @Test
    fun rectangularRadarLayersKeepRoundedCorners() {
        val bitmap = WidgetRadarRenderer.render(
            snapshot = null,
            dark = false,
            widthPx = 320,
            heightPx = 200,
            rectangular = true,
            cornerRadiusPx = 32f,
        )
        assertEquals(320, bitmap.width)
        assertEquals(200, bitmap.height)
        for ((x, y) in listOf(0 to 0, 319 to 0, 0 to 199, 319 to 199)) {
            assertEquals("corner ($x,$y) must stay transparent", 0, bitmap.getPixel(x, y))
        }
        assertTrue(bitmap.getPixel(160, 4) != 0)
        assertTrue(bitmap.getPixel(160, 100) != 0)
        val backdrop = WidgetRadarRenderer.renderBackdrop(
            dark = true,
            widthPx = 320,
            heightPx = 200,
            rectangular = true,
            cornerRadiusPx = 32f,
        )
        assertEquals(0, backdrop.getPixel(0, 0))
        assertTrue(backdrop.getPixel(160, 100) != 0)
    }

    @Test
    fun rectangularRainFrameIsClippedToRoundedCorners() {
        val overlay = FfiRadarOverlayImage(
            width = 8u,
            height = 8u,
            north = 1.0,
            south = 0.0,
            west = 0.0,
            east = 1.0,
            rgba = ByteArray(8 * 8 * 4) { 0x80.toByte() },
        )
        val frame = WidgetRadarRenderer.renderRainFrame(
            overlay,
            widthPx = 320,
            heightPx = 200,
            rectangular = true,
            cornerRadiusPx = 32f,
        )
        assertEquals(0, frame.getPixel(0, 0))
        assertEquals(0, frame.getPixel(319, 199))
        assertTrue(frame.getPixel(160, 100) != 0)
    }

    @Test
    fun widgetProviderBoundsAllowGrowingForecasts() {
        val context = androidx.test.core.app.ApplicationProvider
            .getApplicationContext<android.content.Context>()
        fun attrs(resId: Int): Map<String, String> {
            val parser = context.resources.getXml(resId)
            var event = parser.eventType
            while (event != XmlPullParser.END_DOCUMENT && event != XmlPullParser.START_TAG) {
                event = parser.next()
            }
            val map = mutableMapOf<String, String>()
            for (index in 0 until parser.attributeCount) {
                map[parser.getAttributeName(index)] = parser.getAttributeValue(index)
            }
            parser.close()
            return map
        }
        for (resId in listOf(
            R.xml.forecast_24h_widget_info,
            R.xml.forecast_week_widget_info,
            R.xml.forecast_full_widget_info,
        )) {
            val provider = attrs(resId)
            assertFalse(provider.containsKey("maxResizeWidth"))
            assertFalse(provider.containsKey("maxResizeHeight"))
        }
        for (resId in listOf(
            R.xml.regenschirm_widget_info,
            R.xml.forecast_24h_widget_info,
            R.xml.forecast_week_widget_info,
            R.xml.forecast_full_widget_info,
            R.xml.air_quality_widget_info,
            R.xml.radar_widget_info,
        )) {
            val provider = attrs(resId)
            assertNotNull(provider["previewLayout"])
            assertTrue(
                "each widget needs its own preview layout",
                provider["previewLayout"] != provider["initialLayout"],
            )
        }
        val now = attrs(R.xml.regenschirm_widget_info)
        assertEquals("50.0dip", now["minHeight"])
        assertEquals("50.0dip", now["minResizeHeight"])
        assertEquals("1", now["targetCellHeight"])
    }

    @Test
    fun previewLayoutsOnlyUseRemoteViewsSafeWidgets() {
        val context = androidx.test.core.app.ApplicationProvider
            .getApplicationContext<android.content.Context>()
        val allowed = setOf(
            "FrameLayout", "LinearLayout", "RelativeLayout", "GridLayout",
            "ImageView", "TextView", "ProgressBar", "Button", "ImageButton",
        )
        fun check(view: android.view.View) {
            val name = view.javaClass.simpleName
            assertTrue("$name is not RemoteViews-safe", name in allowed)
            if (view is android.view.ViewGroup) {
                for (index in 0 until view.childCount) check(view.getChildAt(index))
            }
        }
        val layouts = listOf(
            R.layout.widget_initial,
            R.layout.widget_preview_current,
            R.layout.widget_preview_24h,
            R.layout.widget_preview_week,
            R.layout.widget_preview_full,
            R.layout.widget_preview_air_quality,
            R.layout.widget_preview_radar,
        )
        for (layout in layouts) {
            val view = LayoutInflater.from(context).inflate(layout, null)
            check(view)
        }
    }
}
