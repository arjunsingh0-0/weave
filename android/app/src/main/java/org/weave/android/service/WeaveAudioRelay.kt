package org.weave.android.service

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import android.os.Process
import android.util.Log
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetSocketAddress
import java.security.MessageDigest
import java.util.concurrent.atomic.AtomicBoolean

const val WEAVE_AUDIO_UDP_PORT = 42423

/**
 * Low-latency AudioRelay-style real-time PCM receiver over authenticated UDP (:42423).
 *
 * Packet layout (matches Rust `crates/weave-daemon/src/audio_relay.rs`):
 *  - [0..4]  Magic "WVAU"
 *  - [4..8]  First 4 bytes of SHA-256(token)
 *  - [8..12] Big-endian sequence counter
 *  - [12..]  48kHz stereo signed 16-bit little-endian PCM (5ms = 960 bytes)
 */
class WeaveAudioRelay {

    private val running = AtomicBoolean(false)
    @Volatile
    private var socket: DatagramSocket? = null
    @Volatile
    private var track: AudioTrack? = null
    private var worker: Thread? = null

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

        val t = Thread({
            Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
            try {
                val channelMask = if (channels == 1) {
                    AudioFormat.CHANNEL_OUT_MONO
                } else {
                    AudioFormat.CHANNEL_OUT_STEREO
                }
                val minBuf = AudioTrack.getMinBufferSize(
                    sampleRate,
                    channelMask,
                    AudioFormat.ENCODING_PCM_16BIT,
                ).coerceAtLeast(3840)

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
                    .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
                    .setBufferSizeInBytes(minBuf)
                    .build()
                track = audioTrack
                audioTrack.play()

                val sock = DatagramSocket(null).apply {
                    reuseAddress = true
                    receiveBufferSize = 65536
                    bind(InetSocketAddress(WEAVE_AUDIO_UDP_PORT))
                }
                socket = sock

                val buf = ByteArray(4096)
                val pkt = DatagramPacket(buf, buf.size)
                Log.i("WeaveAudio", "Audio Relay listening on UDP :$WEAVE_AUDIO_UDP_PORT (${sampleRate}Hz ${channels}ch)")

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
                    audioTrack.write(buf, 12, len - 12, AudioTrack.WRITE_NON_BLOCKING)
                }
            } catch (e: Exception) {
                if (running.get()) {
                    Log.e("WeaveAudio", "Audio Relay receiver error", e)
                    onError?.invoke(e.message ?: "UDP audio error")
                }
            } finally {
                cleanupResources()
            }
        }, "WeaveAudioRelayRx")
        worker = t
        t.start()
    }

    fun stop() {
        running.set(false)
        cleanupResources()
        runCatching { worker?.interrupt() }
        worker = null
    }

    private fun cleanupResources() {
        runCatching { socket?.close() }
        socket = null
        runCatching {
            track?.pause()
            track?.flush()
            track?.release()
        }
        track = null
    }
}
