/** Time window, scaling and selection maths of the rain forecast graph. */
package io.github.bartkrauler.regenschirm.ui

import kotlin.math.abs
import kotlin.math.max
import kotlin.math.sqrt

/** The scale always reaches this rate, so drizzle never fills the graph. */
private const val MIN_SCALE_TOP = 10.0

internal data class RainPoint(
    val epochSecs: Long,
    val mmPerHour: Double,
    val timeText: String,
    val valueText: String,
    /** Offset of the place's local time, so axis labels fall on local hours. */
    val utcOffsetSecs: Int = 0,
)

/** Radar data older than this no longer describes the present; same limit as in the core. */
private const val MAX_RADAR_AGE_SECS = 15 * 60L

/** An hourly forecast record: [amount] fell in the hour that ends at [endSecs]. */
internal data class HourlyAmount(
    val endSecs: Long,
    val endText: String,
    val utcOffsetSecs: Int,
    val amount: Double?,
    val amountText: String,
)

/** Places each hourly amount at the start of its hour, where the previous record ends. */
internal fun hourlyRainPoints(records: List<HourlyAmount>): List<RainPoint> =
    records.zipWithNext().mapNotNull { (previous, record) ->
        if (record.amount == null || record.endSecs - previous.endSecs != 3600L) return@mapNotNull null
        RainPoint(previous.endSecs, record.amount, previous.endText, record.amountText, previous.utcOffsetSecs)
    }

/** Whether a series that began with the frame current at load time is too old to show. */
internal fun isRadarStale(points: List<RainPoint>, now: Long): Boolean =
    points.isEmpty() || now - points.first().epochSecs > MAX_RADAR_AGE_SECS

/** Whether the point gets a label on a local-time axis with [tickSecs] spacing. */
internal fun isRainTick(point: RainPoint, tickSecs: Long): Boolean =
    (point.epochSecs + point.utcOffsetSecs) % tickSecs == 0L

/** Height of a rate between 0 and 1; the square root keeps light rain visible. */
internal fun rainFraction(mmPerHour: Double, peak: Double): Float =
    sqrt(mmPerHour.coerceAtLeast(0.0) / max(peak, MIN_SCALE_TOP)).toFloat().coerceIn(0f, 1f)

/** Points around [from, to]: the ones inside plus one neighbour on each side. */
internal fun rainWindow(points: List<RainPoint>, from: Long, to: Long): List<RainPoint> {
    val start = points.indexOfLast { it.epochSecs <= from }.coerceAtLeast(0)
    val end = points.indexOfFirst { it.epochSecs >= to }.let { if (it < 0) points.lastIndex else it }
    // Everything lies in the past or in the future of the window.
    if (points.isEmpty() || points.last().epochSecs <= from || points.first().epochSecs >= to) {
        return emptyList()
    }
    return points.subList(start, end + 1)
}

/** The point that applies at [epochSecs]: the latest one that has begun. */
internal fun currentRainPoint(points: List<RainPoint>, epochSecs: Long): RainPoint? =
    points.lastOrNull { it.epochSecs <= epochSecs } ?: points.firstOrNull()

/** The point nearest to position [x] in a graph of [width] spanning [from, to]. */
internal fun rainPointAt(
    points: List<RainPoint>,
    x: Float,
    width: Float,
    from: Long,
    to: Long,
): RainPoint? {
    if (width <= 0f) return null
    val time = from + ((x / width).coerceIn(0f, 1f) * (to - from)).toLong()
    return points.filter { it.epochSecs in from..to }.minByOrNull { abs(it.epochSecs - time) }
}
