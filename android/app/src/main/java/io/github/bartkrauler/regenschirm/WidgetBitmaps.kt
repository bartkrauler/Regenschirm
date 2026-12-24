/**
 * CPU bitmap rendering for phone widgets (no Compose/Glance here): the round
 * radar scope layers and the AQI gauge. Layers stay separate so [RadarWidget]
 * can animate rain frames without re-rendering the static scope.
 */
package io.github.bartkrauler.regenschirm

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RadialGradient
import android.graphics.RectF
import android.graphics.Shader
import android.graphics.drawable.Icon
import java.io.ByteArrayOutputStream
import io.github.bartkrauler.regenschirm.core.rgbaToBitmap
import uniffi.regenschirm_ffi.FfiRadarOverlayImage
import uniffi.regenschirm_ffi.FfiWidgetSnapshot
import kotlin.math.max

/**
 * Radar scope for the homescreen widget: a perfectly round deep-sky scope
 * with 15/35/50 km rings, the location dot and the transparent DWD rain
 * overlay clipped to the circle. Rendered as separate backdrop, rain and
 * foreground layers so the animated widget stays far below the binder
 * transaction limit (each layer travels as a compressed PNG icon).
 */
object WidgetRadarRenderer {
    const val SCOPE_PX = 320
    const val FRAME_PX = 200

    /** Scope circle radius as a fraction of the bitmap size. */
    private const val SCOPE_RADIUS_FRAC = 0.47f

    /**
     * Ground radius in km the scope circle represents. Phone widgets request a
     * 50 km crop for DWD but a 100 km crop for other providers; the bbox tells
     * which. Null/unknown falls back to the classic 50 km scope.
     */
    fun scopeRadiusKm(overlay: FfiRadarOverlayImage?): Int {
        if (overlay == null) return 50
        val span = overlay.north - overlay.south
        if (!span.isFinite() || span <= 0.0) return 50
        return kotlin.math.round(span * 111.32 / 2.0).toInt().coerceAtLeast(1)
    }

    fun render(
        snapshot: FfiWidgetSnapshot?,
        dark: Boolean,
        widthPx: Int = SCOPE_PX,
        heightPx: Int = widthPx,
        rectangular: Boolean = false,
        cornerRadiusPx: Float = 0f,
    ): Bitmap = renderOverlay(
        snapshot?.radarNow, dark, widthPx, heightPx, rectangular, cornerRadiusPx,
    )

    fun renderOverlay(
        overlay: FfiRadarOverlayImage?,
        dark: Boolean,
        widthPx: Int = SCOPE_PX,
        heightPx: Int = widthPx,
        rectangular: Boolean = false,
        cornerRadiusPx: Float = 0f,
    ): Bitmap {
        val width = widthPx.coerceAtLeast(1)
        val height = heightPx.coerceAtLeast(1)
        val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(bitmap)
        canvas.save()
        canvas.clipPath(clipPath(width, height, rectangular, cornerRadiusPx))
        drawBackdrop(canvas, width, height, dark, rectangular, cornerRadiusPx, scopeRadiusKm(overlay))
        overlay?.let { drawOverlay(canvas, width, height, it, rectangular) }
        drawForeground(canvas, width, height)
        canvas.restore()
        return bitmap
    }

    /** Static scope with all rings and the location dot, without any rain. */
    fun renderBackdrop(
        dark: Boolean,
        widthPx: Int = SCOPE_PX,
        heightPx: Int = widthPx,
        rectangular: Boolean = false,
        cornerRadiusPx: Float = 0f,
        radiusKm: Int = 50,
    ): Bitmap {
        val width = widthPx.coerceAtLeast(1)
        val height = heightPx.coerceAtLeast(1)
        val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(bitmap)
        canvas.save()
        canvas.clipPath(clipPath(width, height, rectangular, cornerRadiusPx))
        drawBackdrop(canvas, width, height, dark, rectangular, cornerRadiusPx, radiusKm)
        canvas.restore()
        return bitmap
    }

    /**
     * Transparent rain layer for one frame. Frame labels are native TextViews,
     * so no text is baked into this bitmap and upscaling cannot blur it.
     */
    fun renderRainFrame(
        overlay: FfiRadarOverlayImage?,
        widthPx: Int = FRAME_PX,
        heightPx: Int = widthPx,
        rectangular: Boolean = false,
        cornerRadiusPx: Float = 0f,
    ): Bitmap {
        val width = widthPx.coerceAtLeast(1)
        val height = heightPx.coerceAtLeast(1)
        val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(bitmap)
        canvas.save()
        canvas.clipPath(clipPath(width, height, rectangular, cornerRadiusPx))
        overlay?.let { drawOverlay(canvas, width, height, it, rectangular) }
        canvas.restore()
        return bitmap
    }

    /** Transparent foreground: the sky-blue location dot (the "N" is native text). */
    fun renderForeground(
        widthPx: Int = SCOPE_PX,
        heightPx: Int = widthPx,
    ): Bitmap {
        val width = widthPx.coerceAtLeast(1)
        val height = heightPx.coerceAtLeast(1)
        val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        drawForeground(Canvas(bitmap), width, height)
        return bitmap
    }

    /** True when at least one rain pixel is opaque (skips the flipper otherwise). */
    fun hasVisibleRain(overlay: FfiRadarOverlayImage?): Boolean {
        if (overlay == null) return false
        val width = overlay.width.toInt()
        val height = overlay.height.toInt()
        if (width <= 0 || height <= 0) return false
        val rgba = overlay.rgba
        if (rgba.size < width.toLong() * height.toLong() * 4L) return false
        var i = 3
        while (i < rgba.size) {
            if (rgba[i].toInt() != 0) return true
            i += 4
        }
        return false
    }

    fun toPngBytes(bitmap: Bitmap): ByteArray {
        val out = ByteArrayOutputStream()
        bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)
        return out.toByteArray()
    }

    /** Binder-safe image: ~3–20 KB per frame instead of the raw ARGB bitmap. */
    fun toPngIcon(bitmap: Bitmap): Icon {
        val bytes = toPngBytes(bitmap)
        return Icon.createWithData(bytes, 0, bytes.size)
    }

    /**
     * Clip outline applied to every layer. Circle is the compact scope; a
     * rounded rect lets enlarged widgets fill their card while keeping soft
     * corners even where launchers do not clip RemoteViews to the card shape.
     */
    private fun clipPath(
        width: Int,
        height: Int,
        rectangular: Boolean,
        cornerRadiusPx: Float,
    ): Path {
        val path = Path()
        if (rectangular) {
            val radius = cornerRadiusPx.coerceIn(0f, minOf(width, height) / 2f)
            path.addRoundRect(
                RectF(0f, 0f, width.toFloat(), height.toFloat()),
                radius, radius, Path.Direction.CW,
            )
        } else {
            path.addCircle(
                width / 2f, height / 2f,
                minOf(width, height) * SCOPE_RADIUS_FRAC, Path.Direction.CW,
            )
        }
        return path
    }

    private fun drawBackdrop(
        canvas: Canvas,
        width: Int,
        height: Int,
        dark: Boolean,
        rectangular: Boolean,
        cornerRadiusPx: Float,
        radiusKm: Int = 50,
    ) {
        val cx = width / 2f
        val cy = height / 2f
        val side = minOf(width, height)
        val scopeRadius = if (rectangular) maxOf(width, height) / 2f else side * SCOPE_RADIUS_FRAC
        val scopePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            isDither = false
            shader = if (dark) {
                RadialGradient(
                    cx, cy * 0.6f, scopeRadius * 1.2f,
                    0xFF0B3B5C.toInt(), 0xFF082F49.toInt(), Shader.TileMode.CLAMP,
                )
            } else {
                RadialGradient(
                    cx, cy * 0.6f, scopeRadius * 1.2f,
                    0xFFF0F9FF.toInt(), 0xFFBAE6FD.toInt(), Shader.TileMode.CLAMP,
                )
            }
        }
        if (rectangular) {
            canvas.drawRect(0f, 0f, width.toFloat(), height.toFloat(), scopePaint)
        } else {
            canvas.drawCircle(cx, cy, scopeRadius, scopePaint)
        }

        val ringPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            style = Paint.Style.STROKE
            strokeWidth = max(1.5f, side * 0.006f)
            color = if (dark) Color.argb(60, 186, 230, 253) else Color.argb(70, 2, 132, 199)
        }
        if (radiusKm > 150) {
            // A national composite (~600 km) would shrink true-distance rings
            // to centre dots; keep the classic visual rhythm instead.
            for (frac in floatArrayOf(0.3f, 0.7f)) {
                canvas.drawCircle(cx, cy, scopeRadius * frac, ringPaint)
            }
        } else {
            for (km in intArrayOf(15, 35)) {
                if (km < radiusKm) canvas.drawCircle(cx, cy, scopeRadius * km / radiusKm, ringPaint)
            }
        }
        val rimStroke = max(1.5f, side * 0.007f)
        val rimPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            style = Paint.Style.STROKE
            strokeWidth = rimStroke
            color = if (dark) Color.argb(115, 186, 230, 253) else Color.argb(130, 2, 132, 199)
        }
        if (rectangular) {
            // Inset by half the stroke so the clipped rounded edge keeps the
            // full rim instead of cutting it in half.
            val inset = rimStroke / 2f
            val radius = (cornerRadiusPx.coerceIn(0f, side / 2f) - inset).coerceAtLeast(0f)
            canvas.drawRoundRect(
                RectF(inset, inset, width - inset, height - inset),
                radius, radius, rimPaint,
            )
        } else {
            canvas.drawCircle(cx, cy, (scopeRadius - rimStroke / 2f).coerceAtLeast(1f), rimPaint)
        }

        val crossPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            style = Paint.Style.STROKE
            strokeWidth = 1f
            color = if (dark) Color.argb(34, 255, 255, 255) else Color.argb(34, 2, 132, 199)
        }
        if (rectangular) {
            canvas.drawLine(0f, cy, width.toFloat(), cy, crossPaint)
            canvas.drawLine(cx, 0f, cx, height.toFloat(), crossPaint)
        } else {
            canvas.drawLine(cx, cy - scopeRadius, cx, cy + scopeRadius, crossPaint)
            canvas.drawLine(cx - scopeRadius, cy, cx + scopeRadius, cy, crossPaint)
        }
    }

    private fun drawOverlay(
        canvas: Canvas,
        width: Int,
        height: Int,
        overlay: FfiRadarOverlayImage,
        rectangular: Boolean,
    ) {
        if (overlay.width == 0u || overlay.height == 0u) return
        val ow = overlay.width.toInt()
        val oh = overlay.height.toInt()
        val rain = rgbaToBitmap(overlay.rgba, ow, oh) ?: return
        // The scope circle represents the overlay bbox's own ground radius, so
        // the square overlay maps onto the circle's bounding square. On a
        // rounded rect, center-crop so the map fills the whole widget.
        val centerX = width / 2f
        val centerY = height / 2f
        val scale = if (rectangular) {
            maxOf(width.toFloat() / ow, height.toFloat() / oh)
        } else {
            minOf(minOf(width, height) * SCOPE_RADIUS_FRAC * 2f / ow,
                minOf(width, height) * SCOPE_RADIUS_FRAC * 2f / oh)
        }
        val dstW = ow * scale
        val dstH = oh * scale
        val left = centerX - dstW / 2f
        val top = centerY - dstH / 2f
        canvas.drawBitmap(
            rain,
            null,
            RectF(left, top, left + dstW, top + dstH),
            Paint(Paint.ANTI_ALIAS_FLAG).apply { isFilterBitmap = true },
        )
    }

    private fun drawForeground(canvas: Canvas, width: Int, height: Int) {
        val cx = width / 2f
        val cy = height / 2f
        val side = minOf(width, height).toFloat()
        val halo = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.WHITE }
        canvas.drawCircle(cx, cy, side * 0.028f, halo)
        val dot = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.rgb(0x38, 0xBD, 0xF8) }
        canvas.drawCircle(cx, cy, side * 0.019f, dot)
    }
}

/** 5-segment AQI bar in the app-icon palette, with a marker dot at the value. */
object WidgetAqiBar {
    private val COLORS = intArrayOf(
        Color.rgb(0x22, 0xC5, 0x5E),
        Color.rgb(0xFB, 0xBF, 0x24),
        Color.rgb(0xF9, 0x73, 0x16),
        Color.rgb(0xEF, 0x44, 0x44),
        Color.rgb(0x8B, 0x5C, 0xF6),
    )
    private val BOUNDS = doubleArrayOf(20.0, 40.0, 60.0, 80.0, 100.0)

    fun level(aqi: Double): Int = when {
        aqi <= BOUNDS[0] -> 0
        aqi <= BOUNDS[1] -> 1
        aqi <= BOUNDS[2] -> 2
        aqi <= BOUNDS[3] -> 3
        else -> 4
    }

    fun render(aqi: Double?, width: Int = 320, height: Int = 28): Bitmap {
        val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(bitmap)
        val gap = 3f
        val segment = (width - gap * (COLORS.size - 1)) / COLORS.size
        val active = aqi?.let { level(it) }
        val paint = Paint(Paint.ANTI_ALIAS_FLAG)
        for (index in COLORS.indices) {
            paint.color = if (active == index) COLORS[index] else {
                Color.argb(90, Color.red(COLORS[index]), Color.green(COLORS[index]), Color.blue(COLORS[index]))
            }
            val left = index * (segment + gap)
            canvas.drawRoundRect(
                RectF(left, 0f, left + segment, height.toFloat()),
                height / 2f,
                height / 2f,
                paint,
            )
        }
        aqi?.let { value ->
            val frac = (value / 100.0).coerceIn(0.0, 1.0).toFloat()
            val radius = height * 0.36f
            val pad = radius + 2f
            val mx = (pad + frac * (width - 2f * pad)).coerceIn(pad, width - pad)
            val my = height / 2f
            paint.color = Color.WHITE
            canvas.drawCircle(mx, my, radius, paint)
            paint.color = Color.argb(220, 0, 0, 0)
            paint.style = Paint.Style.STROKE
            paint.strokeWidth = 2f
            canvas.drawCircle(mx, my, radius, paint)
            paint.style = Paint.Style.FILL
        }
        return bitmap
    }
}
