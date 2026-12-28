package org.weave.android.service

import android.content.Context
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

enum class NotificationFilterMode(val storageKey: String) {
    /** Default: mirror every app except those explicitly toggled OFF. */
    ALL_EXCEPT_BLOCKED("all_except_blocked"),

    /** Whitelist: mirror ONLY apps explicitly toggled ON. */
    ONLY_SELECTED("only_selected"),
    ;

    companion object {
        fun fromStorageKey(key: String?): NotificationFilterMode =
            entries.firstOrNull { it.storageKey == key } ?: ALL_EXCEPT_BLOCKED
    }
}

data class NotificationFilterSnapshot(
    val mode: NotificationFilterMode = NotificationFilterMode.ALL_EXCEPT_BLOCKED,
    val blockedPackages: Set<String> = emptySet(),
    val allowedPackages: Set<String> = emptySet(),
) {
    fun isPackageAllowed(pkg: String): Boolean = when (mode) {
        NotificationFilterMode.ALL_EXCEPT_BLOCKED -> pkg !in blockedPackages
        NotificationFilterMode.ONLY_SELECTED -> pkg in allowedPackages
    }

    fun summaryText(): String = when (mode) {
        NotificationFilterMode.ALL_EXCEPT_BLOCKED -> when (blockedPackages.size) {
            0 -> "All apps allowed"
            1 -> "All apps except 1 muted"
            else -> "All apps except ${blockedPackages.size} muted"
        }
        NotificationFilterMode.ONLY_SELECTED -> when (allowedPackages.size) {
            0 -> "All notifications muted"
            1 -> "Only 1 selected app"
            else -> "Only ${allowedPackages.size} selected apps"
        }
    }
}

/**
 * Fast, SharedPreferences-backed per-app notification filter with an in-memory StateFlow cache
 * so [WeaveNotificationListener] checks every incoming notification with zero disk I/O.
 */
object NotificationFilterStore {
    private const val PREFS_NAME = "weave_prefs"
    private const val KEY_MODE = "notif_filter_mode"
    private const val KEY_BLOCKED = "notif_blocked_packages"
    private const val KEY_ALLOWED = "notif_allowed_packages"

    @Volatile
    private var loaded = false

    private val _state = MutableStateFlow(NotificationFilterSnapshot())
    val stateFlow: StateFlow<NotificationFilterSnapshot> = _state.asStateFlow()

    @Synchronized
    fun ensureLoaded(context: Context): NotificationFilterSnapshot {
        if (!loaded) {
            val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            val modeName = prefs.getString(KEY_MODE, NotificationFilterMode.ALL_EXCEPT_BLOCKED.storageKey)
            val mode = NotificationFilterMode.fromStorageKey(modeName)
            val blocked = prefs.getStringSet(KEY_BLOCKED, emptySet())?.toSet().orEmpty()
            val allowed = prefs.getStringSet(KEY_ALLOWED, emptySet())?.toSet().orEmpty()
            _state.value = NotificationFilterSnapshot(
                mode = mode,
                blockedPackages = blocked,
                allowedPackages = allowed,
            )
            loaded = true
        }
        return _state.value
    }

    fun isAppAllowed(context: Context, packageName: String): Boolean {
        return ensureLoaded(context).isPackageAllowed(packageName)
    }

    @Synchronized
    fun setMode(context: Context, mode: NotificationFilterMode) {
        val current = ensureLoaded(context)
        if (current.mode == mode) return
        val next = current.copy(mode = mode)
        persist(context, next)
    }

    @Synchronized
    fun setAppAllowed(context: Context, packageName: String, allowed: Boolean) {
        val current = ensureLoaded(context)
        val next = when (current.mode) {
            NotificationFilterMode.ALL_EXCEPT_BLOCKED -> {
                val updated = if (allowed) {
                    current.blockedPackages - packageName
                } else {
                    current.blockedPackages + packageName
                }
                current.copy(blockedPackages = updated)
            }
            NotificationFilterMode.ONLY_SELECTED -> {
                val updated = if (allowed) {
                    current.allowedPackages + packageName
                } else {
                    current.allowedPackages - packageName
                }
                current.copy(allowedPackages = updated)
            }
        }
        persist(context, next)
    }

    @Synchronized
    fun allowAll(context: Context) {
        val current = ensureLoaded(context)
        val next = current.copy(
            mode = NotificationFilterMode.ALL_EXCEPT_BLOCKED,
            blockedPackages = emptySet(),
        )
        persist(context, next)
    }

    @Synchronized
    fun muteAll(context: Context) {
        val current = ensureLoaded(context)
        val next = current.copy(
            mode = NotificationFilterMode.ONLY_SELECTED,
            allowedPackages = emptySet(),
        )
        persist(context, next)
    }

    private fun persist(context: Context, snapshot: NotificationFilterSnapshot) {
        _state.value = snapshot
        loaded = true
        context.applicationContext
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putString(KEY_MODE, snapshot.mode.storageKey)
            .putStringSet(KEY_BLOCKED, snapshot.blockedPackages.toSet())
            .putStringSet(KEY_ALLOWED, snapshot.allowedPackages.toSet())
            .apply()
    }
}
