package io.github.bartkrauler.regenschirm.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.unit.dp
import uniffi.regenschirm_ffi.FfiSource

@Composable
fun AboutDialog(
    sources: List<FfiSource>,
    tr: (String) -> String,
    onDismiss: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(tr("About Regenschirm")) },
        text = {
            val uriHandler = LocalUriHandler.current
            Column(
                modifier = Modifier
                    .verticalScroll(rememberScrollState())
                    .padding(vertical = 4.dp),
            ) {
                Text("Regenschirm 1.4.0")
                Text(
                    text = tr("Weather forecast and rain radar for Germany, using DWD data via Bright Sky."),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Spacer(modifier = Modifier.height(6.dp))
                Text(
                    text = "GPL-3.0-or-later · Philip",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Text(
                    text = "github.com/bartkrauler/Regenschirm",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.primary,
                    modifier = Modifier.clickable {
                        uriHandler.openUri("https://github.com/bartkrauler/Regenschirm")
                    },
                )
                Text(
                    text = "github.com/bartkrauler/Regenschirm/issues",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.primary,
                    modifier = Modifier.clickable {
                        uriHandler.openUri("https://github.com/bartkrauler/Regenschirm/issues")
                    },
                )
                Spacer(modifier = Modifier.height(12.dp))
                Text(tr("Data sources"), style = MaterialTheme.typography.titleSmall)
                Spacer(modifier = Modifier.height(6.dp))
                sources.forEach { source ->
                    Text(
                        text = "${source.name} — ${source.url}",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                Spacer(modifier = Modifier.height(12.dp))
                Text(
                    text = tr("Built with Rust, Jetpack Compose and MapLibre."),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        },
        confirmButton = {
            TextButton(onClick = onDismiss) { Text(tr("Close")) }
        },
    )
}
