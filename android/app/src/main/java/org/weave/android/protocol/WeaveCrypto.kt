package org.weave.android.protocol

import android.content.Context
import android.os.Build
import android.util.Base64
import org.bouncycastle.crypto.digests.SHA256Digest
import org.bouncycastle.crypto.generators.HKDFBytesGenerator
import org.bouncycastle.crypto.modes.ChaCha20Poly1305
import org.bouncycastle.crypto.params.AEADParameters
import org.bouncycastle.crypto.params.Ed25519PrivateKeyParameters
import org.bouncycastle.crypto.params.Ed25519PublicKeyParameters
import org.bouncycastle.crypto.params.HKDFParameters
import org.bouncycastle.crypto.params.KeyParameter
import org.bouncycastle.crypto.params.X25519PrivateKeyParameters
import org.bouncycastle.crypto.params.X25519PublicKeyParameters
import org.bouncycastle.crypto.signers.Ed25519Signer
import java.nio.ByteBuffer
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.UUID

data class DeviceIdentity(
    val deviceId: String,
    val deviceName: String,
    val signingKeyB64: String,
    val verifyingKeyB64: String,
) {
    fun sign(payload: ByteArray): String {
        val raw = Base64.decode(signingKeyB64, Base64.NO_WRAP)
        val priv = Ed25519PrivateKeyParameters(raw, 0)
        val signer = Ed25519Signer()
        signer.init(true, priv)
        signer.update(payload, 0, payload.size)
        return Base64.encodeToString(signer.generateSignature(), Base64.NO_WRAP)
    }

    companion object {
        private const val PREFS = "weave_identity_prefs"

        fun loadOrCreate(context: Context): DeviceIdentity {
            val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            val existingId = prefs.getString("device_id", null)
            val existingSk = prefs.getString("sk_b64", null)
            val existingPk = prefs.getString("pk_b64", null)
            val existingName = prefs.getString("device_name", null)
            if (existingId != null && existingSk != null && existingPk != null && existingName != null) {
                return DeviceIdentity(existingId, existingName, existingSk, existingPk)
            }

            val priv = Ed25519PrivateKeyParameters(SecureRandom())
            val pub = priv.generatePublicKey()
            val id = UUID.randomUUID().toString()
            val modelName = Build.MODEL?.takeIf { it.isNotBlank() } ?: "Android Phone"
            val skB64 = Base64.encodeToString(priv.encoded, Base64.NO_WRAP)
            val pkB64 = Base64.encodeToString(pub.encoded, Base64.NO_WRAP)

            prefs.edit()
                .putString("device_id", id)
                .putString("device_name", modelName)
                .putString("sk_b64", skB64)
                .putString("pk_b64", pkB64)
                .apply()

            return DeviceIdentity(id, modelName, skB64, pkB64)
        }
    }
}

object WeaveCrypto {
    fun verifySignature(pubkeyB64: String, payload: ByteArray, sigB64: String): Boolean {
        val pkRaw = Base64.decode(pubkeyB64, Base64.NO_WRAP)
        val sigRaw = Base64.decode(sigB64, Base64.NO_WRAP)
        val pub = Ed25519PublicKeyParameters(pkRaw, 0)
        val verifier = Ed25519Signer()
        verifier.init(false, pub)
        verifier.update(payload, 0, payload.size)
        return verifier.verifySignature(sigRaw)
    }

    fun generateEphemeralX25519(): Pair<X25519PrivateKeyParameters, String> {
        val priv = X25519PrivateKeyParameters(SecureRandom())
        val pub = priv.generatePublicKey()
        return priv to Base64.encodeToString(pub.encoded, Base64.NO_WRAP)
    }

    fun diffieHellman(priv: X25519PrivateKeyParameters, peerPubB64: String): ByteArray {
        val peerPub = X25519PublicKeyParameters(Base64.decode(peerPubB64, Base64.NO_WRAP), 0)
        val shared = ByteArray(32)
        priv.generateSecret(peerPub, shared, 0)
        return shared
    }

    /** Matches Rust `weave_protocol::crypto::derive_sas_code` byte-for-byte. */
    fun deriveSasCode(pubkeyA: String, pubkeyB: String, sharedSecret: ByteArray): String {
        val (first, second) = if (pubkeyA <= pubkeyB) pubkeyA to pubkeyB else pubkeyB to pubkeyA
        val md = MessageDigest.getInstance("SHA-256")
        md.update("weave-sas-v1:".toByteArray(Charsets.UTF_8))
        md.update(first.toByteArray(Charsets.UTF_8))
        md.update(":".toByteArray(Charsets.UTF_8))
        md.update(second.toByteArray(Charsets.UTF_8))
        md.update(sharedSecret)
        val digest = md.digest()
        val u32 = ((digest[0].toLong() and 0xFF) shl 24) or
            ((digest[1].toLong() and 0xFF) shl 16) or
            ((digest[2].toLong() and 0xFF) shl 8) or
            (digest[3].toLong() and 0xFF)
        val num = (u32 % 1_000_000L).toInt()
        return String.format("%03d %03d", num / 1000, num % 1000)
    }

    fun sha256Hex(bytes: ByteArray): String {
        val digest = MessageDigest.getInstance("SHA-256").digest(bytes)
        return digest.joinToString("") { "%02x".format(it) }
    }
}

internal fun hkdfSha256(ikm: ByteArray, salt: ByteArray, info: String): ByteArray {
    val gen = HKDFBytesGenerator(SHA256Digest())
    gen.init(HKDFParameters(ikm, salt, info.toByteArray(Charsets.UTF_8)))
    return ByteArray(32).also { gen.generateBytes(it, 0, it.size) }
}

/**
 * Matches Rust `weave_protocol::crypto::SessionCipher` (HKDF-SHA256 + ChaCha20-Poly1305 AEAD).
 */
class SessionCipher(
    sharedSecret: ByteArray,
    isInitiator: Boolean,
    salt: ByteArray = "weave-session-salt-v1".toByteArray(Charsets.UTF_8),
    c2sInfo: String = "weave-c2s-key",
    s2cInfo: String = "weave-s2c-key",
) {
    private val txKey: ByteArray
    private val rxKey: ByteArray
    private var txCounter: Long = 0L
    private var rxCounter: Long = 0L

    init {
        val c2s = hkdfSha256(sharedSecret, salt, c2sInfo)
        val s2c = hkdfSha256(sharedSecret, salt, s2cInfo)
        if (isInitiator) {
            txKey = c2s
            rxKey = s2c
        } else {
            txKey = s2c
            rxKey = c2s
        }
    }

    private fun counterToNonce(counter: Long): ByteArray {
        val buf = ByteBuffer.allocate(12)
        buf.putInt(0)
        buf.putLong(counter)
        return buf.array()
    }

    @Synchronized
    fun encrypt(plaintext: ByteArray): ByteArray {
        val nonce = counterToNonce(txCounter++)
        val cipher = ChaCha20Poly1305()
        cipher.init(true, AEADParameters(KeyParameter(txKey), 128, nonce))
        val out = ByteArray(cipher.getOutputSize(plaintext.size))
        val len = cipher.processBytes(plaintext, 0, plaintext.size, out, 0)
        cipher.doFinal(out, len)
        return out
    }

    @Synchronized
    fun decrypt(ciphertext: ByteArray): ByteArray {
        val nonce = counterToNonce(rxCounter++)
        val cipher = ChaCha20Poly1305()
        cipher.init(false, AEADParameters(KeyParameter(rxKey), 128, nonce))
        val out = ByteArray(cipher.getOutputSize(ciphertext.size))
        val len = cipher.processBytes(ciphertext, 0, ciphertext.size, out, 0)
        val fin = cipher.doFinal(out, len)
        return out.copyOf(len + fin)
    }
}
