/**
 * Radar/weather map card built on MapLibre + OpenFreeMap (no Google Maps or
 * Play Services). Frames, warning/storms GeoJSON and the satellite image come
 * from the Rust core; this file turns them into MapLibre image/GeoJSON layers
 * and playback controls. Theme flips recreate the map with the bright/fiord
 * style; frame bitmaps are rendered on demand and FFI/decoding stays off the
 * main thread.
 */
package io.github.bartkrauler.regenschirm.ui

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Path
import android.graphics.PointF
import android.view.MotionEvent
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.Canvas as ComposeCanvas
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Bolt
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Cloud
import androidx.compose.material.icons.filled.Layers
import androidx.compose.material.icons.filled.LocationOn
import androidx.compose.material.icons.filled.MyLocation
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Thunderstorm
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material.icons.filled.WaterDrop
import androidx.compose.material3.AssistChip
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Slider
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path as ComposePath
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLifecycleOwner
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import org.maplibre.android.MapLibre
import org.maplibre.android.camera.CameraPosition
import org.maplibre.android.camera.CameraUpdateFactory
import org.maplibre.android.geometry.LatLng
import org.maplibre.android.geometry.LatLngQuad
import org.maplibre.android.maps.MapLibreMap
import org.maplibre.android.maps.MapView
import org.maplibre.android.maps.Style
import org.maplibre.android.style.expressions.Expression
import org.maplibre.android.style.layers.CircleLayer
import org.maplibre.android.style.layers.FillLayer
import org.maplibre.android.style.layers.LineLayer
import org.maplibre.android.style.layers.PropertyFactory
import org.maplibre.android.style.layers.RasterLayer
import org.maplibre.android.style.layers.SymbolLayer
import org.maplibre.android.style.sources.GeoJsonSource
import org.maplibre.android.style.sources.ImageSource
import io.github.bartkrauler.regenschirm.core.rgbaToBitmap
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import okhttp3.Cache
import okhttp3.OkHttpClient
import okhttp3.Response
import uniffi.regenschirm_ffi.FfiStationCluster
import uniffi.regenschirm_ffi.FfiStationDetail
import uniffi.regenschirm_ffi.FfiWarningPopup
import java.io.File
import java.io.IOException
import java.time.OffsetDateTime
import java.time.Instant
import kotlin.math.abs
import kotlin.math.roundToInt

private const val RADAR_SOURCE = "regenschirm-radar"
private const val RADAR_LAYER = "regenschirm-radar-layer"
private const val WARNINGS_SOURCE = "regenschirm-warnings"
private const val WARNINGS_FILL = "regenschirm-warnings-fill"
private const val SATELLITE_SOURCE = "regenschirm-satellite"
private const val SATELLITE_LAYER = "regenschirm-satellite-layer"
private const val WARNINGS_LINE = "regenschirm-warnings-line"
private const val STORMS_SOURCE = "regenschirm-storms"
private const val STORMS_POINTS_SOURCE = "regenschirm-storms-points"
private const val STORMS_ARROWS_SOURCE = "regenschirm-storms-arrows"
private const val STORMS_ARROWS_LAYER = "regenschirm-storms-arrows-line"
private const val STORMS_FILL = "regenschirm-storms-fill"
private const val STORMS_LINE = "regenschirm-storms-line"
private const val STORMS_SYMBOL = "regenschirm-storms-symbol"
private const val STATIONS_SOURCE = "regenschirm-stations"
private const val STATIONS_SINGLE_LAYER = "regenschirm-stations-single"
private const val STATIONS_CLUSTER_LAYER = "regenschirm-stations-cluster"
private const val STATIONS_LABEL_LAYER = "regenschirm-stations-label"
private const val USER_SOURCE = "regenschirm-user"
private const val USER_LAYER = "regenschirm-user-layer"
private const val STORM_ICON = "regenschirm-storm-icon"
internal const val MAP_RESPONSE_LIMIT = 4L * 1024 * 1024
internal const val MAX_SATELLITE_IMAGE_SIDE = 2048

private data class RadarFrameImage(
    val bitmap: Bitmap,
    val north: Double,
    val east: Double,
    val south: Double,
    val west: Double,
)

@Volatile
private var mapLibreInitialized = false

private val mapLibreLock = Any()

// MapLibre must be initialized once per process; a descriptive User-Agent is
// required by OpenFreeMap/OSM and the 20 MB cache backs map tiles and styles.
private fun initMapLibre(context: Context) {
    synchronized(mapLibreLock) {
        if (mapLibreInitialized) return
        MapLibre.getInstance(context.applicationContext)
        val appContext = context.applicationContext
        val version = runCatching {
            appContext.packageManager.getPackageInfo(appContext.packageName, 0).versionName
        }.getOrNull() ?: "1.8.1"
        val userAgent = "Regenschirm/$version (+https://github.com/bartkrauler/Regenschirm)"
        val client = OkHttpClient.Builder()
            .addInterceptor { chain ->
                val response = chain.proceed(
                    chain.request().newBuilder()
                        .header("User-Agent", userAgent)
                        .build(),
                )
                enforceMapResponseLimit(response)
            }
            .cache(Cache(File(context.cacheDir, "maplibre-cache"), 20L * 1024 * 1024))
            .build()
        org.maplibre.android.module.http.HttpRequestUtil.setOkHttpClient(client)
        mapLibreInitialized = true
    }
}

/** Reject map responses larger than the same 4 MiB limit the GNOME app uses. */
internal fun enforceMapResponseLimit(response: Response): Response {
    val body = response.body ?: return response
    val declared = body.contentLength()
    if (declared > MAP_RESPONSE_LIMIT) {
        response.close()
        throw IOException("map response too large: $declared bytes")
    }
    // Unknown or chunked length: buffer at most one byte past the limit.
    val source = body.source()
    source.request(MAP_RESPONSE_LIMIT + 1)
    if (source.buffer.size > MAP_RESPONSE_LIMIT) {
        response.close()
        throw IOException("map response exceeds $MAP_RESPONSE_LIMIT bytes")
    }
    return response
}

internal fun satelliteDimensionsAllowed(width: Int, height: Int): Boolean =
    width in 1..MAX_SATELLITE_IMAGE_SIDE && height in 1..MAX_SATELLITE_IMAGE_SIDE

private fun decodeSatelliteBitmap(png: ByteArray): Bitmap? {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(png, 0, png.size, bounds)
    if (!satelliteDimensionsAllowed(bounds.outWidth, bounds.outHeight)) return null
    return BitmapFactory.decodeByteArray(png, 0, png.size)
}

private fun stormIconBitmap(): Bitmap {
    val bitmap = Bitmap.createBitmap(48, 48, Bitmap.Config.ARGB_8888)
    val canvas = Canvas(bitmap)
    val path = Path().apply {
        moveTo(28f, 2f)
        lineTo(10f, 26f)
        lineTo(20f, 26f)
        lineTo(14f, 46f)
        lineTo(38f, 20f)
        lineTo(27f, 20f)
        lineTo(36f, 2f)
        close()
    }
    canvas.drawPath(path, Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = android.graphics.Color.rgb(250, 204, 21)
        style = Paint.Style.FILL
    })
    canvas.drawPath(path, Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = android.graphics.Color.rgb(24, 24, 27)
        style = Paint.Style.STROKE
        strokeWidth = 2.5f
    })
    return bitmap
}

/** True while any part of the map slot overlaps the visible window vertically. */
internal fun radarCardVisible(top: Float, bottom: Float, viewportHeight: Int): Boolean =
    viewportHeight > 0 && bottom > 0f && top < viewportHeight

/**
 * Tracks map visibility for pausing offscreen work, while remembering that the
 * map was built once so scrolling away never destroys the MapView or its camera.
 */
internal class RadarMapVisibility {
    var visible by mutableStateOf(false)
        private set
    var built by mutableStateOf(false)
        private set

    fun onBounds(top: Float, bottom: Float, viewportHeight: Int) {
        val nowVisible = radarCardVisible(top, bottom, viewportHeight)
        visible = nowVisible
        if (nowVisible) built = true
    }
}

@Composable
internal fun RadarMapSlot(
    visibility: RadarMapVisibility,
    modifier: Modifier = Modifier,
    content: @Composable () -> Unit,
) {
    val view = LocalView.current
    Box(
        modifier = modifier.onGloballyPositioned { coords ->
            val bounds = coords.boundsInWindow()
            visibility.onBounds(bounds.top, bounds.bottom, view.height)
        },
    ) {
        if (visibility.built) content()
    }
}

internal data class StationViewport(
    val north: Double,
    val south: Double,
    val west: Double,
    val east: Double,
    val zoom: Double,
)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun RadarCard(
    viewModel: WeatherViewModel,
    lat: Double?,
    lon: Double?,
    radarFrames: List<String>,
    radarLoading: Boolean,
    decimalComma: Boolean,
    dark: Boolean,
    autoplay: Boolean,
    mapShowWarnings: Boolean,
    hasRadar: Boolean,
    hasStorms: Boolean,
    hasWarnings: Boolean,
    hasSatellite: Boolean,
    hasStations: Boolean,
    quotaNote: String? = null,
    focusToken: Int,
    dataVersion: Int,
    tr: (String) -> String,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val autoplayState = rememberUpdatedState(autoplay)
    val mapVisibility = remember { RadarMapVisibility() }
    val mapVisible = mapVisibility.visible
    var frameIndex by remember(lat, lon) { mutableIntStateOf(0) }
    var playing by remember { mutableStateOf(autoplay) }
    var showRain by remember(hasRadar) { mutableStateOf(hasRadar) }
    var showStorms by remember(hasStorms) { mutableStateOf(hasStorms) }
    var showWarnings by remember(mapShowWarnings, hasWarnings) {
        mutableStateOf(mapShowWarnings && hasWarnings)
    }
    var mapLayers by remember(lat, lon, hasSatellite) {
        mutableStateOf<List<uniffi.regenschirm_ffi.FfiMapLayerInfo>>(emptyList())
    }
    var selectedLayer by remember(lat, lon) {
        mutableStateOf<uniffi.regenschirm_ffi.FfiMapLayerInfo?>(null)
    }
    LaunchedEffect(lat, lon, hasSatellite) {
        val layers = if (hasSatellite) {
            withContext(Dispatchers.IO) { viewModel.mapLayers() }
        } else emptyList()
        mapLayers = layers
        if (selectedLayer != null && layers.none { it.id == selectedLayer?.id }) {
            selectedLayer = null
        }
    }
    var timelineSlots by remember(lat, lon) {
        mutableStateOf<List<uniffi.regenschirm_ffi.FfiTimelineSlot>>(emptyList())
    }
    LaunchedEffect(radarFrames, selectedLayer?.id) {
        val layer = selectedLayer
        if (layer != null && layer.supportsTime) timelineSlots = emptyList()
        timelineSlots = withContext(Dispatchers.IO) {
            if (layer != null && layer.supportsTime) {
                viewModel.mapLayerTimeline(layer.id, radarFrames)
            } else {
                radarFrames.map { uniffi.regenschirm_ffi.FfiTimelineSlot(timestamp = it, isModel = false) }
            }
        }
    }
    val slots = if (selectedLayer?.supportsTime == true) {
        timelineSlots
    } else {
        radarFrames.map { uniffi.regenschirm_ffi.FfiTimelineSlot(timestamp = it, isModel = false) }
    }
    val frameCount = slots.size
    if (frameCount > 0 && frameIndex !in 0 until frameCount) frameIndex = 0
    LaunchedEffect(frameCount, slots.firstOrNull()?.timestamp, selectedLayer?.id) {
        if (slots.isNotEmpty()) {
            frameIndex = nowFrameIndex(slots.map { it.timestamp }).coerceIn(0, slots.lastIndex)
        }
    }
    val currentSlot = slots.getOrNull(frameIndex)
    val currentIsModel = currentSlot?.isModel == true
    val radarFrameIndex = if (currentSlot != null && !currentIsModel) {
        radarFrames.indexOf(currentSlot.timestamp).takeIf { it >= 0 } ?: frameIndex.coerceAtLeast(0)
    } else -1
    val overlayCache = remember { mutableStateMapOf<String, RadarFrameImage>() }
    var mapOverlay by remember(lat, lon) { mutableStateOf<RadarFrameImage?>(null) }
    val needMapLayer = selectedLayer != null &&
        (selectedLayer?.supportsTime != true || currentIsModel)
    val overlayTime = if (selectedLayer?.supportsTime == true) currentSlot?.timestamp else null
    val overlayKey = selectedLayer?.let { "${it.id}|${overlayTime.orEmpty()}" }
    var showStations by remember(hasStations) { mutableStateOf(false) }
    var stationViewport by remember(lat, lon) { mutableStateOf<StationViewport?>(null) }
    var stationsGeoJson by remember(lat, lon) { mutableStateOf("") }
    var stationsAttribution by remember(lat, lon) { mutableStateOf("") }
    var selectedStation by remember { mutableStateOf<FfiStationCluster?>(null) }
    var stationDetail by remember { mutableStateOf<FfiStationDetail?>(null) }
    var stationDetailLoading by remember { mutableStateOf(false) }
    // Not keyed on visibility: wait here instead, so scrolling away does not
    // cancel a blocking FFI download and start a duplicate on return.
    LaunchedEffect(overlayKey, needMapLayer, lat, lon) {
        val layer = selectedLayer
        if (layer == null || !needMapLayer || overlayKey == null) {
            mapOverlay = null
            return@LaunchedEffect
        }
        val cached = overlayCache[overlayKey]
        if (cached != null) {
            mapOverlay = cached
            return@LaunchedEffect
        }
        mapOverlay = null
        snapshotFlow { mapVisibility.visible }.first { it }
        val image = withContext(Dispatchers.IO) {
            val loaded = viewModel.loadMapLayerAt(layer.id, overlayTime) ?: return@withContext null
            val bitmap = decodeSatelliteBitmap(loaded.png) ?: return@withContext null
            RadarFrameImage(bitmap, loaded.north, loaded.east, loaded.south, loaded.west)
        }
        if (image != null) {
            if (overlayCache.size >= 24) overlayCache.clear()
            overlayCache[overlayKey] = image
            mapOverlay = image
        }
    }
    LaunchedEffect(showStations, stationViewport) {
        val vp = stationViewport
        if (!showStations || vp == null) {
            stationsGeoJson = ""
            stationsAttribution = ""
            return@LaunchedEffect
        }
        delay(250)
        val clusters = withContext(Dispatchers.IO) {
            viewModel.fetchStationClusters(vp.north, vp.south, vp.west, vp.east, vp.zoom)
        }
        if (clusters != null) {
            stationsGeoJson = stationsFeatureCollection(clusters.clusters)
            stationsAttribution = clusters.attribution.joinToString(" · ") { it.name }
        }
    }
    LaunchedEffect(selectedStation?.lat, selectedStation?.lon) {
        val station = selectedStation
        if (station == null) {
            stationDetail = null
            stationDetailLoading = false
            return@LaunchedEffect
        }
        stationDetailLoading = true
        stationDetail = null
        stationDetail = withContext(Dispatchers.IO) {
            viewModel.fetchStationDetail(station.lat, station.lon)
        }
        stationDetailLoading = false
    }
    var popup by remember { mutableStateOf<FfiWarningPopup?>(null) }
    var warningsGeoJson by remember { mutableStateOf("") }
    var stormsPolygons by remember { mutableStateOf("") }
    var stormsPoints by remember { mutableStateOf("") }
    var stormsArrows by remember { mutableStateOf("") }
    var hasStormAreas by remember { mutableStateOf(false) }

    LaunchedEffect(focusToken) {
        if (focusToken > 0) playing = true
    }

    DisposableEffect(lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_PAUSE -> playing = false
                // Autoplay was switched off by the pause above; a resume (and
                // a location change) must start it again.
                Lifecycle.Event.ON_RESUME -> if (autoplayState.value) playing = true
                else -> Unit
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }

    LaunchedEffect(lat, lon) {
        if (autoplayState.value) playing = true
    }

    LaunchedEffect(autoplay, hasStorms, hasRadar, hasSatellite) {
        if (autoplay) playing = true
        if (!hasStorms) showStorms = false
        if (!hasRadar) showRain = false
        if (!hasSatellite) selectedLayer = null
        if (!hasStations) showStations = false
    }

    // Keyed by the frames: new frames also create a new `frameIndex` state,
    // which a loop started for the old ones would never advance. Offscreen
    // cards pause playback until they scroll back into view.
    LaunchedEffect(playing, frameCount, slots.firstOrNull()?.timestamp, selectedLayer?.id, mapVisible) {
        while (playing && mapVisible && frameCount > 1) {
            delay(400)
            frameIndex = (frameIndex + 1) % frameCount
        }
    }

    LaunchedEffect(autoplay) {
        playing = autoplay
    }

    // The time pill doubles as "jump to now and stop playback".
    val jumpToNow = {
        playing = false
        if (slots.isNotEmpty()) {
            frameIndex = nowFrameIndex(slots.map { it.timestamp }).coerceIn(0, slots.lastIndex)
        }
    }

    LaunchedEffect(mapShowWarnings, lat, lon, dataVersion, hasWarnings) {
        if (!hasWarnings) {
            warningsGeoJson = ""
            return@LaunchedEffect
        }
        // Rebuild locally when a warning expires; no network request.
        while (true) {
            val geo = withContext(Dispatchers.IO) { viewModel.warningMapGeojson() }
            warningsGeoJson = geo
            val next = earliestWarningExpiryMillis(geo) ?: break
            val wait = next - System.currentTimeMillis()
            delay(wait.coerceAtLeast(0L) + 250L)
        }
    }
    LaunchedEffect(radarFrameIndex, frameCount, dataVersion, hasStorms, radarFrames) {
        // Also runs without radar frames: storms must clear when the location
        // changes to one without radar coverage.
        if (!hasStorms) {
            stormsPolygons = ""
            stormsPoints = ""
            stormsArrows = ""
            hasStormAreas = false
            return@LaunchedEffect
        }
        val stormIndex = if (radarFrameIndex >= 0) radarFrameIndex
            else if (radarFrames.isNotEmpty()) nowFrameIndex(radarFrames) else 0
        val geo = withContext(Dispatchers.IO) { viewModel.stormsGeojson(stormIndex) }
        stormsPolygons = geo.polygons
        stormsPoints = geo.points
        stormsArrows = geo.arrows
        hasStormAreas = geo.hasAreas
    }

    Card(
        modifier = modifier.fillMaxWidth(),
        colors = CardDefaults.cardColors(
            containerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
            contentColor = MaterialTheme.colorScheme.onSurface,
        ),
    ) {
        Column(modifier = Modifier.padding(12.dp)) {
            RadarMapSlot(
                visibility = mapVisibility,
                modifier = Modifier
                    .fillMaxWidth()
                    .height(360.dp)
                    .clip(RoundedCornerShape(12.dp))
                    .semantics { contentDescription = tr(if (hasRadar) "Rain radar" else "Weather map") },
            ) {
                RadarMap(
                        centerLat = lat, centerLon = lon,
                        dark = dark,
                        frameIndex = radarFrameIndex,
                        showRain = showRain,
                        showStorms = showStorms,
                        showWarnings = showWarnings,
                        hasRadar = hasRadar,
                        hasStorms = hasStorms,
                        hasWarnings = hasWarnings,
                        mapLayerOptions = mapLayers,
                        selectedLayerId = selectedLayer?.id,
                        showSatellite = needMapLayer && mapOverlay != null,
                        satellite = mapOverlay,
                        hasStations = hasStations,
                        showStations = showStations,
                        stationsGeoJson = stationsGeoJson,
                        onToggleRain = { showRain = !showRain },
                        onToggleStorms = { showStorms = !showStorms },
                        onToggleWarnings = {
                            showWarnings = !showWarnings
                            viewModel.setMapShowWarnings(showWarnings)
                        },
                        onSelectMapLayer = { layer ->
                            selectedLayer = if (selectedLayer?.id == layer.id) null else layer
                            playing = false
                        },
                        onToggleStations = { showStations = !showStations },
                        onStationsViewport = { stationViewport = it },
                        onStationTap = { selectedStation = it },
                        warningsGeoJson = warningsGeoJson,
                        stormsPolygons = stormsPolygons,
                        stormsPoints = stormsPoints,
                        stormsArrows = stormsArrows,
                        dataVersion = dataVersion,
                        tr = tr,
                        bitmapForFrame = { index ->
                            withContext(Dispatchers.IO) {
                                val overlay = viewModel.renderRadarFrame(index, 512)
                                    ?: return@withContext null
                                val bitmap = rgbaToBitmap(
                                    overlay.rgba,
                                    overlay.width.toInt(),
                                    overlay.height.toInt(),
                                ) ?: return@withContext null
                                RadarFrameImage(
                                    bitmap = bitmap,
                                    north = overlay.north, east = overlay.east,
                                    south = overlay.south, west = overlay.west,
                                )
                            }
                        },
                        onMapTap = { tapLat, tapLon ->
                            if (showWarnings) {
                                viewModel.hitTestWarning(tapLat, tapLon) { result -> popup = result }
                            }
                        },
                        modifier = Modifier.fillMaxSize(),
                    )
            }

            if (hasRadar || selectedLayer != null) {
                Spacer(modifier = Modifier.height(6.dp))
                Row(verticalAlignment = Alignment.CenterVertically) {
                    IconButton(
                        onClick = { playing = !playing },
                        enabled = frameCount > 1,
                    ) {
                        Icon(
                            if (playing) Icons.Filled.Pause else Icons.Filled.PlayArrow,
                            contentDescription = if (playing) tr("Pause") else tr("Play"),
                        )
                    }
                    if (frameCount > 0) {
                        Slider(
                            value = frameIndex.toFloat(),
                            onValueChange = { value ->
                                frameIndex = value.roundToInt().coerceIn(0, frameCount - 1)
                                playing = false
                            },
                            valueRange = 0f..(frameCount - 1).coerceAtLeast(0).toFloat(),
                            modifier = Modifier.weight(1f),
                        )
                        Spacer(modifier = Modifier.width(8.dp))
                        AssistChip(
                            onClick = jumpToNow,
                            modifier = Modifier.semantics {
                                onClick(label = tr("Jump to now")) {
                                    jumpToNow()
                                    true
                                }
                            },
                            label = {
                                // Read the style inside the chip slot: Material3 applies
                                // labelLarge only around the label content.
                                val labelStyle = LocalTextStyle.current.copy(fontFeatureSettings = "tnum")
                                val textMeasurer = rememberTextMeasurer()
                                val density = LocalDensity.current
                                // Fixed width for every frame: a shrinking "now" label would
                                // resize the weight(1f) slider mid-drag and make the thumb
                                // jump back and forth around the middle.
                                val slotFlags = slots.map { it.timestamp to it.isModel }
                                val labelWidth = remember(
                                    slotFlags, dataVersion, labelStyle, density, textMeasurer,
                                ) {
                                    val maxPx = slotLabelWidthCandidates(
                                        slotFlags, viewModel::formatClock, tr,
                                    ).maxOfOrNull { candidate ->
                                        textMeasurer.measure(
                                            text = candidate,
                                            style = labelStyle,
                                            maxLines = 1,
                                            softWrap = false,
                                        ).size.width
                                    } ?: 0
                                    if (maxPx > 0) with(density) { maxPx.toDp() } + 1.dp else 0.dp
                                }
                                Text(
                                    text = slotLabel(
                                        currentSlot?.timestamp,
                                        currentIsModel,
                                        viewModel::formatClock,
                                        tr,
                                    ),
                                    style = labelStyle,
                                    maxLines = 1,
                                    softWrap = false,
                                    overflow = TextOverflow.Ellipsis,
                                    textAlign = TextAlign.Center,
                                    modifier = Modifier.width(labelWidth),
                                )
                            },
                        )
                    } else {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            if (radarLoading) {
                                CircularProgressIndicator(
                                    modifier = Modifier.size(14.dp),
                                    strokeWidth = 2.dp,
                                )
                                Spacer(modifier = Modifier.width(8.dp))
                                Text(
                                    text = tr("Loading…"),
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            } else {
                                Text(
                                    text = tr("No radar data"),
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                        }
                    }
                }
            }

            val activeLayer = selectedLayer
            if (needMapLayer && activeLayer != null) {
                Text(
                    text = "${activeLayer.title} · ${activeLayer.attribution}",
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(top = 4.dp),
                )
            }
            if (showStations && stationsAttribution.isNotBlank()) {
                Text(
                    text = "${tr("Stations")} · $stationsAttribution",
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(top = 4.dp),
                )
            }
            RadarLegend(
                showRadar = hasRadar,
                showStorms = showStorms && hasStorms,
                showAreas = hasStormAreas,
                showWarnings = showWarnings && hasWarnings,
                decimalComma = decimalComma,
                quotaNote = quotaNote,
                tr = tr,
            )
            Text(
                text = "OpenFreeMap · © OpenMapTiles · Data from OpenStreetMap",
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(top = 6.dp),
            )
        }
    }

    selectedStation?.let { station ->
        ModalBottomSheet(onDismissRequest = { selectedStation = null }) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState())
                    .padding(20.dp),
            ) {
                Text(
                    text = station.name ?: tr("Station"),
                    style = MaterialTheme.typography.titleLarge,
                )
                station.elevationM?.let { h ->
                    Text(
                        text = viewModel.trFmt("Elevation {h} m", "h" to "%.0f".format(java.util.Locale.ROOT, h)),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                Spacer(modifier = Modifier.height(8.dp))
                if (stationDetailLoading) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
                        Spacer(modifier = Modifier.width(8.dp))
                        Text(tr("Loading…"), style = MaterialTheme.typography.bodyMedium)
                    }
                } else {
                    val detail = stationDetail
                    if (detail == null) {
                        Text(
                            text = tr("Could not load the forecast"),
                            style = MaterialTheme.typography.bodyMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    } else {
                        detail.condition?.takeIf { it.isNotBlank() }?.let {
                            Text(it, style = MaterialTheme.typography.titleMedium)
                        }
                        detail.timestampText?.let {
                            Text(
                                text = it,
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        detail.tempText?.let { temp ->
                            val value = buildString {
                                append(temp)
                                detail.feelsLikeText?.let {
                                    append(" · ")
                                    append(viewModel.trFmt("Feels like {temp}", "temp" to it))
                                }
                            }
                            StationDetailRow(tr("Temperature"), value)
                        }
                        detail.windText?.let { StationDetailRow(tr("Wind"), it) }
                        detail.gustText?.let { StationDetailRow(tr("Gusts"), it) }
                        detail.humidityText?.let { StationDetailRow(tr("Humidity"), it) }
                        detail.pressureText?.let { StationDetailRow(tr("Pressure"), it) }
                        detail.precipitationText?.let { StationDetailRow(tr("Precipitation (1 h)"), it) }
                        detail.visibilityText?.let { StationDetailRow(tr("Visibility"), it) }
                        detail.dewPointText?.let { StationDetailRow(tr("Dew point"), it) }
                        detail.cloudCoverText?.let { StationDetailRow(tr("Cloud cover"), it) }
                        if (detail.hourly.isNotEmpty()) {
                            Spacer(modifier = Modifier.height(8.dp))
                            Text(tr("Next 48 hours"), style = MaterialTheme.typography.titleSmall)
                            detail.hourly.take(8).forEach { h ->
                                StationDetailRow(h.timeText, h.summary)
                            }
                        }
                        if (detail.daily.isNotEmpty()) {
                            Spacer(modifier = Modifier.height(8.dp))
                            Text(tr("Next days"), style = MaterialTheme.typography.titleSmall)
                            detail.daily.take(5).forEach { d ->
                                StationDetailRow(
                                    "${d.weekday} ${d.date}",
                                    listOfNotNull(d.tminText, d.tmaxText).joinToString(" / ") +
                                        " · " + d.precipText,
                                )
                            }
                        }
                    }
                }
            }
        }
    }

    popup?.let { warning ->
        ModalBottomSheet(onDismissRequest = { popup = null }) {
            Column(modifier = Modifier.padding(20.dp)) {
                Text(text = warning.event, style = MaterialTheme.typography.titleLarge)
                Spacer(modifier = Modifier.height(4.dp))
                Text(
                    text = warning.headline,
                    style = MaterialTheme.typography.titleMedium,
                    color = hexColor(warning.colorHex) ?: MaterialTheme.colorScheme.primary,
                )
                warning.expires?.let { expires ->
                    Spacer(modifier = Modifier.height(8.dp))
                    Text(
                        text = warning.validity.ifBlank { expires },
                        style = MaterialTheme.typography.bodyMedium,
                    )
                }
                if (warning.description.isNotBlank()) {
                    Spacer(modifier = Modifier.height(8.dp))
                    Text(text = warning.description, style = MaterialTheme.typography.bodyMedium)
                }
                warning.instruction?.let { instruction ->
                    Spacer(modifier = Modifier.height(8.dp))
                    Text(text = instruction, style = MaterialTheme.typography.bodyMedium)
                }
            }
        }
    }
}

@OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)
@Composable
private fun RadarLegend(
    showRadar: Boolean,
    showStorms: Boolean,
    showAreas: Boolean,
    showWarnings: Boolean,
    decimalComma: Boolean,
    quotaNote: String?,
    tr: (String) -> String,
) {
    val sep = if (decimalComma) "," else "."
    val bands = listOf(
        "#99C1F1" to "<0${sep}5",
        "#3584E4" to "0${sep}5–2",
        "#33D17A" to "2–5",
        "#F6D32D" to "5–10",
        "#FF7800" to "10–20",
        "#E01B24" to ">20",
    )
    if (showRadar) {
        Spacer(modifier = Modifier.height(10.dp))
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(text = tr("Radar intensity"), style = MaterialTheme.typography.labelLarge)
            Text(
                text = "mm/h",
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        Spacer(modifier = Modifier.height(4.dp))
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            bands.forEach { (hex, label) ->
                Column(
                    modifier = Modifier.weight(1f),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(8.dp)
                            .clip(RoundedCornerShape(2.dp))
                            .background(Color(android.graphics.Color.parseColor(hex))),
                    )
                    Text(
                        text = label,
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                    )
                }
            }
        }
    }
    androidx.compose.foundation.layout.FlowRow(
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
        modifier = Modifier.padding(top = 6.dp),
    ) {
        if (showStorms) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(
                    Icons.Filled.Bolt,
                    contentDescription = null,
                    tint = Color(0xFFFACC15),
                    modifier = Modifier.size(14.dp),
                )
                Spacer(modifier = Modifier.width(3.dp))
                Text(text = tr("Lightning"), style = MaterialTheme.typography.labelSmall)
            }
            if (showAreas) {
                LegendEntry(color = Color(0xFF8B5CF6), label = tr("Lightning area"), outline = true)
            }
        }
        if (showWarnings) {
            LegendEntry(
                color = Color(0xFFFF7800),
                label = tr("Warning area (tap for details)"),
                outline = true,
            )
        }
    }
    if (showRadar) {
        Text(
            text = tr("Radar coverage depends on the national weather service"),
            style = MaterialTheme.typography.labelSmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(top = 4.dp),
        )
    }
    if (showRadar && !quotaNote.isNullOrEmpty()) {
        Text(
            text = quotaNote,
            style = MaterialTheme.typography.labelSmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(top = 2.dp),
        )
    }
}

@Composable
private fun LegendEntry(
    color: Color,
    label: String,
    outline: Boolean = false,
) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        Box(
            modifier = Modifier
                .size(10.dp)
                .clip(RoundedCornerShape(2.dp))
                .then(
                    if (outline) {
                        Modifier.border(1.5.dp, color, RoundedCornerShape(2.dp))
                    } else {
                        Modifier.background(color)
                    },
                ),
        )
        Spacer(modifier = Modifier.width(4.dp))
        Text(text = label, style = MaterialTheme.typography.labelSmall)
    }
}

internal fun nowFrameIndex(timestamps: List<String>, now: Instant = Instant.now()): Int {
    var bestIndex = 0
    var bestDistance = Long.MAX_VALUE
    timestamps.forEachIndexed { i, ts ->
        runCatching {
            val distance = abs(OffsetDateTime.parse(ts).toInstant().epochSecond - now.epochSecond)
            if (distance < bestDistance) {
                bestDistance = distance
                bestIndex = i
            }
        }
    }
    return bestIndex
}

internal fun frameLabel(
    timestamp: String?,
    clock: (String) -> String,
    tr: (String) -> String,
    now: Instant = Instant.now(),
): String {
    if (timestamp == null) return ""
    val parsed = runCatching { OffsetDateTime.parse(timestamp) }.getOrNull() ?: return timestamp
    val time = clock(timestamp)
    val diffMin = (parsed.toInstant().epochSecond - now.epochSecond) / 60
    return when {
        abs(diffMin) < 3 -> "$time · ${tr("now")}"
        diffMin > 0 -> "$time · +$diffMin ${tr("min")}"
        else -> "$time · -${-diffMin} ${tr("min")}"
    }
}

internal fun slotLabel(
    timestamp: String?,
    isModel: Boolean,
    clock: (String) -> String,
    tr: (String) -> String,
    now: Instant = Instant.now(),
): String {
    if (!isModel) return frameLabel(timestamp, clock, tr, now)
    if (timestamp == null) return ""
    val parsed = runCatching { OffsetDateTime.parse(timestamp) }.getOrNull() ?: return timestamp
    val time = clock(timestamp)
    val diffMin = (parsed.toInstant().epochSecond - now.epochSecond) / 60
    val hours = ((diffMin + 59) / 60).coerceAtLeast(0)
    return "$time · +$hours h"
}

internal fun slotLabelWidthCandidates(
    slots: List<Pair<String, Boolean>>,
    clock: (String) -> String,
    tr: (String) -> String,
    now: Instant = Instant.now(),
): List<String> {
    if (slots.isEmpty()) return emptyList()
    val labels = slots.map { (ts, model) -> slotLabel(ts, model, clock, tr, now) }
    val widestTime = slots.maxByOrNull { clock(it.first).length }?.let { clock(it.first) }
        ?: return labels
    if (widestTime.isEmpty()) return labels
    return (labels + listOf(
        "$widestTime · ${tr("now")}",
        "$widestTime · +168 h",
        "$widestTime · +120 ${tr("min")}",
    )).distinct()
}

/**
 * Every label the time chip can show for this frame set plus the widest
 * "now"/"±120 min" bounds, used to reserve one fixed chip width so the
 * adjacent slider cannot resize while the user scrubs.
 */
internal fun frameLabelWidthCandidates(
    timestamps: List<String>,
    clock: (String) -> String,
    tr: (String) -> String,
    now: Instant = Instant.now(),
): List<String> {
    if (timestamps.isEmpty()) return emptyList()
    val formatted = timestamps.map { ts -> ts to clock(ts) }
    val labels = formatted.map { (ts, time) -> frameLabel(ts, { time }, tr, now) }
    val widestTime = formatted.maxByOrNull { it.second.length }?.second ?: return labels
    if (widestTime.isEmpty()) return labels
    return (labels + listOf(
        "$widestTime · ${tr("now")}",
        "$widestTime · +120 ${tr("min")}",
        "$widestTime · -120 ${tr("min")}",
    )).distinct()
}

@Composable
private fun RadarMap(
    centerLat: Double?,
    centerLon: Double?,
    dark: Boolean,
    frameIndex: Int,
    showRain: Boolean,
    showStorms: Boolean,
    showWarnings: Boolean,
    hasRadar: Boolean,
    hasStorms: Boolean,
    hasWarnings: Boolean,
    mapLayerOptions: List<uniffi.regenschirm_ffi.FfiMapLayerInfo>,
    selectedLayerId: String?,
    hasStations: Boolean,
    showSatellite: Boolean,
    satellite: RadarFrameImage?,
    showStations: Boolean,
    stationsGeoJson: String,
    onToggleRain: () -> Unit,
    onToggleStorms: () -> Unit,
    onToggleWarnings: () -> Unit,
    onSelectMapLayer: (uniffi.regenschirm_ffi.FfiMapLayerInfo) -> Unit,
    onToggleStations: () -> Unit,
    onStationsViewport: (StationViewport) -> Unit,
    onStationTap: (FfiStationCluster) -> Unit,
    warningsGeoJson: String,
    stormsPolygons: String,
    stormsPoints: String,
    stormsArrows: String,
    dataVersion: Int,
    tr: (String) -> String,
    bitmapForFrame: suspend (Int) -> RadarFrameImage?,
    onMapTap: (Double, Double) -> Unit,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val currentOnMapTap by rememberUpdatedState(onMapTap)
    val currentShowStations by rememberUpdatedState(showStations)
    val currentOnStationsViewport by rememberUpdatedState(onStationsViewport)
    val currentOnStationTap by rememberUpdatedState(onStationTap)
    var mapView by remember { mutableStateOf<MapView?>(null) }
    var mapLibreMap by remember { mutableStateOf<MapLibreMap?>(null) }
    var styleReady by remember(dark) { mutableStateOf<Style?>(null) }
    var bearing by remember(dark) { mutableFloatStateOf(0f) }
    var layersExpanded by remember { mutableStateOf(false) }
    val anyLayer = hasRadar || hasStorms || hasWarnings || mapLayerOptions.isNotEmpty() || hasStations
    LaunchedEffect(anyLayer) { if (!anyLayer) layersExpanded = false }
    BackHandler(enabled = layersExpanded) { layersExpanded = false }
    // Theme flips replace the map; track destroyed views so pause/stop/destroy
    // never run twice and late async callbacks cannot touch a dead map.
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

    LaunchedEffect(showStations, mapLibreMap, mapView) {
        val map = mapLibreMap
        val view = mapView
        if (showStations && map != null && view != null) {
            stationViewportFor(map, view)?.let(onStationsViewport)
        }
    }

    val compassSouth = MaterialTheme.colorScheme.onSurface.copy(alpha = 0.45f)
    val compassCenter = MaterialTheme.colorScheme.onSurface.copy(alpha = 0.8f)

    Box(modifier = modifier) {
        // `dark` in the key recreates the map when the theme flips so the
        // bright/fiord style is reloaded cleanly.
        androidx.compose.runtime.key(dark) {
            AndroidView(
                factory = { ctx ->
                    initMapLibre(ctx)
                    MapView(ctx).also { view ->
                        mapView = view
                        view.setOnTouchListener { v, event ->
                            v.parent?.requestDisallowInterceptTouchEvent(
                                event.action != MotionEvent.ACTION_UP &&
                                    event.action != MotionEvent.ACTION_CANCEL,
                            )
                            false
                        }
                        @Suppress("DEPRECATION")
                        view.onCreate(null)
                        view.getMapAsync { map ->
                            if (view in destroyedViews || mapView !== view) return@getMapAsync
                            mapLibreMap = map
                            if (centerLat != null && centerLon != null) {
                                map.cameraPosition = CameraPosition.Builder()
                                    .target(LatLng(centerLat, centerLon))
                                    .zoom(7.0)
                                    .build()
                            }
                            map.addOnMapClickListener { latLng ->
                                if (layersExpanded) {
                                    layersExpanded = false
                                    true
                                } else {
                                    if (currentShowStations) {
                                        val point = map.projection.toScreenLocation(latLng)
                                        val feature = map.queryRenderedFeatures(
                                            point,
                                            STATIONS_SINGLE_LAYER,
                                            STATIONS_CLUSTER_LAYER,
                                        ).firstOrNull()
                                        if (feature != null) {
                                            val count = feature.getNumberProperty("count")?.toInt() ?: 1
                                            val geom = feature.geometry() as? org.maplibre.geojson.Point
                                            if (geom != null) {
                                                if (count > 1) {
                                                    map.animateCamera(
                                                        CameraUpdateFactory.newLatLngZoom(
                                                            LatLng(geom.latitude(), geom.longitude()),
                                                            (map.cameraPosition.zoom + 2.0).coerceAtMost(16.0),
                                                        ),
                                                    )
                                                } else {
                                                    currentOnStationTap(
                                                        FfiStationCluster(
                                                            lat = geom.latitude(),
                                                            lon = geom.longitude(),
                                                            count = count.toUInt(),
                                                            id = feature.getStringProperty("id"),
                                                            name = feature.getStringProperty("name"),
                                                            elevationM = feature.getNumberProperty("elevation")?.toDouble(),
                                                        ),
                                                    )
                                                }
                                            }
                                            return@addOnMapClickListener true
                                        }
                                    }
                                    currentOnMapTap(latLng.latitude, latLng.longitude)
                                    true
                                }
                            }
                            // Own compass and attribution replace the built-in
                            // widgets so Linux and Android look identical.
                            map.uiSettings.isCompassEnabled = false
                            map.uiSettings.isLogoEnabled = false
                            map.uiSettings.isAttributionEnabled = false
                            map.addOnCameraMoveListener {
                                bearing = map.cameraPosition.bearing.toFloat()
                            }
                            map.addOnCameraIdleListener {
                                if (currentShowStations) {
                                    stationViewportFor(map, view)?.let(currentOnStationsViewport)
                                }
                            }
                            val styleUrl = if (dark) {
                                "https://tiles.openfreemap.org/styles/fiord"
                            } else {
                                "https://tiles.openfreemap.org/styles/bright"
                            }
                            map.setStyle(Style.Builder().fromUri(styleUrl)) { style ->
                                if (view in destroyedViews || mapView !== view) return@setStyle
                                styleReady = style
                                setupLayers(style, ctx, centerLat, centerLon)
                            }
                        }
                    }
                },
                onRelease = { view ->
                    destroyOnce(view)
                    if (mapView === view) {
                        mapView = null
                        mapLibreMap = null
                        styleReady = null
                    }
                },
                modifier = Modifier.matchParentSize(),
            )
        }

        // Material Expressive layer button (bottom-left) with its options
        // expanding upward, matching the GNOME map's layer popover.
        if (anyLayer) {
            val corner by animateDpAsState(
                targetValue = if (layersExpanded) 24.dp else 16.dp,
                animationSpec = spring(
                    dampingRatio = Spring.DampingRatioMediumBouncy,
                    stiffness = Spring.StiffnessMediumLow,
                ),
                label = "layerButtonCorner",
            )
            Column(
                modifier = Modifier
                    .align(Alignment.BottomStart)
                    .padding(8.dp),
                horizontalAlignment = Alignment.Start,
            ) {
                AnimatedVisibility(
                    visible = layersExpanded,
                    enter = fadeIn() + expandVertically(
                        expandFrom = Alignment.Bottom,
                        animationSpec = spring(
                            dampingRatio = Spring.DampingRatioMediumBouncy,
                            stiffness = Spring.StiffnessMediumLow,
                        ),
                    ),
                    exit = fadeOut() + shrinkVertically(
                        shrinkTowards = Alignment.Bottom,
                        animationSpec = spring(
                            dampingRatio = Spring.DampingRatioMediumBouncy,
                            stiffness = Spring.StiffnessMediumLow,
                        ),
                    ),
                ) {
                    Column(
                        modifier = Modifier
                            .heightIn(max = 280.dp)
                            .verticalScroll(rememberScrollState()),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                        horizontalAlignment = Alignment.Start,
                    ) {
                        if (hasRadar) {
                            MapLayerOption(
                                selected = showRain,
                                icon = Icons.Filled.WaterDrop,
                                label = tr("Rain"),
                                onClick = onToggleRain,
                            )
                        }
                        if (hasStorms) {
                            MapLayerOption(
                                selected = showStorms,
                                icon = Icons.Filled.Thunderstorm,
                                label = tr("Thunderstorm"),
                                onClick = onToggleStorms,
                            )
                        }
                        if (hasWarnings) {
                            MapLayerOption(
                                selected = showWarnings,
                                icon = Icons.Filled.Warning,
                                label = tr("Warnings"),
                                onClick = onToggleWarnings,
                            )
                        }
                        if (hasStations) {
                            MapLayerOption(
                                selected = showStations,
                                icon = Icons.Filled.LocationOn,
                                label = tr("Stations"),
                                onClick = onToggleStations,
                            )
                        }
                        mapLayerOptions.forEach { layer ->
                            MapLayerOption(
                                selected = selectedLayerId == layer.id,
                                icon = Icons.Filled.Cloud,
                                label = layer.title,
                                onClick = { onSelectMapLayer(layer) },
                            )
                        }
                    }
                }
                Surface(
                    onClick = { layersExpanded = !layersExpanded },
                    modifier = Modifier
                        .size(48.dp)
                        .semantics {
                            contentDescription = tr("Map layers")
                            stateDescription = if (layersExpanded) tr("Expanded") else tr("Collapsed")
                        },
                    shape = RoundedCornerShape(corner),
                    color = if (layersExpanded) {
                        MaterialTheme.colorScheme.surfaceContainerHighest
                    } else {
                        MaterialTheme.colorScheme.surfaceContainerHigh
                    },
                    contentColor = MaterialTheme.colorScheme.onSurface,
                    shadowElevation = 4.dp,
                ) {
                    Box(contentAlignment = Alignment.Center) {
                        Icon(
                            if (layersExpanded) Icons.Filled.Close else Icons.Filled.Layers,
                            contentDescription = null,
                            modifier = Modifier.size(24.dp),
                        )
                    }
                }
            }
        }

        // Permanent compass (top-right): same rounded language as the layers
        // button; taps back to north.
        Surface(
            onClick = {
                mapLibreMap?.let { map ->
                    val north = CameraPosition.Builder(map.cameraPosition)
                        .bearing(0.0)
                        .build()
                    map.animateCamera(CameraUpdateFactory.newCameraPosition(north))
                }
            },
            modifier = Modifier
                .align(Alignment.TopEnd)
                .padding(8.dp)
                .size(48.dp)
                .semantics { contentDescription = tr("Reset north") },
            shape = RoundedCornerShape(16.dp),
            color = MaterialTheme.colorScheme.surfaceContainerHigh,
            contentColor = MaterialTheme.colorScheme.onSurface,
            shadowElevation = 4.dp,
        ) {
            Box(contentAlignment = Alignment.Center) {
                ComposeCanvas(modifier = Modifier.size(24.dp)) {
                    val radius = size.minDimension / 2f
                    val half = radius * 0.38f
                    rotate(degrees = -bearing) {
                        val south = ComposePath().apply {
                            moveTo(center.x, center.y + radius)
                            lineTo(center.x + half, center.y)
                            lineTo(center.x - half, center.y)
                            close()
                        }
                        drawPath(south, compassSouth)
                        val north = ComposePath().apply {
                            moveTo(center.x, center.y - radius)
                            lineTo(center.x + half, center.y)
                            lineTo(center.x - half, center.y)
                            close()
                        }
                        drawPath(north, Color(0xFFE01B24))
                        drawCircle(
                            color = compassCenter,
                            radius = radius * 0.12f,
                            center = center,
                        )
                    }
                }
            }
        }

        // Recenter (bottom-right): active place at the default zoom.
        val canRecenter = centerLat != null && centerLon != null
        Surface(
            onClick = {
                if (centerLat != null && centerLon != null) {
                    mapLibreMap?.let { map ->
                        val home = CameraPosition.Builder(map.cameraPosition)
                            .target(LatLng(centerLat, centerLon))
                            .zoom(7.0)
                            .build()
                        map.animateCamera(CameraUpdateFactory.newCameraPosition(home))
                    }
                }
            },
            enabled = canRecenter,
            modifier = Modifier
                .align(Alignment.BottomEnd)
                .padding(8.dp)
                .size(48.dp),
            shape = RoundedCornerShape(16.dp),
            color = MaterialTheme.colorScheme.surfaceContainerHigh,
            contentColor = if (canRecenter) {
                MaterialTheme.colorScheme.onSurface
            } else {
                MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.5f)
            },
            shadowElevation = 4.dp,
        ) {
            Box(contentAlignment = Alignment.Center) {
                Icon(
                    Icons.Filled.MyLocation,
                    contentDescription = tr("Center on location"),
                    modifier = Modifier.size(22.dp),
                )
            }
        }
    }

    val style = styleReady
    LaunchedEffect(mapLibreMap, style, centerLat, centerLon) {
        val map = mapLibreMap ?: return@LaunchedEffect
        val current = style ?: return@LaunchedEffect
        if (centerLat == null || centerLon == null) return@LaunchedEffect
        map.cameraPosition = CameraPosition.Builder()
            .target(LatLng(centerLat, centerLon))
            .zoom(7.0)
            .build()
        val json = userGeoJson(centerLat, centerLon)
        val source = current.getSourceAs<GeoJsonSource>(USER_SOURCE)
        if (source != null) {
            source.setGeoJson(json)
        } else {
            val userSource = GeoJsonSource(USER_SOURCE)
            userSource.setGeoJson(json)
            current.addSource(userSource)
            current.addLayer(
                CircleLayer(USER_LAYER, USER_SOURCE).apply {
                    setProperties(
                        PropertyFactory.circleRadius(7f),
                        PropertyFactory.circleColor(android.graphics.Color.parseColor("#3584E4")),
                        PropertyFactory.circleStrokeWidth(2.5f),
                        PropertyFactory.circleStrokeColor(android.graphics.Color.WHITE),
                    )
                },
            )
        }
    }
    var radarBounds by remember { mutableStateOf<List<Double>?>(null) }
    LaunchedEffect(style, frameIndex, showRain, dataVersion) {
        val current = style ?: return@LaunchedEffect
        // Hiding or a missing frame (outside radar coverage) must also hide the
        // previous city's overlay, not leave it on screen.
        val loaded = if (showRain && frameIndex >= 0) bitmapForFrame(frameIndex) else null
        if (loaded != null) {
            val bounds = listOf(loaded.north, loaded.east, loaded.south, loaded.west)
            @Suppress("UNCHECKED_CAST")
            var source = current.getSourceAs<ImageSource>(RADAR_SOURCE)
            if (source == null) {
                // All frames of one response share the same grid bbox, so the quad
                // is created once from the first decoded frame.
                val quad = LatLngQuad(
                    LatLng(loaded.north, loaded.west),
                    LatLng(loaded.north, loaded.east),
                    LatLng(loaded.south, loaded.east),
                    LatLng(loaded.south, loaded.west),
                )
                source = ImageSource(RADAR_SOURCE, quad, loaded.bitmap)
                current.addSource(source)
                val raster = RasterLayer(RADAR_LAYER, RADAR_SOURCE).apply {
                    setProperties(PropertyFactory.rasterOpacity(0.92f))
                }
                val belowId = current.layers.firstOrNull { it is SymbolLayer }?.id ?: WARNINGS_FILL
                if (current.getLayer(belowId) != null) {
                    current.addLayerBelow(raster, belowId)
                } else {
                    current.addLayer(raster)
                }
                radarBounds = bounds
            } else {
                if (radarBounds != bounds) {
                    source.setCoordinates(
                        LatLngQuad(
                            LatLng(loaded.north, loaded.west),
                            LatLng(loaded.north, loaded.east),
                            LatLng(loaded.south, loaded.east),
                            LatLng(loaded.south, loaded.west),
                        ),
                    )
                    radarBounds = bounds
                }
                source.setImage(loaded.bitmap)
            }
        }
        current.getLayer(RADAR_LAYER)?.setProperties(
            PropertyFactory.visibility(
                if (showRain && loaded != null) {
                    org.maplibre.android.style.layers.Property.VISIBLE
                } else {
                    org.maplibre.android.style.layers.Property.NONE
                },
            ),
        )
    }

    LaunchedEffect(style, satellite, showSatellite) {
        val current = style ?: return@LaunchedEffect
        val loaded = if (showSatellite) satellite else null
        if (loaded != null) {
            val quad = LatLngQuad(
                LatLng(loaded.north, loaded.west),
                LatLng(loaded.north, loaded.east),
                LatLng(loaded.south, loaded.east),
                LatLng(loaded.south, loaded.west),
            )
            @Suppress("UNCHECKED_CAST")
            var source = current.getSourceAs<ImageSource>(SATELLITE_SOURCE)
            if (source == null) {
                source = ImageSource(SATELLITE_SOURCE, quad, loaded.bitmap)
                current.addSource(source)
                val raster = RasterLayer(SATELLITE_LAYER, SATELLITE_SOURCE).apply {
                    setProperties(PropertyFactory.rasterOpacity(0.85f))
                }
                val belowId = when {
                    current.getLayer(RADAR_LAYER) != null -> RADAR_LAYER
                    else -> current.layers.firstOrNull { it is SymbolLayer }?.id ?: WARNINGS_FILL
                }
                if (current.getLayer(belowId) != null) {
                    current.addLayerBelow(raster, belowId)
                } else {
                    current.addLayer(raster)
                }
            } else {
                source.setCoordinates(quad)
                source.setImage(loaded.bitmap)
            }
        }
        current.getLayer(SATELLITE_LAYER)?.setProperties(
            PropertyFactory.visibility(
                if (loaded != null) {
                    org.maplibre.android.style.layers.Property.VISIBLE
                } else {
                    org.maplibre.android.style.layers.Property.NONE
                },
            ),
        )
    }

    LaunchedEffect(style, warningsGeoJson, showWarnings) {
        val current = style ?: return@LaunchedEffect
        @Suppress("UNCHECKED_CAST")
        val source = current.getSourceAs<GeoJsonSource>(WARNINGS_SOURCE)
        if (source != null && warningsGeoJson.isNotBlank()) {
            source.setGeoJson(warningsGeoJson)
        }
        val visibility = if (showWarnings) {
            org.maplibre.android.style.layers.Property.VISIBLE
        } else {
            org.maplibre.android.style.layers.Property.NONE
        }
        current.getLayer(WARNINGS_FILL)?.setProperties(PropertyFactory.visibility(visibility))
        current.getLayer(WARNINGS_LINE)?.setProperties(PropertyFactory.visibility(visibility))
    }

    LaunchedEffect(style, stormsPolygons, stormsPoints, stormsArrows, showStorms) {
        val current = style ?: return@LaunchedEffect
        @Suppress("UNCHECKED_CAST")
        val polys = current.getSourceAs<GeoJsonSource>(STORMS_SOURCE)
        if (polys != null && stormsPolygons.isNotBlank()) polys.setGeoJson(stormsPolygons)
        @Suppress("UNCHECKED_CAST")
        val points = current.getSourceAs<GeoJsonSource>(STORMS_POINTS_SOURCE)
        if (points != null && stormsPoints.isNotBlank()) points.setGeoJson(stormsPoints)
        @Suppress("UNCHECKED_CAST")
        val arrows = current.getSourceAs<GeoJsonSource>(STORMS_ARROWS_SOURCE)
        if (arrows != null && stormsArrows.isNotBlank()) arrows.setGeoJson(stormsArrows)
        val visibility = if (showStorms) {
            org.maplibre.android.style.layers.Property.VISIBLE
        } else {
            org.maplibre.android.style.layers.Property.NONE
        }
        current.getLayer(STORMS_FILL)?.setProperties(PropertyFactory.visibility(visibility))
        current.getLayer(STORMS_LINE)?.setProperties(PropertyFactory.visibility(visibility))
        current.getLayer(STORMS_SYMBOL)?.setProperties(PropertyFactory.visibility(visibility))
        current.getLayer(STORMS_ARROWS_LAYER)?.setProperties(PropertyFactory.visibility(visibility))
    }

    LaunchedEffect(style, stationsGeoJson, showStations) {
        val current = style ?: return@LaunchedEffect
        @Suppress("UNCHECKED_CAST")
        val source = current.getSourceAs<GeoJsonSource>(STATIONS_SOURCE)
        if (source != null) {
            source.setGeoJson(
                if (stationsGeoJson.isNotBlank()) stationsGeoJson
                else """{"type":"FeatureCollection","features":[]}""",
            )
        }
        val visibility = if (showStations) {
            org.maplibre.android.style.layers.Property.VISIBLE
        } else {
            org.maplibre.android.style.layers.Property.NONE
        }
        current.getLayer(STATIONS_SINGLE_LAYER)?.setProperties(PropertyFactory.visibility(visibility))
        current.getLayer(STATIONS_CLUSTER_LAYER)?.setProperties(PropertyFactory.visibility(visibility))
        current.getLayer(STATIONS_LABEL_LAYER)?.setProperties(PropertyFactory.visibility(visibility))
    }
}

private fun userGeoJson(lat: Double, lon: Double): String =
    """{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[$lon,$lat]},"properties":{}}]}"""

private fun setupLayers(style: Style, context: Context, centerLat: Double?, centerLon: Double?) {
    // First symbol layer (place labels) keeps radar below place names.
    // Radar ImageSource/Layer are added later (see RadarMap effect) below the first symbol layer.
    style.addSource(GeoJsonSource(WARNINGS_SOURCE))
    val fill = FillLayer(WARNINGS_FILL, WARNINGS_SOURCE).apply {
        setProperties(
            PropertyFactory.fillColor(Expression.get("color_hex")),
            PropertyFactory.fillOpacity(0.20f),
        )
    }
    style.addLayer(fill)
    val line = LineLayer(WARNINGS_LINE, WARNINGS_SOURCE).apply {
        setProperties(
            PropertyFactory.lineColor(Expression.get("color_hex")),
            PropertyFactory.lineOpacity(0.85f),
            PropertyFactory.lineWidth(1.5f),
        )
    }
    style.addLayer(line)

    style.addSource(GeoJsonSource(STORMS_SOURCE))
    style.addLayer(
        FillLayer(STORMS_FILL, STORMS_SOURCE).apply {
            setProperties(
                PropertyFactory.fillColor(android.graphics.Color.parseColor("#8B5CF6")),
                PropertyFactory.fillOpacity(0.35f),
            )
        },
    )
    style.addLayer(
        LineLayer(STORMS_LINE, STORMS_SOURCE).apply {
            setProperties(
                PropertyFactory.lineColor(android.graphics.Color.parseColor("#8B5CF6")),
                PropertyFactory.lineOpacity(0.9f),
                PropertyFactory.lineWidth(1.5f),
            )
        },
    )

    style.addSource(GeoJsonSource(STORMS_ARROWS_SOURCE))
    style.addLayer(
        LineLayer(STORMS_ARROWS_LAYER, STORMS_ARROWS_SOURCE).apply {
            setProperties(
                PropertyFactory.lineColor(android.graphics.Color.parseColor("#FFD63F")),
                PropertyFactory.lineOpacity(0.95f),
                PropertyFactory.lineWidth(2.4f),
                PropertyFactory.lineCap("round"),
                PropertyFactory.lineJoin("round"),
            )
        },
    )

    style.addSource(GeoJsonSource(STORMS_POINTS_SOURCE))
    style.addImage(STORM_ICON, stormIconBitmap())
    style.addLayer(
        SymbolLayer(STORMS_SYMBOL, STORMS_POINTS_SOURCE).apply {
            setProperties(
                PropertyFactory.iconImage(STORM_ICON),
                PropertyFactory.iconSize(0.8f),
                PropertyFactory.iconAllowOverlap(true),
            )
        },
    )

    style.addSource(
        GeoJsonSource(STATIONS_SOURCE).apply {
            setGeoJson("""{"type":"FeatureCollection","features":[]}""")
        },
    )
    style.addLayer(
        CircleLayer(STATIONS_SINGLE_LAYER, STATIONS_SOURCE).apply {
            setFilter(Expression.eq(Expression.get("count"), 1))
            setProperties(
                PropertyFactory.circleRadius(5.5f),
                PropertyFactory.circleColor(android.graphics.Color.parseColor("#1C73DB")),
                PropertyFactory.circleStrokeWidth(1.5f),
                PropertyFactory.circleStrokeColor(android.graphics.Color.WHITE),
            )
        },
    )
    style.addLayer(
        CircleLayer(STATIONS_CLUSTER_LAYER, STATIONS_SOURCE).apply {
            setFilter(Expression.gt(Expression.get("count"), 1))
            setProperties(
                PropertyFactory.circleRadius(10f),
                PropertyFactory.circleColor(android.graphics.Color.parseColor("#1C73DB")),
                PropertyFactory.circleStrokeWidth(1.5f),
                PropertyFactory.circleStrokeColor(android.graphics.Color.WHITE),
            )
        },
    )
    style.addLayer(
        SymbolLayer(STATIONS_LABEL_LAYER, STATIONS_SOURCE).apply {
            setFilter(Expression.gt(Expression.get("count"), 1))
            setProperties(
                PropertyFactory.textField(Expression.toString(Expression.get("count"))),
                PropertyFactory.textFont(arrayOf("Noto Sans Bold")),
                PropertyFactory.textSize(11f),
                PropertyFactory.textColor(android.graphics.Color.WHITE),
                PropertyFactory.textAllowOverlap(true),
                PropertyFactory.textIgnorePlacement(true),
            )
        },
    )

    if (centerLat != null && centerLon != null) {
        val userSource = GeoJsonSource(USER_SOURCE)
        userSource.setGeoJson(userGeoJson(centerLat, centerLon))
        style.addSource(userSource)
        style.addLayer(
            CircleLayer(USER_LAYER, USER_SOURCE).apply {
                setProperties(
                    PropertyFactory.circleRadius(7f),
                    PropertyFactory.circleColor(android.graphics.Color.parseColor("#3584E4")),
                    PropertyFactory.circleStrokeWidth(2.5f),
                    PropertyFactory.circleStrokeColor(android.graphics.Color.WHITE),
                )
            },
        )
    }
}

/** Earliest warning expiry in the core GeoJSON, used to rebuild the overlay locally without refetching. */
internal fun earliestWarningExpiryMillis(geoJson: String): Long? =
    Regex("\"expires\":\"([^\"]+)\"")
        .findAll(geoJson)
        .mapNotNull { match ->
            runCatching { OffsetDateTime.parse(match.groupValues[1]).toInstant().toEpochMilli() }.getOrNull()
        }
        .minOrNull()

@Composable
private fun MapLayerOption(
    selected: Boolean,
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    label: String,
    onClick: () -> Unit,
) {
    FilterChip(
        selected = selected,
        onClick = onClick,
        shape = CircleShape,
        colors = FilterChipDefaults.filterChipColors(
            containerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
            labelColor = MaterialTheme.colorScheme.onSurface,
            iconColor = MaterialTheme.colorScheme.onSurfaceVariant,
            selectedContainerColor = MaterialTheme.colorScheme.surfaceContainerHighest,
            selectedLabelColor = MaterialTheme.colorScheme.onSurface,
            selectedLeadingIconColor = MaterialTheme.colorScheme.onSurface,
            selectedTrailingIconColor = MaterialTheme.colorScheme.onSurface,
        ),
        label = {
            Text(
                text = label,
                style = MaterialTheme.typography.labelMedium,
                maxLines = 1,
            )
        },
        leadingIcon = {
            Icon(icon, contentDescription = null, modifier = Modifier.size(16.dp))
        },
        trailingIcon = if (selected) {
            {
                Icon(
                    Icons.Filled.Check,
                    contentDescription = null,
                    modifier = Modifier.size(14.dp),
                )
            }
        } else {
            null
        },
    )
}


private fun stationViewportFor(map: MapLibreMap, view: MapView): StationViewport? {
    val width = view.width
    val height = view.height
    if (width <= 0 || height <= 0) return null
    val projection = map.projection
    val points = listOf(
        PointF(0f, 0f),
        PointF(width.toFloat(), 0f),
        PointF(0f, height.toFloat()),
        PointF(width.toFloat(), height.toFloat()),
    )
    var north = -90.0
    var south = 90.0
    var east = -180.0
    var west = 180.0
    for (point in points) {
        val ll = projection.fromScreenLocation(point)
        if (!ll.latitude.isFinite() || !ll.longitude.isFinite()) return null
        north = maxOf(north, ll.latitude)
        south = minOf(south, ll.latitude)
        east = maxOf(east, ll.longitude)
        west = minOf(west, ll.longitude)
    }
    val pad = 0.05
    return StationViewport(
        north = (north + pad).coerceAtMost(90.0),
        south = (south - pad).coerceAtLeast(-90.0),
        west = (west - pad).coerceAtLeast(-180.0),
        east = (east + pad).coerceAtMost(180.0),
        zoom = map.cameraPosition.zoom.toDouble(),
    )
}

private fun jsonEscape(value: String): String = buildString {
    for (ch in value) {
        when (ch) {
            '\\' -> append("\\\\")
            '"' -> append("\\\"")
            '\n' -> append("\\n")
            '\r' -> append("\\r")
            '\t' -> append("\\t")
            else -> if (ch >= ' ') append(ch)
        }
    }
}

internal fun stationsFeatureCollection(clusters: List<FfiStationCluster>): String {
    val features = clusters.joinToString(",") { cluster ->
        val props = buildString {
            append("\"count\":").append(cluster.count)
            cluster.id?.let { append(",\"id\":\"").append(jsonEscape(it)).append("\"") }
            cluster.name?.let { append(",\"name\":\"").append(jsonEscape(it)).append("\"") }
            cluster.elevationM?.takeIf { it.isFinite() }?.let {
                append(",\"elevation\":").append(it)
            }
        }
        "{\"type\":\"Feature\",\"geometry\":{\"type\":\"Point\",\"coordinates\":[${cluster.lon},${cluster.lat}]},\"properties\":{$props}}"
    }
    return "{\"type\":\"FeatureCollection\",\"features\":[$features]}"
}

@Composable
private fun StationDetailRow(label: String, value: String) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 3.dp),
        verticalAlignment = Alignment.Top,
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.weight(1f),
        )
        Text(
            text = value,
            style = MaterialTheme.typography.bodySmall,
            modifier = Modifier.weight(1.4f),
        )
    }
}
