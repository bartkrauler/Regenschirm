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

    /** Scope radius: the 50 km circle. */
    private const val SCOPE_RADIUS_FRAC = 0.47f

    fun render(
        snapshot: FfiWidgetSnapshot?,
        dark: Boolean,
        sizePx: Int = SCOPE_PX,
    ): Bitmap = renderOverlay(snapshot?.radarNow, dark, sizePx)

    fun renderOverlay(
        overlay: FfiRadarOverlayImage?,
        dark: Boolean,
        sizePx: Int = SCOPE_PX,
    ): Bitmap {
        val size = sizePx.coerceAtLeast(64)
        val bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(bitmap)
        drawBackdrop(canvas, size, dark)
        overlay?.let { drawOverlay(canvas, size, it) }
        drawForeground(canvas, size, dark)
        return bitmap
    }

    /** Static scope with all rings and the location dot, without any rain. */
    fun renderBackdrop(dark: Boolean, sizePx: Int = SCOPE_PX): Bitmap {
        val size = sizePx.coerceAtLeast(64)
        val bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888)
        drawBackdrop(Canvas(bitmap), size, dark)
        return bitmap
    }

    /** Transparent rain layer for one frame, including the frame time pill. */
    fun renderRainFrame(
        overlay: FfiRadarOverlayImage?,
        timeLabel: String?,
        dark: Boolean,
        sizePx: Int = FRAME_PX,
    ): Bitmap {
        val size = sizePx.coerceAtLeast(64)
        val bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(bitmap)
        overlay?.let { drawOverlay(canvas, size, it) }
        if (!timeLabel.isNullOrBlank()) {
            drawTimePill(canvas, size, timeLabel, dark)
        }
        return bitmap
    }

    /** Transparent foreground: "N" and the sky-blue location dot. */
    fun renderForeground(dark: Boolean, sizePx: Int = SCOPE_PX): Bitmap {
        val size = sizePx.coerceAtLeast(64)
        val bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888)
        drawForeground(Canvas(bitmap), size, dark)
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

    private fun drawBackdrop(canvas: Canvas, size: Int, dark: Boolean) {
        val center = size / 2f
        val innerRadius = size * SCOPE_RADIUS_FRAC
        val scopePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            isDither = false
            shader = if (dark) {
                RadialGradient(
                    center, center * 0.6f, innerRadius * 1.2f,
                    0xFF0B3B5C.toInt(), 0xFF082F49.toInt(), Shader.TileMode.CLAMP,
                )
            } else {
                RadialGradient(
                    center, center * 0.6f, innerRadius * 1.2f,
                    0xFFF0F9FF.toInt(), 0xFFBAE6FD.toInt(), Shader.TileMode.CLAMP,
                )
            }
        }
        canvas.drawCircle(center, center, innerRadius, scopePaint)

        val ringPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            style = Paint.Style.STROKE
            strokeWidth = max(1.5f, size * 0.006f)
            color = if (dark) Color.argb(60, 186, 230, 253) else Color.argb(70, 2, 132, 199)
        }
        for (km in intArrayOf(15, 35)) {
            canvas.drawCircle(center, center, innerRadius * km / 50f, ringPaint)
        }
        val rimPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            style = Paint.Style.STROKE
            strokeWidth = max(1.5f, size * 0.007f)
            color = if (dark) Color.argb(115, 186, 230, 253) else Color.argb(130, 2, 132, 199)
        }
        canvas.drawCircle(center, center, innerRadius, rimPaint)

        val crossPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            style = Paint.Style.STROKE
            strokeWidth = 1f
            color = if (dark) Color.argb(34, 255, 255, 255) else Color.argb(34, 2, 132, 199)
        }
        canvas.drawLine(center, center - innerRadius, center, center + innerRadius, crossPaint)
        canvas.drawLine(center - innerRadius, center, center + innerRadius, center, crossPaint)
    }

    private fun drawOverlay(
        canvas: Canvas,
        size: Int,
        overlay: FfiRadarOverlayImage,
    ) {
        if (overlay.width == 0u || overlay.height == 0u) return
        val width = overlay.width.toInt()
        val height = overlay.height.toInt()
        val rain = rgbaToBitmap(overlay.rgba, width, height) ?: return
        // The radar bbox is the 50 km square; the inner scope circle is the
        // 50 km ring, so the overlay maps to twice the inner radius.
        val center = size / 2f
        val side = size * SCOPE_RADIUS_FRAC * 2f
        val scale = minOf(side / width, side / height)
        val dstW = width * scale
        val dstH = height * scale
        val left = center - dstW / 2f
        val top = center - dstH / 2f
        canvas.save()
        canvas.clipPath(
            Path().apply {
                addCircle(center, center, size * SCOPE_RADIUS_FRAC, Path.Direction.CW)
            },
        )
        canvas.drawBitmap(
            rain,
            null,
            RectF(left, top, left + dstW, top + dstH),
            Paint(Paint.ANTI_ALIAS_FLAG).apply { isFilterBitmap = true },
        )
        canvas.restore()
    }

    private fun drawForeground(canvas: Canvas, size: Int, dark: Boolean) {
        val center = size / 2f
        val innerRadius = size * SCOPE_RADIUS_FRAC

        val labelPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            textSize = size * 0.05f
            isFakeBoldText = true
            textAlign = Paint.Align.CENTER
            color = if (dark) Color.argb(230, 255, 255, 255) else Color.argb(235, 7, 89, 133)
        }
        canvas.drawText("N", center, center - innerRadius + size * 0.065f, labelPaint)

        val halo = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.WHITE }
        canvas.drawCircle(center, center, size * 0.028f, halo)
        val dot = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.rgb(0x38, 0xBD, 0xF8) }
        canvas.drawCircle(center, center, size * 0.019f, dot)
    }

    private fun drawTimePill(canvas: Canvas, size: Int, label: String, dark: Boolean) {
        val textPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            textSize = size * 0.042f
            isFakeBoldText = true
            textAlign = Paint.Align.CENTER
            color = if (dark) Color.WHITE else Color.rgb(7, 89, 133)
        }
        val pillHeight = textPaint.textSize * 1.65f
        val pillWidth = textPaint.measureText(label) + textPaint.textSize * 1.4f
        val cx = size / 2f
        val cy = size * 0.205f
        val rect = RectF(
            cx - pillWidth / 2f, cy - pillHeight / 2f,
            cx + pillWidth / 2f, cy + pillHeight / 2f,
        )
        val background = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = if (dark) Color.argb(205, 8, 47, 73) else Color.argb(230, 255, 255, 255)
        }
        canvas.drawRoundRect(rect, pillHeight / 2f, pillHeight / 2f, background)
        val baseline = cy - (textPaint.descent() + textPaint.ascent()) / 2f
        canvas.drawText(label, cx, baseline, textPaint)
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
