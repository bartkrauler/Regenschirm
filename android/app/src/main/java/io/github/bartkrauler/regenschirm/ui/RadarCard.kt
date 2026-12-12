package io.github.bartkrauler.regenschirm.ui

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Path
import android.view.MotionEvent
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.Canvas as ComposeCanvas
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Bolt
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
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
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
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path as ComposePath
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalLifecycleOwner
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.semantics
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
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import okhttp3.Cache
import okhttp3.OkHttpClient
import uniffi.regenschirm_ffi.FfiWarningPopup
import java.io.File
import java.time.OffsetDateTime
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import kotlin.math.abs
import kotlin.math.roundToInt

private const val RADAR_SOURCE = "regenschirm-radar"
private const val RADAR_LAYER = "regenschirm-radar-layer"
private const val WARNINGS_SOURCE = "regenschirm-warnings"
private const val WARNINGS_FILL = "regenschirm-warnings-fill"
private const val WARNINGS_LINE = "regenschirm-warnings-line"
private const val STORMS_SOURCE = "regenschirm-storms"
private const val STORMS_POINTS_SOURCE = "regenschirm-storms-points"
private const val STORMS_FILL = "regenschirm-storms-fill"
private const val STORMS_LINE = "regenschirm-storms-line"
private const val STORMS_SYMBOL = "regenschirm-storms-symbol"
private const val USER_SOURCE = "regenschirm-user"
private const val USER_LAYER = "regenschirm-user-layer"
private const val STORM_ICON = "regenschirm-storm-icon"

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

private fun initMapLibre(context: Context) {
    synchronized(mapLibreLock) {
        if (mapLibreInitialized) return
        MapLibre.getInstance(context.applicationContext)
        val client = OkHttpClient.Builder()
            .addInterceptor { chain ->
                chain.proceed(
                    chain.request().newBuilder()
                        .header(
                            "User-Agent",
                            "Regenschirm/1.4.0 (+https://github.com/bartkrauler/Regenschirm)",
                        )
                        .build(),
                )
            }
            .cache(Cache(File(context.cacheDir, "maplibre-cache"), 20L * 1024 * 1024))
            .build()
        org.maplibre.android.module.http.HttpRequestUtil.setOkHttpClient(client)
        mapLibreInitialized = true
    }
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
    radarVersion: Int,
    focusToken: Int,
    dataVersion: Int,
    tr: (String) -> String,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    var frameIndex by remember(radarFrames) {
        mutableIntStateOf(nowFrameIndex(radarFrames))
    }
    var playing by remember { mutableStateOf(autoplay) }
    var showRain by remember { mutableStateOf(true) }
    var showStorms by remember { mutableStateOf(true) }
    var showWarnings by remember(mapShowWarnings) { mutableStateOf(mapShowWarnings) }
    var popup by remember { mutableStateOf<FfiWarningPopup?>(null) }
    var warningsGeoJson by remember { mutableStateOf("") }
    var stormsPolygons by remember { mutableStateOf("") }
    var stormsPoints by remember { mutableStateOf("") }

    val frameCount = radarFrames.size
    if (frameCount > 0 && frameIndex !in 0 until frameCount) {
        frameIndex = 0
    }

    LaunchedEffect(focusToken) {
        if (focusToken > 0) playing = true
    }

    DisposableEffect(lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_PAUSE) playing = false
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }

    LaunchedEffect(playing, frameCount) {
        while (playing && frameCount > 1) {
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
        frameIndex = nowFrameIndex(radarFrames)
    }

    LaunchedEffect(mapShowWarnings, lat, lon, dataVersion) {
        warningsGeoJson = withContext(Dispatchers.IO) { viewModel.warningMapGeojson() }
    }
    LaunchedEffect(frameIndex, frameCount, dataVersion) {
        // Also runs without radar frames: storms must clear when the location
        // changes to one without radar coverage.
        val geo = withContext(Dispatchers.IO) { viewModel.stormsGeojson(frameIndex) }
        stormsPolygons = geo.polygons
        stormsPoints = geo.points
    }

    val bitmapCache = remember(lat, lon, radarVersion) { object : LinkedHashMap<Int, RadarFrameImage>(16, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<Int, RadarFrameImage>) = size > 8
    } }

    Card(
        modifier = modifier.fillMaxWidth(),
        colors = CardDefaults.cardColors(
            containerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
            contentColor = MaterialTheme.colorScheme.onSurface,
        ),
    ) {
        Column(modifier = Modifier.padding(12.dp)) {
            RadarMap(
                centerLat = lat, centerLon = lon,
                dark = dark,
                frameIndex = frameIndex,
                showRain = showRain,
                showStorms = showStorms,
                showWarnings = showWarnings,
                onToggleRain = { showRain = !showRain },
                onToggleStorms = { showStorms = !showStorms },
                onToggleWarnings = {
                    showWarnings = !showWarnings
                    viewModel.setMapShowWarnings(showWarnings)
                },
                warningsGeoJson = warningsGeoJson,
                stormsPolygons = stormsPolygons,
                stormsPoints = stormsPoints,
                dataVersion = dataVersion,
                tr = tr,
                bitmapForFrame = { index ->
                    synchronized(bitmapCache) { bitmapCache[index] } ?: withContext(Dispatchers.IO) {
                        val overlay = viewModel.renderRadarFrame(index, 512)
                            ?: return@withContext null
                        val bitmap = rgbaToBitmap(
                            overlay.rgba,
                            overlay.width.toInt(),
                            overlay.height.toInt(),
                        ) ?: return@withContext null
                        val image = RadarFrameImage(
                            bitmap = bitmap,
                            north = overlay.north, east = overlay.east,
                            south = overlay.south, west = overlay.west,
                        )
                        synchronized(bitmapCache) { bitmapCache[index] = image }
                        image
                    }
                },
                onMapTap = { tapLat, tapLon ->
                    if (showWarnings) {
                        viewModel.hitTestWarning(tapLat, tapLon) { result -> popup = result }
                    }
                },
                modifier = Modifier
                    .fillMaxWidth()
                    .height(360.dp)
                    .clip(RoundedCornerShape(12.dp))
                    .semantics { contentDescription = tr("Rain radar") },
            )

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
                            Text(frameLabel(radarFrames.getOrNull(frameIndex), viewModel::formatClock, tr))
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

            RadarLegend(
                showStorms = showStorms,
                showWarnings = showWarnings,
                decimalComma = decimalComma,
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
    showStorms: Boolean,
    showWarnings: Boolean,
    decimalComma: Boolean,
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
                Text(text = tr("Thunderstorm cell"), style = MaterialTheme.typography.labelSmall)
            }
            LegendEntry(color = Color(0xFF8B5CF6), label = tr("Lightning area"), outline = true)
        }
        if (showWarnings) {
            LegendEntry(
                color = Color(0xFFFF7800),
                label = tr("Warning area (tap for details)"),
                outline = true,
            )
        }
    }
    Text(
        text = tr("Radar covers Germany and nearby areas only"),
        style = MaterialTheme.typography.labelSmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.padding(top = 4.dp),
    )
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

@Composable
private fun RadarMap(
    centerLat: Double?,
    centerLon: Double?,
    dark: Boolean,
    frameIndex: Int,
    showRain: Boolean,
    showStorms: Boolean,
    showWarnings: Boolean,
    onToggleRain: () -> Unit,
    onToggleStorms: () -> Unit,
    onToggleWarnings: () -> Unit,
    warningsGeoJson: String,
    stormsPolygons: String,
    stormsPoints: String,
    dataVersion: Int,
    tr: (String) -> String,
    bitmapForFrame: suspend (Int) -> RadarFrameImage?,
    onMapTap: (Double, Double) -> Unit,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    var mapView by remember { mutableStateOf<MapView?>(null) }
    var mapLibreMap by remember { mutableStateOf<MapLibreMap?>(null) }
    var styleReady by remember(dark) { mutableStateOf<Style?>(null) }
    var bearing by remember(dark) { mutableFloatStateOf(0f) }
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
                                onMapTap(latLng.latitude, latLng.longitude)
                                true
                            }
                            // Own compass and attribution replace the built-in
                            // widgets so Linux and Android look identical.
                            map.uiSettings.isCompassEnabled = false
                            map.uiSettings.isLogoEnabled = false
                            map.uiSettings.isAttributionEnabled = false
                            map.addOnCameraMoveListener {
                                bearing = map.cameraPosition.bearing.toFloat()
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

        // Floating layer pills (top-left) matching the GNOME radar overlay.
        Row(
            modifier = Modifier
                .align(Alignment.TopStart)
                .padding(8.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            MapLayerPill(
                selected = showRain,
                icon = Icons.Filled.WaterDrop,
                label = tr("Rain"),
                onClick = onToggleRain,
            )
            MapLayerPill(
                selected = showStorms,
                icon = Icons.Filled.Thunderstorm,
                label = tr("Thunderstorm"),
                onClick = onToggleStorms,
            )
            MapLayerPill(
                selected = showWarnings,
                icon = Icons.Filled.Warning,
                label = tr("Warnings"),
                onClick = onToggleWarnings,
            )
        }

        // Permanent compass (top-right): always visible, rotates with the map,
        // and taps back to north.
        Surface(
            modifier = Modifier
                .align(Alignment.TopEnd)
                .padding(8.dp),
            shape = CircleShape,
            color = MaterialTheme.colorScheme.surfaceContainerHigh.copy(alpha = 0.88f),
            contentColor = MaterialTheme.colorScheme.onSurface,
        ) {
            IconButton(
                onClick = {
                    mapLibreMap?.let { map ->
                        val north = CameraPosition.Builder(map.cameraPosition)
                            .bearing(0.0)
                            .build()
                        map.animateCamera(CameraUpdateFactory.newCameraPosition(north))
                    }
                },
                modifier = Modifier.size(36.dp),
            ) {
                ComposeCanvas(
                    modifier = Modifier
                        .size(20.dp)
                        .semantics { contentDescription = tr("Reset north") },
                ) {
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
        Surface(
            modifier = Modifier
                .align(Alignment.BottomEnd)
                .padding(8.dp),
            shape = CircleShape,
            color = MaterialTheme.colorScheme.surfaceContainerHigh.copy(alpha = 0.88f),
            contentColor = MaterialTheme.colorScheme.onSurface,
        ) {
            IconButton(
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
                enabled = centerLat != null && centerLon != null,
                modifier = Modifier.size(36.dp),
            ) {
                Icon(
                    Icons.Filled.MyLocation,
                    contentDescription = tr("Center on location"),
                    modifier = Modifier.size(18.dp),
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
    LaunchedEffect(style, frameIndex, showRain, dataVersion) {
        val current = style ?: return@LaunchedEffect
        // Hiding or a missing frame (outside radar coverage) must also hide the
        // previous city's overlay, not leave it on screen.
        val loaded = if (showRain) bitmapForFrame(frameIndex) else null
        if (loaded != null) {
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
            }
            source.setCoordinates(
                LatLngQuad(
                    LatLng(loaded.north, loaded.west),
                    LatLng(loaded.north, loaded.east),
                    LatLng(loaded.south, loaded.east),
                    LatLng(loaded.south, loaded.west),
                ),
            )
            source.setImage(loaded.bitmap)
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

    LaunchedEffect(style, stormsPolygons, stormsPoints, showStorms) {
        val current = style ?: return@LaunchedEffect
        @Suppress("UNCHECKED_CAST")
        val polys = current.getSourceAs<GeoJsonSource>(STORMS_SOURCE)
        if (polys != null && stormsPolygons.isNotBlank()) polys.setGeoJson(stormsPolygons)
        @Suppress("UNCHECKED_CAST")
        val points = current.getSourceAs<GeoJsonSource>(STORMS_POINTS_SOURCE)
        if (points != null && stormsPoints.isNotBlank()) points.setGeoJson(stormsPoints)
        val visibility = if (showStorms) {
            org.maplibre.android.style.layers.Property.VISIBLE
        } else {
            org.maplibre.android.style.layers.Property.NONE
        }
        current.getLayer(STORMS_FILL)?.setProperties(PropertyFactory.visibility(visibility))
        current.getLayer(STORMS_LINE)?.setProperties(PropertyFactory.visibility(visibility))
        current.getLayer(STORMS_SYMBOL)?.setProperties(PropertyFactory.visibility(visibility))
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

@Composable
private fun MapLayerPill(
    selected: Boolean,
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    label: String,
    onClick: () -> Unit,
) {
    Surface(
        onClick = onClick,
        shape = RoundedCornerShape(50),
        color = if (selected) {
            MaterialTheme.colorScheme.primaryContainer.copy(alpha = 0.92f)
        } else {
            MaterialTheme.colorScheme.surfaceContainerHigh.copy(alpha = 0.84f)
        },
        contentColor = if (selected) {
            MaterialTheme.colorScheme.onPrimaryContainer
        } else {
            MaterialTheme.colorScheme.onSurfaceVariant
        },
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 5.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(icon, contentDescription = null, modifier = Modifier.size(14.dp))
            Spacer(modifier = Modifier.width(4.dp))
            Text(text = label, style = MaterialTheme.typography.labelSmall, maxLines = 1)
        }
    }
}
