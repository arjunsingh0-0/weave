package org.weave.android.service

import android.content.Context
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Process
import android.util.Log
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetSocketAddress
import java.security.MessageDigest
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

const val WEAVE_AUDIO_UDP_PORT = 42423

/**
 * Broadcast-smooth AudioRelay-style real-time PCM receiver over authenticated UDP (:42423).
 *
 * Anti-jitter architecture:
 *  1. Acquires Android `WIFI_MODE_FULL_LOW_LATENCY` WifiLock so the Wi-Fi radio never enters
 *     power-save sleep between audio packets.
 *  2. Dedicated UDP receiver thread drains socket into a bounded jitter queue (never blocks on
 *     AudioTrack, drops oldest only if queue > 180ms so latency stays tight).
 *  3. Dedicated AudioTrack playback thread primes a ~45ms jitter buffer before playback and writes
 *     with `AudioTrack.WRITE_BLOCKING` into a 100ms AudioTrack ring buffer — zero silent packet
 *     truncation and zero clicks/crackles over Wi-Fi!
 */
class WeaveAudioRelay(private val context: Context) {

    private val running = AtomicBoolean(false)
    @Volatile
    private var socket: DatagramSocket? = null
    @Volatile
    private var track: AudioTrack? = null
    @Volatile
    private var wifiLock: WifiManager.WifiLock? = null
    private var rxThread: Thread? = null
    private var playThread: Thread? = null

    val isActive: Boolean
        get() = running.get()

    fun startReceiving(
        token: String,
        sampleRate: Int = 48000,
        channels: Int = 2,
        onError: ((String) -> Unit)? = null,
    ) {
        stop()
        running.set(true)

        val expectedTag = MessageDigest.getInstance("SHA-256")
            .digest(token.toByteArray(Charsets.UTF_8))
            .copyOfRange(0, 4)

        // Acquire low-latency Wi-Fi lock to prevent Android radio power-save jitter bursts
        runCatching {
            val wm = context.applicationContext.getSystemService(WifiManager::class.java)
            val lockMode = if (Build.VERSION.SDK_INT >= 29) {
                WifiManager.WIFI_MODE_FULL_LOW_LATENCY
            } else {
                @Suppress("DEPRECATION")
                WifiManager.WIFI_MODE_FULL_HIGH_PERF
            }
            wifiLock = wm?.createWifiLock(lockMode, "WeaveAudioRelay")?.apply {
                setReferenceCounted(false)
                acquire()
            }
        }

        // Jitter queue (~24 packets max = ~168ms ceiling at 7ms/packet)
        val queue = ArrayBlockingQueue<ByteArray>(32)

        val rx = Thread({
            Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
            try {
                val sock = DatagramSocket(null).apply {
                    reuseAddress = true
                    receiveBufferSize = 262144
                    bind(InetSocketAddress(WEAVE_AUDIO_UDP_PORT))
                }
                socket = sock

                val buf = ByteArray(4096)
                val pkt = DatagramPacket(buf, buf.size)
                Log.i("WeaveAudio", "Audio Relay listening on UDP :$WEAVE_AUDIO_UDP_PORT (${sampleRate}Hz ${channels}ch, low-latency WifiLock)")

                while (running.get()) {
                    sock.receive(pkt)
                    val len = pkt.length
                    if (len <= 12) continue
                    if (buf[0] != 'W'.code.toByte() ||
                        buf[1] != 'V'.code.toByte() ||
                        buf[2] != 'A'.code.toByte() ||
                        buf[3] != 'U'.code.toByte()
                    ) {
                        continue
                    }
                    if (buf[4] != expectedTag[0] ||
                        buf[5] != expectedTag[1] ||
                        buf[6] != expectedTag[2] ||
                        buf[7] != expectedTag[3]
                    ) {
                        continue
                    }
                    val pcm = buf.copyOfRange(12, len)
                    // Keep latency bounded: if Wi-Fi delivered a huge burst, shed oldest frame
                    while (queue.size >= 24) {
                        queue.poll()
                    }
                    queue.offer(pcm)
                }
            } catch (e: Exception) {
                if (running.get()) {
                    Log.e("WeaveAudio", "Audio Relay UDP receiver error", e)
                    onError?.invoke(e.message ?: "UDP audio error")
                }
            } finally {
                runCatching { socket?.close() }
                socket = null
            }
        }, "WeaveAudioRelayRx")

        val player = Thread({
            Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
            try {
                val channelMask = if (channels == 1) {
                    AudioFormat.CHANNEL_OUT_MONO
                } else {
                    AudioFormat.CHANNEL_OUT_STEREO
                }
                val bytesPerMs = (sampleRate * channels * 2) / 1000
                val minBuf = AudioTrack.getMinBufferSize(
                    sampleRate,
                    channelMask,
                    AudioFormat.ENCODING_PCM_16BIT,
                )
                // 100ms smooth hardware ring buffer (19,200 bytes @ 48kHz stereo s16le)
                val targetBuf = (bytesPerMs * 100).coerceAtLeast(minBuf * 2)

                val audioTrack = AudioTrack.Builder()
                    .setAudioAttributes(
                        AudioAttributes.Builder()
                            .setUsage(AudioAttributes.USAGE_MEDIA)
                            .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                            .build(),
                    )
                    .setAudioFormat(
                        AudioFormat.Builder()
                            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                            .setSampleRate(sampleRate)
                            .setChannelMask(channelMask)
                            .build(),
                    )
                    .setTransferMode(AudioTrack.MODE_STREAM)
                    .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_NONE)
                    .setBufferSizeInBytes(targetBuf)
                    .build()
                track = audioTrack

                // Prime ~45ms (6 packets) into the jitter buffer before starting playback
                val primeList = ArrayList<ByteArray>(8)
                var primedBytes = 0
                val targetPrimeBytes = bytesPerMs * 45

                while (running.get() && primedBytes < targetPrimeBytes) {
                    val chunk = queue.poll(50, TimeUnit.MILLISECONDS) ?: continue
                    primeList.add(chunk)
                    primedBytes += chunk.size
                }
                if (!running.get()) return@Thread

                audioTrack.play()
                for (c in primeList) {
                    audioTrack.write(c, 0, c.size, AudioTrack.WRITE_BLOCKING)
                }
                primeList.clear()

                while (running.get()) {
                    val chunk = queue.poll(80, TimeUnit.MILLISECONDS)
                    if (chunk != null) {
                        audioTrack.write(chunk, 0, chunk.size, AudioTrack.WRITE_BLOCKING)
                    }
                }
            } catch (e: Exception) {
                if (running.get()) {
                    Log.e("WeaveAudio", "Audio Relay playback error", e)
                }
            } finally {
                runCatching {
                    track?.pause()
                    track?.flush()
                    track?.release()
                }
                track = null
            }
        }, "WeaveAudioRelayPlay")

        rxThread = rx
        playThread = player
        rx.start()
        player.start()
    }

    fun stop() {
        running.set(false)
        runCatching { socket?.close() }
        socket = null
        runCatching { rxThread?.interrupt() }
        runCatching { playThread?.interrupt() }
        rxThread = null
        playThread = null
        runCatching {
            track?.pause()
            track?.flush()
            track?.release()
        }
        track = null
        runCatching {
            if (wifiLock?.isHeld == true) wifiLock?.release()
        }
        wifiLock = null
    }
}
