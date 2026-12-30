/**
 * Per-widget configuration screen for [RadarWidget]: animation toggle, custom
 * relative time range (-2 h .. +2 h around now) and top overlay choice
 * (North marker vs current weather). Saves through [RadarWidgetConfigStore],
 * prefetches the matching snapshot and asks the placed widget to redraw.
 */
package io.github.bartkrauler.regenschirm

import android.appwidget.AppWidgetManager
import android.content.Intent
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.RangeSlider
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.glance.appwidget.GlanceAppWidgetManager
import androidx.glance.appwidget.updateAll
import androidx.lifecycle.lifecycleScope
import io.github.bartkrauler.regenschirm.ui.theme.FallbackDarkScheme
import io.github.bartkrauler.regenschirm.ui.theme.FallbackLightScheme
import io.github.bartkrauler.regenschirm.widget.WidgetDataCache
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlin.math.roundToInt

/** Formats a relative offset like "-2 h", "+15 min" or "Now". */
internal fun formatRadarOffset(
    minutes: Int,
    nowLabel: String,
    hoursShort: String,
    minutesShort: String,
): String {
    if (minutes == 0) return nowLabel
    val sign = if (minutes > 0) "+" else "-"
    val abs = kotlin.math.abs(minutes)
    val hours = abs / 60
    val mins = abs % 60
    return when {
        hours == 0 -> "$sign$mins $minutesShort"
        mins == 0 -> "$sign$hours $hoursShort"
        else -> "$sign$hours $hoursShort $mins $minutesShort"
    }
}

/** Formats a relative widget range like "-1 h → +1 h" or "Now → +2 h". */
internal fun formatRadarRange(
    startOffsetMin: Int,
    endOffsetMin: Int,
    nowLabel: String,
    hoursShort: String,
    minutesShort: String,
): String = "${formatRadarOffset(startOffsetMin, nowLabel, hoursShort, minutesShort)} → " +
    formatRadarOffset(endOffsetMin, nowLabel, hoursShort, minutesShort)

/**
 * Clamps the left thumb to [-120, 0] and the right thumb to [0, 120] on a
 * 15-minute grid. When both land on 0, nudges the side that was dragged to
 * keep a 15-minute span.
 */
internal fun adjustRadarRange(
    rawStartMin: Int,
    rawEndMin: Int,
    previousStartMin: Int,
    previousEndMin: Int,
): Pair<Int, Int> {
    var start = RadarWidgetConfig.snapOffset(rawStartMin)
        .coerceIn(RadarWidgetConfig.MIN_OFFSET_MIN, 0)
    var end = RadarWidgetConfig.snapOffset(rawEndMin)
        .coerceIn(0, RadarWidgetConfig.MAX_OFFSET_MIN)
    if (start == 0 && end == 0) {
        val startChanged = start != previousStartMin
        val endChanged = end != previousEndMin
        if (startChanged && !endChanged) {
            start = -RadarWidgetConfig.STEP_MIN
        } else {
            end = RadarWidgetConfig.STEP_MIN
        }
    }
    return start to end
}

/** Survives configuration changes so rotation keeps unsaved edits intact. */
private val radarConfigSaver = listSaver<RadarWidgetConfig, Any>(
    save = { listOf(it.animate, it.startOffsetMin, it.endOffsetMin, it.topOverlay.key) },
    restore = {
        RadarWidgetConfig(
            animate = it[0] as Boolean,
            startOffsetMin = it[1] as Int,
            endOffsetMin = it[2] as Int,
            topOverlay = RadarTopOverlay.fromKey(it[3] as String),
        )
    },
)

class RadarWidgetConfigActivity : ComponentActivity() {
    private var saving by mutableStateOf(false)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setResult(RESULT_CANCELED)
        val appWidgetId = intent?.getIntExtra(
            AppWidgetManager.EXTRA_APPWIDGET_ID,
            AppWidgetManager.INVALID_APPWIDGET_ID,
        ) ?: AppWidgetManager.INVALID_APPWIDGET_ID
        if (appWidgetId == AppWidgetManager.INVALID_APPWIDGET_ID) {
            finish()
            return
        }
        enableEdgeToEdge()
        val initialConfig = RadarWidgetConfigStore.get(this, appWidgetId)
        setContent {
            val dark = isSystemInDarkTheme()
            val context = LocalContext.current
            val scheme = when {
                Build.VERSION.SDK_INT >= Build.VERSION_CODES.S ->
                    if (dark) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context)
                dark -> FallbackDarkScheme
                else -> FallbackLightScheme
            }
            MaterialTheme(colorScheme = scheme) {
                RadarWidgetConfigScreen(
                    initialConfig = initialConfig,
                    saving = saving,
                    onCancel = { finish() },
                    onSave = { config -> saveConfig(appWidgetId, config) },
                )
            }
        }
    }

    private fun saveConfig(appWidgetId: Int, config: RadarWidgetConfig) {
        if (saving) return
        saving = true
        val normalized = config.normalized()
        val appContext = applicationContext
        lifecycleScope.launch {
            try {
                withContext(Dispatchers.IO) {
                    val request = normalized.toFfiRequest()
                    try {
                        WidgetDataCache.getForRequest(appContext, radarRequest = request)
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                        // The widget redraw falls back to its cached/offline rendering.
                    }
                    // Save only after the fetch resolves: cancelling/Back during
                    // the fetch must not overwrite prefs or orphan keys.
                    RadarWidgetConfigStore.save(applicationContext, appWidgetId, normalized)
                    try {
                        val glanceId = GlanceAppWidgetManager(appContext).getGlanceIdBy(appWidgetId)
                        RadarWidget().update(appContext, glanceId)
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                        runCatching { RadarWidget().updateAll(appContext) }
                    }
                }
                setResult(RESULT_OK, Intent().putExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, appWidgetId))
                finish()
            } finally {
                saving = false
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
private fun RadarWidgetConfigScreen(
    initialConfig: RadarWidgetConfig,
    saving: Boolean,
    onCancel: () -> Unit,
    onSave: (RadarWidgetConfig) -> Unit,
) {
    var config by rememberSaveable(stateSaver = radarConfigSaver) {
        mutableStateOf(initialConfig.normalized())
    }
    val nowLabel = stringResource(R.string.widget_radar_config_now)
    val hoursShort = stringResource(R.string.widget_radar_config_hours_short)
    val minutesShort = stringResource(R.string.widget_radar_config_minutes_short)
    val presets = listOf(
        -120 to 0,
        -60 to 60,
        0 to 60,
        0 to 120,
        -120 to 120,
    )
    val overlayOptions = listOf(
        RadarTopOverlay.NORTH to stringResource(R.string.widget_radar_config_top_north),
        RadarTopOverlay.WEATHER to stringResource(R.string.widget_radar_config_top_weather),
    )

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text(stringResource(R.string.widget_radar_config_title)) },
                navigationIcon = {
                    IconButton(onClick = onCancel) {
                        Icon(
                            Icons.Filled.Close,
                            contentDescription = stringResource(R.string.widget_radar_config_close),
                        )
                    }
                },
            )
        },
    ) { padding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(20.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        stringResource(R.string.widget_radar_config_animate_title),
                        style = MaterialTheme.typography.titleMedium,
                    )
                    Spacer(Modifier.height(2.dp))
                    Text(
                        stringResource(R.string.widget_radar_config_animate_summary),
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                Spacer(Modifier.width(12.dp))
                Switch(
                    checked = config.animate,
                    onCheckedChange = { config = config.copy(animate = it) },
                )
            }

            if (config.animate) {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(
                        stringResource(R.string.widget_radar_config_time_range),
                        style = MaterialTheme.typography.titleMedium,
                    )
                    Text(
                        formatRadarRange(
                            config.startOffsetMin,
                            config.endOffsetMin,
                            nowLabel,
                            hoursShort,
                            minutesShort,
                        ),
                        style = MaterialTheme.typography.bodyLarge,
                        fontWeight = FontWeight.SemiBold,
                    )
                    RangeSlider(
                        value = config.startOffsetMin.toFloat()..config.endOffsetMin.toFloat(),
                        onValueChange = { range ->
                            val (start, end) = adjustRadarRange(
                                range.start.roundToInt(),
                                range.endInclusive.roundToInt(),
                                config.startOffsetMin,
                                config.endOffsetMin,
                            )
                            if (start != config.startOffsetMin || end != config.endOffsetMin) {
                                config = config.copy(startOffsetMin = start, endOffsetMin = end)
                            }
                        },
                        valueRange = RadarWidgetConfig.MIN_OFFSET_MIN.toFloat()..
                            RadarWidgetConfig.MAX_OFFSET_MIN.toFloat(),
                        steps = (RadarWidgetConfig.MAX_OFFSET_MIN - RadarWidgetConfig.MIN_OFFSET_MIN) /
                            RadarWidgetConfig.STEP_MIN - 1,
                    )
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        Text(
                            formatRadarOffset(
                                RadarWidgetConfig.MIN_OFFSET_MIN, nowLabel, hoursShort, minutesShort,
                            ),
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Text(
                            nowLabel,
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Text(
                            formatRadarOffset(
                                RadarWidgetConfig.MAX_OFFSET_MIN, nowLabel, hoursShort, minutesShort,
                            ),
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        presets.forEach { (start, end) ->
                            FilterChip(
                                selected = config.startOffsetMin == start && config.endOffsetMin == end,
                                onClick = {
                                    config = config.copy(
                                        startOffsetMin = start,
                                        endOffsetMin = end,
                                    ).normalized()
                                },
                                label = {
                                    Text(
                                        formatRadarRange(
                                            start, end, nowLabel, hoursShort, minutesShort,
                                        ),
                                    )
                                },
                            )
                        }
                    }
                    Text(
                        stringResource(R.string.widget_radar_config_past_fallback_note),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }

            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(
                    stringResource(R.string.widget_radar_config_top_display),
                    style = MaterialTheme.typography.titleMedium,
                )
                SingleChoiceSegmentedButtonRow(modifier = Modifier.fillMaxWidth()) {
                    overlayOptions.forEachIndexed { index, (overlay, label) ->
                        SegmentedButton(
                            selected = config.topOverlay == overlay,
                            onClick = { config = config.copy(topOverlay = overlay) },
                            shape = SegmentedButtonDefaults.itemShape(
                                index = index,
                                count = overlayOptions.size,
                            ),
                            label = { Text(label) },
                        )
                    }
                }
            }

            Button(
                onClick = { onSave(config) },
                enabled = !saving,
                modifier = Modifier.fillMaxWidth(),
            ) {
                if (saving) {
                    CircularProgressIndicator(
                        modifier = Modifier.size(18.dp),
                        strokeWidth = 2.dp,
                        color = LocalContentColor.current,
                    )
                    Spacer(Modifier.width(8.dp))
                }
                Text(stringResource(R.string.widget_radar_config_save))
            }
        }
    }
}
