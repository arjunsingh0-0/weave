package org.weave.android

import android.app.Activity
import android.os.Bundle
import org.weave.android.service.WeaveService

/**
 * Zero-flicker transparent activity (runs for ~30ms) that legally gains foreground window focus
 * on Android 10–17 to read `ClipboardManager.primaryClip` and sync it to paired GNOME desktops.
 */
class WeaveClipCaptureActivity : Activity() {
    private var captured = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        @Suppress("DEPRECATION")
        overridePendingTransition(0, 0)
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus && !captured) {
            captured = true
            WeaveService.instance?.syncSystemClipboardIfNew(this)
            finish()
            @Suppress("DEPRECATION")
            overridePendingTransition(0, 0)
        }
    }
}
