package org.weave.android.protocol

import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.security.SecureRandom

/**
 * Server side of the encrypted file protocol on port 42422.
 * Matches Rust `weave_protocol::secure_stream`, which documents the wire format. The token only
 * derives keys and is never sent, so a client without it fails on its first frame.
 */
class WeaveSecureStream private constructor(
    private val rawIn: DataInputStream,
    private val rawOut: DataOutputStream,
    private val cipher: SessionCipher,
) {
    val input: InputStream = object : InputStream() {
        private var buf = ByteArray(0)
        private var pos = 0
        private var done = false

        override fun read(): Int {
            val one = ByteArray(1)
            return if (read(one, 0, 1) < 0) -1 else one[0].toInt() and 0xFF
        }

        override fun read(b: ByteArray, off: Int, len: Int): Int {
            if (len == 0) return 0
            if (pos == buf.size && !done) {
                val size = rawIn.readInt()
                if (size !in TAG_LEN..MAX_CHUNK + TAG_LEN) throw IOException("invalid frame length $size")
                val ct = ByteArray(size).also { rawIn.readFully(it) }
                buf = try {
                    cipher.decrypt(ct)
                } catch (e: Exception) {
                    throw IOException("file request failed authentication", e)
                }
                pos = 0
                done = buf.isEmpty()
            }
            if (done) return -1
            val n = minOf(len, buf.size - pos)
            buf.copyInto(b, off, pos, pos + n)
            pos += n
            return n
        }
    }

    /** Each write becomes one or more frames, so wrap this in a BufferedOutputStream. */
    val output: OutputStream = object : OutputStream() {
        override fun write(b: Int) = write(byteArrayOf(b.toByte()), 0, 1)

        override fun write(b: ByteArray, off: Int, len: Int) {
            var at = off
            while (at < off + len) {
                val n = minOf(MAX_CHUNK, off + len - at)
                writeFrame(rawOut, cipher.encrypt(b.copyOfRange(at, at + n)))
                at += n
            }
        }
    }

    /** Sends the authenticated end marker. Call only after a complete response. */
    fun finish() = writeFrame(rawOut, cipher.encrypt(ByteArray(0)))

    companion object {
        private const val MAX_CHUNK = 64 * 1024
        private const val TAG_LEN = 16
        private const val NONCE_LEN = 32
        private val MAGIC = "WVS1".toByteArray(Charsets.US_ASCII)

        fun accept(rawInput: InputStream, rawOutput: OutputStream, token: String): WeaveSecureStream {
            val input = DataInputStream(rawInput)
            val output = DataOutputStream(rawOutput)
            val magic = ByteArray(MAGIC.size).also { input.readFully(it) }
            if (!magic.contentEquals(MAGIC)) throw IOException("client did not speak the encrypted file protocol")
            val clientNonce = ByteArray(NONCE_LEN).also { input.readFully(it) }
            val serverNonce = ByteArray(NONCE_LEN).also { SecureRandom().nextBytes(it) }
            output.write(serverNonce)
            output.flush()
            return WeaveSecureStream(input, output, cipher(token, clientNonce, serverNonce, isClient = false))
        }

        internal fun cipher(token: String, clientNonce: ByteArray, serverNonce: ByteArray, isClient: Boolean) =
            SessionCipher(
                token.toByteArray(Charsets.UTF_8),
                isClient,
                salt = clientNonce + serverNonce,
                c2sInfo = "weave-files-c2s",
                s2cInfo = "weave-files-s2c",
            )
    }
}
