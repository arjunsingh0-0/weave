package org.weave.android.service

import android.app.KeyguardManager
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.media.RingtoneManager
import android.net.Uri
import android.net.wifi.WifiManager
import android.os.BatteryManager
import android.os.Build
import android.os.Environment
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.SystemClock
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.telecom.TelecomManager
import android.util.Base64
import android.util.Log
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import org.json.JSONArray
import org.json.JSONObject
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import org.weave.android.protocol.DeviceIdentity
import org.weave.android.protocol.EncryptedChannel
import org.weave.android.protocol.HandshakeResult
import org.weave.android.protocol.PeerDeviceInfo
import org.weave.android.protocol.WEAVE_DISCOVERY_MAGIC
import org.weave.android.protocol.WEAVE_DISCOVERY_PORT
import org.weave.android.protocol.WEAVE_MULTICAST_V4
import org.weave.android.protocol.WEAVE_PROTOCOL_VERSION
import org.weave.android.protocol.WEAVE_TCP_PORT
import org.weave.android.protocol.WeaveCrypto
import org.weave.android.protocol.WeaveHandshake
import org.weave.android.protocol.WeaveMesh
import java.io.File
import java.io.FileOutputStream
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.MulticastSocket
import java.net.ServerSocket
import java.net.Socket
import java.security.MessageDigest
import java.time.Instant
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap

data class PeerUiState(
    val deviceId: String,
    val deviceName: String,
    val osName: String,
    val kind: String,
    val address: String?,
    val trusted: Boolean,
    val connected: Boolean,
    val pairingPending: Boolean,
    val sasCode: String?,
)

data class CameraUiState(
    val active: Boolean = false,
    val lens: String = "rear_wide",
    val quality: String = "1080p",
    val torch: Boolean = false,
    val includeMic: Boolean = true,
    val targetName: String? = null,
)

data class AudioRelayUiState(
    val active: Boolean = false,
    val peerId: String? = null,
    val peerName: String? = null,
)

class WeaveService : Service() {

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private lateinit var identity: DeviceIdentity

    private data class PeerSession(
        var info: PeerDeviceInfo,
        var address: String?,
        var sasCode: String?,
        var channel: EncryptedChannel?,
        var sessionId: Long = 0L,
        var pairingPending: Boolean = false,
        /** Public key we sent a pair_request to. Only a pair_accept from this key is honoured. */
        var pairRequestedKey: String? = null,
    )

    /** Facts about one session, fixed by its handshake. Trust decisions use only these. */
    private class SessionContext(hs: HandshakeResult) {
        val peerKeyB64 = hs.peer.publicKeyB64
        val channelBinding = hs.channelBinding
        val isInitiator = hs.isInitiator
        val meshProofSeen = AtomicBoolean(false)
    }

    private data class IncomingFile(
        val file: File,
        val out: FileOutputStream,
        val digest: MessageDigest,
        val expectedSha: String,
    )

    private data class OutgoingFile(
        val peerId: String,
        val uri: Uri,
        val fileName: String,
        val sha256Hex: String,
    )

    private val peers = ConcurrentHashMap<String, PeerSession>()
    private val trustedKeys = ConcurrentHashMap<String, String>()
    private val connectingPeers = ConcurrentHashMap.newKeySet<String>()
    private val sessionSeq = AtomicLong(1L)
    private val meshFailureLock = Any()
    private var meshFailureWindowStart = 0L
    private var meshFailures = 0
    private val incomingFiles = ConcurrentHashMap<String, IncomingFile>()
    private val outgoingFiles = ConcurrentHashMap<String, OutgoingFile>()
    private var multicastLock: WifiManager.MulticastLock? = null
    private var bleContinuity: WeaveBleContinuity? = null
    private var fileServer: WeaveFileServer? = null
    private var cameraStreamer: WeaveCameraStreamer? = null
    private var cameraTargetPeerId: String? = null
    private var audioRelay: WeaveAudioRelay? = null
    private var audioRelayPeerId: String? = null
    private var hotspotReservation: WifiManager.LocalOnlyHotspotReservation? = null
    @Volatile
    private var lastClipboardHash: String? = null
    private var clipListener: ClipboardManager.OnPrimaryClipChangedListener? = null

    override fun onCreate() {
        super.onCreate()
        instance = this
        identity = DeviceIdentity.loadOrCreate(this)
        loadTrusted()
        runCatching {
            val wm = applicationContext.getSystemService(WifiManager::class.java)
            multicastLock = wm?.createMulticastLock("weave_mcast")?.apply {
                setReferenceCounted(false)
                acquire()
            }
        }
        bleContinuity = WeaveBleContinuity(applicationContext).also {
            it.startAdvertising()
        }
        fileServer = WeaveFileServer(applicationContext).also { it.start() }
        audioRelay = WeaveAudioRelay(applicationContext)
        runCatching {
            val cm = getSystemService(ClipboardManager::class.java)
            val listener = ClipboardManager.OnPrimaryClipChangedListener {
                syncSystemClipboardIfNew(applicationContext)
            }
            cm?.addPrimaryClipChangedListener(listener)
            clipListener = listener
        }
        startForeground(101, buildForegroundNotification())
        startTcpServer()
        startDiscoveryLoop()
        startCrossNetworkReconnectLoop()
        startAutoUpdateCheckLoop()
    }

    /**
     * Cross-network automatic failover loop (runs every 15s ONLY for disconnected trusted peers).
     * Automatically dials saved Tailscale (`100.x.y.z:42421`) & LAN addresses so switching from
     * home Wi-Fi to 5G + Tailscale reconnects seamlessly to Morgoth & Minas-Tirith!
     */
    private fun startCrossNetworkReconnectLoop() {
        scope.launch {
            delay(5_000)
            while (true) {
                runCatching {
                    val savedAddrs = loadSavedPeerAddresses()
                    for ((peerId, addrList) in savedAddrs) {
                        if (!trustedKeys.containsKey(peerId)) continue
                        val alreadyUp = peers[peerId]?.channel != null
                        if (alreadyUp) continue
                        if (!connectingPeers.add(peerId)) continue
                        scope.launch {
                            try {
                                for (addr in addrList) {
                                    if (peers[peerId]?.channel != null) break
                                    if (connectBlocking(addr) != null) break
                                }
                            } finally {
                                connectingPeers.remove(peerId)
                            }
                        }
                    }
                }
                delay(15_000)
            }
        }
    }

    private fun detectLocalTailscaleIp(): String? {
        return runCatching {
            val ifaces = java.net.NetworkInterface.getNetworkInterfaces() ?: return null
            while (ifaces.hasMoreElements()) {
                val iface = ifaces.nextElement()
                if (!iface.isUp || iface.isLoopback) continue
                val addrs = iface.inetAddresses
                while (addrs.hasMoreElements()) {
                    val a = addrs.nextElement()
                    if (a is java.net.Inet4Address) {
                        val b = a.address
                        val first = b[0].toInt() and 0xFF
                        val second = b[1].toInt() and 0xFF
                        // Tailscale CGNAT range: 100.64.0.0/10
                        if (first == 100 && second in 64..127) {
                            return "${a.hostAddress}:$WEAVE_TCP_PORT"
                        }
                    }
                }
            }
            null
        }.getOrNull()
    }

    private fun loadSavedPeerAddresses(): Map<String, List<String>> {
        val prefs = getSharedPreferences("weave_peer_addrs", Context.MODE_PRIVATE)
        val out = mutableMapOf<String, List<String>>()
        for ((k, v) in prefs.all) {
            val list = (v as? String)?.split(",")?.map { it.trim() }?.filter { it.isNotEmpty() }.orEmpty()
            if (list.isNotEmpty()) out[k] = list
        }
        return out
    }

    private fun savePeerAddresses(peerId: String, primary: String?, alts: List<String>) {
        val prefs = getSharedPreferences("weave_peer_addrs", Context.MODE_PRIVATE)
        val existing = prefs.getString(peerId, "")?.split(",")?.map { it.trim() }?.filter { it.isNotEmpty() }.orEmpty()
        val merged = LinkedHashSet<String>()
        if (!primary.isNullOrBlank()) {
            val norm = if (primary.contains(':')) primary else "$primary:$WEAVE_TCP_PORT"
            merged.add(norm)
        }
        for (a in alts) {
            if (a.isNotBlank()) merged.add(if (a.contains(':')) a else "$a:$WEAVE_TCP_PORT")
        }
        for (e in existing) merged.add(e)
        prefs.edit().putString(peerId, merged.joinToString(",")).apply()
    }

    private fun startAutoUpdateCheckLoop() {
        scope.launch {
            delay(15_000)
            while (true) {
                runCatching {
                    val info = WeaveUpdater.checkLatestRelease(applicationContext)
                    _updateAvailableFlow.value = info
                }
                delay(6 * 60 * 60 * 1000L) // check every 6 hours automatically
            }
        }
    }

    fun checkUpdateNow(repoOverride: String? = null) {
        scope.launch {
            _statusFlow.value = "Checking GitHub Releases…"
            val info = WeaveUpdater.checkLatestRelease(applicationContext, repoOverride)
            _updateAvailableFlow.value = info
            _statusFlow.value = if (info != null) {
                "Update ${info.latestTag} ready — tap Install Update!"
            } else {
                "Weave Android is up to date"
            }
        }
    }

    fun installAvailableUpdate() {
        val info = _updateAvailableFlow.value ?: return
        scope.launch {
            if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.O &&
                !applicationContext.packageManager.canRequestPackageInstalls()
            ) {
                _statusFlow.value = "Allow 'Install unknown apps' for Weave, then tap Update again"
                WeaveUpdater.downloadAndPromptInstall(applicationContext, info)
                return@launch
            }
            _statusFlow.value = "Downloading Weave ${info.latestTag} APK…"
            val ok = WeaveUpdater.downloadAndPromptInstall(applicationContext, info)
            if (ok) {
                _statusFlow.value = "Opening Android installer for ${info.latestTag}…"
            } else {
                _statusFlow.value = "Failed to download APK update — tap Update to retry"
            }
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int = START_STICKY
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onDestroy() {
        instance = null
        cameraStreamer?.stop()
        audioRelay?.stop()
        bleContinuity?.stopAdvertising()
        fileServer?.stop()
        clipListener?.let { l ->
            runCatching { getSystemService(ClipboardManager::class.java)?.removePrimaryClipChangedListener(l) }
        }
        clipListener = null
        runCatching { hotspotReservation?.close() }
        runCatching { multicastLock?.release() }
        peers.values.forEach { it.channel?.close() }
        scope.cancel()
        super.onDestroy()
    }

    private fun buildForegroundNotification(): Notification {
        val mgr = getSystemService(NotificationManager::class.java)
        val ch = NotificationChannel("weave_core", "Weave Continuity Mesh", NotificationManager.IMPORTANCE_LOW)
        mgr.createNotificationChannel(ch)
        return Notification.Builder(this, "weave_core")
            .setContentTitle("Weave Continuity Active")
            .setContentText("Encrypted mesh ready for Linux (KDE & GNOME) devices")
            .setSmallIcon(android.R.drawable.stat_sys_data_bluetooth)
            .build()
    }

    private fun localInfo(): PeerDeviceInfo {
        val bm = getSystemService(BatteryManager::class.java)
        val bat = bm?.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY)?.takeIf { it in 0..100 }
        val tsAddr = detectLocalTailscaleIp()
        return PeerDeviceInfo(
            deviceId = identity.deviceId,
            deviceName = identity.deviceName,
            kind = "phone",
            osName = "Android ${Build.VERSION.RELEASE}",
            publicKeyB64 = identity.verifyingKeyB64,
            batteryPercent = bat,
            altAddresses = if (tsAddr != null) listOf(tsAddr) else emptyList(),
        )
    }

    private fun startTcpServer() {
        scope.launch {
            runCatching {
                val server = ServerSocket(WEAVE_TCP_PORT)
                while (true) {
                    val sock = server.accept()
                    scope.launch {
                        runCatching {
                            val hs = WeaveHandshake.performServer(sock, identity, localInfo())
                            registerSession(hs, sock.inetAddress.hostAddress)
                        }
                    }
                }
            }
        }
    }

    private fun startDiscoveryLoop() {
        // Advertise beacon every 3s
        scope.launch {
            val mcast = InetAddress.getByName(WEAVE_MULTICAST_V4)
            val bcast = InetAddress.getByName("255.255.255.255")
            DatagramSocket().use { sock ->
                sock.broadcast = true
                while (true) {
                    runCatching {
                        val info = localInfo()
                        val beacon = JSONObject().apply {
                            put("magic", WEAVE_DISCOVERY_MAGIC)
                            put("protocol_version", WEAVE_PROTOCOL_VERSION)
                            put("device_id", info.deviceId)
                            put("device_name", info.deviceName)
                            put("kind", info.kind)
                            put("os_name", info.osName)
                            put("public_key_b64", info.publicKeyB64)
                            put("tcp_port", WEAVE_TCP_PORT)
                            if (info.batteryPercent != null) put("battery_percent", info.batteryPercent)
                        }.toString().toByteArray(Charsets.UTF_8)
                        sock.send(DatagramPacket(beacon, beacon.size, mcast, WEAVE_DISCOVERY_PORT))
                        sock.send(DatagramPacket(beacon, beacon.size, bcast, WEAVE_DISCOVERY_PORT))
                    }
                    delay(3000)
                }
            }
        }

        // Listen for Linux GNOME beacons
        scope.launch {
            runCatching {
                val ms = MulticastSocket(WEAVE_DISCOVERY_PORT)
                ms.reuseAddress = true
                runCatching { ms.joinGroup(InetAddress.getByName(WEAVE_MULTICAST_V4)) }
                val buf = ByteArray(4096)
                while (true) {
                    val pkt = DatagramPacket(buf, buf.size)
                    ms.receive(pkt)
                    runCatching {
                        val obj = JSONObject(String(pkt.data, 0, pkt.length, Charsets.UTF_8))
                        if (obj.optString("magic") != WEAVE_DISCOVERY_MAGIC) return@runCatching
                        val peerId = obj.getString("device_id")
                        if (peerId == identity.deviceId) return@runCatching
                        val addr = "${pkt.address.hostAddress}:${obj.optInt("tcp_port", WEAVE_TCP_PORT)}"
                        val info = PeerDeviceInfo(
                            deviceId = peerId,
                            deviceName = obj.getString("device_name"),
                            kind = obj.optString("kind", "laptop"),
                            osName = obj.optString("os_name", "Linux"),
                            publicKeyB64 = obj.getString("public_key_b64"),
                            batteryPercent = if (obj.isNull("battery_percent")) null else obj.optInt("battery_percent"),
                        )
                        val existing = peers.computeIfAbsent(peerId) {
                            PeerSession(info, addr, null, null)
                        }
                        // Beacons are unauthenticated: never let one replace the identity that a
                        // live session proved in its handshake.
                        if (existing.channel == null) {
                            if (existing.info.publicKeyB64 != info.publicKeyB64) existing.pairingPending = false
                            existing.info = info
                        } else if (existing.info.publicKeyB64 == info.publicKeyB64) {
                            existing.info = existing.info.copy(
                                deviceName = info.deviceName,
                                batteryPercent = info.batteryPercent,
                            )
                        }
                        existing.address = addr
                        publishPeerList()

                        if (trustedKeys.containsKey(peerId) &&
                            existing.channel == null &&
                            identity.deviceId < peerId &&
                            connectingPeers.add(peerId)
                        ) {
                            scope.launch {
                                try {
                                    connectBlocking(addr)
                                } finally {
                                    connectingPeers.remove(peerId)
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fun connectToAddress(address: String) {
        scope.launch {
            connectBlocking(address)
        }
    }

    private fun connectBlocking(address: String): PeerSession? {
        return try {
            _statusFlow.value = "Connecting to $address…"
            val parts = address.split(":")
            val host = parts[0]
            val port = parts.getOrNull(1)?.toIntOrNull() ?: WEAVE_TCP_PORT
            val sock = Socket()
            sock.connect(java.net.InetSocketAddress(host, port), 4000)
            val hs = WeaveHandshake.performClient(sock, identity, localInfo())
            registerSession(hs, address)
            _statusFlow.value = "Connected to ${hs.peer.deviceName} • SAS [${hs.sasCode}]"
            peers[hs.peer.deviceId]
        } catch (e: Exception) {
            Log.e("Weave", "Failed to connect to $address", e)
            _statusFlow.value = "Cannot reach $address (${e.message ?: "firewall/timeout"})"
            null
        }
    }

    private fun isTrustedKey(deviceId: String, keyB64: String) = trustedKeys[deviceId] == keyB64

    private fun meshKey(): ByteArray? = WeaveMesh.deriveKey(
        getSharedPreferences("weave_prefs", Context.MODE_PRIVATE).getString("mesh_account_key", null),
    )

    private fun sendMeshProof(channel: EncryptedChannel, proof: ByteArray) {
        channel.sendJson(
            JSONObject().put("type", "mesh_proof").put("proof_b64", Base64.encodeToString(proof, Base64.NO_WRAP)),
        )
    }

    /** Mirrors Rust `WeaveCore::handle_mesh_proof`. */
    private fun handleMeshProof(peerId: String, ctx: SessionContext, proofB64: String) {
        if (ctx.meshProofSeen.getAndSet(true)) return
        // At most 5 wrong proofs a minute across all peers, to stop online guessing.
        synchronized(meshFailureLock) {
            val now = SystemClock.elapsedRealtime()
            if (now - meshFailureWindowStart > 60_000L) {
                meshFailureWindowStart = now
                meshFailures = 0
            }
            if (meshFailures >= 5) return
        }
        val key = meshKey() ?: return
        val own = identity.verifyingKeyB64
        val (initiator, responder) = if (ctx.isInitiator) own to ctx.peerKeyB64 else ctx.peerKeyB64 to own
        val prover = if (ctx.isInitiator) WeaveMesh.RESPONDER else WeaveMesh.INITIATOR
        val expected = WeaveMesh.proof(key, prover, ctx.channelBinding, initiator, responder)
        val actual = runCatching { Base64.decode(proofB64, Base64.NO_WRAP) }.getOrDefault(ByteArray(0))
        if (!WeaveMesh.verify(expected, actual)) {
            synchronized(meshFailureLock) { meshFailures++ }
            Log.w("Weave", "Mesh Passphrase proof from $peerId did not match")
            return
        }
        val session = peers[peerId] ?: return
        if (session.info.publicKeyB64 != ctx.peerKeyB64) return
        if (!ctx.isInitiator) {
            session.channel?.let {
                sendMeshProof(it, WeaveMesh.proof(key, WeaveMesh.RESPONDER, ctx.channelBinding, initiator, responder))
            }
        }
        if (!isTrustedKey(peerId, ctx.peerKeyB64)) {
            trustPeer(session.info)
            savePeerAddresses(peerId, session.address, session.info.altAddresses)
            _statusFlow.value = "Linked ${session.info.deviceName} via Mesh Passphrase"
        }
    }

    private fun registerSession(hs: HandshakeResult, address: String?) {
        val peer = hs.peer
        val sas = hs.sasCode
        val channel = hs.channel
        val ctx = SessionContext(hs)
        val pinned = trustedKeys[peer.deviceId]
        if (pinned != null && pinned != peer.publicKeyB64) {
            channel.close()
            return
        }
        // Persist BOTH LAN and Tailscale alt_addresses for instant cross-network failover!
        if (trustedKeys.containsKey(peer.deviceId)) {
            savePeerAddresses(peer.deviceId, address, peer.altAddresses)
        }
        val mySessionId = sessionSeq.getAndIncrement()
        val session = peers.computeIfAbsent(peer.deviceId) {
            PeerSession(peer, address, sas, channel, mySessionId)
        }
        val oldChannel = session.channel
        if (session.info.publicKeyB64 != peer.publicKeyB64) {
            // A different identity now holds this device ID: drop any prompt the old one raised.
            session.pairingPending = false
        }
        session.info = peer
        session.sasCode = sas
        session.channel = channel
        session.sessionId = mySessionId
        if (address != null) session.address = address
        if (oldChannel != null && oldChannel !== channel) {
            runCatching { oldChannel.close() }
        }
        publishPeerList()

        // Announce high-speed authenticated binary media server (port 42422) to trusted peers
        if (trustedKeys.containsKey(peer.deviceId)) {
            sendFileServerInfo(channel)
        }

        // The side that dialled proves the passphrase first; the other answers only a valid proof,
        // so a stranger connecting to us learns nothing they could test guesses against.
        if (hs.isInitiator && peer.protocolVersion >= 2) {
            scope.launch {
                runCatching {
                    val key = meshKey() ?: return@launch
                    val proof = WeaveMesh.proof(
                        key,
                        WeaveMesh.INITIATOR,
                        ctx.channelBinding,
                        identity.verifyingKeyB64,
                        ctx.peerKeyB64,
                    )
                    sendMeshProof(channel, proof)
                }
            }
        }

        scope.launch {
            try {
                while (true) {
                    val msg = channel.recvJson() ?: break
                    handleIncomingMessage(peer.deviceId, ctx, msg)
                }
            } finally {
                // Only clear session state if no newer session superseded this socket!
                if (session.sessionId == mySessionId) {
                    session.channel = null
                    publishPeerList()
                }
                channel.close()
            }
        }
    }

    private fun handleIncomingMessage(peerId: String, ctx: SessionContext, msg: JSONObject) {
        val type = msg.optString("type")
        val isTrusted = isTrustedKey(peerId, ctx.peerKeyB64)

        when (type) {
            "pair_request" -> {
                val dev = PeerDeviceInfo.fromJson(msg.getJSONObject("device"))
                if (dev.deviceId != peerId || dev.publicKeyB64 != ctx.peerKeyB64) return
                peers[peerId]?.takeIf { it.info.publicKeyB64 == ctx.peerKeyB64 }?.let {
                    it.info = dev
                    it.pairingPending = true
                }
                publishPeerList()
            }
            "pair_accept" -> {
                val dev = PeerDeviceInfo.fromJson(msg.getJSONObject("device"))
                if (dev.deviceId != peerId || dev.publicKeyB64 != ctx.peerKeyB64) return
                // Only an answer to a request the user made here counts as pairing.
                val session = peers[peerId]
                if (session == null || session.pairRequestedKey != ctx.peerKeyB64) {
                    Log.w("Weave", "Ignoring pair_accept from $peerId that was never requested")
                    return
                }
                session.pairRequestedKey = null
                trustPeer(dev)
            }
            "mesh_proof" -> handleMeshProof(peerId, ctx, msg.optString("proof_b64"))
            "pair_reject" -> {
                peers[peerId]?.let {
                    it.pairingPending = false
                    it.pairRequestedKey = null
                }
                publishPeerList()
            }
            "unpair" -> {
                if (!isTrusted) return
                trustedKeys.remove(peerId)
                saveTrusted()
                publishPeerList()
            }
            else -> if (!isTrusted) return
        }

        when (type) {
            "clipboard_sync" -> {
                val text = msg.optString("text", "")
                if (text.isNotEmpty()) {
                    lastClipboardHash = WeaveCrypto.sha256Hex(text.toByteArray(Charsets.UTF_8))
                    Handler(Looper.getMainLooper()).post {
                        runCatching {
                            val cm = getSystemService(ClipboardManager::class.java)
                            cm?.setPrimaryClip(ClipData.newPlainText("Weave", text))
                        }
                    }
                }
            }
            "file_offer" -> {
                val tid = msg.getString("transfer_id")
                val name = File(msg.getString("file_name")).name.ifBlank { "weave_file" }
                val sha = msg.optString("sha256_hex", "")
                val dir = File(
                    Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS),
                    "Weave",
                )
                dir.mkdirs()
                val dest = File(dir, name)
                incomingFiles[tid] = IncomingFile(dest, FileOutputStream(dest), MessageDigest.getInstance("SHA-256"), sha)
                peers[peerId]?.channel?.sendJson(JSONObject().put("type", "file_accept").put("transfer_id", tid))
            }
            "file_accept" -> {
                val tid = msg.getString("transfer_id")
                val out = outgoingFiles.remove(tid) ?: return
                streamFileToPeer(tid, out)
            }
            "file_chunk" -> {
                val tid = msg.getString("transfer_id")
                val chunk = Base64.decode(msg.getString("data_b64"), Base64.NO_WRAP)
                incomingFiles[tid]?.let {
                    it.out.write(chunk)
                    it.digest.update(chunk)
                }
            }
            "file_complete" -> {
                val tid = msg.getString("transfer_id")
                incomingFiles.remove(tid)?.let {
                    it.out.flush()
                    it.out.close()
                }
            }
            "focus_sync" -> {
                val dnd = msg.optBoolean("dnd_enabled", false)
                val nm = getSystemService(NotificationManager::class.java)
                if (nm?.isNotificationPolicyAccessGranted == true) {
                    nm.setInterruptionFilter(
                        if (dnd) NotificationManager.INTERRUPTION_FILTER_PRIORITY
                        else NotificationManager.INTERRUPTION_FILTER_ALL,
                    )
                }
            }
            "ring_request" -> {
                runCatching {
                    val uri = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE)
                    RingtoneManager.getRingtone(applicationContext, uri)?.play()
                }
            }
            "notification_reply" -> {
                WeaveNotificationListener.sendInlineReply(
                    msg.getString("notification_id"),
                    msg.getString("reply_text"),
                )
            }
            "notification_dismiss" -> {
                WeaveNotificationListener.dismissOnPhone(msg.getString("notification_id"))
            }
            "call_action" -> {
                handleCallAction(msg.optString("action"))
            }
            "camera_control" -> {
                val action = msg.optString("action", "stop")
                val lens = msg.optString("lens", "rear_wide")
                val torch = msg.optBoolean("torch", false)
                val includeMic = msg.optBoolean("include_mic", true)
                handleCameraControl(peerId, action, lens, torch, includeMic)
            }
            "hotspot_request" -> {
                handleHotspotRequest(peerId, msg.optBoolean("enable", false))
            }
            "proximity_ping" -> {
                val nonce = msg.optString("nonce", "")
                val km = getSystemService(KeyguardManager::class.java)
                val unlocked = km?.isDeviceLocked == false
                peers[peerId]?.channel?.sendJson(
                    JSONObject().apply {
                        put("type", "proximity_pong")
                        put("nonce", nonce)
                        put("unlocked_phone", unlocked)
                        put("rssi_dbm", -52)
                    },
                )
            }
            "list_remote_files" -> {
                val reqId = msg.optString("request_id", "")
                val path = msg.optString("path", "photos")
                sendRemoteFilesList(peerId, reqId, path)
            }
            "pull_remote_file" -> {
                val remotePath = msg.optString("remote_path", "")
                if (remotePath.startsWith("content://")) {
                    sendFileUri(peerId, Uri.parse(remotePath))
                } else {
                    val f = File(remotePath)
                    if (f.isFile && f.canRead()) {
                        sendLocalFile(peerId, f)
                    }
                }
            }
            "read_remote_file" -> {
                val reqId = msg.optString("request_id", "")
                val remotePath = msg.optString("remote_path", "")
                scope.launch {
                    readRemoteFileForDav(peerId, reqId, remotePath)
                }
            }
            "audio_relay_control" -> {
                val action = msg.optString("action", "stop")
                val direction = msg.optString("direction", "send_to_peer")
                val sampleRate = msg.optInt("sample_rate", 48000)
                val channels = msg.optInt("channels", 2)
                val token = msg.optString("token", "")
                handleAudioRelayControl(peerId, action, direction, sampleRate, channels, token)
            }
        }
    }

    private fun handleAudioRelayControl(
        peerId: String,
        action: String,
        direction: String,
        sampleRate: Int,
        channels: Int,
        token: String,
    ) {
        val peerName = peers[peerId]?.info?.deviceName ?: "Linux PC"
        if (action == "start" && direction == "send_to_peer" && token.isNotEmpty()) {
            audioRelayPeerId = peerId
            audioRelay?.startReceiving(token, sampleRate, channels) { err ->
                _audioRelayStateFlow.value = AudioRelayUiState(active = false)
                _statusFlow.value = "Audio Relay error: $err"
            }
            _audioRelayStateFlow.value = AudioRelayUiState(active = true, peerId = peerId, peerName = peerName)
            _statusFlow.value = "Playing live PC audio from $peerName (48kHz stereo)"
            scope.launch {
                runCatching {
                    peers[peerId]?.channel?.sendJson(
                        JSONObject().apply {
                            put("type", "audio_relay_status")
                            put("active", true)
                            put("direction", "send_to_peer")
                            put("sample_rate", sampleRate)
                            put("channels", channels)
                        },
                    )
                }
            }
        } else {
            audioRelay?.stop()
            audioRelayPeerId = null
            _audioRelayStateFlow.value = AudioRelayUiState(active = false)
            _statusFlow.value = "Audio Relay stopped"
        }
    }

    fun startAudioRelayFromPc(peerId: String, mode: String = "exclusive") {
        val peerName = peers[peerId]?.info?.deviceName ?: "Linux PC"
        val token = UUID.randomUUID().toString()
        audioRelayPeerId = peerId
        audioRelay?.startReceiving(token, 48000, 2) { err ->
            _audioRelayStateFlow.value = AudioRelayUiState(active = false)
            _statusFlow.value = "Audio Relay error: $err"
        }
        _audioRelayStateFlow.value = AudioRelayUiState(active = true, peerId = peerId, peerName = peerName)
        _statusFlow.value = "Listening to $peerName (${if (mode == "both") "PC + Phone" else "Phone Only"})"
        scope.launch {
            runCatching {
                peers[peerId]?.channel?.sendJson(
                    JSONObject().apply {
                        put("type", "audio_relay_control")
                        put("action", "start")
                        put("direction", "receive_from_peer")
                        put("udp_port", WEAVE_AUDIO_UDP_PORT)
                        put("sample_rate", 48000)
                        put("channels", 2)
                        put("token", token)
                        put("mode", mode)
                    },
                )
            }
        }
    }

    fun stopAudioRelay() {
        val target = audioRelayPeerId
        audioRelay?.stop()
        audioRelayPeerId = null
        _audioRelayStateFlow.value = AudioRelayUiState(active = false)
        _statusFlow.value = "Audio Relay stopped"
        if (target != null) {
            scope.launch {
                runCatching {
                    peers[target]?.channel?.sendJson(
                        JSONObject().apply {
                            put("type", "audio_relay_control")
                            put("action", "stop")
                            put("direction", "")
                            put("udp_port", WEAVE_AUDIO_UDP_PORT)
                            put("sample_rate", 48000)
                            put("channels", 2)
                            put("token", "")
                        },
                    )
                }
            }
        }
    }

    private fun readRemoteFileForDav(peerId: String, requestId: String, remotePath: String) {
        try {
            val (mime, bytes) = if (remotePath.startsWith("content://")) {
                val uri = Uri.parse(remotePath)
                val mimeType = contentResolver.getType(uri) ?: "image/jpeg"
                val data = contentResolver.openInputStream(uri)?.use { it.readBytes() }
                    ?: throw IllegalStateException("cannot open content URI")
                mimeType to data
            } else {
                val f = File(remotePath)
                "application/octet-stream" to f.readBytes()
            }
            if (bytes.size > 6 * 1024 * 1024) {
                peers[peerId]?.channel?.sendJson(
                    JSONObject().apply {
                        put("type", "remote_file_data")
                        put("request_id", requestId)
                        put("mime_type", "")
                        put("data_b64", "")
                        put("error", "File exceeds 6MB inline WebDAV preview limit")
                    },
                )
                return
            }
            peers[peerId]?.channel?.sendJson(
                JSONObject().apply {
                    put("type", "remote_file_data")
                    put("request_id", requestId)
                    put("mime_type", mime)
                    put("data_b64", Base64.encodeToString(bytes, Base64.NO_WRAP))
                    put("error", JSONObject.NULL)
                },
            )
        } catch (e: Exception) {
            peers[peerId]?.channel?.sendJson(
                JSONObject().apply {
                    put("type", "remote_file_data")
                    put("request_id", requestId)
                    put("mime_type", "")
                    put("data_b64", "")
                    put("error", e.message ?: "read failed")
                },
            )
        }
    }

    private fun handleCameraControl(
        peerId: String,
        action: String,
        lens: String,
        torch: Boolean,
        includeMic: Boolean,
        quality: String = "1080p",
    ) {
        if (action == "stop") {
            cameraStreamer?.stop()
            cameraTargetPeerId = null
            _cameraStateFlow.value = CameraUiState(active = false, lens = lens, quality = quality, torch = false, includeMic = includeMic)
            _statusFlow.value = "Continuity Camera stopped"
            return
        }
        cameraTargetPeerId = peerId
        val targetName = peers[peerId]?.info?.deviceName ?: "GNOME"
        if (cameraStreamer == null) {
            cameraStreamer = WeaveCameraStreamer(
                context = applicationContext,
                onJpegFrame = { seq, w, h, rot, b64 ->
                    val target = cameraTargetPeerId ?: return@WeaveCameraStreamer
                    runCatching {
                        peers[target]?.channel?.sendJson(
                            JSONObject().apply {
                                put("type", "camera_frame")
                                put("seq", seq)
                                put("width", w)
                                put("height", h)
                                put("rotation", rot)
                                put("jpeg_b64", b64)
                            },
                        )
                    }
                },
                onAudioFrame = { seq, rate, ch, b64 ->
                    val target = cameraTargetPeerId ?: return@WeaveCameraStreamer
                    runCatching {
                        peers[target]?.channel?.sendJson(
                            JSONObject().apply {
                                put("type", "camera_audio_frame")
                                put("seq", seq)
                                put("sample_rate", rate)
                                put("channels", ch)
                                put("pcm16_b64", b64)
                            },
                        )
                    }
                },
                onStatus = { active, activeLens, activeTorch, error ->
                    val target = cameraTargetPeerId ?: peerId
                    _cameraStateFlow.value = CameraUiState(
                        active = active,
                        lens = activeLens,
                        quality = quality,
                        torch = activeTorch,
                        includeMic = includeMic,
                        targetName = if (active) targetName else null,
                    )
                    scope.launch {
                        runCatching {
                            peers[target]?.channel?.sendJson(
                                JSONObject().apply {
                                    put("type", "camera_status")
                                    put("active", active)
                                    put("lens", activeLens)
                                    put("torch", activeTorch)
                                    put("width", if (quality == "4k") 3840 else 1920)
                                    put("height", if (quality == "4k") 2160 else 1080)
                                    put("fps", if (quality == "4k") 24 else 30)
                                },
                            )
                        }
                    }
                    _statusFlow.value = when {
                        error != null -> "Camera error: $error"
                        active -> "Continuity Camera live ($quality • $activeLens) → $targetName"
                        else -> "Continuity Camera stopped"
                    }
                },
            )
        }
        cameraStreamer?.start(lens = lens, torch = torch, includeMic = includeMic, quality = quality)
    }

    @Suppress("MissingPermission")
    private fun handleHotspotRequest(peerId: String, enable: Boolean) {
        if (!enable) {
            runCatching { hotspotReservation?.close() }
            hotspotReservation = null
            peers[peerId]?.channel?.sendJson(
                JSONObject().apply {
                    put("type", "hotspot_status")
                    put("active", false)
                    put("ssid", "")
                    put("passphrase", "")
                    put("network_type", "5G")
                    put("signal_bars", 4)
                },
            )
            _statusFlow.value = "Instant Hotspot turned off"
            return
        }

        val wm = applicationContext.getSystemService(WifiManager::class.java) ?: return
        runCatching {
            wm.startLocalOnlyHotspot(
                object : WifiManager.LocalOnlyHotspotCallback() {
                    override fun onStarted(reservation: WifiManager.LocalOnlyHotspotReservation) {
                        hotspotReservation = reservation
                        val cfg = reservation.softApConfiguration
                        val ssid = cfg.ssid ?: "WeaveHotspot"
                        val pass = cfg.passphrase ?: ""
                        scope.launch {
                            peers[peerId]?.channel?.sendJson(
                                JSONObject().apply {
                                    put("type", "hotspot_status")
                                    put("active", true)
                                    put("ssid", ssid)
                                    put("passphrase", pass)
                                    put("network_type", "5G")
                                    put("signal_bars", 4)
                                },
                            )
                        }
                        _statusFlow.value = "Instant Hotspot active: $ssid"
                    }

                    override fun onFailed(reason: Int) {
                        _statusFlow.value = "Instant Hotspot requires Location / Nearby Wi-Fi permission (code $reason)"
                    }
                },
                Handler(Looper.getMainLooper()),
            )
        }.onFailure {
            _statusFlow.value = "Hotspot failed: ${it.message}"
        }
    }

    private fun sendRemoteFilesList(peerId: String, requestId: String, logicalPath: String) {
        val arr = JSONArray()

        if (logicalPath == "photos" || logicalPath == "camera") {
            // Query Android MediaStore first (100% Scoped Storage compatible on Android 13/14/15!)
            runCatching {
                val projection = arrayOf(
                    MediaStore.Images.Media._ID,
                    MediaStore.Images.Media.DISPLAY_NAME,
                    MediaStore.Images.Media.SIZE,
                    MediaStore.Images.Media.MIME_TYPE,
                    MediaStore.Images.Media.DATE_MODIFIED,
                )
                contentResolver.query(
                    MediaStore.Images.Media.EXTERNAL_CONTENT_URI,
                    projection,
                    null,
                    null,
                    "${MediaStore.Images.Media.DATE_MODIFIED} DESC",
                )?.use { cursor ->
                    val idCol = cursor.getColumnIndexOrThrow(MediaStore.Images.Media._ID)
                    val nameCol = cursor.getColumnIndexOrThrow(MediaStore.Images.Media.DISPLAY_NAME)
                    val sizeCol = cursor.getColumnIndexOrThrow(MediaStore.Images.Media.SIZE)
                    val mimeCol = cursor.getColumnIndexOrThrow(MediaStore.Images.Media.MIME_TYPE)
                    val dateCol = cursor.getColumnIndexOrThrow(MediaStore.Images.Media.DATE_MODIFIED)
                    var count = 0
                    while (cursor.moveToNext() && count < 60) {
                        val id = cursor.getLong(idCol)
                        val contentUri = Uri.withAppendedPath(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, id.toString())
                        arr.put(
                            JSONObject().apply {
                                put("name", cursor.getString(nameCol) ?: "IMG_$id.jpg")
                                put("path", contentUri.toString())
                                put("size_bytes", cursor.getLong(sizeCol))
                                put("mime_type", cursor.getString(mimeCol) ?: "image/jpeg")
                                put("modified_epoch_secs", cursor.getLong(dateCol))
                            },
                        )
                        count++
                    }
                }
            }.onFailure { Log.w("Weave", "MediaStore query failed: ${it.message}") }
        }

        // Fallback to direct DCIM/Camera or Downloads directory if MediaStore returned empty
        if (arr.length() == 0) {
            val dir = when (logicalPath) {
                "photos", "camera" -> File(
                    Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DCIM),
                    "Camera",
                )
                else -> Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS)
            }
            dir.listFiles()
                ?.filter { it.isFile }
                ?.sortedByDescending { it.lastModified() }
                ?.take(60)
                ?.forEach { f ->
                    arr.put(
                        JSONObject().apply {
                            put("name", f.name)
                            put("path", f.absolutePath)
                            put("size_bytes", f.length())
                            put("mime_type", if (f.name.endsWith(".jpg", true)) "image/jpeg" else "application/octet-stream")
                            put("modified_epoch_secs", f.lastModified() / 1000L)
                        },
                    )
                }
        }

        peers[peerId]?.channel?.sendJson(
            JSONObject().apply {
                put("type", "remote_files_list")
                put("request_id", requestId)
                put("path", logicalPath)
                put("entries", arr)
            },
        )
    }

    private fun sendLocalFile(peerId: String, file: File) {
        scope.launch {
            val bytes = runCatching { file.readBytes() }.getOrNull() ?: return@launch
            val shaHex = WeaveCrypto.sha256Hex(bytes)
            val tid = UUID.randomUUID().toString()
            outgoingFiles[tid] = OutgoingFile(peerId, Uri.fromFile(file), file.name, shaHex)
            peers[peerId]?.channel?.sendJson(
                JSONObject().apply {
                    put("type", "file_offer")
                    put("transfer_id", tid)
                    put("file_name", file.name)
                    put("size_bytes", bytes.size.toLong())
                    put("mime_type", "application/octet-stream")
                    put("sha256_hex", shaHex)
                },
            )
        }
    }

    fun startCameraForPeer(
        peerId: String,
        lens: String = "rear_wide",
        torch: Boolean = false,
        includeMic: Boolean = true,
        quality: String = "1080p",
    ) {
        handleCameraControl(peerId, "start", lens, torch, includeMic, quality)
    }

    fun stopCamera() {
        val target = cameraTargetPeerId
        cameraStreamer?.stop()
        cameraTargetPeerId = null
        _cameraStateFlow.value = _cameraStateFlow.value.copy(active = false, targetName = null)
        if (target != null) {
            scope.launch {
                runCatching {
                    peers[target]?.channel?.sendJson(
                        JSONObject().apply {
                            put("type", "camera_status")
                            put("active", false)
                            put("lens", _cameraStateFlow.value.lens)
                            put("torch", false)
                            put("width", 1280)
                            put("height", 720)
                            put("fps", 20)
                        },
                    )
                }
            }
        }
    }

    @Suppress("MissingPermission")
    private fun handleCallAction(action: String) {
        val tm = getSystemService(TelecomManager::class.java) ?: return
        runCatching {
            when (action) {
                "answer" -> tm.acceptRingingCall()
                "decline", "hangup" -> tm.endCall()
            }
        }
    }

    fun requestPair(deviceId: String) {
        scope.launch {
            var s = peers[deviceId] ?: return@launch
            if (s.channel == null) {
                val addr = s.address ?: run {
                    _statusFlow.value = "No address known for ${s.info.deviceName}"
                    return@launch
                }
                s = connectBlocking(addr) ?: return@launch
            }
            try {
                s.pairRequestedKey = s.info.publicKeyB64
                s.channel?.sendJson(
                    JSONObject().put("type", "pair_request").put("device", localInfo().toJson()),
                )
                _statusFlow.value = "Pairing sent to ${s.info.deviceName} — accept code [${s.sasCode ?: ""}] on GNOME"
            } catch (e: Exception) {
                Log.e("Weave", "requestPair send failed", e)
                _statusFlow.value = "Pairing failed: ${e.message}"
            }
        }
    }

    fun acceptPair(deviceId: String) {
        scope.launch {
            val s = peers[deviceId] ?: return@launch
            if (!s.pairingPending || s.channel == null) return@launch
            val info = s.info
            s.channel?.sendJson(
                JSONObject().put("type", "pair_accept").put("device", localInfo().toJson()),
            )
            trustPeer(info)
        }
    }

    fun unpair(deviceId: String) {
        scope.launch {
            peers[deviceId]?.channel?.sendJson(JSONObject().put("type", "unpair"))
            trustedKeys.remove(deviceId)
            saveTrusted()
            publishPeerList()
        }
    }

    fun syncSystemClipboardIfNew(ctx: Context): Boolean {
        return runCatching {
            val cm = ctx.getSystemService(ClipboardManager::class.java) ?: return false
            val clip = cm.primaryClip ?: return false
            if (clip.itemCount <= 0) return false
            val text = clip.getItemAt(0)?.coerceToText(ctx)?.toString().orEmpty()
            if (text.isBlank()) return false
            val hash = WeaveCrypto.sha256Hex(text.toByteArray(Charsets.UTF_8))
            if (hash == lastClipboardHash) return false
            lastClipboardHash = hash
            pushClipboardText(text)
            true
        }.getOrDefault(false)
    }

    fun pushClipboardText(text: String) {
        val hash = WeaveCrypto.sha256Hex(text.toByteArray(Charsets.UTF_8))
        lastClipboardHash = hash
        val msg = JSONObject().apply {
            put("type", "clipboard_sync")
            put("mime_type", "text/plain;charset=utf-8")
            put("text", text)
            put("data_b64", JSONObject.NULL)
            put("content_hash", hash)
            put("otp_code", JSONObject.NULL)
            put("timestamp", Instant.now().toString())
        }
        broadcastTrusted(msg)
    }

    fun sendHandoffUri(title: String, rawUri: String) {
        val trimmed = rawUri.trim()
        if (trimmed.isEmpty()) return
        val normalized = if (Regex("^[a-zA-Z][a-zA-Z0-9+.-]*://").containsMatchIn(trimmed)) {
            trimmed
        } else {
            "https://$trimmed"
        }
        val msg = JSONObject().apply {
            put("type", "handoff_update")
            put("handoff_id", UUID.randomUUID().toString())
            put("app_id", "android.browser")
            put("title", title)
            put("uri", normalized)
            put("timestamp", Instant.now().toString())
        }
        broadcastTrusted(msg)
        _statusFlow.value = "Handed off $normalized to GNOME Top Bar"
    }

    fun setMeshAccountKey(key: String) {
        getSharedPreferences("weave_prefs", Context.MODE_PRIVATE)
            .edit()
            .putString("mesh_account_key", key.trim())
            .apply()
        _statusFlow.value = "Mesh Passphrase updated"
    }

    @Suppress("MissingPermission")
    fun startRouterlessP2pHotspot() {
        val wm = applicationContext.getSystemService(WifiManager::class.java) ?: return
        runCatching {
            wm.startLocalOnlyHotspot(
                object : WifiManager.LocalOnlyHotspotCallback() {
                    override fun onStarted(reservation: WifiManager.LocalOnlyHotspotReservation) {
                        hotspotReservation = reservation
                        val cfg = reservation.softApConfiguration
                        val ssid = cfg.ssid ?: "WeaveP2P"
                        val pass = cfg.passphrase ?: ""
                        _statusFlow.value = "Routerless P2P Active • Connect Linux Wi-Fi to SSID: $ssid  Pass: $pass"
                    }

                    override fun onFailed(reason: Int) {
                        _statusFlow.value = "Routerless P2P failed (code $reason) — grant Location & Nearby Wi-Fi"
                    }
                },
                Handler(Looper.getMainLooper()),
            )
        }.onFailure {
            _statusFlow.value = "Routerless P2P unavailable: ${it.message}"
        }
    }

    fun sendFileUri(peerId: String, uri: Uri) {
        scope.launch {
            val cr = contentResolver
            var name = "shared_file"
            var size = 0L
            cr.query(uri, null, null, null, null)?.use { c ->
                val nameIdx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                val sizeIdx = c.getColumnIndex(OpenableColumns.SIZE)
                if (c.moveToFirst()) {
                    if (nameIdx >= 0) name = c.getString(nameIdx) ?: name
                    if (sizeIdx >= 0) size = c.getLong(sizeIdx)
                }
            }
            val md = MessageDigest.getInstance("SHA-256")
            cr.openInputStream(uri)?.use { stream ->
                val buf = ByteArray(64 * 1024)
                var total = 0L
                while (true) {
                    val n = stream.read(buf)
                    if (n <= 0) break
                    md.update(buf, 0, n)
                    total += n
                }
                if (size == 0L) size = total
            }
            val shaHex = md.digest().joinToString("") { "%02x".format(it) }
            val tid = UUID.randomUUID().toString()
            outgoingFiles[tid] = OutgoingFile(peerId, uri, name, shaHex)

            peers[peerId]?.channel?.sendJson(
                JSONObject().apply {
                    put("type", "file_offer")
                    put("transfer_id", tid)
                    put("file_name", name)
                    put("size_bytes", size)
                    put("mime_type", cr.getType(uri) ?: "application/octet-stream")
                    put("sha256_hex", shaHex)
                },
            )
        }
    }

    private fun streamFileToPeer(tid: String, out: OutgoingFile) {
        scope.launch {
            val ch = peers[out.peerId]?.channel ?: return@launch
            contentResolver.openInputStream(out.uri)?.use { stream ->
                val buf = ByteArray(256 * 1024)
                var offset = 0L
                while (true) {
                    val n = stream.read(buf)
                    if (n <= 0) break
                    val slice = if (n == buf.size) buf else buf.copyOf(n)
                    ch.sendJson(
                        JSONObject().apply {
                            put("type", "file_chunk")
                            put("transfer_id", tid)
                            put("offset", offset)
                            put("data_b64", Base64.encodeToString(slice, Base64.NO_WRAP))
                        },
                    )
                    offset += n
                }
            }
            ch.sendJson(
                JSONObject().apply {
                    put("type", "file_complete")
                    put("transfer_id", tid)
                    put("sha256_hex", out.sha256Hex)
                },
            )
        }
    }

    fun broadcastNotification(id: String, appName: String, title: String, body: String, canReply: Boolean) {
        broadcastTrusted(
            JSONObject().apply {
                put("type", "notification_event")
                put("notification_id", id)
                put("app_name", appName)
                put("title", title)
                put("body", body)
                put("can_reply", canReply)
            },
        )
    }

    fun broadcastNotificationDismiss(id: String) {
        broadcastTrusted(
            JSONObject().apply {
                put("type", "notification_dismiss")
                put("notification_id", id)
            },
        )
    }

    fun broadcastCallEvent(callId: String, callerName: String, callerNumber: String, state: String) {
        broadcastTrusted(
            JSONObject().apply {
                put("type", "call_event")
                put("call_id", callId)
                put("caller_name", callerName)
                put("caller_number", callerNumber)
                put("state", state)
            },
        )
    }

    fun ringPeer(peerId: String) {
        scope.launch {
            peers[peerId]?.channel?.sendJson(
                JSONObject().put("type", "ring_request").put("reason", "Ping from ${identity.deviceName}"),
            )
        }
    }

    private fun broadcastTrusted(msg: JSONObject) {
        scope.launch {
            for (id in trustedKeys.keys) {
                runCatching { peers[id]?.channel?.sendJson(msg) }
            }
        }
    }

    private fun trustPeer(info: PeerDeviceInfo) {
        trustedKeys[info.deviceId] = info.publicKeyB64
        peers[info.deviceId]?.pairingPending = false
        saveTrusted()
        publishPeerList()
        peers[info.deviceId]?.channel?.let { sendFileServerInfo(it) }
    }

    private fun sendFileServerInfo(channel: EncryptedChannel) {
        val fs = fileServer ?: return
        scope.launch {
            runCatching {
                channel.sendJson(
                    JSONObject().apply {
                        put("type", "file_server_info")
                        put("port", fs.port)
                        put("token", fs.token)
                        put("secure", true)
                    },
                )
            }
        }
    }

    private fun loadTrusted() {
        val prefs = getSharedPreferences("weave_trusted", Context.MODE_PRIVATE)
        prefs.all.forEach { (k, v) -> if (v is String) trustedKeys[k] = v }
    }

    private fun saveTrusted() {
        val editor = getSharedPreferences("weave_trusted", Context.MODE_PRIVATE).edit().clear()
        trustedKeys.forEach { (k, v) -> editor.putString(k, v) }
        editor.apply()
    }

    private fun publishPeerList() {
        _peersFlow.value = peers.values.map { s ->
            PeerUiState(
                deviceId = s.info.deviceId,
                deviceName = s.info.deviceName,
                osName = s.info.osName,
                kind = s.info.kind,
                address = s.address,
                trusted = trustedKeys.containsKey(s.info.deviceId),
                connected = s.channel != null,
                pairingPending = s.pairingPending,
                sasCode = s.sasCode,
            )
        }.sortedWith(compareByDescending<PeerUiState> { it.connected }.thenByDescending { it.trusted })
    }

    companion object {
        @Volatile
        var instance: WeaveService? = null
            private set

        private val _peersFlow = MutableStateFlow<List<PeerUiState>>(emptyList())
        val peersFlow: StateFlow<List<PeerUiState>> = _peersFlow

        private val _statusFlow = MutableStateFlow<String?>(null)
        val statusFlow: StateFlow<String?> = _statusFlow

        private val _cameraStateFlow = MutableStateFlow(CameraUiState())
        val cameraStateFlow: StateFlow<CameraUiState> = _cameraStateFlow

        private val _audioRelayStateFlow = MutableStateFlow(AudioRelayUiState())
        val audioRelayStateFlow: StateFlow<AudioRelayUiState> = _audioRelayStateFlow

        private val _updateAvailableFlow = MutableStateFlow<AndroidUpdateInfo?>(null)
        val updateAvailableFlow: StateFlow<AndroidUpdateInfo?> = _updateAvailableFlow

        fun ensureStarted(context: Context) {
            if (instance == null) {
                context.startForegroundService(Intent(context, WeaveService::class.java))
            }
        }
    }
}
