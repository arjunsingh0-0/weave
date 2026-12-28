package org.weave.android.service

import android.app.Notification
import android.app.RemoteInput
import android.content.Intent
import android.os.Bundle
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import java.util.concurrent.ConcurrentHashMap

/**
 * Bridges Android notifications to GNOME Shell with real RemoteInput inline replies
 * (works natively with WhatsApp, Messages, Signal, Telegram, etc.) and two-way dismissal sync.
 */
class WeaveNotificationListener : NotificationListenerService() {

    private data class ReplyAction(
        val action: Notification.Action,
        val remoteInput: RemoteInput,
    )

    override fun onCreate() {
        super.onCreate()
        activeInstance = this
    }

    override fun onDestroy() {
        activeInstance = null
        replyCache.clear()
        super.onDestroy()
    }

    override fun onNotificationPosted(sbn: StatusBarNotification) {
        if (sbn.packageName == packageName || sbn.isOngoing) return
        if (!NotificationFilterStore.isAppAllowed(this, sbn.packageName)) return
        val extras = sbn.notification.extras ?: return
        val title = extras.getCharSequence(Notification.EXTRA_TITLE)?.toString()?.trim().orEmpty()
        val body = extras.getCharSequence(Notification.EXTRA_TEXT)?.toString()?.trim().orEmpty()
        if (title.isEmpty() && body.isEmpty()) return

        val appName = runCatching {
            val ai = packageManager.getApplicationInfo(sbn.packageName, 0)
            packageManager.getApplicationLabel(ai).toString()
        }.getOrDefault(sbn.packageName)

        var canReply = false
        sbn.notification.actions?.forEach { act ->
            val ri = act.remoteInputs?.firstOrNull()
            if (ri != null && act.actionIntent != null) {
                replyCache[sbn.key] = ReplyAction(act, ri)
                canReply = true
            }
        }

        WeaveService.instance?.broadcastNotification(sbn.key, appName, title, body, canReply)
    }

    override fun onNotificationRemoved(sbn: StatusBarNotification) {
        replyCache.remove(sbn.key)
        if (!NotificationFilterStore.isAppAllowed(this, sbn.packageName)) return
        WeaveService.instance?.broadcastNotificationDismiss(sbn.key)
    }

    companion object {
        @Volatile
        private var activeInstance: WeaveNotificationListener? = null
        private val replyCache = ConcurrentHashMap<String, ReplyAction>()

        fun sendInlineReply(notificationKey: String, replyText: String) {
            val inst = activeInstance ?: return
            val cached = replyCache[notificationKey] ?: return
            val fillIn = Intent()
            val bundle = Bundle().apply { putCharSequence(cached.remoteInput.resultKey, replyText) }
            RemoteInput.addResultsToIntent(arrayOf(cached.remoteInput), fillIn, bundle)
            runCatching { cached.action.actionIntent.send(inst, 0, fillIn) }
        }

        fun dismissOnPhone(notificationKey: String) {
            runCatching { activeInstance?.cancelNotification(notificationKey) }
        }
    }
}
