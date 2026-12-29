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
import androidx.compose.material.icons.filled.Air
import androidx.compose.material.icons.filled.Bolt
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Cloud
import androidx.compose.material.icons.filled.DeviceThermostat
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
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path as ComposePath
import androidx.compose.ui.graphics.drawscope.Stroke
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
import uniffi.regenschirm_ffi.FfiMapLayerInfo
import uniffi.regenschirm_ffi.FfiMapLayerKind
import uniffi.regenschirm_ffi.FfiMapLayerLegend
import uniffi.regenschirm_ffi.FfiMapLayerLegendStyle
import uniffi.regenschirm_ffi.FfiIceRisk
import uniffi.regenschirm_ffi.FfiRoadCluster
import uniffi.regenschirm_ffi.FfiRoadStationDetail
import uniffi.regenschirm_ffi.FfiStationCluster
import uniffi.regenschirm_ffi.FfiStationDetail
import uniffi.regenschirm_ffi.FfiStormMonitorEntry
import uniffi.regenschirm_ffi.FfiTimelineSlot
import uniffi.regenschirm_ffi.FfiWarningPopup
import uniffi.regenschirm_ffi.FfiWindGrid
import uniffi.regenschirm_ffi.FfiWindSpeedBand
import java.io.File
import java.io.IOException
import java.time.OffsetDateTime
import java.time.Instant
import java.util.LinkedHashMap
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.atan
import kotlin.math.cos
import kotlin.math.floor
import kotlin.math.hypot
import kotlin.math.ln
import kotlin.math.max
import kotlin.math.min
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlin.math.sin
import kotlin.math.sinh
import kotlin.math.tan
import kotlin.random.Random

private const val RADAR_SOURCE = "regenschirm-radar"
private const val RADAR_LAYER = "regenschirm-radar-layer"
private const val WARNINGS_SOURCE = "regenschirm-warnings"
private const val WARNINGS_FILL = "regenschirm-warnings-fill"
private const val SATELLITE_SOURCE = "regenschirm-satellite"
private const val SATELLITE_LAYER = "regenschirm-satellite-layer"
private const val PRECIP_SOURCE = "regenschirm-precip-type"
private const val PRECIP_LAYER = "regenschirm-precip-type-layer"
private const val WARNINGS_LINE = "regenschirm-warnings-line"
private const val WARNINGS_DASH_LAYER = "regenschirm-warnings-dash"
private const val STORMS_SOURCE = "regenschirm-storms"
private const val STORMS_POINTS_SOURCE = "regenschirm-storms-points"
private const val STORMS_ARROWS_SOURCE = "regenschirm-storms-arrows"
private const val STORMS_ARROWS_LAYER = "regenschirm-storms-arrows-line"
private const val STORMS_TRACKS_SOURCE = "regenschirm-storms-tracks"
private const val STORMS_TRACKS_LAYER = "regenschirm-storms-tracks-line"
private const val STORMS_FILL = "regenschirm-storms-fill"
private const val STORMS_LINE = "regenschirm-storms-line"
private const val STORMS_SYMBOL = "regenschirm-storms-symbol"
private const val STATIONS_SOURCE = "regenschirm-stations"
private const val STATIONS_SINGLE_LAYER = "regenschirm-stations-single"
private const val STATIONS_CLUSTER_LAYER = "regenschirm-stations-cluster"
private const val STATIONS_LABEL_LAYER = "regenschirm-stations-label"
private const val ROAD_SOURCE = "regenschirm-road"
private const val ROAD_CIRCLE_LAYER = "regenschirm-road-circle"
private const val ROAD_LABEL_LAYER = "regenschirm-road-label"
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
    hasRoadWeather: Boolean = false,
    hasPrecipType: Boolean = false,
    radarCoverage: String = "",
    hasWindFlow: Boolean = false,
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
    var playing by remember { mutableStateOf(autoplay) }
    var showRain by remember(hasRadar) { mutableStateOf(hasRadar) }
    var showStorms by remember(hasStorms) { mutableStateOf(hasStorms) }
    var showWarnings by remember(mapShowWarnings, hasWarnings) {
        mutableStateOf(mapShowWarnings && hasWarnings)
    }
    var showPrecipType by remember(hasPrecipType) { mutableStateOf(false) }
    var precipLegend by remember(hasPrecipType) { mutableStateOf<FfiMapLayerLegend?>(null) }
    var showWindFlow by remember(hasWindFlow) { mutableStateOf(false) }
    var windLegend by remember(hasWindFlow) { mutableStateOf<FfiMapLayerLegend?>(null) }
    var windBands by remember(hasWindFlow) { mutableStateOf<List<FfiWindSpeedBand>>(emptyList()) }
    var windGrid by remember(lat, lon) { mutableStateOf<FfiWindGrid?>(null) }
    var mapLayers by remember(lat, lon, hasSatellite) {
        mutableStateOf<List<FfiMapLayerInfo>>(emptyList())
    }
    var selectedLayer by remember(lat, lon) {
        mutableStateOf<FfiMapLayerInfo?>(null)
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
    LaunchedEffect(hasPrecipType, dataVersion) {
        if (hasPrecipType) {
            precipLegend = withContext(Dispatchers.IO) { viewModel.precipTypeLegend() }
        }
    }
    LaunchedEffect(hasWindFlow, dataVersion) {
        if (hasWindFlow) {
            val (legend, bands) = withContext(Dispatchers.IO) {
                viewModel.windParticlesLegend() to viewModel.windParticlesBands()
            }
            windLegend = legend
            windBands = bands
        }
    }

    // Keep radar slots synchronously available while only the model suffix is
    // fetched. Clearing the whole timeline on layer selection made the slider
    // disappear and reset the selected timestamp to radar "now".
    var modelSlots by remember(lat, lon) { mutableStateOf<List<FfiTimelineSlot>>(emptyList()) }
    var modelTimelineLayerId by remember(lat, lon) { mutableStateOf<String?>(null) }
    var timelineLoading by remember(lat, lon) { mutableStateOf(false) }
    var timelineGen by remember(lat, lon) { mutableIntStateOf(0) }
    var selectedTimestamp by remember(lat, lon) { mutableStateOf<String?>(null) }
    var selectedWasModel by remember(lat, lon) { mutableStateOf(false) }
    var pendingModelJump by remember(lat, lon) { mutableStateOf<String?>(null) }

    LaunchedEffect(radarFrames, selectedLayer?.id, lat, lon) {
        val layer = selectedLayer
        val gen = timelineGen + 1
        timelineGen = gen
        if (layer != null && layer.supportsTime) {
            if (modelTimelineLayerId != layer.id) {
                modelSlots = emptyList()
                modelTimelineLayerId = null
            }
            timelineLoading = true
            val loaded = withContext(Dispatchers.IO) {
                viewModel.mapLayerTimeline(layer.id, radarFrames).filter { it.isModel }
            }
            if (gen == timelineGen) {
                modelSlots = loaded
                modelTimelineLayerId = layer.id
                timelineLoading = false
            }
        } else {
            modelSlots = emptyList()
            modelTimelineLayerId = null
            timelineLoading = false
        }
    }

    val modelSlotsForLayer = if (
        selectedLayer?.supportsTime == true && modelTimelineLayerId == selectedLayer?.id
    ) modelSlots else emptyList()
    val slots = remember(radarFrames, modelSlotsForLayer) {
        mergeTimelineSlots(radarFrames, modelSlotsForLayer)
    }
    val frameCount = slots.size
    val modelReady = selectedLayer?.supportsTime == true &&
        modelTimelineLayerId == selectedLayer?.id &&
        !timelineLoading &&
        slots.any { it.isModel }
    val jumpPending = pendingModelJump != null &&
        pendingModelJump == selectedLayer?.id &&
        modelReady
    val currentIndex = resolveTimelineIndex(
        slots = slots,
        selectedTimestamp = selectedTimestamp,
        jumpToFirstModel = jumpPending,
        preferModel = selectedWasModel,
    )
    val currentSlot = slots.getOrNull(currentIndex)
    val currentIsModel = currentSlot?.isModel == true

    LaunchedEffect(slots, selectedLayer?.id, modelReady) {
        if (slots.isEmpty()) {
            selectedTimestamp = null
            selectedWasModel = false
            return@LaunchedEffect
        }
        if (jumpPending) {
            val idx = resolveTimelineIndex(slots, null, true, true)
            selectedTimestamp = slots[idx].timestamp
            selectedWasModel = slots[idx].isModel
            pendingModelJump = null
            return@LaunchedEffect
        }
        if (
            pendingModelJump == selectedLayer?.id &&
            modelTimelineLayerId == selectedLayer?.id &&
            !timelineLoading
        ) {
            // The provider returned no future slots for this layer.
            pendingModelJump = null
        }
        val idx = resolveTimelineIndex(
            slots = slots,
            selectedTimestamp = selectedTimestamp,
            jumpToFirstModel = false,
            preferModel = selectedWasModel,
        )
        val chosen = slots[idx]
        if (
            selectedTimestamp == null ||
            parseTimelineInstant(chosen.timestamp) != parseTimelineInstant(selectedTimestamp!!)
        ) {
            selectedTimestamp = chosen.timestamp
            selectedWasModel = chosen.isModel
        }
    }

    val radarFrameIndex = if (currentSlot != null && !currentIsModel) {
        val target = parseTimelineInstant(currentSlot.timestamp)
        radarFrames.indexOfFirst { frame ->
            val instant = parseTimelineInstant(frame)
            if (target != null && instant != null) instant == target else frame == currentSlot.timestamp
        }.takeIf { it >= 0 } ?: currentIndex.coerceAtLeast(0)
    } else -1
    val overlayCache = remember(lat, lon) { BoundedLruCache<String, RadarFrameImage>(24) }
    var mapOverlay by remember(lat, lon) { mutableStateOf<RadarFrameImage?>(null) }
    var mapOverlayKey by remember(lat, lon) { mutableStateOf<String?>(null) }
    var mapOverlayLayerId by remember(lat, lon) { mutableStateOf<String?>(null) }
    var overlayLoading by remember(lat, lon) { mutableStateOf(false) }
    var overlayGen by remember(lat, lon) { mutableIntStateOf(0) }
    val needMapLayer = selectedLayer != null &&
        (selectedLayer?.supportsTime != true || currentIsModel)
    val overlayTime = if (selectedLayer?.supportsTime == true) currentSlot?.timestamp else null
    val overlayKey = selectedLayer?.let { "${it.id}|${overlayTime.orEmpty()}" }
    val latestSlots by rememberUpdatedState(slots)
    val latestCurrentSlot by rememberUpdatedState(currentSlot)

    // Precipitation-type overlay: HymecNG only covers past/current radar slots;
    // future nowcast/model slots keep the normal radar palette and show a note.
    val precipCache = remember(lat, lon, radarCoverage) { BoundedLruCache<String, RadarFrameImage>(16) }
    var precipOverlay by remember(lat, lon, radarCoverage) { mutableStateOf<RadarFrameImage?>(null) }
    var precipOverlayKey by remember(lat, lon, radarCoverage) { mutableStateOf<String?>(null) }
    var precipOverlayFallback by remember(lat, lon, radarCoverage) { mutableStateOf(false) }
    var precipLoadingSlot by remember(lat, lon, radarCoverage) { mutableStateOf<String?>(null) }
    val precipSlotTime = currentSlot?.timestamp
    val latestPrecipSlotTime by rememberUpdatedState(precipSlotTime)
    val latestDataVersion by rememberUpdatedState(dataVersion)
    val precipSlotEligible = currentSlot != null && !currentIsModel &&
        isPrecipTypeSlotCurrent(precipSlotTime)
    val precipTypeWanted = showPrecipType && hasPrecipType && precipSlotEligible
    val latestPrecipTypeWanted by rememberUpdatedState(precipTypeWanted)
    // Keep the previous frame visible while the next timestamp renders,
    // otherwise every step flashes back to the normal radar palette.
    val precipOverlayShown = precipTypeWanted && precipOverlay != null
    val precipTypeFallback = showPrecipType && hasPrecipType &&
        currentSlot != null && !precipSlotEligible

    var showStations by remember(hasStations) { mutableStateOf(false) }
    var stationViewport by remember(lat, lon) { mutableStateOf<StationViewport?>(null) }
    var stationsGeoJson by remember(lat, lon) { mutableStateOf("") }
    var stationsAttribution by remember(lat, lon) { mutableStateOf("") }
    var selectedStation by remember { mutableStateOf<FfiStationCluster?>(null) }
    var stationDetail by remember { mutableStateOf<FfiStationDetail?>(null) }
    var stationDetailLoading by remember { mutableStateOf(false) }
    var showRoadWeather by remember(hasRoadWeather) { mutableStateOf(false) }
    var roadViewport by remember(lat, lon) { mutableStateOf<StationViewport?>(null) }
    var roadAvailable by remember(lat, lon) { mutableStateOf(hasRoadWeather) }
    val roadWeatherAvailable = hasRoadWeather && roadAvailable
    var roadGeoJson by remember(lat, lon) { mutableStateOf("") }
    var roadAttribution by remember(lat, lon) { mutableStateOf("") }
    var selectedRoadId by remember { mutableStateOf<String?>(null) }
    var roadDetail by remember { mutableStateOf<FfiRoadStationDetail?>(null) }
    var roadDetailLoading by remember { mutableStateOf(false) }
    // Not keyed on visibility: wait here instead, so scrolling away does not
    // cancel a blocking FFI download and start a duplicate on return.
    LaunchedEffect(overlayKey, needMapLayer, lat, lon) {
        val layer = selectedLayer
        if (layer == null) {
            overlayGen = overlayGen + 1
            mapOverlay = null
            mapOverlayKey = null
            mapOverlayLayerId = null
            overlayLoading = false
            return@LaunchedEffect
        }
        if (mapOverlayLayerId != layer.id) {
            mapOverlay = null
            mapOverlayKey = null
            mapOverlayLayerId = layer.id
        }
        if (!needMapLayer || overlayKey == null) {
            overlayGen = overlayGen + 1
            overlayLoading = false
            return@LaunchedEffect
        }
        if (mapOverlayKey == overlayKey && mapOverlay != null) {
            overlayLoading = false
            return@LaunchedEffect
        }
        val cached = overlayCache.get(overlayKey)
        if (cached != null) {
            overlayGen = overlayGen + 1
            mapOverlay = cached
            mapOverlayKey = overlayKey
            overlayLoading = false
            return@LaunchedEffect
        }
        val gen = overlayGen + 1
        overlayGen = gen
        overlayLoading = true
        snapshotFlow { mapVisibility.visible }.first { it }
        suspend fun loadImage(timeIso: String?): RadarFrameImage? =
            withContext(Dispatchers.IO) {
                val loaded = viewModel.loadMapLayerAt(layer.id, timeIso) ?: return@withContext null
                val bitmap = decodeSatelliteBitmap(loaded.png) ?: return@withContext null
                RadarFrameImage(bitmap, loaded.north, loaded.east, loaded.south, loaded.west)
            }
        val image = loadImage(overlayTime)
        if (gen != overlayGen) return@LaunchedEffect
        if (image == null) {
            // Never leave a stale frame under a new timestamp or stall playback.
            mapOverlay = null
            mapOverlayKey = overlayKey
            overlayLoading = false
            return@LaunchedEffect
        }
        overlayCache.put(overlayKey, image)
        mapOverlay = image
        mapOverlayKey = overlayKey
        overlayLoading = false
        if (layer.supportsTime && latestCurrentSlot?.isModel == true) {
            val current = latestCurrentSlot
            val target = current?.let { parseTimelineInstant(it.timestamp) }
            val currentIdx = latestSlots.indexOfFirst { slot ->
                val instant = parseTimelineInstant(slot.timestamp)
                if (target != null && instant != null) instant == target else slot.timestamp == current?.timestamp
            }
            val next = if (currentIdx >= 0) {
                latestSlots.drop(currentIdx + 1).firstOrNull { it.isModel }
            } else null
            if (next != null) {
                val nextKey = "${layer.id}|${next.timestamp}"
                if (overlayCache.get(nextKey) == null) {
                    val prefetched = loadImage(next.timestamp)
                    if (prefetched != null && gen == overlayGen) overlayCache.put(nextKey, prefetched)
                }
            }
        }
    }
    LaunchedEffect(precipTypeWanted, hasPrecipType, lat, lon, radarCoverage) {
        if (!precipTypeWanted) {
            precipLoadingSlot = null
            precipOverlay = null
            precipOverlayKey = null
            precipOverlayFallback = false
            return@LaunchedEffect
        }
        snapshotFlow { latestPrecipSlotTime to latestDataVersion }.collect { slot ->
            val slotTime = slot.first
            if (slotTime == null) return@collect
            if (precipOverlayKey == slotTime && precipOverlay != null && !precipOverlayFallback) {
                return@collect
            }
            val cached = precipCache.get(slotTime)
            if (cached != null) {
                precipOverlay = cached
                precipOverlayKey = slotTime
                precipOverlayFallback = false
                return@collect
            }
            snapshotFlow { mapVisibility.visible }.first { it }
            if (slotTime != latestPrecipSlotTime) return@collect
            precipLoadingSlot = slotTime
            val loaded = try {
                withContext(Dispatchers.IO) {
                    val frame = viewModel.renderPrecipTypeFrame(slotTime, 512)
                        ?: return@withContext null
                    val overlay = frame.image
                    val bitmap = rgbaToBitmap(
                        overlay.rgba,
                        overlay.width.toInt(),
                        overlay.height.toInt(),
                    ) ?: return@withContext null
                    RadarFrameImage(
                        bitmap = bitmap,
                        north = overlay.north, east = overlay.east,
                        south = overlay.south, west = overlay.west,
                    ) to frame.fallback
                }
            } finally {
                if (precipLoadingSlot == slotTime) precipLoadingSlot = null
            }
            if (loaded != null) {
                val (image, fallback) = loaded
                if (!fallback) precipCache.put(slotTime, image)
                if (slotTime == latestPrecipSlotTime) {
                    precipOverlay = image
                    precipOverlayKey = slotTime
                    precipOverlayFallback = fallback
                }
            } else if (slotTime == latestPrecipSlotTime) {
                precipOverlay = null
                precipOverlayKey = null
                precipOverlayFallback = false
            }
        }
    }
    val windHour = currentSlot?.timestamp?.let { parseTimelineInstant(it)?.epochSecond?.div(3600) }
    val windTimeIso = currentSlot?.timestamp
    val latestWindHour = rememberUpdatedState(windHour)
    val latestWindTimeIso = rememberUpdatedState(windTimeIso)
    LaunchedEffect(showWindFlow, hasWindFlow, lat, lon) {
        if (!showWindFlow || !hasWindFlow) return@LaunchedEffect
        snapshotFlow { mapVisibility.visible }.first { it }
        var doneKey: Pair<Long?, Int>? = null
        while (true) {
            val requestKey = latestWindHour.value to latestDataVersion
            if (requestKey == doneKey) {
                snapshotFlow { latestWindHour.value to latestDataVersion }
                    .first { it != doneKey }
                continue
            }
            val loaded = withContext(Dispatchers.IO) {
                viewModel.fetchWindGrid(latestWindTimeIso.value)
            }
            doneKey = requestKey
            // Keep the previous grid visible while the next one loads; drop it
            // on failure so the map never shows another slot's wind.
            windGrid = loaded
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
    LaunchedEffect(showRoadWeather, roadWeatherAvailable, roadViewport) {
        val vp = roadViewport
        if (!showRoadWeather || !roadWeatherAvailable || vp == null) {
            roadGeoJson = ""
            roadAttribution = ""
            return@LaunchedEffect
        }
        delay(250)
        val clusters = withContext(Dispatchers.IO) {
            viewModel.fetchRoadClusters(vp.north, vp.south, vp.west, vp.east, vp.zoom)
        }
        if (clusters != null) {
            roadGeoJson = roadClustersFeatureCollection(clusters.clusters)
            roadAttribution = clusters.attribution
        }
    }
    LaunchedEffect(selectedRoadId) {
        val id = selectedRoadId
        if (id == null) {
            roadDetail = null
            roadDetailLoading = false
            return@LaunchedEffect
        }
        roadDetailLoading = true
        roadDetail = null
        roadDetail = withContext(Dispatchers.IO) {
            viewModel.fetchRoadStationDetail(id)
        }
        roadDetailLoading = false
    }
    var popup by remember { mutableStateOf<FfiWarningPopup?>(null) }
    var warningsGeoJson by remember { mutableStateOf("") }
    var stormsPolygons by remember { mutableStateOf("") }
    var stormsPoints by remember { mutableStateOf("") }
    var stormsArrows by remember { mutableStateOf("") }
    var stormsTracks by remember { mutableStateOf("") }
    var hasStormAreas by remember { mutableStateOf(false) }
    var stormEntries by remember(lat, lon) { mutableStateOf<List<FfiStormMonitorEntry>>(emptyList()) }
    var stormMonitorOpen by remember { mutableStateOf(false) }
    var stormFocus by remember { mutableStateOf<Pair<Double, Double>?>(null) }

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

    LaunchedEffect(autoplay, hasStorms, hasRadar, hasSatellite, hasPrecipType, hasWindFlow) {
        if (autoplay) playing = true
        if (!hasStorms) showStorms = false
        if (!hasRadar) showRain = false
        if (!hasSatellite) {
            selectedLayer = null
            pendingModelJump = null
        }
        if (!hasStations) showStations = false
        if (!hasRoadWeather) showRoadWeather = false
        if (!hasPrecipType) showPrecipType = false
        if (!hasWindFlow) {
            showWindFlow = false
            windGrid = null
        }
    }
    LaunchedEffect(roadWeatherAvailable) {
        if (!roadWeatherAvailable) showRoadWeather = false
    }

    // Advance by timestamp so radar refreshes and model timeline loads preserve
    // the current slot. Model frames wait for their image and play more calmly;
    // offscreen cards pause playback until they scroll back into view.
    LaunchedEffect(playing, currentIndex, slots, mapVisible, selectedLayer?.id) {
        while (playing && mapVisible && slots.size > 1) {
            val slot = slots.getOrNull(currentIndex)
            val model = slot?.isModel == true
            delay(if (model) 700 else 400)
            if (model && (overlayLoading || mapOverlayKey != overlayKey)) continue
            if (
                latestPrecipTypeWanted &&
                precipLoadingSlot != null &&
                precipOverlayKey != slot?.timestamp
            ) continue
            if (currentIndex !in slots.indices) continue
            val next = (currentIndex + 1) % slots.size
            selectedTimestamp = slots[next].timestamp
            selectedWasModel = slots[next].isModel
            pendingModelJump = null
        }
    }

    LaunchedEffect(autoplay) {
        playing = autoplay
    }

    // The time pill doubles as "jump to now and stop playback".
    val jumpToNow = {
        playing = false
        pendingModelJump = null
        if (slots.isNotEmpty()) {
            val idx = nowFrameIndex(slots.map { it.timestamp }).coerceIn(0, slots.lastIndex)
            selectedTimestamp = slots[idx].timestamp
            selectedWasModel = slots[idx].isModel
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
            stormsTracks = ""
            hasStormAreas = false
            stormEntries = emptyList()
            stormMonitorOpen = false
            return@LaunchedEffect
        }
        val stormIndex = if (radarFrameIndex >= 0) radarFrameIndex
            else if (radarFrames.isNotEmpty()) nowFrameIndex(radarFrames) else 0
        val geo = withContext(Dispatchers.IO) { viewModel.stormsGeojson(stormIndex) }
        stormsPolygons = geo.polygons
        stormsPoints = geo.points
        stormsArrows = geo.arrows
        stormsTracks = geo.tracks
        hasStormAreas = geo.hasAreas
    }
    LaunchedEffect(dataVersion, hasStorms, showStorms, lat, lon) {
        stormEntries = if (hasStorms && showStorms) {
            withContext(Dispatchers.IO) { viewModel.stormMonitor() }
        } else {
            emptyList()
        }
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
                        showRain = showRain && !precipOverlayShown,
                        showStorms = showStorms,
                        showWarnings = showWarnings,
                        hasRadar = hasRadar,
                        hasStorms = hasStorms,
                        hasWarnings = hasWarnings,
                        hasPrecipType = hasPrecipType,
                        showPrecipType = showPrecipType,
                        precipTypeOverlay = if (precipOverlayShown) precipOverlay else null,
                        onTogglePrecipType = { showPrecipType = !showPrecipType },
                        hasWindFlow = hasWindFlow,
                        showWindFlow = showWindFlow && hasWindFlow,
                        windGrid = windGrid,
                        windBands = windBands,
                        onToggleWindFlow = { showWindFlow = !showWindFlow },
                        mapVisible = mapVisible,
                        mapLayerOptions = mapLayers,
                        selectedLayerId = selectedLayer?.id,
                        showSatellite = needMapLayer && mapOverlay != null,
                        satellite = mapOverlay,
                        hasStations = hasStations,
                        showStations = showStations,
                        stationsGeoJson = stationsGeoJson,
                        hasRoadWeather = roadWeatherAvailable,
                        showRoadWeather = showRoadWeather,
                        roadGeoJson = roadGeoJson,
                        onToggleRain = { showRain = !showRain },
                        onToggleStorms = { showStorms = !showStorms },
                        onToggleWarnings = {
                            showWarnings = !showWarnings
                            viewModel.setMapShowWarnings(showWarnings)
                        },
                        onSelectMapLayer = { layer ->
                            val deselect = selectedLayer?.id == layer.id
                            playing = false
                            if (deselect) {
                                selectedLayer = null
                                pendingModelJump = null
                                selectedWasModel = false
                            } else {
                                selectedLayer = layer
                                if (layer.supportsTime) {
                                    pendingModelJump = layer.id
                                    selectedWasModel = true
                                } else {
                                    pendingModelJump = null
                                    selectedWasModel = false
                                }
                            }
                        },
                        onToggleStations = { showStations = !showStations },
                        onStationsViewport = { stationViewport = it },
                        onStationTap = { selectedStation = it },
                        onToggleRoadWeather = { showRoadWeather = !showRoadWeather },
                        onRoadViewport = { roadViewport = it },
                        onRoadAvailability = { vp ->
                            roadAvailable = viewModel.roadWeatherAvailable(
                                vp.north, vp.south, vp.west, vp.east,
                            )
                        },
                        onRoadTap = { id -> selectedRoadId = id },
                        warningsGeoJson = warningsGeoJson,
                        stormsPolygons = stormsPolygons,
                        stormsPoints = stormsPoints,
                        stormsArrows = stormsArrows,
                        stormsTracks = stormsTracks,
                        stormFocus = stormFocus,
                        onStormFocusHandled = { stormFocus = null },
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
                            value = currentIndex.toFloat(),
                            onValueChange = { value ->
                                val idx = value.roundToInt().coerceIn(0, frameCount - 1)
                                selectedTimestamp = slots[idx].timestamp
                                selectedWasModel = slots[idx].isModel
                                pendingModelJump = null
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
                            if (radarLoading || timelineLoading) {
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
                if (selectedLayer?.supportsTime == true && slots.isNotEmpty()) {
                    val firstModel = slots.indexOfFirst { it.isModel }
                    val onSurface = MaterialTheme.colorScheme.onSurfaceVariant
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(start = 52.dp, end = 4.dp, top = 2.dp),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(
                            text = tr("Radar"),
                            style = MaterialTheme.typography.labelSmall,
                            color = onSurface,
                        )
                        Surface(
                            shape = RoundedCornerShape(4.dp),
                            color = MaterialTheme.colorScheme.surfaceContainerHighest,
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp),
                            ) {
                                if (timelineLoading) {
                                    CircularProgressIndicator(
                                        modifier = Modifier.size(10.dp),
                                        strokeWidth = 1.5.dp,
                                    )
                                    Spacer(modifier = Modifier.width(4.dp))
                                }
                                Text(
                                    text = if (currentIsModel) tr("Model forecast") else tr("Now"),
                                    style = MaterialTheme.typography.labelSmall,
                                    color = MaterialTheme.colorScheme.onSurface,
                                )
                            }
                        }
                        Text(
                            text = tr("Forecast"),
                            style = MaterialTheme.typography.labelSmall,
                            color = onSurface,
                        )
                    }
                    val radarColor = MaterialTheme.colorScheme.primary.copy(alpha = 0.55f)
                    val modelColor = MaterialTheme.colorScheme.tertiary.copy(alpha = 0.8f)
                    ComposeCanvas(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(start = 52.dp, end = 4.dp, top = 4.dp)
                            .height(4.dp),
                    ) {
                        if (firstModel > 0) {
                            val split = size.width * firstModel / slots.size
                            drawRect(
                                color = radarColor,
                                size = androidx.compose.ui.geometry.Size(split, size.height),
                            )
                            drawRect(
                                color = modelColor,
                                topLeft = androidx.compose.ui.geometry.Offset(split, 0f),
                                size = androidx.compose.ui.geometry.Size(size.width - split, size.height),
                            )
                            drawRect(
                                color = onSurface.copy(alpha = 0.7f),
                                topLeft = androidx.compose.ui.geometry.Offset(split - 1f, 0f),
                                size = androidx.compose.ui.geometry.Size(2f, size.height),
                            )
                        } else {
                            drawRect(color = if (firstModel == 0) modelColor else radarColor)
                        }
                    }
                }
            }

            val activeLayer = selectedLayer
            if (needMapLayer && activeLayer != null) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.padding(top = 4.dp),
                ) {
                    Text(
                        text = "${activeLayer.title} · ${activeLayer.attribution}",
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    if (overlayLoading) {
                        Spacer(modifier = Modifier.width(6.dp))
                        CircularProgressIndicator(
                            modifier = Modifier.size(12.dp),
                            strokeWidth = 1.5.dp,
                        )
                    }
                }
            }
            if (showStations && stationsAttribution.isNotBlank()) {
                Text(
                    text = "${tr("Stations")} · $stationsAttribution",
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(top = 4.dp),
                )
            }
            if (activeLayer != null && (currentIsModel || !activeLayer.supportsTime)) {
                ModelLayerLegend(activeLayer.legend, tr = tr)
            }
            if (showStorms && stormEntries.isNotEmpty()) {
                AssistChip(
                    onClick = { stormMonitorOpen = true },
                    label = { Text("${tr("Storm monitor")} (${stormEntries.size})") },
                    modifier = Modifier.padding(top = 4.dp),
                )
            }
            if (precipOverlayShown) {
                precipLegend?.let { legend ->
                    ModelLayerLegend(legend, tr = tr)
                    Text(
                        text = "DWD HymecNG",
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(top = 2.dp),
                    )
                }
            }
            if (precipTypeFallback) {
                Text(
                    text = tr("Precipitation type is available for past & current radar only"),
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(top = 4.dp),
                )
            }
            if (showWindFlow && hasWindFlow) {
                windLegend?.let { legend ->
                    ModelLayerLegend(legend, tr = tr)
                    windGrid?.attribution?.takeIf { it.isNotBlank() }?.let { attribution ->
                        Text(
                            text = attribution,
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            modifier = Modifier.padding(top = 2.dp),
                        )
                    }
                }
            }
            RadarLegend(
                showRadar = hasRadar && !currentIsModel && !precipOverlayShown,
                showStorms = showStorms && hasStorms,
                showAreas = hasStormAreas,
                showWarnings = showWarnings && hasWarnings,
                decimalComma = decimalComma,
                quotaNote = quotaNote,
                tr = tr,
            )
            if (showRoadWeather && roadWeatherAvailable) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.padding(top = 4.dp),
                ) {
                    RoadLegendDot(Color(0xFF2E7D32), tr("Normal"))
                    RoadLegendDot(Color(0xFFF59E0B), tr("Caution"))
                    RoadLegendDot(Color(0xFFE01B24), tr("Ice risk"))
                }
                Text(
                    text = "${tr("Road weather")} · ${roadAttribution.ifBlank { "DWD SWSMOS" }}",
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(top = 2.dp),
                )
            }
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

    selectedRoadId?.let { id ->
        ModalBottomSheet(onDismissRequest = { selectedRoadId = null }) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState())
                    .padding(20.dp),
            ) {
                if (roadDetailLoading) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
                        Spacer(modifier = Modifier.width(8.dp))
                        Text(tr("Loading…"), style = MaterialTheme.typography.bodyMedium)
                    }
                } else {
                    val detail = roadDetail
                    if (detail == null) {
                        Text(
                            text = tr("Could not load the forecast"),
                            style = MaterialTheme.typography.bodyMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    } else {
                        Text(text = detail.name, style = MaterialTheme.typography.titleLarge)
                        val meta = listOfNotNull(
                            detail.roadTypeLabel,
                            detail.surfaceLabel,
                            detail.elevationM?.let { h ->
                                viewModel.trFmt(
                                    "Elevation {h} m",
                                    "h" to "%.0f".format(java.util.Locale.ROOT, h),
                                )
                            },
                        )
                        if (meta.isNotEmpty()) {
                            Text(
                                text = meta.joinToString(" · "),
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        Spacer(modifier = Modifier.height(8.dp))
                        StationDetailRow(tr("Current condition"), detail.currentCondition)
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Box(
                                modifier = Modifier
                                    .size(10.dp)
                                    .clip(CircleShape)
                                    .background(iceRiskColor(detail.currentRisk)),
                            )
                            Spacer(modifier = Modifier.width(6.dp))
                            Text(
                                text = iceRiskLabel(detail.currentRisk, tr),
                                style = MaterialTheme.typography.bodyMedium,
                            )
                        }
                        if (detail.hours.isNotEmpty()) {
                            Spacer(modifier = Modifier.height(10.dp))
                            Text(tr("Next 24 hours"), style = MaterialTheme.typography.titleSmall)
                            detail.hours.take(24).forEach { hour ->
                                Column(modifier = Modifier.padding(vertical = 3.dp)) {
                                    Row(verticalAlignment = Alignment.CenterVertically) {
                                        Box(
                                            modifier = Modifier
                                                .size(8.dp)
                                                .clip(CircleShape)
                                                .background(iceRiskColor(hour.risk)),
                                        )
                                        Spacer(modifier = Modifier.width(6.dp))
                                        Text(
                                            text = hour.timeText,
                                            style = MaterialTheme.typography.bodyMedium,
                                            modifier = Modifier.weight(1f),
                                        )
                                        Text(
                                            text = hour.conditionLabel,
                                            style = MaterialTheme.typography.bodySmall,
                                        )
                                    }
                                    val measures = listOfNotNull(
                                        hour.roadTempText?.let { "${tr("Road temperature")} $it" },
                                        hour.airTempText?.let { "${tr("Temperature")} $it" },
                                        hour.dewPointText?.let { "${tr("Dew point")} $it" },
                                        hour.precipText.takeIf { it.isNotBlank() },
                                    )
                                    if (measures.isNotEmpty()) {
                                        Text(
                                            text = measures.joinToString(" · "),
                                            style = MaterialTheme.typography.labelSmall,
                                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                                        )
                                    }
                                }
                            }
                        }
                        if (detail.attribution.isNotBlank()) {
                            Spacer(modifier = Modifier.height(8.dp))
                            Text(
                                text = detail.attribution,
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                }
            }
        }
    }

    if (stormMonitorOpen) {
        StormMonitorSheet(
            entries = stormEntries,
            tr = tr,
            onDismiss = { stormMonitorOpen = false },
            onSelect = { entry ->
                stormFocus = entry.lat to entry.lon
                stormMonitorOpen = false
            },
        )
    }

    popup?.let { warning ->
        ModalBottomSheet(onDismissRequest = { popup = null }) {
            Column(modifier = Modifier.padding(20.dp)) {
                warning.scopeLabel?.takeIf { it.isNotBlank() }?.let { scope ->
                    Surface(
                        shape = RoundedCornerShape(50),
                        color = MaterialTheme.colorScheme.secondaryContainer,
                        contentColor = MaterialTheme.colorScheme.onSecondaryContainer,
                    ) {
                        Text(
                            text = scope,
                            style = MaterialTheme.typography.labelSmall,
                            modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp),
                        )
                    }
                    Spacer(modifier = Modifier.height(6.dp))
                }
                Text(text = warning.event, style = MaterialTheme.typography.titleLarge)
                Spacer(modifier = Modifier.height(4.dp))
                Text(
                    text = warning.headline,
                    style = MaterialTheme.typography.titleMedium,
                    color = hexColor(warning.colorHex) ?: MaterialTheme.colorScheme.primary,
                )
                warning.areaDesc?.takeIf { it.isNotBlank() }?.let { areaDesc ->
                    Spacer(modifier = Modifier.height(6.dp))
                    Text(
                        text = areaDesc,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                if (warning.validity.isNotBlank()) {
                    Spacer(modifier = Modifier.height(8.dp))
                    Text(
                        text = warning.validity,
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

private fun mapLayerIcon(kind: FfiMapLayerKind) = when (kind) {
    FfiMapLayerKind.TEMPERATURE -> Icons.Filled.DeviceThermostat
    FfiMapLayerKind.WIND -> Icons.Filled.Air
    FfiMapLayerKind.PRECIPITATION -> Icons.Filled.WaterDrop
    else -> Icons.Filled.Cloud
}

@OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)
@Composable
private fun ModelLayerLegend(
    legend: FfiMapLayerLegend,
    tr: (String) -> String,
) {
    Spacer(modifier = Modifier.height(10.dp))
    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(text = legend.period, style = MaterialTheme.typography.labelLarge)
        if (legend.unit.isNotBlank()) {
            Text(
                text = legend.unit,
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
    Spacer(modifier = Modifier.height(4.dp))
    when (legend.style) {
        FfiMapLayerLegendStyle.COLOR_SCALE,
        FfiMapLayerLegendStyle.WIND_ARROWS,
        -> {
            if (legend.stops.isNotEmpty()) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(10.dp)
                        .clip(RoundedCornerShape(2.dp)),
                ) {
                    legend.stops.forEach { stop ->
                        val color = runCatching {
                            Color(android.graphics.Color.parseColor(stop.colorHex))
                        }.getOrElse { Color.Gray }
                        Box(
                            modifier = Modifier
                                .weight(1f)
                                .fillMaxSize()
                                .background(color),
                        )
                    }
                }
                val labels = legend.stops.map { it.label }.filter { it.isNotBlank() }
                if (labels.isNotEmpty()) {
                    if (labels.any { it.length > 6 }) {
                        androidx.compose.foundation.layout.FlowRow(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(top = 2.dp),
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                            verticalArrangement = Arrangement.spacedBy(2.dp),
                        ) {
                            legend.stops.filter { it.label.isNotBlank() }.forEach { stop ->
                                Row(verticalAlignment = Alignment.CenterVertically) {
                                    val color = runCatching {
                                        Color(android.graphics.Color.parseColor(stop.colorHex))
                                    }.getOrElse { Color.Gray }
                                    Box(
                                        modifier = Modifier
                                            .size(8.dp)
                                            .clip(RoundedCornerShape(2.dp))
                                            .background(color),
                                    )
                                    Spacer(modifier = Modifier.width(4.dp))
                                    Text(
                                        text = stop.label,
                                        style = MaterialTheme.typography.labelSmall,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                        maxLines = 1,
                                    )
                                }
                            }
                        }
                    } else {
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(top = 2.dp),
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            labels.forEach { label ->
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
            }
        }
        FfiMapLayerLegendStyle.WIND_BARBS -> {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                WindBarbLegendItem(0, tr("Calm"))
                WindBarbLegendItem(1, tr("Half barb"))
                WindBarbLegendItem(2, tr("Full barb"))
                WindBarbLegendItem(3, tr("Pennant"))
            }
        }
        FfiMapLayerLegendStyle.QUALITATIVE -> Unit
    }
    if (legend.description.isNotBlank()) {
        Text(
            text = legend.description,
            style = MaterialTheme.typography.labelSmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(top = 4.dp),
        )
    }
}

@Composable
private fun WindBarbLegendItem(kind: Int, label: String) {
    val ink = MaterialTheme.colorScheme.onSurface
    Column(horizontalAlignment = Alignment.CenterHorizontally) {
        ComposeCanvas(modifier = Modifier.size(28.dp)) {
            val stroke = 1.5.dp.toPx()
            val cx = size.width / 2f
            if (kind == 0) {
                drawCircle(
                    color = ink,
                    radius = size.minDimension * 0.2f,
                    style = androidx.compose.ui.graphics.drawscope.Stroke(width = stroke),
                )
            } else {
                val bottom = size.height - 2.dp.toPx()
                val top = 3.dp.toPx()
                drawLine(ink, androidx.compose.ui.geometry.Offset(cx, bottom), androidx.compose.ui.geometry.Offset(cx, top), strokeWidth = stroke)
                when (kind) {
                    1 -> drawLine(
                        ink,
                        androidx.compose.ui.geometry.Offset(cx, top),
                        androidx.compose.ui.geometry.Offset(cx + size.width * 0.16f, top + size.height * 0.10f),
                        strokeWidth = stroke,
                    )
                    2 -> drawLine(
                        ink,
                        androidx.compose.ui.geometry.Offset(cx, top),
                        androidx.compose.ui.geometry.Offset(cx + size.width * 0.42f, top + size.height * 0.26f),
                        strokeWidth = stroke,
                    )
                    else -> {
                        val path = ComposePath().apply {
                            moveTo(cx, top)
                            lineTo(cx + size.width * 0.36f, top + size.height * 0.20f)
                            lineTo(cx, top + size.height * 0.20f)
                            close()
                        }
                        drawPath(path, ink)
                    }
                }
            }
        }
        Text(
            text = label,
            style = MaterialTheme.typography.labelSmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 1,
        )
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

internal class BoundedLruCache<K, V>(private val maxEntries: Int) {
    init {
        require(maxEntries > 0)
    }

    private val entries = object : LinkedHashMap<K, V>(16, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<K, V>?): Boolean =
            size > maxEntries
    }

    @Synchronized
    fun get(key: K): V? = entries[key]

    @Synchronized
    fun put(key: K, value: V) {
        entries[key] = value
    }

    @Synchronized
    fun size(): Int = entries.size

    @Synchronized
    fun keys(): Set<K> = entries.keys.toSet()

    @Synchronized
    fun clear() = entries.clear()
}

internal fun parseTimelineInstant(timestamp: String): Instant? =
    runCatching { OffsetDateTime.parse(timestamp).toInstant() }.getOrNull()

/** Merge the live radar prefix with cached/loaded model slots into one stable,
 * deduplicated chronological timeline. Stale model slots before the newest
 * radar timestamp are dropped so radar always precedes forecast steps. */
internal fun mergeTimelineSlots(
    radarFrames: List<String>,
    modelSlots: List<FfiTimelineSlot>,
): List<FfiTimelineSlot> {
    val radarSlots = radarFrames.map { FfiTimelineSlot(timestamp = it, isModel = false) }
    val lastRadar = radarSlots.mapNotNull { parseTimelineInstant(it.timestamp) }.maxOrNull()
    val validModel = modelSlots.filter { slot ->
        slot.isModel && lastRadar?.let { last ->
            parseTimelineInstant(slot.timestamp)?.let { it > last } ?: false
        } ?: slot.isModel
    }
    val sorted = (radarSlots + validModel).sortedWith(
        compareBy<FfiTimelineSlot>(
            { parseTimelineInstant(it.timestamp)?.epochSecond ?: Long.MIN_VALUE },
            { it.timestamp },
            { it.isModel },
        ),
    )
    val seenInstants = HashSet<Instant>()
    val seenStrings = HashSet<String>()
    return sorted.filter { slot ->
        val instant = parseTimelineInstant(slot.timestamp)
        if (instant != null) seenInstants.add(instant) else seenStrings.add(slot.timestamp)
    }
}

internal fun resolveTimelineIndex(
    slots: List<FfiTimelineSlot>,
    selectedTimestamp: String?,
    jumpToFirstModel: Boolean,
    preferModel: Boolean?,
    now: Instant = Instant.now(),
): Int {
    if (slots.isEmpty()) return 0
    if (jumpToFirstModel) {
        val firstModel = slots.indexOfFirst { it.isModel }
        if (firstModel >= 0) return firstModel
    }
    if (selectedTimestamp != null) {
        val target = parseTimelineInstant(selectedTimestamp)
        if (target != null) {
            val exact = slots.indexOfFirst { parseTimelineInstant(it.timestamp) == target }
            if (exact >= 0) return exact
            val candidates = slots.withIndex()
                .filter { preferModel == null || it.value.isModel == preferModel }
                .ifEmpty { slots.withIndex() }
                .filter { parseTimelineInstant(it.value.timestamp) != null }
            candidates.minByOrNull { (_, slot) ->
                abs(parseTimelineInstant(slot.timestamp)!!.epochSecond - target.epochSecond)
            }?.let { return it.index }
        } else {
            val exact = slots.indexOfFirst { it.timestamp == selectedTimestamp }
            if (exact >= 0) return exact
        }
    }
    return nowFrameIndex(slots.map { it.timestamp }, now)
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
    return "$time · ${tr("+{h} h").replace("{h}", hours.toString())}"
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
        "$widestTime · ${tr("+{h} h").replace("{h}", "168")}",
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
    hasPrecipType: Boolean,
    showPrecipType: Boolean,
    precipTypeOverlay: RadarFrameImage?,
    onTogglePrecipType: () -> Unit,
    hasWindFlow: Boolean,
    showWindFlow: Boolean,
    windGrid: FfiWindGrid?,
    windBands: List<FfiWindSpeedBand>,
    onToggleWindFlow: () -> Unit,
    mapVisible: Boolean,
    mapLayerOptions: List<uniffi.regenschirm_ffi.FfiMapLayerInfo>,
    selectedLayerId: String?,
    hasStations: Boolean,
    showSatellite: Boolean,
    satellite: RadarFrameImage?,
    showStations: Boolean,
    stationsGeoJson: String,
    hasRoadWeather: Boolean,
    showRoadWeather: Boolean,
    roadGeoJson: String,
    onToggleRain: () -> Unit,
    onToggleStorms: () -> Unit,
    onToggleWarnings: () -> Unit,
    onSelectMapLayer: (uniffi.regenschirm_ffi.FfiMapLayerInfo) -> Unit,
    onToggleStations: () -> Unit,
    onStationsViewport: (StationViewport) -> Unit,
    onStationTap: (FfiStationCluster) -> Unit,
    onToggleRoadWeather: () -> Unit,
    onRoadViewport: (StationViewport) -> Unit,
    onRoadAvailability: (StationViewport) -> Unit,
    onRoadTap: (String) -> Unit,
    warningsGeoJson: String,
    stormsPolygons: String,
    stormsPoints: String,
    stormsArrows: String,
    stormsTracks: String,
    stormFocus: Pair<Double, Double>?,
    onStormFocusHandled: () -> Unit,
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
    val currentShowRoadWeather by rememberUpdatedState(showRoadWeather)
    val currentOnRoadViewport by rememberUpdatedState(onRoadViewport)
    val currentOnRoadAvailability by rememberUpdatedState(onRoadAvailability)
    val currentOnRoadTap by rememberUpdatedState(onRoadTap)
    val currentOnStormFocusHandled by rememberUpdatedState(onStormFocusHandled)
    var mapView by remember { mutableStateOf<MapView?>(null) }
    var mapLibreMap by remember { mutableStateOf<MapLibreMap?>(null) }
    var styleReady by remember(dark) { mutableStateOf<Style?>(null) }
    var bearing by remember(dark) { mutableFloatStateOf(0f) }
    var windCamera by remember { mutableStateOf<WindCamera?>(null) }
    var layersExpanded by remember { mutableStateOf(false) }
    val anyLayer = hasRadar || hasStorms || hasWarnings || hasPrecipType || hasWindFlow ||
        mapLayerOptions.isNotEmpty() || hasStations || hasRoadWeather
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

    LaunchedEffect(showWindFlow, mapVisible, mapLibreMap, mapView) {
        val map = mapLibreMap
        val view = mapView
        if (showWindFlow && map != null && view != null) {
            val position = map.cameraPosition
            val target = position.target
            if (target != null && view.width > 0 && view.height > 0) {
                windCamera = windCameraFor(
                    target.latitude,
                    target.longitude,
                    position.zoom,
                    position.bearing.toDouble(),
                    view.width.toDouble(),
                    view.height.toDouble(),
                    view.resources.displayMetrics.density.toDouble(),
                )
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
    LaunchedEffect(mapLibreMap, mapView) {
        val map = mapLibreMap
        val view = mapView
        if (map != null && view != null) {
            stationViewportFor(map, view)?.let(currentOnRoadAvailability)
        }
    }
    LaunchedEffect(showRoadWeather, mapLibreMap, mapView) {
        val map = mapLibreMap
        val view = mapView
        if (showRoadWeather && map != null && view != null) {
            stationViewportFor(map, view)?.let(currentOnRoadViewport)
        }
    }
    LaunchedEffect(stormFocus, mapLibreMap) {
        val target = stormFocus ?: return@LaunchedEffect
        val map = mapLibreMap ?: return@LaunchedEffect
        map.animateCamera(
            CameraUpdateFactory.newLatLngZoom(LatLng(target.first, target.second), 9.0),
        )
        currentOnStormFocusHandled()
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
                            fun captureWindCamera() {
                                val position = map.cameraPosition
                                val target = position.target ?: return
                                val width = view.width
                                val height = view.height
                                if (width > 0 && height > 0) {
                                    windCamera = windCameraFor(
                                        target.latitude,
                                        target.longitude,
                                        position.zoom,
                                        position.bearing.toDouble(),
                                        width.toDouble(),
                                        height.toDouble(),
                                        view.resources.displayMetrics.density.toDouble(),
                                    )
                                }
                            }
                            if (centerLat != null && centerLon != null) {
                                map.cameraPosition = CameraPosition.Builder()
                                    .target(LatLng(centerLat, centerLon))
                                    .zoom(7.0)
                                    .build()
                                captureWindCamera()
                            }
                            map.addOnMapClickListener { latLng ->
                                if (layersExpanded) {
                                    layersExpanded = false
                                    true
                                } else {
                                    if (currentShowRoadWeather) {
                                        val point = map.projection.toScreenLocation(latLng)
                                        val feature = map.queryRenderedFeatures(
                                            point,
                                            ROAD_CIRCLE_LAYER,
                                            ROAD_LABEL_LAYER,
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
                                                    feature.getStringProperty("id")?.let(currentOnRoadTap)
                                                }
                                            }
                                            return@addOnMapClickListener true
                                        }
                                    }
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
                            map.uiSettings.isTiltGesturesEnabled = false
                            map.addOnCameraMoveListener {
                                bearing = map.cameraPosition.bearing.toFloat()
                                captureWindCamera()
                            }
                            map.addOnCameraIdleListener {
                                captureWindCamera()
                                val vp = stationViewportFor(map, view)
                                if (vp != null) {
                                    currentOnRoadAvailability(vp)
                                    if (currentShowStations) currentOnStationsViewport(vp)
                                    if (currentShowRoadWeather) currentOnRoadViewport(vp)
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

        if (showWindFlow && windGrid != null) {
            WindFlowOverlay(
                grid = windGrid,
                camera = windCamera,
                bands = windBands,
                active = mapVisible && showWindFlow,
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
                        if (hasPrecipType) {
                            MapLayerOption(
                                selected = showPrecipType,
                                icon = Icons.Filled.WaterDrop,
                                label = tr("Precipitation type"),
                                onClick = onTogglePrecipType,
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
                        if (hasRoadWeather) {
                            MapLayerOption(
                                selected = showRoadWeather,
                                icon = Icons.Filled.DeviceThermostat,
                                label = tr("Road weather"),
                                onClick = onToggleRoadWeather,
                            )
                        }
                        mapLayerOptions.filter { !it.supportsTime }.forEach { layer ->
                            MapLayerOption(
                                selected = selectedLayerId == layer.id,
                                icon = mapLayerIcon(layer.kind),
                                label = layer.title,
                                onClick = { onSelectMapLayer(layer) },
                            )
                        }
                        val timedLayers = mapLayerOptions.filter { it.supportsTime }
                        if (timedLayers.isNotEmpty() || hasWindFlow) {
                            Text(
                                text = tr("Model forecast"),
                                style = MaterialTheme.typography.labelLarge,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                modifier = Modifier.padding(top = 4.dp),
                            )
                            timedLayers.forEach { layer ->
                                val unit = layer.legend.unit.trim()
                                val label = if (unit.isNotEmpty()) "${layer.title} · $unit" else layer.title
                                MapLayerOption(
                                    selected = selectedLayerId == layer.id,
                                    icon = mapLayerIcon(layer.kind),
                                    label = label,
                                    onClick = { onSelectMapLayer(layer) },
                                )
                            }
                            if (hasWindFlow) {
                                MapLayerOption(
                                    selected = showWindFlow,
                                    icon = Icons.Filled.Air,
                                    label = tr("Wind flow (ICON)"),
                                    onClick = onToggleWindFlow,
                                )
                            }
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

    LaunchedEffect(style, precipTypeOverlay) {
        val current = style ?: return@LaunchedEffect
        val loaded = precipTypeOverlay
        if (loaded != null) {
            val quad = LatLngQuad(
                LatLng(loaded.north, loaded.west),
                LatLng(loaded.north, loaded.east),
                LatLng(loaded.south, loaded.east),
                LatLng(loaded.south, loaded.west),
            )
            @Suppress("UNCHECKED_CAST")
            var source = current.getSourceAs<ImageSource>(PRECIP_SOURCE)
            if (source == null) {
                source = ImageSource(PRECIP_SOURCE, quad, loaded.bitmap)
                current.addSource(source)
                val raster = RasterLayer(PRECIP_LAYER, PRECIP_SOURCE).apply {
                    setProperties(PropertyFactory.rasterOpacity(1f))
                }
                val belowId = current.layers.firstOrNull { it is SymbolLayer }?.id ?: WARNINGS_FILL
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
        current.getLayer(PRECIP_LAYER)?.setProperties(
            PropertyFactory.visibility(
                if (loaded != null) {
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
        current.getLayer(WARNINGS_DASH_LAYER)?.setProperties(PropertyFactory.visibility(visibility))
    }

    LaunchedEffect(style, stormsPolygons, stormsPoints, stormsArrows, stormsTracks, showStorms) {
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
        @Suppress("UNCHECKED_CAST")
        val tracks = current.getSourceAs<GeoJsonSource>(STORMS_TRACKS_SOURCE)
        if (tracks != null && stormsTracks.isNotBlank()) tracks.setGeoJson(stormsTracks)
        val visibility = if (showStorms) {
            org.maplibre.android.style.layers.Property.VISIBLE
        } else {
            org.maplibre.android.style.layers.Property.NONE
        }
        current.getLayer(STORMS_FILL)?.setProperties(PropertyFactory.visibility(visibility))
        current.getLayer(STORMS_LINE)?.setProperties(PropertyFactory.visibility(visibility))
        current.getLayer(STORMS_SYMBOL)?.setProperties(PropertyFactory.visibility(visibility))
        current.getLayer(STORMS_ARROWS_LAYER)?.setProperties(PropertyFactory.visibility(visibility))
        current.getLayer(STORMS_TRACKS_LAYER)?.setProperties(PropertyFactory.visibility(visibility))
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

    LaunchedEffect(style, roadGeoJson, showRoadWeather) {
        val current = style ?: return@LaunchedEffect
        @Suppress("UNCHECKED_CAST")
        val source = current.getSourceAs<GeoJsonSource>(ROAD_SOURCE)
        if (source != null) {
            source.setGeoJson(
                if (roadGeoJson.isNotBlank()) roadGeoJson
                else """{"type":"FeatureCollection","features":[]}""",
            )
        }
        val visibility = if (showRoadWeather) {
            org.maplibre.android.style.layers.Property.VISIBLE
        } else {
            org.maplibre.android.style.layers.Property.NONE
        }
        current.getLayer(ROAD_CIRCLE_LAYER)?.setProperties(PropertyFactory.visibility(visibility))
        current.getLayer(ROAD_LABEL_LAYER)?.setProperties(PropertyFactory.visibility(visibility))
    }
}

internal fun isPrecipTypeSlotCurrent(timestamp: String?, now: Instant = Instant.now()): Boolean {
    val instant = parseTimelineInstant(timestamp ?: return false) ?: return false
    return !instant.isAfter(now.plusSeconds(30))
}

internal const val WIND_PARTICLE_COUNT = 350
internal const val WIND_TRAIL_LENGTH = 6
private const val WIND_VISUAL_SPEED = 4.0
private const val MAP_WORLD_SIZE = 512.0
private const val MAX_MERCATOR_LAT = 85.05112878

internal data class WindCamera(
    val centerLat: Double,
    val centerLon: Double,
    val zoom: Double,
    val bearing: Double,
    val density: Double,
    val north: Double,
    val south: Double,
    val west: Double,
    val east: Double,
)

internal class WindParticle(
    var lat: Double,
    var lon: Double,
    var age: Float,
    var maxAge: Float,
) {
    val trailLat = DoubleArray(WIND_TRAIL_LENGTH)
    val trailLon = DoubleArray(WIND_TRAIL_LENGTH)
    var trailCount: Int = 0
}

private class WindParticleField {
    val particles = ArrayList<WindParticle>(WIND_PARTICLE_COUNT)
    var version by mutableIntStateOf(0)
}

private fun mercatorX(lon: Double): Double = (lon + 180.0) / 360.0

private fun mercatorY(lat: Double): Double {
    val r = Math.toRadians(lat.coerceIn(-MAX_MERCATOR_LAT, MAX_MERCATOR_LAT))
    return 0.5 - ln(tan(r) + 1.0 / cos(r)) / (2.0 * PI)
}

internal fun windCameraFor(
    centerLat: Double,
    centerLon: Double,
    zoom: Double,
    bearing: Double,
    width: Double,
    height: Double,
    density: Double,
): WindCamera {
    val clampedLat = centerLat.coerceIn(-MAX_MERCATOR_LAT, MAX_MERCATOR_LAT)
    val world = MAP_WORLD_SIZE * density * 2.0.pow(zoom.coerceIn(0.0, 22.0))
    val cx = mercatorX(centerLon) * world
    val cy = mercatorY(clampedLat) * world
    val b = Math.toRadians(bearing)
    val cosB = cos(b)
    val sinB = sin(b)
    var north = -90.0
    var south = 90.0
    var west = 180.0
    var east = -180.0
    for ((sx, sy) in listOf(
        0.0 to 0.0,
        width to 0.0,
        0.0 to height,
        width to height,
    )) {
        val dxs = sx - width / 2.0
        val dys = sy - height / 2.0
        val dx = dxs * cosB - dys * sinB
        val dy = dxs * sinB + dys * cosB
        val nx = (cx + dx) / world
        val ny = (cy + dy) / world
        val lon = nx * 360.0 - 180.0
        val lat = Math.toDegrees(atan(sinh(PI * (1.0 - 2.0 * ny))))
        north = max(north, lat)
        south = min(south, lat)
        west = min(west, lon)
        east = max(east, lon)
    }
    return WindCamera(clampedLat, centerLon, zoom, bearing, density, north, south, west, east)
}

internal fun projectWindPoint(
    lat: Double,
    lon: Double,
    camera: WindCamera,
    width: Float,
    height: Float,
): androidx.compose.ui.geometry.Offset {
    val world = MAP_WORLD_SIZE * camera.density * 2.0.pow(camera.zoom.coerceIn(0.0, 22.0))
    val dx = (mercatorX(lon) - mercatorX(camera.centerLon)) * world
    val dy = (mercatorY(lat) - mercatorY(camera.centerLat)) * world
    val b = Math.toRadians(camera.bearing)
    val cosB = cos(b)
    val sinB = sin(b)
    val sx = dx * cosB + dy * sinB
    val sy = -dx * sinB + dy * cosB
    return androidx.compose.ui.geometry.Offset(
        (width / 2.0 + sx).toFloat(),
        (height / 2.0 + sy).toFloat(),
    )
}

internal fun sampleWindGrid(grid: FfiWindGrid, lat: Double, lon: Double): Pair<Float, Float>? {
    val w = grid.width.toInt()
    val h = grid.height.toInt()
    if (w <= 0 || h <= 0 || grid.u.size < w * h || grid.v.size < w * h) return null
    if (!lat.isFinite() || !lon.isFinite()) return null
    if (lat < grid.south || lat > grid.north || lon < grid.west || lon > grid.east) return null
    if (!(grid.east > grid.west) || !(grid.north > grid.south)) return null
    val maxCol = (w - 1).toDouble()
    val maxRow = (h - 1).toDouble()
    val fx = (((lon - grid.west) / (grid.east - grid.west)) * w - 0.5)
        .coerceIn(0.0, max(0.0, maxCol))
    val fy = (((grid.north - lat) / (grid.north - grid.south)) * h - 0.5)
        .coerceIn(0.0, max(0.0, maxRow))
    val c0 = floor(fx).toInt()
    val r0 = floor(fy).toInt()
    val c1 = min(c0 + 1, w - 1)
    val r1 = min(r0 + 1, h - 1)
    val tx = (fx - c0).toFloat()
    val ty = (fy - r0).toFloat()
    fun at(values: List<Float>, row: Int, col: Int): Float {
        val value = values[row * w + col]
        return if (value.isFinite()) value else 0f
    }
    fun interp(values: List<Float>): Float {
        val top = at(values, r0, c0) + (at(values, r0, c1) - at(values, r0, c0)) * tx
        val bottom = at(values, r1, c0) + (at(values, r1, c1) - at(values, r1, c0)) * tx
        return top + (bottom - top) * ty
    }
    return interp(grid.u) to interp(grid.v)
}

internal fun spawnWindParticle(
    random: Random,
    north: Double,
    south: Double,
    west: Double,
    east: Double,
): WindParticle {
    val lat = south + random.nextDouble() * (north - south)
    val lon = west + random.nextDouble() * (east - west)
    val particle = WindParticle(
        lat = lat,
        lon = lon,
        age = 0f,
        maxAge = 1.2f + random.nextFloat() * 1.8f,
    )
    particle.trailLat[0] = lat
    particle.trailLon[0] = lon
    particle.trailCount = 1
    return particle
}

private fun resetWindParticle(
    particle: WindParticle,
    random: Random,
    north: Double,
    south: Double,
    west: Double,
    east: Double,
) {
    val fresh = spawnWindParticle(random, north, south, west, east)
    particle.lat = fresh.lat
    particle.lon = fresh.lon
    particle.age = fresh.age
    particle.maxAge = fresh.maxAge
    particle.trailLat[0] = fresh.trailLat[0]
    particle.trailLon[0] = fresh.trailLon[0]
    particle.trailCount = 1
}

private fun pushWindTrail(particle: WindParticle) {
    if (particle.trailCount < WIND_TRAIL_LENGTH) {
        particle.trailLat[particle.trailCount] = particle.lat
        particle.trailLon[particle.trailCount] = particle.lon
        particle.trailCount++
    } else {
        for (i in 0 until WIND_TRAIL_LENGTH - 1) {
            particle.trailLat[i] = particle.trailLat[i + 1]
            particle.trailLon[i] = particle.trailLon[i + 1]
        }
        particle.trailLat[WIND_TRAIL_LENGTH - 1] = particle.lat
        particle.trailLon[WIND_TRAIL_LENGTH - 1] = particle.lon
    }
}

internal fun windColorForSpeed(speedMs: Float, bands: List<Pair<Float?, Color>>): Color {
    val kmh = if (speedMs.isFinite()) speedMs.coerceAtLeast(0f) * 3.6f else 0f
    val band = bands.firstOrNull { (maxKmh, _) -> maxKmh == null || kmh < maxKmh }
        ?: bands.lastOrNull()
    return band?.second ?: Color.Gray
}

internal fun stepWindParticles(
    particles: MutableList<WindParticle>,
    grid: FfiWindGrid,
    camera: WindCamera,
    dtSeconds: Float,
    random: Random = Random.Default,
) {
    val north = min(camera.north, grid.north)
    val south = max(camera.south, grid.south)
    val west = max(camera.west, grid.west)
    val east = min(camera.east, grid.east)
    if (!(north > south) || !(east > west)) return
    if (particles.isEmpty()) {
        repeat(WIND_PARTICLE_COUNT) {
            particles.add(spawnWindParticle(random, north, south, west, east))
        }
        return
    }
    val midLat = ((north + south) * 0.5).coerceIn(-MAX_MERCATOR_LAT, MAX_MERCATOR_LAT)
    val world = MAP_WORLD_SIZE * camera.density * 2.0.pow(camera.zoom.coerceIn(0.0, 22.0))
    val metersPerPixel = max(40_075_016.686 * cos(Math.toRadians(midLat)) / world, 1.0)
    val dt = dtSeconds.coerceIn(0f, 0.1f).toDouble()
    val metresPerSpeed = dt * WIND_VISUAL_SPEED * metersPerPixel
    for (particle in particles) {
        particle.age += dtSeconds.coerceAtLeast(0f)
        val wind = sampleWindGrid(grid, particle.lat, particle.lon)
        val inBounds = particle.lat in south..north && particle.lon in west..east
        if (wind == null || !inBounds || particle.age >= particle.maxAge) {
            resetWindParticle(particle, random, north, south, west, east)
            continue
        }
        val dLat = wind.second * metresPerSpeed / 111_320.0
        val dLon = wind.first * metresPerSpeed /
            (111_320.0 * max(cos(Math.toRadians(particle.lat)), 0.15))
        val newLat = (particle.lat + dLat).coerceIn(-85.0, 85.0)
        val newLon = particle.lon + dLon
        if (sampleWindGrid(grid, newLat, newLon) == null ||
            newLat !in south..north || newLon !in west..east
        ) {
            resetWindParticle(particle, random, north, south, west, east)
        } else {
            particle.lat = newLat
            particle.lon = newLon
            pushWindTrail(particle)
        }
    }
}

@Composable
private fun WindFlowOverlay(
    grid: FfiWindGrid?,
    camera: WindCamera?,
    bands: List<FfiWindSpeedBand>,
    active: Boolean,
    modifier: Modifier = Modifier,
) {
    val currentGrid = grid ?: return
    val currentCamera = camera ?: return
    val lifecycleOwner = LocalLifecycleOwner.current
    var resumed by remember {
        mutableStateOf(lifecycleOwner.lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED))
    }
    DisposableEffect(lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_RESUME -> resumed = true
                Lifecycle.Event.ON_PAUSE, Lifecycle.Event.ON_STOP -> resumed = false
                else -> Unit
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }
    val field = remember { WindParticleField() }
    val latestGrid by rememberUpdatedState(currentGrid)
    val latestCamera by rememberUpdatedState(currentCamera)
    val latestActive by rememberUpdatedState(active)
    val colorBands = remember(bands) {
        bands.map { band ->
            val color = runCatching {
                Color(android.graphics.Color.parseColor(band.colorHex))
            }.getOrElse { Color.Gray }
            band.maxKmh?.toFloat() to color
        }
    }
    LaunchedEffect(currentGrid, active, resumed) {
        if (!active || !resumed) return@LaunchedEffect
        val random = Random(0x5EED)
        var lastStepNanos = 0L
        while (true) {
            withFrameNanos { now ->
                if (!latestActive || !resumed) {
                    lastStepNanos = 0L
                } else if (lastStepNanos == 0L) {
                    lastStepNanos = now
                    stepWindParticles(field.particles, latestGrid, latestCamera, 0.016f, random)
                    field.version++
                } else if (now - lastStepNanos >= 33_000_000L) {
                    val dt = ((now - lastStepNanos) / 1_000_000_000.0)
                        .toFloat()
                        .coerceIn(0.016f, 0.066f)
                    stepWindParticles(field.particles, latestGrid, latestCamera, dt, random)
                    field.version++
                    lastStepNanos = now
                }
            }
        }
    }
    ComposeCanvas(modifier = modifier) {
        if (field.version < 0) return@ComposeCanvas
        val path = ComposePath()
        val stroke = Stroke(width = 1.6.dp.toPx())
        for (particle in field.particles) {
            if (particle.trailCount < 2) continue
            val wind = sampleWindGrid(currentGrid, particle.lat, particle.lon) ?: continue
            val speed = hypot(wind.first.toDouble(), wind.second.toDouble()).toFloat()
            val color = windColorForSpeed(speed, colorBands)
            path.reset()
            var started = false
            for (i in 0 until particle.trailCount) {
                val point = projectWindPoint(
                    particle.trailLat[i],
                    particle.trailLon[i],
                    currentCamera,
                    size.width,
                    size.height,
                )
                if (!point.x.isFinite() || !point.y.isFinite()) {
                    started = false
                    continue
                }
                if (!started) {
                    path.moveTo(point.x, point.y)
                    started = true
                } else {
                    path.lineTo(point.x, point.y)
                }
            }
            drawPath(path, color.copy(alpha = 0.85f), style = stroke)
            val head = projectWindPoint(
                particle.lat,
                particle.lon,
                currentCamera,
                size.width,
                size.height,
            )
            if (head.x.isFinite() && head.y.isFinite() &&
                head.x in -8f..(size.width + 8f) && head.y in -8f..(size.height + 8f)
            ) {
                drawCircle(
                    color = color.copy(alpha = 0.95f),
                    radius = 1.25.dp.toPx(),
                    center = head,
                )
            }
        }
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
        setFilter(Expression.eq(Expression.get("scope"), "commune"))
        setProperties(
            PropertyFactory.lineColor(Expression.get("color_hex")),
            PropertyFactory.lineOpacity(0.85f),
            PropertyFactory.lineWidth(1.5f),
        )
    }
    style.addLayer(line)
    val dash = LineLayer(WARNINGS_DASH_LAYER, WARNINGS_SOURCE).apply {
        setFilter(Expression.neq(Expression.get("scope"), "commune"))
        setProperties(
            PropertyFactory.lineColor(Expression.get("color_hex")),
            PropertyFactory.lineOpacity(0.9f),
            PropertyFactory.lineWidth(2f),
            PropertyFactory.lineDasharray(arrayOf(2.5f, 2f)),
        )
    }
    style.addLayer(dash)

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

    style.addSource(GeoJsonSource(STORMS_TRACKS_SOURCE))
    style.addLayer(
        LineLayer(STORMS_TRACKS_LAYER, STORMS_TRACKS_SOURCE).apply {
            setProperties(
                PropertyFactory.lineColor(Expression.get("color_hex")),
                PropertyFactory.lineOpacity(0.9f),
                PropertyFactory.lineWidth(2.4f),
                PropertyFactory.lineDasharray(arrayOf(2.5f, 2f)),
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

    style.addSource(
        GeoJsonSource(ROAD_SOURCE).apply {
            setGeoJson("""{"type":"FeatureCollection","features":[]}""")
        },
    )
    style.addLayer(
        CircleLayer(ROAD_CIRCLE_LAYER, ROAD_SOURCE).apply {
            setProperties(
                PropertyFactory.circleRadius(7f),
                PropertyFactory.circleColor(
                    Expression.match(
                        Expression.get("risk"),
                        Expression.color(android.graphics.Color.parseColor("#2E7D32")),
                        Expression.stop("caution", android.graphics.Color.parseColor("#F59E0B")),
                        Expression.stop("high", android.graphics.Color.parseColor("#E01B24")),
                    ),
                ),
                PropertyFactory.circleStrokeWidth(1.5f),
                PropertyFactory.circleStrokeColor(android.graphics.Color.WHITE),
            )
        },
    )
    style.addLayer(
        SymbolLayer(ROAD_LABEL_LAYER, ROAD_SOURCE).apply {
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
    val lats = ArrayList<Double>(points.size)
    val lons = ArrayList<Double>(points.size)
    for (point in points) {
        val ll = projection.fromScreenLocation(point)
        if (!ll.latitude.isFinite() || !ll.longitude.isFinite()) return null
        lats.add(ll.latitude)
        lons.add(ll.longitude)
    }
    val centre = projection.fromScreenLocation(PointF(width / 2f, height / 2f))
    if (!centre.latitude.isFinite() || !centre.longitude.isFinite()) return null
    return stationViewportBounds(
        lats = lats,
        lons = lons,
        centreLon = centre.longitude,
        zoom = map.cameraPosition.zoom.toDouble(),
    )
}

private fun normalizeLongitude(lon: Double): Double =
    ((lon + 180.0) % 360.0 + 360.0) % 360.0 - 180.0

internal fun stationViewportBounds(
    lats: List<Double>,
    lons: List<Double>,
    centreLon: Double,
    zoom: Double,
    pad: Double = 0.05,
): StationViewport? {
    if (lats.isEmpty() || lats.size != lons.size) return null
    if (lats.any { !it.isFinite() } || lons.any { !it.isFinite() } || !centreLon.isFinite()) return null
    val north = lats.maxOrNull()!!
    val south = lats.minOrNull()!!
    val rawWest = lons.minOrNull()!!
    val rawEast = lons.maxOrNull()!!
    val (west, east) = if (rawEast - rawWest >= 359.999) {
        -180.0 to 180.0
    } else {
        val deltas = lons.map { normalizeLongitude(it - centreLon) }
        val minLon = centreLon + deltas.minOrNull()!!
        val maxLon = centreLon + deltas.maxOrNull()!!
        if (maxLon - minLon + 2 * pad >= 360.0) {
            -180.0 to 180.0
        } else {
            normalizeLongitude(minLon - pad) to normalizeLongitude(maxLon + pad)
        }
    }
    return StationViewport(
        north = (north + pad).coerceAtMost(90.0),
        south = (south - pad).coerceAtLeast(-90.0),
        west = west,
        east = east,
        zoom = zoom,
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

private fun iceRiskColor(risk: FfiIceRisk): Color = when (risk) {
    FfiIceRisk.HIGH -> Color(0xFFE01B24)
    FfiIceRisk.CAUTION -> Color(0xFFF59E0B)
    FfiIceRisk.NONE -> Color(0xFF2E7D32)
}

private fun iceRiskLabel(risk: FfiIceRisk, tr: (String) -> String): String = when (risk) {
    FfiIceRisk.HIGH -> tr("Ice risk")
    FfiIceRisk.CAUTION -> tr("Caution")
    FfiIceRisk.NONE -> tr("Normal")
}

private fun iceRiskKey(risk: FfiIceRisk): String = when (risk) {
    FfiIceRisk.HIGH -> "high"
    FfiIceRisk.CAUTION -> "caution"
    FfiIceRisk.NONE -> "none"
}

internal fun roadClustersFeatureCollection(clusters: List<FfiRoadCluster>): String {
    val features = clusters.joinToString(",") { cluster ->
        val props = buildString {
            append("\"count\":").append(cluster.count)
            append(",\"risk\":\"").append(iceRiskKey(cluster.risk)).append("\"")
            cluster.id?.let { append(",\"id\":\"").append(jsonEscape(it)).append("\"") }
        }
        "{\"type\":\"Feature\",\"geometry\":{\"type\":\"Point\",\"coordinates\":[${cluster.lon},${cluster.lat}]},\"properties\":{$props}}"
    }
    return "{\"type\":\"FeatureCollection\",\"features\":[$features]}"
}

@Composable
private fun RoadLegendDot(color: Color, label: String) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.padding(end = 10.dp),
    ) {
        Box(
            modifier = Modifier
                .size(8.dp)
                .clip(CircleShape)
                .background(color),
        )
        Spacer(modifier = Modifier.width(3.dp))
        Text(
            text = label,
            style = MaterialTheme.typography.labelSmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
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
