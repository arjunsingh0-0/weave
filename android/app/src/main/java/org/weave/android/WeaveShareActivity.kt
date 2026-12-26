package org.weave.android

import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import org.weave.android.service.WeaveService

/**
 * Appears directly in Android's native Share Sheet:
 * - Share a URL from Chrome -> Instant Handoff to GNOME Top Bar!
 * - Share any photo/video/file -> Instant encrypted AirDrop to Morgoth (CachyOS) or Ubuntu Desktop!
 */
class WeaveShareActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        WeaveService.ensureStarted(this)

        val sharedText = intent.getStringExtra(Intent.EXTRA_TEXT)
        @Suppress("DEPRECATION")
        val sharedUri = intent.getParcelableExtra<Uri>(Intent.EXTRA_STREAM)

        if (sharedUri == null && !sharedText.isNullOrBlank()) {
            if (sharedText.startsWith("http://") || sharedText.startsWith("https://")) {
                WeaveService.instance?.sendHandoffUri("Shared Link", sharedText)
                Toast.makeText(this, "Handed off link to GNOME", Toast.LENGTH_SHORT).show()
            } else {
                WeaveService.instance?.pushClipboardText(sharedText)
                Toast.makeText(this, "Synced text to GNOME Clipboard", Toast.LENGTH_SHORT).show()
            }
            finish()
            return
        }

        setContent {
            MaterialTheme(colorScheme = darkColorScheme()) {
                val peers by WeaveService.peersFlow.collectAsState()
                val targets = peers.filter { it.trusted && it.connected }
                Surface(modifier = Modifier.fillMaxWidth().padding(16.dp)) {
                    Column(verticalArrangement = Arrangement.spacedBy(10.dp), modifier = Modifier.padding(16.dp)) {
                        Text("Send via Weave", style = MaterialTheme.typography.titleMedium)
                        if (targets.isEmpty()) {
                            Text("No connected GNOME devices nearby.", style = MaterialTheme.typography.bodySmall)
                        } else {
                            targets.forEach { dev ->
                                Button(
                                    onClick = {
                                        if (sharedUri != null) {
                                            WeaveService.instance?.sendFileUri(dev.deviceId, sharedUri)
                                            Toast.makeText(this@WeaveShareActivity, "Sending to ${dev.deviceName}", Toast.LENGTH_SHORT).show()
                                        }
                                        finish()
                                    },
                                    modifier = Modifier.fillMaxWidth(),
                                ) {
                                    Text("${dev.deviceName} (${dev.osName})")
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
