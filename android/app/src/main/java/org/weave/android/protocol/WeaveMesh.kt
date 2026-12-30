package org.weave.android.protocol

import org.bouncycastle.crypto.digests.SHA256Digest
import org.bouncycastle.crypto.generators.PKCS5S2ParametersGenerator
import org.bouncycastle.crypto.macs.HMac
import org.bouncycastle.crypto.params.KeyParameter
import java.security.MessageDigest

/**
 * Proof of knowing the Mesh Passphrase, sent only inside the encrypted session.
 * Matches Rust `weave_protocol::mesh` byte-for-byte; see there for the design.
 */
object WeaveMesh {
    const val INITIATOR = "initiator"
    const val RESPONDER = "responder"

    private const val ITERATIONS = 600_000
    private var cached: Pair<String, ByteArray>? = null

    /** Slow on first use for a given passphrase: call off the main thread. */
    @Synchronized
    fun deriveKey(passphrase: String?): ByteArray? {
        val trimmed = passphrase?.trim().orEmpty()
        if (trimmed.isEmpty()) return null
        cached?.let { (forPassphrase, key) -> if (forPassphrase == trimmed) return key }
        val gen = PKCS5S2ParametersGenerator(SHA256Digest())
        gen.init(
            trimmed.toByteArray(Charsets.UTF_8),
            "weave-mesh-key-v2".toByteArray(Charsets.UTF_8),
            ITERATIONS,
        )
        val key = (gen.generateDerivedMacParameters(256) as KeyParameter).key
        cached = trimmed to key
        return key
    }

    fun channelBinding(sharedSecret: ByteArray): ByteArray =
        hkdfSha256(sharedSecret, "weave-session-salt-v1".toByteArray(Charsets.UTF_8), "weave-channel-binding-v2")

    fun proof(
        key: ByteArray,
        proverRole: String,
        channelBinding: ByteArray,
        initiatorKeyB64: String,
        responderKeyB64: String,
    ): ByteArray {
        val mac = HMac(SHA256Digest())
        mac.init(KeyParameter(key))
        val head = "weave-mesh-proof-v2:$proverRole:".toByteArray(Charsets.UTF_8)
        val tail = "$initiatorKeyB64:$responderKeyB64".toByteArray(Charsets.UTF_8)
        for (part in listOf(head, channelBinding, tail)) mac.update(part, 0, part.size)
        return ByteArray(mac.macSize).also { mac.doFinal(it, 0) }
    }

    fun verify(expected: ByteArray, actual: ByteArray): Boolean = MessageDigest.isEqual(expected, actual)
}
