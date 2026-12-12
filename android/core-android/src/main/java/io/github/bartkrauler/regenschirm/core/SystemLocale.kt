package io.github.bartkrauler.regenschirm.core

import android.content.Context
import android.os.Build
import android.text.format.DateFormat
import java.util.Locale
import java.util.TimeZone

/** Platform facts the Rust core needs for language, clock and time zone. */
object SystemLocale {
    fun systemIsGerman(context: Context): Boolean =
        currentLanguage(context) == "de"

    private fun currentLanguage(context: Context): String {
        val config = context.resources.configuration
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
            config.locales.get(0)?.language ?: Locale.getDefault().language
        } else {
            @Suppress("DEPRECATION")
            config.locale.language
        }
    }

    fun isClock12h(context: Context): Boolean = !DateFormat.is24HourFormat(context)

    fun localTimezoneId(): String = TimeZone.getDefault().id ?: "Etc/UTC"
}
