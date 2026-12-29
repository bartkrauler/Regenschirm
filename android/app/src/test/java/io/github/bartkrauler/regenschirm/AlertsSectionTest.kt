package io.github.bartkrauler.regenschirm

import androidx.compose.ui.graphics.Color
import io.github.bartkrauler.regenschirm.ui.advisoryLinkText
import io.github.bartkrauler.regenschirm.ui.alertCardTint
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class AlertsSectionTest {
    @Test
    fun alertCardTintMapsSeverityCivilAndCancel() {
        assertNull(alertCardTint(isCancel = true, isCivil = true, severity = "extreme", colorHex = "#e01b24"))
        assertEquals(
            Color(0xFFE01B24) to 0.24f,
            alertCardTint(isCancel = false, isCivil = true, severity = "minor", colorHex = "#3584e4"),
        )
        assertEquals(
            Color(0xFFE01B24) to 0.24f,
            alertCardTint(isCancel = false, isCivil = false, severity = "extreme", colorHex = "#e01b24"),
        )
        assertEquals(
            Color(0xFFFF7800) to 0.22f,
            alertCardTint(isCancel = false, isCivil = false, severity = "severe", colorHex = "#ff7800"),
        )
        assertEquals(
            Color(0xFFF6D32D) to 0.20f,
            alertCardTint(isCancel = false, isCivil = false, severity = "moderate", colorHex = "#f6d32d"),
        )
        assertEquals(
            Color(0xFF3584E4) to 0.20f,
            alertCardTint(isCancel = false, isCivil = false, severity = "minor", colorHex = "#3584e4"),
        )
        assertNull(alertCardTint(isCancel = false, isCivil = false, severity = null, colorHex = "#808080"))
    }
    @Test
    fun advisoryLinkTextCombinesLocalizedTitleAndProvider() {
        val advisory = uniffi.regenschirm_ffi.FfiExternalAdvisory(
            kind = uniffi.regenschirm_ffi.FfiAdvisoryKind.STORM_SURGE,
            title = "Official storm surge forecast",
            provider = "BSH North Sea",
            url = "https://www.bsh.de/",
        )
        assertEquals(
            "Official storm surge forecast · BSH North Sea ↗",
            advisoryLinkText(advisory),
        )
    }

}
