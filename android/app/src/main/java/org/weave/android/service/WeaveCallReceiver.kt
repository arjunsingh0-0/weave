package org.weave.android.service

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.telephony.TelephonyManager
import java.util.UUID

/**
 * Broadcasts incoming, answered, and ended phone calls to paired GNOME desktops
 * so calls trigger the native GNOME Shell Call Banner & Live Green Top Bar Call Pill.
 */
class WeaveCallReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != TelephonyManager.ACTION_PHONE_STATE_CHANGED) return
        val stateStr = intent.getStringExtra(TelephonyManager.EXTRA_STATE) ?: return
        @Suppress("DEPRECATION")
        val number = intent.getStringExtra(TelephonyManager.EXTRA_INCOMING_NUMBER) ?: "Incoming Caller"

        val normalized = when (stateStr) {
            TelephonyManager.EXTRA_STATE_RINGING -> {
                activeCallId = UUID.randomUUID().toString()
                "ringing"
            }
            TelephonyManager.EXTRA_STATE_OFFHOOK -> "answered"
            TelephonyManager.EXTRA_STATE_IDLE -> "ended"
            else -> return
        }

        WeaveService.instance?.broadcastCallEvent(
            callId = activeCallId,
            callerName = number,
            callerNumber = number,
            state = normalized,
        )
    }

    companion object {
        @Volatile
        private var activeCallId: String = "active-call"
    }
}
