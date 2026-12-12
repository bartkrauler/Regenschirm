package io.github.bartkrauler.regenschirm.widget

import android.content.Context
import android.os.Build
import android.os.SystemClock
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.glance.GlanceModifier
import androidx.glance.GlanceTheme
import androidx.glance.LocalContext
import androidx.glance.action.Action
import androidx.glance.action.ActionParameters
import androidx.glance.action.actionParametersOf
import androidx.glance.action.actionStartActivity
import androidx.glance.action.clickable
import androidx.glance.appwidget.appWidgetBackground
import androidx.glance.appwidget.cornerRadius
import androidx.glance.background
import androidx.glance.color.ColorProvider as DayNightColorProvider
import androidx.glance.layout.Alignment
import androidx.glance.layout.Box
import androidx.glance.layout.Column
import androidx.glance.layout.ColumnScope
import androidx.glance.layout.fillMaxSize
import androidx.glance.layout.padding
import androidx.glance.material3.ColorProviders
import androidx.glance.text.FontWeight
import androidx.glance.text.Text
import androidx.glance.text.TextAlign
import androidx.glance.text.TextStyle
import androidx.glance.unit.ColorProvider
import io.github.bartkrauler.regenschirm.MainActivity
import io.github.bartkrauler.regenschirm.core.fetchWidgetSnapshot
import io.github.bartkrauler.regenschirm.ui.theme.FallbackDarkScheme
import io.github.bartkrauler.regenschirm.ui.theme.FallbackLightScheme
import io.github.bartkrauler.regenschirm.ui.theme.backdropForIcon
import io.github.bartkrauler.regenschirm.ui.theme.isHighContrast
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import uniffi.regenschirm_ffi.FfiWidgetSnapshot
import kotlin.math.roundToInt

/** Dynamic Material You schemes on Android 12+, the app fallback below. */
private fun widgetColorSchemes(context: Context): Pair<ColorScheme, ColorScheme> =
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
        dynamicLightColorScheme(context) to dynamicDarkColorScheme(context)
    } else {
        FallbackLightScheme to FallbackDarkScheme
    }

/** Wraps every widget in the dynamic Material 3 roles (Android 12+) or the app fallback. */
@Composable
fun RegenschirmWidgetTheme(content: @Composable () -> Unit) {
    val (light, dark) = widgetColorSchemes(LocalContext.current)
    GlanceTheme(colors = ColorProviders(light, dark)) {
        content()
    }
}

/** Day/night surface colors for a widget, optionally tinted (weather backdrop / AQI). */
data class WidgetSurfacePalette(
    val container: ColorProvider,
    val strip: ColorProvider,
    val onSurface: ColorProvider,
    val onMuted: ColorProvider,
)

fun weatherWidgetTint(icon: String?): Pair<Color, Float> {
    val backdrop = backdropForIcon(icon)
    return backdrop.tint to (backdrop.alpha + 0.10f)
}

@Composable
fun widgetSurfacePalette(
    tint: Color? = null,
    tintAlpha: Float = 0.16f,
    civilAlert: Boolean = false,
): WidgetSurfacePalette {
    val context = LocalContext.current
    val (light, dark) = widgetColorSchemes(context)
    if (civilAlert) {
        return WidgetSurfacePalette(
            container = GlanceTheme.colors.errorContainer,
            strip = DayNightColorProvider(
                day = Color.Black.copy(alpha = 0.08f).compositeOver(light.errorContainer),
                night = Color.White.copy(alpha = 0.10f).compositeOver(dark.errorContainer),
            ),
            onSurface = GlanceTheme.colors.onErrorContainer,
            onMuted = GlanceTheme.colors.onErrorContainer,
        )
    }
    val highContrast = isHighContrast(context)
    val dayBase = light.surfaceContainerLow
    val nightBase = dark.surfaceContainer
    val dayBg = if (!highContrast && tint != null) {
        tint.copy(alpha = tintAlpha.coerceIn(0f, 0.30f)).compositeOver(dayBase)
    } else {
        dayBase
    }
    val nightBg = if (!highContrast && tint != null) {
        tint.copy(alpha = (tintAlpha + 0.06f).coerceIn(0f, 0.36f)).compositeOver(nightBase)
    } else {
        nightBase
    }
    val dayStrip = Color.Black.copy(alpha = 0.055f).compositeOver(dayBg)
    val nightStrip = Color.White.copy(alpha = 0.075f).compositeOver(nightBg)
    return WidgetSurfacePalette(
        container = DayNightColorProvider(day = dayBg, night = nightBg),
        strip = DayNightColorProvider(day = dayStrip, night = nightStrip),
        onSurface = DayNightColorProvider(day = light.onSurface, night = dark.onSurface),
        onMuted = DayNightColorProvider(day = light.onSurfaceVariant, night = dark.onSurfaceVariant),
    )
}

/**
 * Shared 28 dp rounded M3 container. Normally the (optionally tinted) day/night
 * surface; red tonal surface for civil alerts. Content receives the palette.
 */
@Composable
fun ExpressiveWidgetBox(
    civilAlert: Boolean,
    onClick: Action,
    tintColor: Color? = null,
    tintAlpha: Float = 0.16f,
    verticalAlignment: Alignment.Vertical = Alignment.Top,
    horizontalAlignment: Alignment.Horizontal = Alignment.Start,
    padding: Dp = 14.dp,
    cornerRadius: Dp = 28.dp,
    content: @Composable ColumnScope.(WidgetSurfacePalette) -> Unit,
) {
    val palette = widgetSurfacePalette(
        tint = tintColor, tintAlpha = tintAlpha, civilAlert = civilAlert,
    )
    Box(
        modifier = GlanceModifier
            .fillMaxSize()
            .appWidgetBackground()
            .cornerRadius(cornerRadius)
            .background(palette.container)
            .clickable(onClick)
            .padding(padding),
    ) {
        Column(
            modifier = GlanceModifier.fillMaxSize(),
            verticalAlignment = verticalAlignment,
            horizontalAlignment = horizontalAlignment,
        ) {
            content(palette)
        }
    }
}

/** Opaque inset surface giving forecast strips real M3 depth. */
@Composable
fun WidgetSurfaceStrip(
    background: ColorProvider,
    modifier: GlanceModifier = GlanceModifier,
    content: @Composable () -> Unit,
) {
    Box(
        modifier = modifier
            .cornerRadius(18.dp)
            .background(background)
            .padding(horizontal = 8.dp, vertical = 8.dp),
        contentAlignment = Alignment.Center,
        content = content,
    )
}

/** System dark mode for widget-internal bitmaps (Glance has no LocalConfiguration). */
@Composable
fun widgetIsDark(): Boolean {
    val context = LocalContext.current
    return (context.resources.configuration.uiMode and
        android.content.res.Configuration.UI_MODE_NIGHT_MASK) ==
        android.content.res.Configuration.UI_MODE_NIGHT_YES
}

@Composable
fun WidgetText(
    text: String,
    civilAlert: Boolean = false,
    style: TextStyle = TextStyle(),
    maxLines: Int = 1,
    color: ColorProvider? = null,
    modifier: GlanceModifier = GlanceModifier,
) {
    Text(
        text = text,
        modifier = modifier,
        maxLines = maxLines,
        style = style.copy(
            color = color ?: if (civilAlert) {
                GlanceTheme.colors.onErrorContainer
            } else {
                GlanceTheme.colors.onSurface
            },
        ),
    )
}

fun widgetTempStyle(fontSize: Int = 32) = TextStyle(
    fontSize = fontSize.sp,
    fontWeight = FontWeight.Bold,
)

fun widgetLabelStyle(
    fontSize: Int = 12,
    weight: FontWeight = FontWeight.Normal,
    align: TextAlign? = null,
) = TextStyle(
    fontSize = fontSize.sp,
    fontWeight = weight,
    textAlign = align ?: TextAlign.Start,
)

/** "Bielefeld, Nordrhein-Westfalen, Deutschland" -> "Bielefeld" for narrow widgets. */
fun shortPlace(place: String?): String {
    val short = place?.substringBefore(",")?.trim().orEmpty()
    return short.ifEmpty { place?.trim().orEmpty() }
}

/** Compact whole-degree temperature ("12,5 °C" -> "13°", "277,6 K" -> "278 K") for narrow widget columns. */
fun shortTemp(tempText: String?): String {
    val text = tempText?.trim().orEmpty()
    if (text.isEmpty() || text == "–") return "–"
    val match = Regex("""^(-?[0-9]+(?:[.,][0-9]+)?)\s*(.*)$""").find(text) ?: return text
    val value = match.groupValues[1].replace(',', '.').toDoubleOrNull() ?: return text
    val suffix = match.groupValues[2].trim()
    val rounded = value.roundToInt()
    return if (suffix.isEmpty() || suffix == "°C") "$rounded°" else "$rounded $suffix"
}

/** Small rounded accent pill carrying a status / nowcast label. */
@Composable
fun WidgetPill(text: String, background: ColorProvider, foreground: ColorProvider) {
    Box(
        modifier = GlanceModifier
            .cornerRadius(12.dp)
            .background(background)
            .padding(horizontal = 9.dp, vertical = 3.dp),
    ) {
        Text(
            text = text,
            maxLines = 1,
            style = TextStyle(fontSize = 11.sp, fontWeight = FontWeight.Medium).copy(color = foreground),
        )
    }
}

/** Deep link into the app: metric detail and/or radar playback. */
fun openAppAction(metricKind: String? = null, focusRadar: Boolean = false): Action {
    val params = mutableListOf<ActionParameters.Pair<*>>()
    metricKind?.let {
        params += ActionParameters.Key<String>(MainActivity.EXTRA_METRIC_KIND) to it
    }
    if (focusRadar) {
        params += ActionParameters.Key<Boolean>(MainActivity.EXTRA_FOCUS_RADAR) to true
    }
    return actionStartActivity<MainActivity>(actionParametersOf(*params.toTypedArray()))
}

/**
 * One shared snapshot for all five widgets. A refresh of several widgets in
 * quick succession fetches once, then reuses the answer for 30 seconds.
 */
object WidgetDataCache {
    private val mutex = Mutex()
    private val lock = Any()
    private val generation = java.util.concurrent.atomic.AtomicLong(0)
    private var cached: FfiWidgetSnapshot? = null
    private var cachedAt = 0L
    private var cachedHasRadar = false

    /** Drop the cached snapshot (location/settings changed); next get() refetches. */
    fun invalidate() {
        synchronized(lock) {
            generation.incrementAndGet()
            cached = null
            cachedAt = 0L
            cachedHasRadar = false
        }
    }

    /**
     * `includeRadarImage` is only requested by the radar widget; the other
     * widgets reuse a snapshot that already carries the radar frames.
     */
    suspend fun get(
        context: Context,
        maxAgeMs: Long = 30_000L,
        includeRadarImage: Boolean = false,
        nowMs: () -> Long = SystemClock::elapsedRealtime,
        fetcher: suspend (Boolean) -> FfiWidgetSnapshot? = { withRadar ->
            fetchWidgetSnapshot(context, includeRadarImage = withRadar)
        },
    ): FfiWidgetSnapshot? = mutex.withLock {
        // A location/settings change during the fetch must not publish the old
        // city, so retry once against the new generation instead of returning
        // null (which would blank every widget).
        repeat(2) {
            val startGen = synchronized(lock) {
                val current = cached
                if (current != null &&
                    nowMs() - cachedAt <= maxAgeMs &&
                    (!includeRadarImage || cachedHasRadar)
                ) {
                    return@withLock current
                }
                generation.get()
            }
            val fresh = fetcher(includeRadarImage)
            synchronized(lock) {
                if (startGen == generation.get()) {
                    if (fresh != null) {
                        cached = fresh
                        cachedAt = nowMs()
                        cachedHasRadar = includeRadarImage
                    }
                    return@withLock fresh ?: cached
                }
            }
        }
        null
    }
}

/** Rain accent (app-icon sky blue) and its readable dark text color. */
val WidgetSkyBlue = ColorProvider(Color(0xFF38BDF8))
val WidgetOnSkyBlue = ColorProvider(Color(0xFF0B2A3D))
val WidgetStormOrange = ColorProvider(Color(0xFFF97316))
val WidgetOnStormOrange = ColorProvider(Color.White)

/** Readable text color on a saturated background color (luminance-based). */
fun onSaturatedColor(color: Color): Color {
    val luminance = 0.299f * color.red + 0.587f * color.green + 0.114f * color.blue
    return if (luminance > 0.45f) Color(0xFF10261A) else Color.White
}
