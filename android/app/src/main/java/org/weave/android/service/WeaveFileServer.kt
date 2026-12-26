package org.weave.android.service

import android.content.ContentUris
import android.content.Context
import android.net.Uri
import android.os.Environment
import android.provider.MediaStore
import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.BufferedReader
import java.io.File
import java.io.FileInputStream
import java.io.InputStreamReader
import java.net.ServerSocket
import java.net.Socket
import java.net.URLDecoder
import java.security.SecureRandom
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean

/**
 * High-speed multi-threaded binary HTTP file & album server (port 42422) authenticated by a
 * per-session 256-bit random token exchanged ONLY over Weave's E2EE control channel.
 *
 * Serves ALL MediaStore albums (`Camera`, `Screenshots`, `WhatsApp Images`, etc.) and raw
 * binary photo/video streams in 64KB chunks with zero Base64/JSON overhead so GNOME Files
 * (Nautilus) loads thumbnails and full-res files at wire Wi-Fi speed.
 */
class WeaveFileServer(private val context: Context) {
    val port: Int = 42422
    val token: String = ByteArray(32).also { SecureRandom().nextBytes(it) }.joinToString("") { "%02x".format(it) }

    private val running = AtomicBoolean(false)
    private var serverSocket: ServerSocket? = null
    private val pool = Executors.newFixedThreadPool(8)

    fun start() {
        if (!running.compareAndSet(false, true)) return
        Thread {
            try {
                val ss = ServerSocket(port)
                serverSocket = ss
                Log.i("WeaveFileSrv", "Binary media server listening on :$port")
                while (running.get()) {
                    val sock = ss.accept()
                    pool.execute { handleClient(sock) }
                }
            } catch (e: Exception) {
                if (running.get()) Log.w("WeaveFileSrv", "server stopped: ${e.message}")
            }
        }.start()
    }

    fun stop() {
        running.set(false)
        runCatching { serverSocket?.close() }
        serverSocket = null
    }

    private fun handleClient(socket: Socket) {
        socket.use { sock ->
            sock.soTimeout = 15_000
            val reader = BufferedReader(InputStreamReader(sock.getInputStream(), Charsets.UTF_8))
            val out = BufferedOutputStream(sock.getOutputStream(), 64 * 1024)

            val reqLine = reader.readLine() ?: return
            val parts = reqLine.split(" ")
            if (parts.size < 2) return
            val method = parts[0]
            val target = parts[1]

            var authToken: String? = null
            while (true) {
                val line = reader.readLine() ?: break
                if (line.isEmpty()) break
                val idx = line.indexOf(':')
                if (idx > 0 && line.substring(0, idx).equals("X-Weave-Token", ignoreCase = true)) {
                    authToken = line.substring(idx + 1).trim()
                }
            }

            if (authToken != token) {
                sendText(out, "403 Forbidden", "text/plain", "Unauthorized")
                return
            }

            val qIdx = target.indexOf('?')
            val path = if (qIdx >= 0) target.substring(0, qIdx) else target
            val query = if (qIdx >= 0) parseQuery(target.substring(qIdx + 1)) else emptyMap()
            val headOnly = method.equals("HEAD", ignoreCase = true)

            when (path) {
                "/albums" -> {
                    val json = listAlbumsJson()
                    sendText(out, "200 OK", "application/json; charset=utf-8", json)
                }
                "/album" -> {
                    val name = query["name"] ?: ""
                    val json = listAlbumItemsJson(name)
                    sendText(out, "200 OK", "application/json; charset=utf-8", json)
                }
                "/downloads" -> {
                    val json = listDownloadsJson()
                    sendText(out, "200 OK", "application/json; charset=utf-8", json)
                }
                "/media" -> {
                    val id = query["id"]?.toLongOrNull()
                    val isVideo = query["video"] == "1"
                    if (id == null) {
                        sendText(out, "400 Bad Request", "text/plain", "missing id")
                        return
                    }
                    streamMediaItem(out, id, isVideo, headOnly)
                }
                "/download" -> {
                    val name = File(query["name"] ?: "").name
                    val dir = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS)
                    val file = File(dir, name)
                    if (!file.isFile || !file.canRead()) {
                        sendText(out, "404 Not Found", "text/plain", "not found")
                        return
                    }
                    streamLocalFile(out, file, headOnly)
                }
                else -> sendText(out, "404 Not Found", "text/plain", "not found")
            }
        }
    }

    private fun listAlbumsJson(): String {
        val counts = LinkedHashMap<String, Int>()
        queryBuckets(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, counts)
        queryBuckets(MediaStore.Video.Media.EXTERNAL_CONTENT_URI, counts)

        val sorted = counts.entries.sortedWith(
            compareByDescending<Map.Entry<String, Int>> { it.key.equals("Camera", ignoreCase = true) }
                .thenByDescending { it.value },
        )
        val arr = JSONArray()
        for ((name, count) in sorted) {
            arr.put(JSONObject().put("name", name).put("count", count))
        }
        return arr.toString()
    }

    private fun queryBuckets(uri: Uri, counts: MutableMap<String, Int>) {
        runCatching {
            val proj = arrayOf(MediaStore.MediaColumns.BUCKET_DISPLAY_NAME)
            context.contentResolver.query(uri, proj, null, null, null)?.use { c ->
                val col = c.getColumnIndex(MediaStore.MediaColumns.BUCKET_DISPLAY_NAME)
                if (col < 0) return
                while (c.moveToNext()) {
                    val bucket = c.getString(col)?.takeIf { it.isNotBlank() } ?: "Other"
                    counts[bucket] = (counts[bucket] ?: 0) + 1
                }
            }
        }
    }

    private fun listAlbumItemsJson(albumName: String): String {
        val items = mutableListOf<JSONObject>()
        queryAlbumMedia(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, albumName, false, items)
        queryAlbumMedia(MediaStore.Video.Media.EXTERNAL_CONTENT_URI, albumName, true, items)
        items.sortByDescending { it.optLong("modified_epoch_secs", 0L) }
        val arr = JSONArray()
        items.forEach { arr.put(it) }
        return arr.toString()
    }

    private fun queryAlbumMedia(uri: Uri, albumName: String, isVideo: Boolean, out: MutableList<JSONObject>) {
        runCatching {
            val proj = arrayOf(
                MediaStore.MediaColumns._ID,
                MediaStore.MediaColumns.DISPLAY_NAME,
                MediaStore.MediaColumns.SIZE,
                MediaStore.MediaColumns.MIME_TYPE,
                MediaStore.MediaColumns.DATE_MODIFIED,
            )
            val sel = "${MediaStore.MediaColumns.BUCKET_DISPLAY_NAME} = ?"
            val args = arrayOf(albumName)
            context.contentResolver.query(uri, proj, sel, args, "${MediaStore.MediaColumns.DATE_MODIFIED} DESC")?.use { c ->
                val idCol = c.getColumnIndexOrThrow(MediaStore.MediaColumns._ID)
                val nameCol = c.getColumnIndexOrThrow(MediaStore.MediaColumns.DISPLAY_NAME)
                val sizeCol = c.getColumnIndexOrThrow(MediaStore.MediaColumns.SIZE)
                val mimeCol = c.getColumnIndexOrThrow(MediaStore.MediaColumns.MIME_TYPE)
                val dateCol = c.getColumnIndexOrThrow(MediaStore.MediaColumns.DATE_MODIFIED)
                while (c.moveToNext()) {
                    val id = c.getLong(idCol)
                    val name = c.getString(nameCol) ?: "media_$id"
                    val size = c.getLong(sizeCol)
                    val mime = c.getString(mimeCol) ?: if (isVideo) "video/mp4" else "image/jpeg"
                    val mod = c.getLong(dateCol)
                    out.add(
                        JSONObject().apply {
                            put("id", id)
                            put("name", name)
                            put("size_bytes", size)
                            put("mime_type", mime)
                            put("modified_epoch_secs", mod)
                            put("is_video", isVideo)
                        },
                    )
                }
            }
        }
    }

    private fun listDownloadsJson(): String {
        val dir = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS)
        val arr = JSONArray()
        dir.listFiles()
            ?.filter { it.isFile && it.canRead() }
            ?.sortedByDescending { it.lastModified() }
            ?.forEach { f ->
                arr.put(
                    JSONObject().apply {
                        put("id", 0L)
                        put("name", f.name)
                        put("size_bytes", f.length())
                        put("mime_type", "application/octet-stream")
                        put("modified_epoch_secs", f.lastModified() / 1000L)
                        put("is_video", false)
                    },
                )
            }
        return arr.toString()
    }

    private fun streamMediaItem(out: BufferedOutputStream, id: Long, isVideo: Boolean, headOnly: Boolean) {
        val base = if (isVideo) MediaStore.Video.Media.EXTERNAL_CONTENT_URI else MediaStore.Images.Media.EXTERNAL_CONTENT_URI
        val uri = ContentUris.withAppendedId(base, id)
        var size = -1L
        var mime = if (isVideo) "video/mp4" else "image/jpeg"
        runCatching {
            context.contentResolver.query(
                uri,
                arrayOf(MediaStore.MediaColumns.SIZE, MediaStore.MediaColumns.MIME_TYPE),
                null,
                null,
                null,
            )?.use { c ->
                if (c.moveToFirst()) {
                    size = c.getLong(0)
                    mime = c.getString(1) ?: mime
                }
            }
        }
        val stream = runCatching { context.contentResolver.openInputStream(uri) }.getOrNull()
        if (stream == null) {
            sendText(out, "404 Not Found", "text/plain", "not found")
            return
        }
        stream.use { raw ->
            val hdr = StringBuilder()
                .append("HTTP/1.1 200 OK\r\n")
                .append("Content-Type: ").append(mime).append("\r\n")
            if (size >= 0) hdr.append("Content-Length: ").append(size).append("\r\n")
            hdr.append("Connection: close\r\n\r\n")
            out.write(hdr.toString().toByteArray(Charsets.UTF_8))
            if (!headOnly) {
                val buf = ByteArray(64 * 1024)
                val bis = BufferedInputStream(raw, 64 * 1024)
                while (true) {
                    val n = bis.read(buf)
                    if (n <= 0) break
                    out.write(buf, 0, n)
                }
            }
            out.flush()
        }
    }

    private fun streamLocalFile(out: BufferedOutputStream, file: File, headOnly: Boolean) {
        val hdr = "HTTP/1.1 200 OK\r\n" +
            "Content-Type: application/octet-stream\r\n" +
            "Content-Length: ${file.length()}\r\n" +
            "Connection: close\r\n\r\n"
        out.write(hdr.toByteArray(Charsets.UTF_8))
        if (!headOnly) {
            FileInputStream(file).use { fis ->
                val buf = ByteArray(64 * 1024)
                while (true) {
                    val n = fis.read(buf)
                    if (n <= 0) break
                    out.write(buf, 0, n)
                }
            }
        }
        out.flush()
    }

    private fun sendText(out: BufferedOutputStream, status: String, mime: String, body: String) {
        val bytes = body.toByteArray(Charsets.UTF_8)
        val hdr = "HTTP/1.1 $status\r\n" +
            "Content-Type: $mime\r\n" +
            "Content-Length: ${bytes.size}\r\n" +
            "Connection: close\r\n\r\n"
        out.write(hdr.toByteArray(Charsets.UTF_8))
        out.write(bytes)
        out.flush()
    }

    private fun parseQuery(raw: String): Map<String, String> {
        val map = mutableMapOf<String, String>()
        raw.split('&').forEach { pair ->
            val idx = pair.indexOf('=')
            if (idx > 0) {
                val k = URLDecoder.decode(pair.substring(0, idx), "UTF-8")
                val v = URLDecoder.decode(pair.substring(idx + 1), "UTF-8")
                map[k] = v
            }
        }
        return map
    }
}
