/**
 * Watch home screen: a rotary-scrollable LazyColumn with a full-screen weather
 * hero followed by half-screen preview pills (warnings, report, hourly, days,
 * radar, measurements, history). Pull-to-refresh is implemented as a custom
 * nested-scroll offset because Wear's LazyColumn has no built-in one; radar
 * previews and history are warmed lazily by [WearViewModel].
 */
package io.github.bartkrauler.regenschirm.wear

import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animate
import androidx.compose.animation.core.spring
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.Velocity
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.wear.compose.foundation.requestFocusOnHierarchyActive
import androidx.wear.compose.foundation.rotary.RotaryScrollableDefaults
import androidx.wear.compose.foundation.rotary.rotaryScrollable
import androidx.wear.compose.material3.Button
import androidx.wear.compose.material3.Card
import androidx.wear.compose.material3.CardDefaults
import androidx.wear.compose.material3.CircularProgressIndicator
import androidx.wear.compose.material3.Icon
import androidx.wear.compose.material3.MaterialTheme
import androidx.wear.compose.material3.ScreenScaffold
import androidx.wear.compose.material3.Text
import io.github.bartkrauler.regenschirm.core.conditionMsgid
import io.github.bartkrauler.regenschirm.core.metricIconRes
import io.github.bartkrauler.regenschirm.core.weatherIconRes
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.regenschirm_ffi.FfiAlert
import uniffi.regenschirm_ffi.FfiDailyRow
import uniffi.regenschirm_ffi.FfiDashboardSnapshot
import uniffi.regenschirm_ffi.FfiHistoryModel
import uniffi.regenschirm_ffi.FfiHourlyRecord
import uniffi.regenschirm_ffi.FfiMetricKind
import uniffi.regenschirm_ffi.FfiMetricTile

internal data class HomeItemHeights(val heroDp: Float, val pillDp: Float)

/**
 * The hero fills the full screen (its content keeps clear of the time text),
 * so no pill peeks in on launch. Content pills are half the full screen height
 * minus half of the shared gap, so two pills plus the gap fill one screen.
 */
internal fun homeItemHeights(
    screenHeightDp: Float,
    spacingDp: Float,
): HomeItemHeights {
    val screen = screenHeightDp.coerceAtLeast(0f)
    return HomeItemHeights(
        heroDp = screen,
        pillDp = ((screen - spacingDp) / 2f).coerceAtLeast(0f),
    )
}

internal fun nextPullOffset(currentPx: Float, availablePx: Float, thresholdPx: Float): Float {
    if (thresholdPx <= 0f) return 0f
    return (currentPx + availablePx * 0.45f).coerceIn(0f, thresholdPx * 1.5f)
}

internal fun shouldTriggerRefresh(
    pullOffsetPx: Float,
    thresholdPx: Float,
    refreshing: Boolean,
): Boolean = !refreshing && thresholdPx > 0f && pullOffsetPx >= thresholdPx

internal fun pullRefreshProgress(pullOffsetPx: Float, thresholdPx: Float): Float =
    if (thresholdPx <= 0f) 0f else (pullOffsetPx / thresholdPx).coerceIn(0f, 1f)

private val HomeItemSpacing = 8.dp
private val HomeSideInset = 4.dp

@Composable
internal fun WearHomePage(
    viewModel: WearViewModel,
    snapshot: FfiDashboardSnapshot?,
    loading: Boolean,
    refreshing: Boolean,
    onOpen: (WearRoute) -> Unit,
    onWarnings: () -> Unit,
    onReport: () -> Unit,
) {
    val listState = rememberLazyListState()
    val focusRequester = remember { FocusRequester() }
    val rotaryBehavior = RotaryScrollableDefaults.behavior(listState)
    if (snapshot == null) {
        ScreenScaffold(scrollState = listState) { contentPadding ->
            LazyColumn(
                state = listState,
                modifier = Modifier
                    .fillMaxSize()
                    .requestFocusOnHierarchyActive()
                    .rotaryScrollable(behavior = rotaryBehavior, focusRequester = focusRequester),
                contentPadding = contentPadding,
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                item {
                    Column(horizontalAlignment = Alignment.CenterHorizontally) {
                        if (loading) {
                            CircularProgressIndicator()
                        } else {
                            Text(
                                text = viewModel.tr("Could not load current weather"),
                                textAlign = TextAlign.Center,
                            )
                            Spacer(modifier = Modifier.height(8.dp))
                            Button(onClick = { viewModel.refresh() }) {
                                Text(viewModel.tr("Refresh"))
                            }
                        }
                    }
                }
            }
        }
        return
    }

    val activeAlerts = remember(snapshot.alerts) { snapshot.alerts.filterNot { it.isCancel } }
    val reportHeadline = snapshot.reportHeadline?.takeIf { it.isNotBlank() }
    val showWarnings = activeAlerts.isNotEmpty()
    val showReport = reportHeadline != null

    val pullOffset = remember { mutableFloatStateOf(0f) }
    val scope = rememberCoroutineScope()
    val thresholdPx = with(LocalDensity.current) { 56.dp.toPx() }
    val refreshingState = rememberUpdatedState(refreshing)
    val onRefreshState = rememberUpdatedState(viewModel::refresh)
    val pullConnection = remember {
        object : NestedScrollConnection {
            override fun onPreScroll(available: Offset, source: NestedScrollSource): Offset {
                if (available.y < 0f && pullOffset.floatValue > 0f) {
                    val previous = pullOffset.floatValue
                    val next = (previous + available.y).coerceAtLeast(0f)
                    pullOffset.floatValue = next
                    return Offset(0f, next - previous)
                }
                return Offset.Zero
            }

            override fun onPostScroll(
                consumed: Offset,
                available: Offset,
                source: NestedScrollSource,
            ): Offset {
                if (source != NestedScrollSource.UserInput || available.y <= 0f) return Offset.Zero
                if (pullOffset.floatValue <= 0f &&
                    (listState.firstVisibleItemIndex != 0 || listState.firstVisibleItemScrollOffset != 0)
                ) {
                    return Offset.Zero
                }
                if (refreshingState.value) return Offset.Zero
                pullOffset.floatValue = nextPullOffset(
                    currentPx = pullOffset.floatValue,
                    availablePx = available.y,
                    thresholdPx = thresholdPx,
                )
                return Offset(0f, available.y)
            }

            override suspend fun onPreFling(available: Velocity): Velocity {
                val current = pullOffset.floatValue
                if (current <= 0f) return Velocity.Zero
                if (shouldTriggerRefresh(current, thresholdPx, refreshingState.value)) {
                    onRefreshState.value.invoke()
                }
                scope.launch {
                    animate(
                        initialValue = current,
                        targetValue = 0f,
                        animationSpec = spring(stiffness = Spring.StiffnessMediumLow),
                    ) { value, _ -> pullOffset.floatValue = value }
                }
                return Velocity(0f, available.y)
            }
        }
    }
    val showIndicator by remember {
        derivedStateOf { refreshingState.value || pullOffset.floatValue > 0f }
    }

    ScreenScaffold(scrollState = listState) { contentPadding ->
        val screenHeightDp = LocalConfiguration.current.screenHeightDp.toFloat()
        val topInset = contentPadding.calculateTopPadding()
        val sideInset = HomeSideInset
        val heights = remember(screenHeightDp) {
            homeItemHeights(
                screenHeightDp = screenHeightDp,
                spacingDp = HomeItemSpacing.value,
            )
        }
        val heroHeight = heights.heroDp.dp
        val pillHeight = heights.pillDp.dp

        Box(modifier = Modifier.fillMaxSize()) {
            LazyColumn(
                state = listState,
                modifier = Modifier
                    .fillMaxSize()
                    .graphicsLayer { translationY = pullOffset.floatValue }
                    .nestedScroll(pullConnection)
                    .requestFocusOnHierarchyActive()
                    .rotaryScrollable(behavior = rotaryBehavior, focusRequester = focusRequester),
                contentPadding = PaddingValues(bottom = contentPadding.calculateBottomPadding()),
                verticalArrangement = Arrangement.spacedBy(HomeItemSpacing),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                item(key = "hero") {
                    HeroSection(
                        viewModel = viewModel,
                        snapshot = snapshot,
                        topInset = topInset,
                        minHeight = heroHeight,
                    )
                }
                snapshot.alertsNote?.let { note ->
                    item(key = "alerts-note") {
                        Text(
                            text = note,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            textAlign = TextAlign.Center,
                            modifier = Modifier.padding(horizontal = sideInset),
                        )
                    }
                }
                if (showWarnings) {
                    item(key = "warnings") {
                        WarningsPreviewPill(
                            viewModel = viewModel,
                            warning = activeAlerts.first(),
                            extraCount = activeAlerts.size - 1,
                            height = pillHeight,
                            onClick = onWarnings,
                            modifier = Modifier.padding(horizontal = sideInset),
                        )
                    }
                }
                if (showReport) {
                    item(key = "report") {
                        ReportPreviewPill(
                            viewModel = viewModel,
                            headline = reportHeadline.orEmpty(),
                            height = pillHeight,
                            onClick = onReport,
                            modifier = Modifier.padding(horizontal = sideInset),
                        )
                    }
                }
                if (snapshot.hourly.isNotEmpty()) {
                    item(key = "hourly") {
                        HourlyPreviewPill(
                            viewModel = viewModel,
                            hourly = snapshot.hourly,
                            height = pillHeight,
                            onClick = { onOpen(WearRoute.Hourly) },
                            modifier = Modifier.padding(horizontal = sideInset),
                        )
                    }
                }
                if (snapshot.daily.isNotEmpty()) {
                    item(key = "days") {
                        DaysPreviewPill(
                            viewModel = viewModel,
                            daily = snapshot.daily,
                            height = pillHeight,
                            onClick = { onOpen(WearRoute.Daily) },
                            modifier = Modifier.padding(horizontal = sideInset),
                        )
                    }
                }
                if (snapshot.capabilities.radar) {
                    item(key = "radar") {
                        RadarHomeItem(
                            viewModel = viewModel,
                            height = pillHeight,
                            onClick = { onOpen(WearRoute.Radar) },
                            modifier = Modifier.padding(horizontal = sideInset),
                        )
                    }
                }
                if (snapshot.tiles.isNotEmpty()) {
                    item(key = "details") {
                        DetailsPreviewPill(
                            viewModel = viewModel,
                            tiles = snapshot.tiles,
                            height = pillHeight,
                            onClick = { onOpen(WearRoute.Measurements) },
                            modifier = Modifier.padding(horizontal = sideInset),
                        )
                    }
                }
                if (snapshot.capabilities.history) {
                    item(key = "history") {
                        HistoryHomeItem(
                            viewModel = viewModel,
                            height = pillHeight,
                            onClick = { onOpen(WearRoute.History) },
                            modifier = Modifier.padding(horizontal = sideInset),
                        )
                    }
                }
                item(key = "settings") {
                    Box(modifier = Modifier.padding(horizontal = sideInset)) {
                        ActionRow(
                            title = viewModel.tr("Settings"),
                            onClick = { onOpen(WearRoute.Settings) },
                        )
                    }
                }
                item(key = "bottom") {
                    Spacer(modifier = Modifier.height(contentPadding.calculateBottomPadding()))
                }
            }
            if (showIndicator) {
                Box(
                    modifier = Modifier
                        .align(Alignment.TopCenter)
                        .padding(top = (topInset - 2.dp).coerceAtLeast(0.dp))
                        .graphicsLayer {
                            val progress = if (refreshingState.value) {
                                1f
                            } else {
                                pullRefreshProgress(pullOffset.floatValue, thresholdPx)
                            }
                            alpha = progress
                            scaleX = 0.7f + 0.3f * progress
                            scaleY = scaleX
                        }
                        .size(28.dp)
                        .background(
                            MaterialTheme.colorScheme.surfaceContainerHigh.copy(alpha = 0.95f),
                            CircleShape,
                        ),
                    contentAlignment = Alignment.Center,
                ) {
                    CircularProgressIndicator(
                        modifier = Modifier.size(18.dp),
                        strokeWidth = 2.dp,
                    )
                }
            }
        }
    }
}

@Composable
private fun RadarHomeItem(
    viewModel: WearViewModel,
    height: Dp,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val state by viewModel.state.collectAsState()
    val frames = state.radarFrames
    if (frames.isEmpty()) return
    RadarPreviewPill(
        viewModel = viewModel,
        frames = frames,
        lat = state.lat,
        lon = state.lon,
        height = height,
        onClick = onClick,
        modifier = modifier,
    )
}

@Composable
private fun HistoryHomeItem(
    viewModel: WearViewModel,
    height: Dp,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val state by viewModel.state.collectAsState()
    val model = state.history
    when {
        model != null -> HistoryPill(
            viewModel = viewModel,
            model = model,
            height = height,
            onClick = onClick,
            modifier = modifier,
        )
        state.historyFailed -> HistoryPill(
            viewModel = viewModel,
            model = null,
            height = height,
            onClick = onClick,
            modifier = modifier,
        )
        else -> {
            // Load history only when the user scrolls near it, not during
            // startup while the first weather fetch is still running.
            LaunchedEffect(Unit) { viewModel.loadHistoryIfNeeded() }
        }
    }
}

@Composable
private fun HeroSection(
    viewModel: WearViewModel,
    snapshot: FfiDashboardSnapshot,
    topInset: Dp,
    minHeight: Dp,
    modifier: Modifier = Modifier,
) {
    val condition = snapshot.condition?.let { viewModel.tr(conditionMsgid(it)) }
    val theme = remember(snapshot.icon) { heroTheme(snapshot.icon) }
    val wind = listOfNotNull(snapshot.windText, snapshot.gustText?.let { "($it)" }).joinToString(" ")
    val tempText = snapshot.tempText ?: "–"
    val tempFont = if (tempText.length > 6) 34.sp else 42.sp
    val rainNowcast = snapshot.rainNowcast?.takeIf { it.isNotBlank() }
    val stormNowcast = snapshot.stormNowcast?.takeIf { it.isNotBlank() }
    val nowcastLines = if (rainNowcast != null && stormNowcast != null) 1 else 2
    Box(
        modifier = modifier
            .fillMaxWidth()
            .background(Brush.verticalGradient(listOf(theme.top, theme.bottom))),
    ) {
        Box(
            modifier = Modifier
                .align(Alignment.TopCenter)
                .offset(y = (-30).dp)
                .size(210.dp)
                .background(
                    Brush.radialGradient(
                        listOf(theme.accent.copy(alpha = 0.26f), Color.Transparent),
                    ),
                    CircleShape,
                ),
        )
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = minHeight)
                .padding(start = 6.dp, end = 6.dp, top = topInset + 4.dp, bottom = 8.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.Center,
        ) {
            Text(
                text = snapshot.place.ifBlank { viewModel.tr("Automatic") },
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
                color = Color.White.copy(alpha = 0.9f),
                textAlign = TextAlign.Center,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Spacer(modifier = Modifier.height(2.dp))
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.Center,
            ) {
                Box(
                    modifier = Modifier
                        .size(46.dp)
                        .background(theme.accent.copy(alpha = 0.16f), CircleShape),
                    contentAlignment = Alignment.Center,
                ) {
                    Image(
                        painter = painterResource(weatherIconRes(snapshot.icon)),
                        contentDescription = condition,
                        modifier = Modifier.size(36.dp),
                    )
                }
                Spacer(modifier = Modifier.width(6.dp))
                Text(
                    text = tempText,
                    fontSize = tempFont,
                    lineHeight = (tempFont.value + 2).sp,
                    fontWeight = FontWeight.Bold,
                    color = Color.White,
                    maxLines = 1,
                    softWrap = false,
                )
            }
            if (condition != null) {
                Text(
                    text = condition,
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.Medium,
                    color = Color.White,
                    textAlign = TextAlign.Center,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            Spacer(modifier = Modifier.height(6.dp))
            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                snapshot.todayMaxText?.let {
                    HeroChip(
                        symbol = "\u2191",
                        value = it,
                        tint = WearColorScheme.tertiary,
                        description = "${viewModel.tr("High")}: $it",
                    )
                }
                snapshot.todayMinText?.let {
                    HeroChip(
                        symbol = "\u2193",
                        value = it,
                        tint = WearColorScheme.primary,
                        description = "${viewModel.tr("Low")}: $it",
                    )
                }
            }
            snapshot.feelsLikeText?.let { feels ->
                Spacer(modifier = Modifier.height(3.dp))
                Text(
                    text = viewModel.tr("Feels like {temp}").replace("{temp}", feels),
                    style = MaterialTheme.typography.bodyMedium,
                    color = Color.White.copy(alpha = 0.78f),
                    textAlign = TextAlign.Center,
                    maxLines = 1,
                )
            }
            if (wind.isNotBlank()) {
                Spacer(modifier = Modifier.height(2.dp))
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Icon(
                        painter = painterResource(metricIconRes(FfiMetricKind.WIND)),
                        contentDescription = null,
                        tint = Color.White.copy(alpha = 0.78f),
                        modifier = Modifier.size(15.dp),
                    )
                    Spacer(modifier = Modifier.width(4.dp))
                    Text(
                        text = wind,
                        style = MaterialTheme.typography.bodyMedium,
                        color = Color.White.copy(alpha = 0.9f),
                        textAlign = TextAlign.Center,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
            rainNowcast?.let { nowcast ->
                Spacer(modifier = Modifier.height(5.dp))
                NowcastLine(nowcast, WearColorScheme.primary, maxLines = nowcastLines)
            }
            stormNowcast?.let { nowcast ->
                Spacer(modifier = Modifier.height(4.dp))
                NowcastLine(nowcast, WearColorScheme.error, maxLines = nowcastLines)
            }
        }
    }
}

@Composable
private fun HeroChip(symbol: String, value: String, tint: Color, description: String) {
    Row(
        modifier = Modifier
            .clearAndSetSemantics { contentDescription = description }
            .background(tint.copy(alpha = 0.16f), RoundedCornerShape(50))
            .padding(horizontal = 8.dp, vertical = 3.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = symbol,
            style = MaterialTheme.typography.labelSmall,
            color = tint,
            fontWeight = FontWeight.Bold,
        )
        Spacer(modifier = Modifier.width(3.dp))
        Text(
            text = value,
            style = MaterialTheme.typography.bodySmall,
            color = Color.White,
            fontWeight = FontWeight.SemiBold,
            maxLines = 1,
        )
    }
}

@Composable
private fun NowcastLine(text: String, tint: Color, maxLines: Int) {
    Text(
        text = text,
        style = MaterialTheme.typography.bodySmall,
        color = tint,
        textAlign = TextAlign.Center,
        maxLines = maxLines,
        overflow = TextOverflow.Ellipsis,
        modifier = Modifier
            .background(tint.copy(alpha = 0.12f), RoundedCornerShape(10.dp))
            .padding(horizontal = 8.dp, vertical = 3.dp),
    )
}

@Composable
private fun WarningsPreviewPill(
    viewModel: WearViewModel,
    warning: FfiAlert,
    extraCount: Int,
    height: Dp,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val error = MaterialTheme.colorScheme.error
    PreviewPill(
        title = viewModel.tr("Warnings"),
        onClick = onClick,
        modifier = modifier.height(height),
        accent = error,
        leading = {
            Text(
                text = "!",
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.Bold,
                color = error,
            )
        },
    ) {
        Text(
            text = buildString {
                append(warning.event.ifBlank { warning.headline })
                if (extraCount > 0) append("  +$extraCount")
            },
            style = MaterialTheme.typography.titleSmall,
            color = error,
            fontWeight = FontWeight.Bold,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
        if (warning.headline.isNotBlank() && warning.headline != warning.event) {
            Text(
                text = warning.headline,
                style = MaterialTheme.typography.bodySmall,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
        if (warning.validity.isNotBlank()) {
            Text(
                text = warning.validity,
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun ReportPreviewPill(
    viewModel: WearViewModel,
    headline: String,
    height: Dp,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val accent = MaterialTheme.colorScheme.tertiary
    PreviewPill(
        title = viewModel.tr("Weather report"),
        onClick = onClick,
        modifier = modifier.height(height),
        accent = accent,
        leading = {
            Text(
                text = "i",
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.Bold,
                color = accent,
            )
        },
    ) {
        Text(
            text = headline,
            style = MaterialTheme.typography.bodyMedium,
            fontWeight = FontWeight.SemiBold,
            maxLines = 3,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun HourlyPreviewPill(
    viewModel: WearViewModel,
    hourly: List<FfiHourlyRecord>,
    height: Dp,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val hours = remember(hourly) { hourly.take(4) }
    val icon = hours.firstOrNull()?.icon
    PreviewPill(
        title = viewModel.tr("Next 48 hours"),
        onClick = onClick,
        modifier = modifier.height(height),
        accent = MaterialTheme.colorScheme.primary,
        leading = {
            Image(
                painter = painterResource(weatherIconRes(icon)),
                contentDescription = null,
                modifier = Modifier.size(18.dp),
            )
        },
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            hours.forEach { hour ->
                Column(
                    modifier = Modifier.weight(1f),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    Text(
                        text = hour.timeText,
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Image(
                        painter = painterResource(weatherIconRes(hour.icon)),
                        contentDescription = null,
                        modifier = Modifier.size(20.dp),
                    )
                    Text(
                        text = hour.tempText ?: "–",
                        style = MaterialTheme.typography.bodyMedium,
                        fontWeight = FontWeight.Bold,
                        maxLines = 1,
                    )
                    hour.precipProb?.let { prob ->
                        Text(
                            text = "${prob.toInt()}%",
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.primary,
                            maxLines = 1,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun DaysPreviewPill(
    viewModel: WearViewModel,
    daily: List<FfiDailyRow>,
    height: Dp,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val days = remember(daily) { daily.take(3) }
    val icon = days.firstOrNull()?.icon
    PreviewPill(
        title = viewModel.tr("Next days"),
        onClick = onClick,
        modifier = modifier.height(height),
        accent = MaterialTheme.colorScheme.secondary,
        leading = {
            Image(
                painter = painterResource(weatherIconRes(icon)),
                contentDescription = null,
                modifier = Modifier.size(18.dp),
            )
        },
    ) {
        Column(
            modifier = Modifier.fillMaxWidth().weight(1f),
            verticalArrangement = Arrangement.SpaceEvenly,
        ) {
            days.forEachIndexed { index, day ->
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = if (index == 0) viewModel.tr("Today") else day.weekday,
                        style = MaterialTheme.typography.bodySmall,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    Image(
                        painter = painterResource(weatherIconRes(day.icon)),
                        contentDescription = null,
                        modifier = Modifier.size(16.dp),
                    )
                    Spacer(modifier = Modifier.width(4.dp))
                    Text(
                        text = day.tmaxText ?: "–",
                        style = MaterialTheme.typography.bodySmall,
                        fontWeight = FontWeight.Bold,
                        color = WearColorScheme.tertiary,
                        maxLines = 1,
                    )
                    Text(
                        text = " / ",
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Text(
                        text = day.tminText ?: "–",
                        style = MaterialTheme.typography.bodySmall,
                        color = WearColorScheme.primary,
                        maxLines = 1,
                    )
                }
            }
        }
    }
}

@Composable
private fun RadarPreviewPill(
    viewModel: WearViewModel,
    frames: List<String>,
    lat: Double?,
    lon: Double?,
    height: Dp,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    var preview by remember(frames, lat, lon) {
        mutableStateOf(viewModel.radarPreviewCached(frames, lat, lon)?.asImageBitmap())
    }
    LaunchedEffect(frames, lat, lon) {
        if (preview == null) {
            preview = withContext(Dispatchers.IO) {
                viewModel.radarPreview(frames, lat, lon)?.asImageBitmap()
            }
        }
    }
    val frameLabel = remember(frames) {
        frameLabel(
            frames.getOrNull(initialFrameIndex(frames)),
            viewModel::formatClock,
            viewModel::tr,
        )
    }
    val subtitle = listOfNotNull(frameLabel.takeIf { it.isNotBlank() }, "100 km")
        .joinToString(" \u00B7 ")
    Card(
        onClick = onClick,
        modifier = modifier.fillMaxWidth().height(height),
        contentPadding = PaddingValues(0.dp),
        colors = CardDefaults.cardColors(
            containerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
        ),
        border = BorderStroke(
            width = 1.dp,
            color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.55f),
        ),
    ) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(
                    Brush.linearGradient(
                        listOf(Color(0xFF12314D), Color(0xFF0A1624)),
                    ),
                ),
        ) {
            preview?.let { bitmap ->
                Image(
                    bitmap = bitmap,
                    contentDescription = null,
                    contentScale = ContentScale.Crop,
                    modifier = Modifier.fillMaxSize(),
                )
            }
            Column(
                modifier = Modifier
                    .align(Alignment.BottomStart)
                    .fillMaxWidth()
                    .background(
                        Brush.verticalGradient(
                            listOf(Color.Transparent, Color.Black.copy(alpha = 0.78f)),
                        ),
                    )
                    .padding(horizontal = 12.dp, vertical = 8.dp),
            ) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    LeadingBadge(accent = WearColorScheme.primary) {
                        Icon(
                            painter = painterResource(
                                metricIconRes(FfiMetricKind.PRECIPITATION),
                            ),
                            contentDescription = null,
                            tint = WearColorScheme.primary,
                            modifier = Modifier.size(17.dp),
                        )
                    }
                    Spacer(modifier = Modifier.width(8.dp))
                    Text(
                        text = viewModel.tr("Precipitation radar"),
                        style = MaterialTheme.typography.titleSmall,
                        fontWeight = FontWeight.Bold,
                        color = Color.White,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    Text(
                        text = "\u203A",
                        fontSize = 20.sp,
                        lineHeight = 20.sp,
                        color = Color.White,
                    )
                }
                Text(
                    text = subtitle,
                    style = MaterialTheme.typography.labelSmall,
                    color = Color.White.copy(alpha = 0.82f),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(start = 34.dp),
                )
            }
        }
    }
}

@Composable
private fun DetailsPreviewPill(
    viewModel: WearViewModel,
    tiles: List<FfiMetricTile>,
    height: Dp,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val shown = remember(tiles) { tiles.take(4) }
    val accent = MaterialTheme.colorScheme.primary
    PreviewPill(
        title = viewModel.tr("Details"),
        onClick = onClick,
        modifier = modifier.height(height),
        accent = accent,
        leading = {
            Icon(
                painter = painterResource(metricIconRes(shown.first().kind)),
                contentDescription = null,
                tint = accent,
                modifier = Modifier.size(17.dp),
            )
        },
    ) {
        Column(
            modifier = Modifier.fillMaxWidth().weight(1f),
            verticalArrangement = Arrangement.SpaceEvenly,
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                DetailsTileCell(shown.getOrNull(0), Modifier.weight(1f))
                DetailsTileCell(shown.getOrNull(1), Modifier.weight(1f))
            }
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                DetailsTileCell(shown.getOrNull(2), Modifier.weight(1f))
                DetailsTileCell(shown.getOrNull(3), Modifier.weight(1f))
            }
        }
    }
}

@Composable
private fun DetailsTileCell(tile: FfiMetricTile?, modifier: Modifier = Modifier) {
    if (tile == null) {
        Spacer(modifier = modifier)
        return
    }
    val baseColor = MaterialTheme.colorScheme.surfaceContainer
    val fallbackAccent = MaterialTheme.colorScheme.primary
    val background = remember(tile.toneHex, tile.toneAlpha, baseColor) {
        tileContainerColor(tile, baseColor)
    }
    val accent = remember(tile.toneHex, fallbackAccent) {
        tileToneColor(tile) ?: fallbackAccent
    }
    Row(
        modifier = modifier
            .background(background, RoundedCornerShape(10.dp))
            .padding(horizontal = 6.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(
            painter = painterResource(metricIconRes(tile.kind)),
            contentDescription = null,
            tint = accent,
            modifier = Modifier.size(16.dp),
        )
        Spacer(modifier = Modifier.width(4.dp))
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = tile.value,
                style = MaterialTheme.typography.bodySmall,
                fontWeight = FontWeight.Bold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = tile.title,
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun HistoryPill(
    viewModel: WearViewModel,
    model: FfiHistoryModel?,
    height: Dp,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val accent = MaterialTheme.colorScheme.secondary
    PreviewPill(
        title = viewModel.tr("Past weather"),
        onClick = onClick,
        modifier = modifier.height(height),
        accent = accent,
        leading = {
            Icon(
                painter = painterResource(metricIconRes(FfiMetricKind.SUN)),
                contentDescription = null,
                tint = accent,
                modifier = Modifier.size(17.dp),
            )
        },
    ) {
        when {
            model == null -> Text(
                text = viewModel.tr("Could not load past weather"),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 3,
                overflow = TextOverflow.Ellipsis,
            )
            model.daysWithData.toInt() == 0 -> Text(
                text = viewModel.tr("No data"),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            else -> {
                val avgMin = model.avgTminText
                val avgMax = model.avgTmaxText
                if (avgMin != null && avgMax != null) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(
                            text = avgMin,
                            style = MaterialTheme.typography.bodySmall,
                            color = WearColorScheme.primary,
                            maxLines = 1,
                        )
                        Text(
                            text = " \u2013 ",
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Text(
                            text = avgMax,
                            style = MaterialTheme.typography.bodySmall,
                            fontWeight = FontWeight.Bold,
                            color = WearColorScheme.tertiary,
                            maxLines = 1,
                        )
                    }
                }
                Text(
                    text = "${viewModel.tr("Rainy days")}: ${model.rainyDays} \u00B7 ${model.avgPrecipText}",
                    style = MaterialTheme.typography.bodySmall,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}
