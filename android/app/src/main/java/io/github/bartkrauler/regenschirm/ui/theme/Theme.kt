package io.github.bartkrauler.regenschirm.ui.theme

import android.app.Activity
import android.os.Build
import android.provider.Settings
import androidx.compose.foundation.background
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.SideEffect
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.core.view.WindowCompat

/** Weather backdrop mirroring the Linux window tints (see `ui/mod.rs`). */
enum class WeatherBackdrop(val tint: Color, val alpha: Float) {
    ClearDay(Color(0xFF38BDF8), 0.11f),
    ClearNight(Color(0xFF1D4ED8), 0.13f),
    Cloudy(Color(0xFF64748B), 0.10f),
    Fog(Color(0xFF94A3B8), 0.11f),
    Rain(Color(0xFF0284C7), 0.12f),
    Snow(Color(0xFF7DD3FC), 0.13f),
    Storm(Color(0xFF6366F1), 0.14f),
    CivilAlert(Color(0xFFDC2626), 0.26f),
}

fun backdropForIcon(icon: String?): WeatherBackdrop = when (icon) {
    "clear-day", "partly-cloudy-day" -> WeatherBackdrop.ClearDay
    "clear-night", "partly-cloudy-night" -> WeatherBackdrop.ClearNight
    "fog" -> WeatherBackdrop.Fog
    "rain", "sleet" -> WeatherBackdrop.Rain
    "snow" -> WeatherBackdrop.Snow
    "thunderstorm", "hail" -> WeatherBackdrop.Storm
    else -> WeatherBackdrop.Cloudy
}

// Neutral sky-blue fallback for Android < 12; Android 12+ uses Material You dynamic color.
internal val FallbackDarkScheme = darkColorScheme(
    primary = Color(0xFF99C1F1),
    onPrimary = Color(0xFF003258),
    primaryContainer = Color(0xFF1A4978),
    onPrimaryContainer = Color(0xFFD1E4FF),
    secondary = Color(0xFFBBC7DB),
    onSecondary = Color(0xFF253140),
    secondaryContainer = Color(0xFF3B4858),
    onSecondaryContainer = Color(0xFFD7E3F7),
)

internal val FallbackLightScheme = lightColorScheme(
    primary = Color(0xFF1C71D8),
    onPrimary = Color.White,
    primaryContainer = Color(0xFFD1E4FF),
    onPrimaryContainer = Color(0xFF001D36),
    secondary = Color(0xFF535F70),
    onSecondary = Color.White,
    secondaryContainer = Color(0xFFD7E3F7),
    onSecondaryContainer = Color(0xFF101C2B),
)

/** Android high-text-contrast accessibility setting, shared by theme, banners and tiles. */
fun isHighContrast(context: android.content.Context): Boolean = runCatching {
    Settings.Secure.getInt(
        context.contentResolver,
        "high_text_contrast_enabled",
        0,
    ) == 1
}.getOrDefault(false)

@Composable
fun RegenschirmTheme(
    colorSchemeSetting: String,
    weatherBackground: Boolean,
    backdropIcon: String?,
    hasActiveCivilAlert: Boolean = false,
    content: @Composable () -> Unit,
) {
    val context = LocalContext.current
    val dark = when (colorSchemeSetting) {
        "dark" -> true
        "light" -> false
        else -> isSystemInDarkTheme()
    }
    val scheme = when {
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.S ->
            if (dark) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context)
        dark -> FallbackDarkScheme
        else -> FallbackLightScheme
    }
    val highContrast = isHighContrast(context)

    val view = LocalView.current
    if (!view.isInEditMode) {
        SideEffect {
            val window = (view.context as? Activity)?.window ?: return@SideEffect
            val controller = WindowCompat.getInsetsController(window, view)
            controller.isAppearanceLightStatusBars = !dark
            controller.isAppearanceLightNavigationBars = !dark
        }
    }

    MaterialTheme(colorScheme = scheme) {
        CompositionLocalProvider(LocalContentColor provides MaterialTheme.colorScheme.onBackground) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(MaterialTheme.colorScheme.background),
            ) {
                val civil = hasActiveCivilAlert && !highContrast
                if (civil) {
                    Box(
                        modifier = Modifier
                            .fillMaxSize()
                            .background(
                                WeatherBackdrop.CivilAlert.tint.copy(
                                    alpha = if (dark) 0.30f else 0.26f,
                                ),
                            ),
                    )
                } else if (weatherBackground && !highContrast) {
                    val backdrop = backdropForIcon(backdropIcon)
                    Box(
                        modifier = Modifier
                            .fillMaxSize()
                            .background(backdrop.tint.copy(alpha = backdrop.alpha)),
                    )
                }
                content()
            }
        }
    }
}
