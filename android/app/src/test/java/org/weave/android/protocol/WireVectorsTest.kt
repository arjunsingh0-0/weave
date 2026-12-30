package org.weave.android.protocol

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test
import org.weave.android.service.WeaveUpdater
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.DataOutputStream
import java.io.IOException
import java.io.PipedInputStream
import java.io.PipedOutputStream
import kotlin.concurrent.thread

/** Known answers shared with Rust `weave_protocol::wire_vectors`. If one side changes, both must. */
class WireVectorsTest {
    private fun hex(b: ByteArray) = b.joinToString("") { "%02x".format(it) }
    private fun fill(v: Int) = ByteArray(32) { v.toByte() }

    @Test
    fun meshProof() {
        val key = WeaveMesh.deriveKey(" correct horse battery ")!!
        val binding = WeaveMesh.channelBinding(fill(7))
        val proof = WeaveMesh.proof(key, WeaveMesh.INITIATOR, binding, "keyA", "keyB")
        assertEquals("7777c6367308a87c756a1c4ed8e1cab7c3d8b8b5c0395e99c185d6a42feaba08", hex(proof))
    }

    @Test
    fun fileStreamFrames() {
        val client = WeaveSecureStream.cipher("token", fill(1), fill(2), isClient = true)
        val server = WeaveSecureStream.cipher("token", fill(1), fill(2), isClient = false)
        assertEquals("4f26c6528d349a68e98af90162b375d60fcb093a85", hex(client.encrypt("hello".toByteArray())))
        assertEquals("78ac2cd20be92f069e3c31af3a8f9545272de3db65", hex(server.encrypt("hello".toByteArray())))
    }

    /** Runs one request against the server side, with the test acting as the Rust client. */
    private fun exchange(serverToken: String, clientToken: String): ByteArray {
        val toServer = PipedOutputStream()
        val serverIn = PipedInputStream(toServer, 1 shl 20)
        val fromServer = PipedOutputStream()
        val clientIn = java.io.DataInputStream(PipedInputStream(fromServer, 1 shl 20))
        var failure: Throwable? = null
        val server = thread {
            try {
                val s = WeaveSecureStream.accept(serverIn, fromServer, serverToken)
                val line = s.input.bufferedReader().readLine()
                s.output.write(line.toByteArray() + ByteArray(150_000))
                s.finish()
            } catch (e: Throwable) {
                failure = e
            }
        }
        val out = DataOutputStream(toServer)
        out.write("WVS1".toByteArray())
        out.write(fill(1))
        val serverNonce = ByteArray(32).also { clientIn.readFully(it) }
        val cipher = WeaveSecureStream.cipher(clientToken, fill(1), serverNonce, isClient = true)
        writeFrame(out, cipher.encrypt("GET /albums\r\n".toByteArray()))
        writeFrame(out, cipher.encrypt(ByteArray(0)))
        server.join(10_000)
        failure?.let { throw it }
        val got = ByteArrayOutputStream()
        while (true) {
            val plain = cipher.decrypt(readFrame(clientIn)!!)
            if (plain.isEmpty()) return got.toByteArray()
            got.write(plain)
        }
    }

    @Test
    fun serverStreamRoundTrip() {
        assertArrayEquals("GET /albums".toByteArray() + ByteArray(150_000), exchange("t", "t"))
    }

    @Test
    fun serverRejectsWrongTokenAndPlainHttp() {
        assertThrows(IOException::class.java) { exchange("right", "wrong") }
        val http = ByteArrayInputStream("GET /albums HTTP/1.1\r\nX-Weave-Token: t\r\n\r\n".toByteArray())
        assertThrows(IOException::class.java) { WeaveSecureStream.accept(http, ByteArrayOutputStream(), "t") }
    }

    @Test
    fun checksumLookupMatchesExactName() {
        val h = "ab".repeat(32)
        assertEquals(h, WeaveUpdater.expectedChecksum("$h  weave-android.apk\n", "weave-android.apk"))
        assertEquals(null, WeaveUpdater.expectedChecksum("$h  weave-android.apk\n", "android.apk"))
    }
}
