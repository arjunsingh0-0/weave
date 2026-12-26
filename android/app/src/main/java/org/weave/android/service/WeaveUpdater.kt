package org.weave.android.service

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.Settings
import android.util.Log
import androidx.core.content.FileProvider
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.net.HttpURLConnection
import java.net.URL

data class AndroidUpdateInfo(
    val latestTag: String,
    val apkUrl: String,
    val releaseUrl: String,
)

/**
 * Checks GitHub Releases API for new `weave-android.apk` builds and downloads + triggers
 * Android's native 1-tap package installer without needing USB or a browser!
 */
object WeaveUpdater {

    private const val PREFS = "weave_prefs"

    const val DEFAULT_UPDATE_REPO = "arjunsingh0-0/weave"

    fun checkLatestRelease(context: Context, repoOverride: String? = null): AndroidUpdateInfo? {
        val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val saved = prefs.getString("update_repo", null)?.trim().orEmpty()
        val repo = (repoOverride?.trim()?.takeIf { it.isNotEmpty() }
            ?: saved.takeIf { it.isNotEmpty() }
            ?: DEFAULT_UPDATE_REPO).trim('/')
        if (repo.isEmpty() || !repo.contains('/')) return null

        val conn = (URL("https://api.github.com/repos/$repo/releases/latest").openConnection() as HttpURLConnection).apply {
            requestMethod = "GET"
            connectTimeout = 8000
            readTimeout = 10000
            setRequestProperty("Accept", "application/vnd.github+json")
            setRequestProperty("User-Agent", "Weave-Android-Updater")
        }
        return try {
            if (conn.responseCode != 200) return null
            val body = conn.inputStream.bufferedReader().use { it.readText() }
            val json = JSONObject(body)
            val tag = json.optString("tag_name", "").trim()
            val htmlUrl = json.optString("html_url", "")
            val assets = json.optJSONArray("assets") ?: return null
            var apkUrl: String? = null
            for (i in 0 until assets.length()) {
                val a = assets.getJSONObject(i)
                val name = a.optString("name", "")
                if (name.endsWith(".apk", ignoreCase = true)) {
                    apkUrl = a.optString("browser_download_url", "")
                    break
                }
            }
            if (tag.isEmpty() || apkUrl.isNullOrEmpty()) return null
            val installedVer = runCatching {
                context.packageManager.getPackageInfo(context.packageName, 0).versionName ?: "0.1.0"
            }.getOrDefault("0.1.0").trimStart('v')
            val latestVer = tag.trimStart('v')
            if (!isNewerVersion(latestVer, installedVer)) return null
            AndroidUpdateInfo(latestTag = tag, apkUrl = apkUrl, releaseUrl = htmlUrl)
        } catch (e: Exception) {
            Log.d("WeaveUpdater", "Update check failed: ${e.message}")
            null
        } finally {
            conn.disconnect()
        }
    }

    fun downloadAndPromptInstall(context: Context, info: AndroidUpdateInfo): Boolean {
        return try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
                !context.packageManager.canRequestPackageInstalls()
            ) {
                val permIntent = Intent(
                    Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                    Uri.parse("package:${context.packageName}"),
                ).apply {
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                context.startActivity(permIntent)
                return false
            }

            val dir = File(context.cacheDir, "updates").apply { mkdirs() }
            val tmpFile = File(dir, "weave-update.apk.tmp")
            val outFile = File(dir, "weave-update.apk")

            val conn = (URL(info.apkUrl).openConnection() as HttpURLConnection).apply {
                instanceFollowRedirects = true
                connectTimeout = 10000
                readTimeout = 45000
                setRequestProperty("User-Agent", "Weave-Android-Updater")
            }
            val code = conn.responseCode
            if (code !in 200..299) {
                conn.disconnect()
                Log.e("WeaveUpdater", "APK download HTTP $code from ${info.apkUrl}")
                return false
            }
            conn.inputStream.use { input ->
                FileOutputStream(tmpFile).use { output ->
                    input.copyTo(output, 64 * 1024)
                }
            }
            conn.disconnect()

            if (tmpFile.length() < 100_000L) {
                tmpFile.delete()
                Log.e("WeaveUpdater", "Downloaded APK unexpectedly small (${tmpFile.length()} bytes)")
                return false
            }
            if (outFile.exists()) outFile.delete()
            if (!tmpFile.renameTo(outFile)) {
                tmpFile.copyTo(outFile, overwrite = true)
                tmpFile.delete()
            }

            val uri = FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", outFile)
            val installIntent = Intent(Intent.ACTION_VIEW).apply {
                setDataAndType(uri, "application/vnd.android.package-archive")
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            context.startActivity(installIntent)
            true
        } catch (e: Exception) {
            Log.e("WeaveUpdater", "APK download/install failed", e)
            false
        }
    }

    private fun isNewerVersion(latest: String, current: String): Boolean {
        val l = latest.split('.').map { it.takeWhile(Char::isDigit).toIntOrNull() ?: 0 }
        val c = current.split('.').map { it.takeWhile(Char::isDigit).toIntOrNull() ?: 0 }
        val maxLen = maxOf(l.size, c.size)
        for (i in 0 until maxLen) {
            val lv = l.getOrElse(i) { 0 }
            val cv = c.getOrElse(i) { 0 }
            if (lv != cv) return lv > cv
        }
        return false
    }
}
