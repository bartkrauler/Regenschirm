package io.github.bartkrauler.regenschirm.ui

/** `#rrggbb` from the core tone mapping to a Compose color. */
fun hexColor(hex: String?): androidx.compose.ui.graphics.Color? {
    if (hex.isNullOrBlank() || hex.length != 7 || !hex.startsWith("#")) return null
    val rgb = hex.substring(1).toIntOrNull(16) ?: return null
    return androidx.compose.ui.graphics.Color(
        red = ((rgb shr 16) and 0xFF) / 255f,
        green = ((rgb shr 8) and 0xFF) / 255f,
        blue = (rgb and 0xFF) / 255f,
    )
}
