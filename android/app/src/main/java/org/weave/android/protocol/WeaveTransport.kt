package org.weave.android.protocol

import org.json.JSONArray
import org.json.JSONObject
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.EOFException
import java.net.Socket
import java.security.MessageDigest

const val WEAVE_PROTOCOL_VERSION = 1
const val WEAVE_DISCOVERY_PORT = 42420
const val WEAVE_TCP_PORT = 42421
const val WEAVE_MULTICAST_V4 = "239.255.77.77"
const val WEAVE_DISCOVERY_MAGIC = "WEAVE_DISCOVERY_V1"

fun deriveMeshTagHex(passphrase: String?): String? {
    val trimmed = passphrase?.trim().orEmpty()
    if (trimmed.isEmpty()) return null
    val md = MessageDigest.getInstance("SHA-256")
    md.update("weave-mesh-account-v1:".toByteArray(Charsets.UTF_8))
    md.update(trimmed.toByteArray(Charsets.UTF_8))
    val digest = md.digest()
    return digest.take(8).joinToString("") { "%02x".format(it) }
}

data class PeerDeviceInfo(
    val deviceId: String,
    val deviceName: String,
    val kind: String,
    val osName: String,
    val publicKeyB64: String,
    val batteryPercent: Int? = null,
    val meshTag: String? = null,
    val altAddresses: List<String> = emptyList(),
) {
    fun toJson(): JSONObject = JSONObject().apply {
        put("device_id", deviceId)
        put("device_name", deviceName)
        put("kind", kind)
        put("os_name", osName)
        put("public_key_b64", publicKeyB64)
        put("protocol_version", WEAVE_PROTOCOL_VERSION)
        if (batteryPercent != null) put("battery_percent", batteryPercent) else put("battery_percent", JSONObject.NULL)
        put("charging", JSONObject.NULL)
        if (meshTag != null) put("mesh_tag", meshTag)
        if (altAddresses.isNotEmpty()) {
            put("alt_addresses", JSONArray().apply { altAddresses.forEach { put(it) } })
        }
        put(
            "capabilities",
            JSONObject().apply {
                put("clipboard", true)
                put("airdrop", true)
                put("handoff", true)
                put("focus_sync", true)
                put("notifications", true)
                put("calls_audio", true)
                put("continuity_camera", true)
                put("instant_hotspot", true)
                put("proximity_unlock", true)
            },
        )
    }

    companion object {
        fun fromJson(obj: JSONObject): PeerDeviceInfo {
            val alts = mutableListOf<String>()
            obj.optJSONArray("alt_addresses")?.let { arr ->
                for (i in 0 until arr.length()) {
                    val s = arr.optString(i, "").trim()
                    if (s.isNotEmpty()) alts.add(s)
                }
            }
            val tag = if (obj.isNull("mesh_tag")) null else obj.optString("mesh_tag", "").takeIf { it.isNotEmpty() }
            return PeerDeviceInfo(
                deviceId = obj.getString("device_id"),
                deviceName = obj.getString("device_name"),
                kind = obj.optString("kind", "laptop"),
                osName = obj.optString("os_name", "Linux"),
                publicKeyB64 = obj.getString("public_key_b64"),
                batteryPercent = if (obj.isNull("battery_percent")) null else obj.optInt("battery_percent"),
                meshTag = tag,
                altAddresses = alts,
            )
        }
    }
}

data class HandshakeResult(
    val peer: PeerDeviceInfo,
    val sasCode: String,
    val channel: EncryptedChannel,
)

class EncryptedChannel(
    private val socket: Socket,
    private val cipher: SessionCipher,
) {
    private val input = DataInputStream(socket.getInputStream())
    private val output = DataOutputStream(socket.getOutputStream())

    @Synchronized
    fun sendJson(obj: JSONObject) {
        val plain = obj.toString().toByteArray(Charsets.UTF_8)
        val ct = cipher.encrypt(plain)
        writeFrame(output, ct)
    }

    fun recvJson(): JSONObject? {
        val ct = readFrame(input) ?: return null
        val plain = cipher.decrypt(ct)
        return JSONObject(String(plain, Charsets.UTF_8))
    }

    fun close() {
        runCatching { socket.close() }
    }
}

object WeaveHandshake {
    private const val MAX_FRAME = 8 * 1024 * 1024

    fun performClient(socket: Socket, identity: DeviceIdentity, localInfo: PeerDeviceInfo): HandshakeResult {
        val input = DataInputStream(socket.getInputStream())
        val output = DataOutputStream(socket.getOutputStream())

        val (ephPriv, ephPubB64) = WeaveCrypto.generateEphemeralX25519()
        val hello = buildHello(identity, localInfo, ephPubB64)
        writeFrame(output, hello.toString().toByteArray(Charsets.UTF_8))

        val peerRaw = readFrame(input) ?: throw EOFException("server closed during handshake")
        val peerHello = JSONObject(String(peerRaw, Charsets.UTF_8))
        val (peerInfo, peerEph) = verifyHello(peerHello)

        val shared = WeaveCrypto.diffieHellman(ephPriv, peerEph)
        val sas = WeaveCrypto.deriveSasCode(localInfo.publicKeyB64, peerInfo.publicKeyB64, shared)
        return HandshakeResult(peerInfo, sas, EncryptedChannel(socket, SessionCipher(shared, true)))
    }

    fun performServer(socket: Socket, identity: DeviceIdentity, localInfo: PeerDeviceInfo): HandshakeResult {
        val input = DataInputStream(socket.getInputStream())
        val output = DataOutputStream(socket.getOutputStream())

        val peerRaw = readFrame(input) ?: throw EOFException("client closed during handshake")
        val peerHello = JSONObject(String(peerRaw, Charsets.UTF_8))
        val (peerInfo, peerEph) = verifyHello(peerHello)

        val (ephPriv, ephPubB64) = WeaveCrypto.generateEphemeralX25519()
        val hello = buildHello(identity, localInfo, ephPubB64)
        writeFrame(output, hello.toString().toByteArray(Charsets.UTF_8))

        val shared = WeaveCrypto.diffieHellman(ephPriv, peerEph)
        val sas = WeaveCrypto.deriveSasCode(localInfo.publicKeyB64, peerInfo.publicKeyB64, shared)
        return HandshakeResult(peerInfo, sas, EncryptedChannel(socket, SessionCipher(shared, false)))
    }

    private fun buildHello(identity: DeviceIdentity, info: PeerDeviceInfo, ephPubB64: String): JSONObject {
        val signInput = "weave-hello-v1:${info.deviceId}:$ephPubB64".toByteArray(Charsets.UTF_8)
        val sig = identity.sign(signInput)
        return JSONObject().apply {
            put("device", info.toJson())
            put("ephemeral_x25519_b64", ephPubB64)
            put("signature_b64", sig)
        }
    }

    private fun verifyHello(hello: JSONObject): Pair<PeerDeviceInfo, String> {
        val dev = PeerDeviceInfo.fromJson(hello.getJSONObject("device"))
        val eph = hello.getString("ephemeral_x25519_b64")
        val sig = hello.getString("signature_b64")
        val signInput = "weave-hello-v1:${dev.deviceId}:$eph".toByteArray(Charsets.UTF_8)
        if (!WeaveCrypto.verifySignature(dev.publicKeyB64, signInput, sig)) {
            throw SecurityException("Ed25519 handshake verification failed for ${dev.deviceName}")
        }
        return dev to eph
    }
}

internal fun writeFrame(output: DataOutputStream, bytes: ByteArray) {
    output.writeInt(bytes.size)
    output.write(bytes)
    output.flush()
}

internal fun readFrame(input: DataInputStream): ByteArray? {
    val len = try {
        input.readInt()
    } catch (_: EOFException) {
        return null
    }
    if (len < 0 || len > 8 * 1024 * 1024) {
        throw IllegalStateException("Invalid frame length: $len")
    }
    val buf = ByteArray(len)
    input.readFully(buf)
    return buf
}
