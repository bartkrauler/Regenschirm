package io.github.bartkrauler.regenschirm.core

import android.graphics.Bitmap

/** Convert Rust RGBA8888 bytes to an Android ARGB_8888 bitmap; null on invalid size/buffer. */
fun rgbaToBitmap(rgba: ByteArray, width: Int, height: Int): Bitmap? {
    if (width <= 0 || height <= 0) return null
    val expected = width.toLong() * height.toLong() * 4L
    if (rgba.size.toLong() < expected) return null
    val pixels = IntArray(width * height)
    var offset = 0
    for (i in pixels.indices) {
        val r = rgba[offset].toInt() and 0xFF
        val g = rgba[offset + 1].toInt() and 0xFF
        val b = rgba[offset + 2].toInt() and 0xFF
        val a = rgba[offset + 3].toInt() and 0xFF
        pixels[i] = (a shl 24) or (r shl 16) or (g shl 8) or b
        offset += 4
    }
    return Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888).apply {
        setPixels(pixels, 0, width, 0, 0, width, height)
    }
}
