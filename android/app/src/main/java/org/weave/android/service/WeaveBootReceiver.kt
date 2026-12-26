package org.weave.android.service

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/** Automatically starts Weave's lightweight encrypted mesh service after phone reboot. */
class WeaveBootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action == Intent.ACTION_BOOT_COMPLETED) {
            runCatching { WeaveService.ensureStarted(context) }
        }
    }
}
