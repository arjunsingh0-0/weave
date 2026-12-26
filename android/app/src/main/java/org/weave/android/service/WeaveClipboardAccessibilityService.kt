package org.weave.android.service

import android.accessibilityservice.AccessibilityService
import android.content.Intent
import android.os.Handler
import android.os.Looper
import android.view.accessibility.AccessibilityEvent
import org.weave.android.WeaveClipCaptureActivity

/**
 * Lightweight Accessibility helper that detects Copy actions across Android apps
 * (including Android 17's native Clipboard Overlay) and triggers an invisible clipboard sync
 * to your paired GNOME desktop without opening Weave.
 */
class WeaveClipboardAccessibilityService : AccessibilityService() {
    private val mainHandler = Handler(Looper.getMainLooper())
    private var lastTriggerMs = 0L

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {
        event ?: return
        val pkg = event.packageName?.toString().orEmpty()
        if (pkg == packageName) return

        val textBlob = buildString {
            event.text?.forEach { append(it).append(' ') }
            event.contentDescription?.let { append(it) }
        }.lowercase()

        val isCopyClick = event.eventType == AccessibilityEvent.TYPE_VIEW_CLICKED &&
            (textBlob.contains("copy") || textBlob.contains("cut"))

        // Android 13–17 SystemUI displays a brief Clipboard Overlay window right after ANY copy!
        val isSystemClipOverlay = event.eventType == AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED &&
            pkg == "com.android.systemui" &&
            (event.className?.toString()?.lowercase()?.contains("clipboard") == true ||
                textBlob.contains("copied"))

        if (!isCopyClick && !isSystemClipOverlay) return

        val now = System.currentTimeMillis()
        if (now - lastTriggerMs < 700L) return
        lastTriggerMs = now

        // Small 180ms delay lets the source app finish writing to ClipboardManager first
        mainHandler.postDelayed({
            runCatching {
                val intent = Intent(this, WeaveClipCaptureActivity::class.java).apply {
                    addFlags(
                        Intent.FLAG_ACTIVITY_NEW_TASK or
                            Intent.FLAG_ACTIVITY_NO_ANIMATION or
                            Intent.FLAG_ACTIVITY_EXCLUDE_FROM_RECENTS,
                    )
                }
                startActivity(intent)
            }
        }, 180L)
    }

    override fun onInterrupt() {}
}
