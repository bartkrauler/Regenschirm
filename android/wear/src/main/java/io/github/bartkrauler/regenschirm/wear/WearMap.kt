/**
 * Compact MapLibre radar view for the watch (OpenFreeMap fiord style, no
 * Google Maps). Radar frames come from the Rust core via [WearViewModel] and
 * are rendered on demand; the map is zoom-only and ignores touch because the
 * rotary crown controls zoom while the parent owns horizontal swipes.
 */
package io.github.bartkrauler.regenschirm.wear

import android.graphics.Bitmap
import android.view.MotionEvent
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import io.github.bartkrauler.regenschirm.core.rgbaToBitmap
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import okhttp3.Cache
import okhttp3.OkHttpClient
import org.maplibre.android.MapLibre
import org.maplibre.android.camera.CameraPosition
import org.maplibre.android.geometry.LatLng
import org.maplibre.android.geometry.LatLngQuad
import org.maplibre.android.maps.MapLibreMapOptions
import org.maplibre.android.maps.MapView
import org.maplibre.android.maps.Style
import org.maplibre.android.style.layers.PropertyFactory
import org.maplibre.android.style.layers.RasterLayer
import org.maplibre.android.style.sources.ImageSource
import java.io.File
import java.time.Instant
import java.time.OffsetDateTime

// --- Compact radar -----------------------------------------------------------

internal const val RADAR_DEFAULT_ZOOM = 9.0
internal const val RADAR_MIN_ZOOM = 7.0
internal const val RADAR_MAX_ZOOM = 11.5

/** Maps rotary crown movement onto a clamped radar zoom step. */
internal fun nextRadarZoom(currentZoom: Double, verticalScrollPixels: Float): Double =
    (currentZoom + verticalScrollPixels / 200.0).coerceIn(RADAR_MIN_ZOOM, RADAR_MAX_ZOOM)

@Volatile
private var wearMapLibreInitialized = false

// One-time process init, like the phone's RadarCard: descriptive User-Agent
// and a smaller 10 MB tile/style cache suitable for the watch.
private fun initWearMapLibre(context: android.content.Context) {
    synchronized(WearScreensKtLock) {
        if (wearMapLibreInitialized) return
        MapLibre.getInstance(context.applicationContext)
        val appContext = context.applicationContext
        val version = runCatching {
            appContext.packageManager.getPackageInfo(appContext.packageName, 0).versionName
        }.getOrNull() ?: "1.8.0"
        val userAgent = "Regenschirm/$version (+https://github.com/bartkrauler/Regenschirm)"
        val client = OkHttpClient.Builder()
            .addInterceptor { chain ->
                chain.proceed(
                    chain.request().newBuilder()
                        .header("User-Agent", userAgent)
                        .build(),
                )
            }
            .cache(Cache(File(context.cacheDir, "maplibre-cache"), 10L * 1024 * 1024))
            .build()
        org.maplibre.android.module.http.HttpRequestUtil.setOkHttpClient(client)
        wearMapLibreInitialized = true
    }
}

private val WearScreensKtLock = Any()

internal fun initialFrameIndex(timestamps: List<String>): Int {
    if (timestamps.isEmpty()) return 0
    val now = Instant.now()
    var index = 0
    timestamps.forEachIndexed { i, ts ->
        runCatching {
            if (!OffsetDateTime.parse(ts).toInstant().isAfter(now)) index = i
        }
    }
    return index
}

internal fun frameLabel(
    timestamp: String?,
    clock: (String) -> String,
    tr: (String) -> String,
): String {
    if (timestamp == null) return ""
    val parsed = runCatching { OffsetDateTime.parse(timestamp) }.getOrNull() ?: return timestamp
    val time = clock(timestamp)
    val diffMin = (parsed.toInstant().epochSecond - Instant.now().epochSecond) / 60
    return if (diffMin > 0) {
        "$time · +$diffMin ${tr("min")}"
    } else if (diffMin < 0) {
        "$time · -${-diffMin} ${tr("min")}"
    } else {
        "$time · ${tr("now")}"
    }
}

private data class WearRadarFrame(
    val bitmap: Bitmap,
    val north: Double,
    val east: Double,
    val south: Double,
    val west: Double,
)

@Composable
internal fun WearRadarMap(
    viewModel: WearViewModel,
    lat: Double?,
    lon: Double?,
    frameIndex: Int,
    dataVersion: Int,
    zoom: Double,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    var mapView by remember { mutableStateOf<MapView?>(null) }
    var mapLibreMap by remember { mutableStateOf<org.maplibre.android.maps.MapLibreMap?>(null) }
    var style by remember { mutableStateOf<Style?>(null) }
    // Replaced views must not receive lifecycle or async map callbacks anymore.
    val destroyedViews = remember {
        java.util.Collections.newSetFromMap(java.util.WeakHashMap<MapView, Boolean>())
    }
    fun destroyOnce(view: MapView) {
        if (destroyedViews.add(view)) {
            view.onPause()
            view.onStop()
            view.onDestroy()
        }
    }
    DisposableEffect(mapView, lifecycleOwner) {
        val view = mapView
        if (view == null || view in destroyedViews) {
            onDispose { }
        } else {
            view.onStart()
            view.onResume()
            val observer = LifecycleEventObserver { _, event ->
                when (event) {
                    Lifecycle.Event.ON_START -> if (view !in destroyedViews) view.onStart()
                    Lifecycle.Event.ON_RESUME -> if (view !in destroyedViews) view.onResume()
                    Lifecycle.Event.ON_PAUSE -> if (view !in destroyedViews) view.onPause()
                    Lifecycle.Event.ON_STOP -> if (view !in destroyedViews) view.onStop()
                    Lifecycle.Event.ON_DESTROY -> destroyOnce(view)
                    else -> Unit
                }
            }
            lifecycleOwner.lifecycle.addObserver(observer)
            onDispose {
                lifecycleOwner.lifecycle.removeObserver(observer)
                if (view !in destroyedViews) {
                    view.onPause()
                    view.onStop()
                }
            }
        }
    }

    LaunchedEffect(style, frameIndex, dataVersion) {
        val frame = withContext(Dispatchers.IO) {
            viewModel.renderRadarFrame(frameIndex)?.let { o ->
                rgbaToBitmap(o.rgba, o.width.toInt(), o.height.toInt())?.let { bitmap ->
                    WearRadarFrame(
                        bitmap = bitmap,
                        north = o.north, east = o.east, south = o.south, west = o.west,
                    )
                }
            }
        }
        val current = style ?: return@LaunchedEffect
        val layer = current.getLayer("wear-radar-layer")
        if (frame == null) {
            // No frame (outside radar coverage) must also hide the old overlay.
            layer?.setProperties(
                PropertyFactory.visibility(org.maplibre.android.style.layers.Property.NONE),
            )
            return@LaunchedEffect
        }
        val quad = LatLngQuad(
            LatLng(frame.north, frame.west),
            LatLng(frame.north, frame.east),
            LatLng(frame.south, frame.east),
            LatLng(frame.south, frame.west),
        )
        @Suppress("UNCHECKED_CAST")
        var source = current.getSourceAs<ImageSource>("wear-radar")
        if (source == null) {
            source = ImageSource("wear-radar", quad, frame.bitmap)
            current.addSource(source)
            val belowId = current.layers.firstOrNull {
                it.id.contains("label") || it.id.contains("place")
            }?.id
            val raster = RasterLayer("wear-radar-layer", "wear-radar").apply {
                setProperties(PropertyFactory.rasterOpacity(0.92f))
            }
            if (belowId != null && current.getLayer(belowId) != null) {
                current.addLayerBelow(raster, belowId)
            } else {
                current.addLayer(raster)
            }
        } else {
            source.setCoordinates(quad)
            source.setImage(frame.bitmap)
        }
        current.getLayer("wear-radar-layer")?.setProperties(
            PropertyFactory.visibility(org.maplibre.android.style.layers.Property.VISIBLE),
        )
    }

    LaunchedEffect(mapLibreMap, lat, lon, zoom) {
        val map = mapLibreMap ?: return@LaunchedEffect
        if (lat != null && lon != null) {
            map.cameraPosition = CameraPosition.Builder()
                .target(LatLng(lat, lon))
                .zoom(zoom)
                .build()
        }
    }

    Box(modifier = modifier) {
        AndroidView(
            factory = { ctx ->
                initWearMapLibre(ctx)
                val options = MapLibreMapOptions.createFromAttributes(ctx).textureMode(true)
                object : MapView(ctx, options) {
                    // Radar is zoom-only: never pan, rotate or tilt. The parent
                    // card opens the map; in the full view swipe-to-dismiss owns
                    // horizontal swipes.
                    override fun dispatchTouchEvent(ev: MotionEvent?): Boolean = false
                }.also { view ->
                    mapView = view
                    view.addOnDidFailLoadingMapListener { error ->
                        android.util.Log.e("RegenschirmWear", "map load failed: $error")
                    }
                    @Suppress("DEPRECATION")
                    view.onCreate(null)
                    view.getMapAsync { map ->
                        if (view in destroyedViews || mapView !== view) return@getMapAsync
                        mapLibreMap = map
                        // The attribution line below the map replaces these.
                        map.uiSettings.isLogoEnabled = false
                        map.uiSettings.isAttributionEnabled = false
                        map.uiSettings.setAllGesturesEnabled(false)
                        map.setMinZoomPreference(RADAR_MIN_ZOOM)
                        map.setMaxZoomPreference(RADAR_MAX_ZOOM)
                        if (lat != null && lon != null) {
                            map.cameraPosition = CameraPosition.Builder()
                                .target(LatLng(lat, lon))
                                .zoom(zoom)
                                .build()
                        }
                        map.setStyle(
                            Style.Builder().fromUri("https://tiles.openfreemap.org/styles/fiord"),
                        ) { loadedStyle ->
                            if (view in destroyedViews || mapView !== view) return@setStyle
                            style = loadedStyle
                        }
                    }
                }
            },
            onRelease = { view ->
                destroyOnce(view)
                if (mapView === view) {
                    mapView = null
                    mapLibreMap = null
                    style = null
                }
            },
            modifier = Modifier.fillMaxSize(),
        )
    }
}
