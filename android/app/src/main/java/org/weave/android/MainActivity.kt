package org.weave.android

import android.Manifest
import android.app.NotificationManager
import android.content.ClipboardManager
import android.content.ComponentName
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import android.provider.Settings
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.ArrowBack
import androidx.compose.material.icons.automirrored.rounded.Send
import androidx.compose.material.icons.rounded.Apps
import androidx.compose.material.icons.rounded.BatteryChargingFull
import androidx.compose.material.icons.rounded.CheckCircle
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.Computer
import androidx.compose.material.icons.rounded.ContentPaste
import androidx.compose.material.icons.rounded.Devices
import androidx.compose.material.icons.rounded.DoNotDisturbOn
import androidx.compose.material.icons.rounded.FlashlightOn
import androidx.compose.material.icons.rounded.Headphones
import androidx.compose.material.icons.rounded.Hub
import androidx.compose.material.icons.rounded.Laptop
import androidx.compose.material.icons.rounded.Link
import androidx.compose.material.icons.rounded.Mic
import androidx.compose.material.icons.rounded.NotificationsActive
import androidx.compose.material.icons.rounded.PhotoLibrary
import androidx.compose.material.icons.rounded.Search
import androidx.compose.material.icons.rounded.Settings
import androidx.compose.material.icons.rounded.Tune
import androidx.compose.material.icons.rounded.UploadFile
import androidx.compose.material.icons.rounded.WifiTethering
import androidx.compose.material.icons.rounded.Videocam
import androidx.compose.material.icons.rounded.VideocamOff
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import androidx.core.graphics.drawable.toBitmap
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.weave.android.service.AudioRelayUiState
import org.weave.android.service.CameraUiState
import org.weave.android.service.NotificationFilterMode
import org.weave.android.service.NotificationFilterStore
import org.weave.android.service.PeerUiState
import org.weave.android.service.WeaveClipboardAccessibilityService
import org.weave.android.service.WeaveNotificationListener
import org.weave.android.service.WeaveService

// Unified Weave Brand Theme: Titanium & Mint (matches CachyOS KDE + Ubuntu GNOME)
private val WeaveDarkScheme = darkColorScheme(
    primary = Color(0xFF14B8A6),
    onPrimary = Color(0xFF061A18),
    primaryContainer = Color(0xFF134E4A),
    onPrimaryContainer = Color(0xFFCCFBF1),
    secondary = Color(0xFF2DD4BF),
    background = Color(0xFF131315),
    surface = Color(0xFF18181B),
    surfaceVariant = Color(0xFF202024),
    onBackground = Color(0xFFF4F4F6),
    onSurface = Color(0xFFF4F4F6),
    onSurfaceVariant = Color(0xFFA1A1AA),
    outline = Color(0xFF2E2E35),
)

class MainActivity : ComponentActivity() {

    private var pendingFileTargetPeer: String? = null

    private val pickFileLauncher = registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        val peerId = pendingFileTargetPeer ?: return@registerForActivityResult
        if (uri != null) {
            WeaveService.instance?.sendFileUri(peerId, uri)
            Toast.makeText(this, "AirDrop transfer started", Toast.LENGTH_SHORT).show()
        }
    }

    private val permsLauncher = registerForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) {
        Toast.makeText(this, "Permissions updated", Toast.LENGTH_SHORT).show()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) {
            WeaveService.instance?.syncSystemClipboardIfNew(this)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        WeaveService.ensureStarted(this)

        setContent {
            MaterialTheme(colorScheme = WeaveDarkScheme) {
                WeaveRootApp(
                    onPickFileForPeer = { peerId, mime ->
                        pendingFileTargetPeer = peerId
                        pickFileLauncher.launch(arrayOf(mime))
                    },
                    onPushClipboard = {
                        val cm = getSystemService(ClipboardManager::class.java)
                        val text = cm?.primaryClip?.getItemAt(0)?.coerceToText(this)?.toString().orEmpty()
                        if (text.isNotBlank()) {
                            WeaveService.instance?.pushClipboardText(text)
                            Toast.makeText(this, "Synced clipboard to Linux", Toast.LENGTH_SHORT).show()
                        } else {
                            Toast.makeText(this, "Clipboard is empty", Toast.LENGTH_SHORT).show()
                        }
                    },
                    onRequestRuntimePerms = {
                        val perms = mutableListOf(
                            Manifest.permission.CAMERA,
                            Manifest.permission.RECORD_AUDIO,
                            Manifest.permission.READ_PHONE_STATE,
                            Manifest.permission.ACCESS_FINE_LOCATION,
                        )
                        if (Build.VERSION.SDK_INT >= 33) {
                            perms.add(Manifest.permission.POST_NOTIFICATIONS)
                            perms.add(Manifest.permission.NEARBY_WIFI_DEVICES)
                            perms.add(Manifest.permission.READ_MEDIA_IMAGES)
                            perms.add(Manifest.permission.READ_MEDIA_VIDEO)
                        } else {
                            perms.add(Manifest.permission.READ_EXTERNAL_STORAGE)
                        }
                        if (Build.VERSION.SDK_INT >= 31) {
                            perms.add(Manifest.permission.BLUETOOTH_ADVERTISE)
                            perms.add(Manifest.permission.BLUETOOTH_CONNECT)
                            perms.add(Manifest.permission.BLUETOOTH_SCAN)
                        }
                        permsLauncher.launch(perms.toTypedArray())
                    },
                    onOpenNotifAccess = {
                        startActivity(Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS))
                    },
                    onOpenAccessibilitySettings = {
                        startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
                    },
                    onOpenDndAccess = {
                        startActivity(Intent(Settings.ACTION_NOTIFICATION_POLICY_ACCESS_SETTINGS))
                    },
                    onRequestBatteryUnrestricted = {
                        runCatching {
                            val intent = Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS).apply {
                                data = Uri.parse("package:$packageName")
                            }
                            startActivity(intent)
                        }.onFailure {
                            startActivity(Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS))
                        }
                    },
                )
            }
        }
    }
}

@Composable
private fun WeaveRootApp(
    onPickFileForPeer: (String, String) -> Unit,
    onPushClipboard: () -> Unit,
    onRequestRuntimePerms: () -> Unit,
    onOpenNotifAccess: () -> Unit,
    onOpenAccessibilitySettings: () -> Unit,
    onOpenDndAccess: () -> Unit,
    onRequestBatteryUnrestricted: () -> Unit,
) {
    var selectedTab by remember { mutableIntStateOf(0) }
    var showNotifAppPicker by remember { mutableStateOf(false) }
    val peers by WeaveService.peersFlow.collectAsState()
    val statusMsg by WeaveService.statusFlow.collectAsState()
    val cameraState by WeaveService.cameraStateFlow.collectAsState()
    val audioRelayState by WeaveService.audioRelayStateFlow.collectAsState()
    val updateInfo by WeaveService.updateAvailableFlow.collectAsState()

    if (showNotifAppPicker) {
        NotificationAppsScreen(onBack = { showNotifAppPicker = false })
        return
    }

    Scaffold(
        containerColor = MaterialTheme.colorScheme.background,
        bottomBar = {
            NavigationBar(
                containerColor = MaterialTheme.colorScheme.surface,
                tonalElevation = 0.dp,
            ) {
                NavigationBarItem(
                    selected = selectedTab == 0,
                    onClick = { selectedTab = 0 },
                    icon = { Icon(Icons.Rounded.Hub, contentDescription = "Mesh") },
                    label = { Text("Mesh") },
                )
                NavigationBarItem(
                    selected = selectedTab == 1,
                    onClick = { selectedTab = 1 },
                    icon = { Icon(Icons.Rounded.Videocam, contentDescription = "Camera") },
                    label = { Text("Camera") },
                )
                NavigationBarItem(
                    selected = selectedTab == 2,
                    onClick = { selectedTab = 2 },
                    icon = { Icon(Icons.AutoMirrored.Rounded.Send, contentDescription = "Share") },
                    label = { Text("Share") },
                )
                NavigationBarItem(
                    selected = selectedTab == 3,
                    onClick = { selectedTab = 3 },
                    icon = { Icon(Icons.Rounded.Settings, contentDescription = "Setup") },
                    label = { Text("Setup") },
                )
            }
        },
    ) { padding ->
        when (selectedTab) {
            0 -> MeshTab(
                padding = padding,
                peers = peers,
                statusMsg = statusMsg,
                audioRelayState = audioRelayState,
                updateTag = updateInfo?.latestTag,
                onSendFile = { onPickFileForPeer(it, "*/*") },
                onOpenCameraTab = { peerId ->
                    WeaveService.instance?.startCameraForPeer(peerId)
                    selectedTab = 1
                },
                onPushClipboard = onPushClipboard,
            )
            1 -> CameraStudioTab(
                padding = padding,
                peers = peers,
                cameraState = cameraState,
                statusMsg = statusMsg,
            )
            2 -> ShareTab(
                padding = padding,
                peers = peers,
                onPickFile = onPickFileForPeer,
                onPushClipboard = onPushClipboard,
            )
            3 -> SetupTab(
                padding = padding,
                onRequestRuntimePerms = onRequestRuntimePerms,
                onOpenNotifAccess = onOpenNotifAccess,
                onOpenNotifAppPicker = { showNotifAppPicker = true },
                onOpenAccessibilitySettings = onOpenAccessibilitySettings,
                onOpenDndAccess = onOpenDndAccess,
                onRequestBatteryUnrestricted = onRequestBatteryUnrestricted,
            )
        }
    }
}

@Composable
private fun MeshTab(
    padding: PaddingValues,
    peers: List<PeerUiState>,
    statusMsg: String?,
    audioRelayState: AudioRelayUiState,
    updateTag: String?,
    onSendFile: (String) -> Unit,
    onOpenCameraTab: (String) -> Unit,
    onPushClipboard: () -> Unit,
) {
    val connectedCount = peers.count { it.connected && it.trusted }
    var directAddr by remember { mutableStateOf("") }

    LazyColumn(
        modifier = Modifier
            .fillMaxSize()
            .padding(padding)
            .padding(horizontal = 18.dp),
        contentPadding = PaddingValues(vertical = 18.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        // Unified Titanium & Mint Brand Hero Card with Tri-Mesh Knot Logo
        item {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(22.dp))
                    .background(
                        Brush.linearGradient(
                            colors = listOf(Color(0xFF1C2928), Color(0xFF1E1E22)),
                        ),
                    )
                    .border(1.dp, Color(0xFF2DD4BF).copy(alpha = 0.28f), RoundedCornerShape(22.dp))
                    .padding(18.dp),
            ) {
                Column(verticalArrangement = Arrangement.spacedBy(14.dp)) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(12.dp),
                        ) {
                            // Tri-Mesh Knot Squircle Badge
                            Box(
                                modifier = Modifier
                                    .size(42.dp)
                                    .clip(RoundedCornerShape(12.dp))
                                    .background(
                                        Brush.linearGradient(
                                            colors = listOf(Color(0xFF2DD4BF), Color(0xFF0D9488)),
                                        ),
                                    ),
                                contentAlignment = Alignment.Center,
                            ) {
                                Canvas(modifier = Modifier.size(26.dp)) {
                                    val r = size.minDimension * 0.22f
                                    val stroke = Stroke(width = size.minDimension * 0.11f)
                                    drawCircle(
                                        color = Color.White,
                                        radius = r,
                                        center = Offset(size.width * 0.50f, size.height * 0.34f),
                                        style = stroke,
                                    )
                                    drawCircle(
                                        color = Color.White.copy(alpha = 0.82f),
                                        radius = r,
                                        center = Offset(size.width * 0.34f, size.height * 0.62f),
                                        style = stroke,
                                    )
                                    drawCircle(
                                        color = Color.White.copy(alpha = 0.58f),
                                        radius = r,
                                        center = Offset(size.width * 0.66f, size.height * 0.62f),
                                        style = stroke,
                                    )
                                }
                            }
                            Column {
                                Text(
                                    "Weave",
                                    style = MaterialTheme.typography.titleLarge,
                                    fontWeight = FontWeight.Bold,
                                    color = Color(0xFFFAFAFA),
                                )
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                                ) {
                                    Box(
                                        modifier = Modifier
                                            .size(7.dp)
                                            .clip(CircleShape)
                                            .background(if (connectedCount > 0) Color(0xFF30D158) else Color(0xFFF59E0B)),
                                    )
                                    Text(
                                        if (connectedCount > 0) "$connectedCount Linux device${if (connectedCount > 1) "s" else ""} linked"
                                        else "Scanning encrypted LAN mesh…",
                                        style = MaterialTheme.typography.bodySmall,
                                        color = Color(0xFFA1A1AA),
                                    )
                                }
                            }
                        }
                        Surface(
                            shape = RoundedCornerShape(999.dp),
                            color = Color(0xFF14B8A6).copy(alpha = 0.16f),
                        ) {
                            Text(
                                "E2EE",
                                modifier = Modifier.padding(horizontal = 10.dp, vertical = 4.dp),
                                style = MaterialTheme.typography.labelSmall,
                                color = Color(0xFF2DD4BF),
                                fontWeight = FontWeight.SemiBold,
                            )
                        }
                    }

                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        FilledTonalButton(
                            onClick = onPushClipboard,
                            modifier = Modifier.weight(1f),
                            shape = RoundedCornerShape(12.dp),
                            colors = ButtonDefaults.filledTonalButtonColors(
                                containerColor = Color(0xFF27272B),
                                contentColor = Color(0xFFF4F4F6),
                            ),
                        ) {
                            Icon(Icons.Rounded.ContentPaste, contentDescription = null, modifier = Modifier.size(16.dp))
                            Spacer(Modifier.width(6.dp))
                            Text("Sync Clip")
                        }
                        OutlinedButton(
                            onClick = { WeaveService.instance?.startRouterlessP2pHotspot() },
                            modifier = Modifier.weight(1f),
                            shape = RoundedCornerShape(12.dp),
                        ) {
                            Icon(Icons.Rounded.WifiTethering, contentDescription = null, modifier = Modifier.size(16.dp))
                            Spacer(Modifier.width(6.dp))
                            Text("Direct P2P")
                        }
                    }
                }
            }
        }

        if (updateTag != null) {
            item {
                Card(
                    shape = RoundedCornerShape(18.dp),
                    colors = CardDefaults.cardColors(containerColor = Color(0xFF163432)),
                    modifier = Modifier
                        .fillMaxWidth()
                        .border(1.dp, Color(0xFF2DD4BF).copy(alpha = 0.35f), RoundedCornerShape(18.dp)),
                ) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 16.dp, vertical = 12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text("Weave $updateTag Available", style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.Bold)
                            Text(
                                "Tap to download & install directly from GitHub",
                                style = MaterialTheme.typography.bodySmall,
                                color = Color(0xFFCBD5E1),
                            )
                        }
                        Button(
                            onClick = { WeaveService.instance?.installAvailableUpdate() },
                            shape = RoundedCornerShape(12.dp),
                        ) { Text("Update") }
                    }
                }
            }
        }

        if (audioRelayState.active) {
            item {
                var phoneAudioMode by remember { mutableStateOf("exclusive") }
                Card(
                    shape = RoundedCornerShape(20.dp),
                    colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.primaryContainer),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 16.dp, vertical = 12.dp),
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(10.dp),
                                modifier = Modifier.weight(1f),
                            ) {
                                Icon(
                                    Icons.Rounded.Headphones,
                                    contentDescription = null,
                                    tint = MaterialTheme.colorScheme.primary,
                                )
                                Column {
                                    Text(
                                        "Audio Relay Live",
                                        style = MaterialTheme.typography.titleSmall,
                                        fontWeight = FontWeight.Bold,
                                    )
                                    Text(
                                        "Playing ${audioRelayState.peerName ?: "PC"} audio (48kHz stereo)",
                                        style = MaterialTheme.typography.bodySmall,
                                        color = MaterialTheme.colorScheme.onPrimaryContainer.copy(alpha = 0.85f),
                                    )
                                }
                            }
                            Button(
                                onClick = { WeaveService.instance?.stopAudioRelay() },
                                colors = ButtonDefaults.buttonColors(containerColor = Color(0xFFEF4444), contentColor = Color.White),
                                shape = RoundedCornerShape(12.dp),
                            ) {
                                Text("Stop")
                            }
                        }
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            FilterChip(
                                selected = phoneAudioMode == "exclusive",
                                onClick = {
                                    phoneAudioMode = "exclusive"
                                    audioRelayState.peerId?.let { WeaveService.instance?.startAudioRelayFromPc(it, "exclusive") }
                                },
                                label = { Text("Phone Only") },
                            )
                            FilterChip(
                                selected = phoneAudioMode == "both",
                                onClick = {
                                    phoneAudioMode = "both"
                                    audioRelayState.peerId?.let { WeaveService.instance?.startAudioRelayFromPc(it, "both") }
                                },
                                label = { Text("PC + Phone") },
                            )
                        }
                    }
                }
            }
        }

        if (statusMsg != null) {
            item {
                Surface(
                    shape = RoundedCornerShape(16.dp),
                    color = MaterialTheme.colorScheme.surfaceVariant,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        statusMsg,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurface,
                        modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
                    )
                }
            }
        }

        item {
            Text(
                "DEVICES",
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(start = 4.dp, top = 4.dp),
            )
        }

        if (peers.isEmpty()) {
            item {
                Card(
                    shape = RoundedCornerShape(20.dp),
                    colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Column(
                        modifier = Modifier.padding(20.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Icon(
                            Icons.Rounded.Devices,
                            contentDescription = null,
                            tint = MaterialTheme.colorScheme.primary,
                            modifier = Modifier.size(34.dp),
                        )
                        Text("Waiting for Linux devices", fontWeight = FontWeight.SemiBold)
                        Text(
                            "Ensure weaved is running on your CachyOS (KDE) or Ubuntu (GNOME) PC on the same Wi-Fi.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
        } else {
            items(peers, key = { it.deviceId }) { peer ->
                ModernPeerCard(
                    peer = peer,
                    isAudioStreaming = audioRelayState.active && audioRelayState.peerId == peer.deviceId,
                    onSendFile = { onSendFile(peer.deviceId) },
                    onStartCam = { onOpenCameraTab(peer.deviceId) },
                    onToggleAudio = {
                        if (audioRelayState.active && audioRelayState.peerId == peer.deviceId) {
                            WeaveService.instance?.stopAudioRelay()
                        } else {
                            WeaveService.instance?.startAudioRelayFromPc(peer.deviceId)
                        }
                    },
                )
            }
        }

        item {
            Card(
                shape = RoundedCornerShape(20.dp),
                colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Icon(Icons.Rounded.Link, contentDescription = null, tint = MaterialTheme.colorScheme.secondary, modifier = Modifier.size(18.dp))
                        Text("Direct Connect (Tailscale / Custom IP)", style = MaterialTheme.typography.titleSmall)
                    }
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                        OutlinedTextField(
                            value = directAddr,
                            onValueChange = { directAddr = it },
                            placeholder = { Text("192.168.1.171:42421") },
                            singleLine = true,
                            shape = RoundedCornerShape(14.dp),
                            modifier = Modifier.weight(1f),
                        )
                        Button(
                            onClick = {
                                if (directAddr.isNotBlank()) WeaveService.instance?.connectToAddress(directAddr.trim())
                            },
                            shape = RoundedCornerShape(14.dp),
                        ) {
                            Text("Link")
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun ModernPeerCard(
    peer: PeerUiState,
    isAudioStreaming: Boolean,
    onSendFile: () -> Unit,
    onStartCam: () -> Unit,
    onToggleAudio: () -> Unit,
) {
    val isLive = peer.connected && peer.trusted
    Card(
        shape = RoundedCornerShape(22.dp),
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
        modifier = Modifier
            .fillMaxWidth()
            .border(
                width = 1.dp,
                color = if (isLive) MaterialTheme.colorScheme.primary.copy(alpha = 0.45f)
                else MaterialTheme.colorScheme.outline,
                shape = RoundedCornerShape(22.dp),
            ),
    ) {
        Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    Box(
                        modifier = Modifier
                            .size(44.dp)
                            .clip(RoundedCornerShape(14.dp))
                            .background(MaterialTheme.colorScheme.surfaceVariant),
                        contentAlignment = Alignment.Center,
                    ) {
                        Icon(
                            if (peer.kind == "desktop") Icons.Rounded.Computer else Icons.Rounded.Laptop,
                            contentDescription = null,
                            tint = if (isLive) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    Column {
                        Text(peer.deviceName, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                        val subtitle = when {
                            isLive -> "${peer.osName} • Connected"
                            peer.pairingPending -> "Verify SAS: ${peer.sasCode ?: ""}"
                            peer.trusted -> "${peer.osName} • Offline"
                            else -> "${peer.osName} • Nearby"
                        }
                        Text(subtitle, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
                Box(
                    modifier = Modifier
                        .size(10.dp)
                        .clip(CircleShape)
                        .background(if (isLive) Color(0xFF22C55E) else Color(0xFF64748B)),
                )
            }

            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                when {
                    peer.pairingPending -> {
                        Button(
                            onClick = { WeaveService.instance?.acceptPair(peer.deviceId) },
                            modifier = Modifier.weight(1f),
                            shape = RoundedCornerShape(12.dp),
                        ) { Text("Trust & Pair") }
                    }
                    !peer.trusted -> {
                        Button(
                            onClick = { WeaveService.instance?.requestPair(peer.deviceId) },
                            modifier = Modifier.weight(1f),
                            shape = RoundedCornerShape(12.dp),
                        ) { Text("Pair Device") }
                    }
                    else -> {
                        if (peer.connected) {
                            Button(
                                onClick = onSendFile,
                                shape = RoundedCornerShape(12.dp),
                                modifier = Modifier.weight(1f),
                                contentPadding = PaddingValues(horizontal = 8.dp, vertical = 10.dp),
                            ) {
                                Text("AirDrop")
                            }
                            FilledTonalButton(
                                onClick = onToggleAudio,
                                shape = RoundedCornerShape(12.dp),
                                modifier = Modifier.weight(1f),
                                contentPadding = PaddingValues(horizontal = 8.dp, vertical = 10.dp),
                            ) {
                                Text(if (isAudioStreaming) "Stop" else "Audio")
                            }
                            FilledTonalButton(
                                onClick = onStartCam,
                                shape = RoundedCornerShape(12.dp),
                                modifier = Modifier.weight(1f),
                                contentPadding = PaddingValues(horizontal = 8.dp, vertical = 10.dp),
                            ) {
                                Text("Cam")
                            }
                            FilledTonalButton(
                                onClick = { WeaveService.instance?.ringPeer(peer.deviceId) },
                                shape = RoundedCornerShape(12.dp),
                                contentPadding = PaddingValues(horizontal = 10.dp, vertical = 10.dp),
                            ) {
                                Text("Ping")
                            }
                        } else {
                            OutlinedButton(
                                onClick = { peer.address?.let { WeaveService.instance?.connectToAddress(it) } },
                                shape = RoundedCornerShape(12.dp),
                                modifier = Modifier.weight(1f),
                            ) { Text("Reconnect") }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun CameraStudioTab(
    padding: PaddingValues,
    peers: List<PeerUiState>,
    cameraState: CameraUiState,
    statusMsg: String?,
) {
    val activePeer = peers.firstOrNull { it.connected && it.trusted }
    var selectedLens by remember { mutableStateOf(cameraState.lens) }
    var selectedQuality by remember { mutableStateOf(cameraState.quality) }
    var torchOn by remember { mutableStateOf(cameraState.torch) }
    var includeMic by remember { mutableStateOf(cameraState.includeMic) }

    LazyColumn(
        modifier = Modifier
            .fillMaxSize()
            .padding(padding)
            .padding(horizontal = 18.dp),
        contentPadding = PaddingValues(vertical = 18.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        item {
            Text("Continuity Camera", style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.Bold)
            Text(
                "Use your phone as a native virtual webcam in KDE Kamoso, GNOME Camera, Meet, Zoom, or OBS.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }

        item {
            Card(
                shape = RoundedCornerShape(24.dp),
                colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(
                    modifier = Modifier.padding(22.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(14.dp),
                ) {
                    Box(
                        modifier = Modifier
                            .size(72.dp)
                            .clip(CircleShape)
                            .background(
                                if (cameraState.active) Color(0xFFD97706).copy(alpha = 0.22f)
                                else MaterialTheme.colorScheme.surfaceVariant,
                            ),
                        contentAlignment = Alignment.Center,
                    ) {
                        Icon(
                            if (cameraState.active) Icons.Rounded.Videocam else Icons.Rounded.VideocamOff,
                            contentDescription = null,
                            tint = if (cameraState.active) Color(0xFFF59E0B) else MaterialTheme.colorScheme.onSurfaceVariant,
                            modifier = Modifier.size(34.dp),
                        )
                    }

                    Text(
                        if (cameraState.active) "Streaming Live to ${cameraState.targetName ?: "Linux"}"
                        else if (activePeer != null) "Ready for ${activePeer.deviceName}"
                        else "Connect a Linux desktop first",
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                    )

                    if (statusMsg != null) {
                        Text(statusMsg, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }

                    Button(
                        enabled = activePeer != null || cameraState.active,
                        onClick = {
                            if (cameraState.active) {
                                WeaveService.instance?.stopCamera()
                            } else if (activePeer != null) {
                                WeaveService.instance?.startCameraForPeer(activePeer.deviceId, selectedLens, torchOn, includeMic, selectedQuality)
                            }
                        },
                        colors = ButtonDefaults.buttonColors(
                            containerColor = if (cameraState.active) Color(0xFFEF4444) else MaterialTheme.colorScheme.primary,
                        ),
                        shape = RoundedCornerShape(16.dp),
                        modifier = Modifier.fillMaxWidth().height(50.dp),
                    ) {
                        Text(
                            if (cameraState.active) "Stop Continuity Camera" else "Start PipeWire Camera",
                            fontWeight = FontWeight.SemiBold,
                        )
                    }
                }
            }
        }

        item {
            Card(
                shape = RoundedCornerShape(20.dp),
                colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Text("Resolution", style = MaterialTheme.typography.titleSmall)
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        listOf("1080p" to "1080p Full HD (30fps)", "4k" to "4K UHD").forEach { (q, label) ->
                            FilterChip(
                                selected = selectedQuality == q,
                                onClick = {
                                    selectedQuality = q
                                    if (cameraState.active && activePeer != null) {
                                        WeaveService.instance?.startCameraForPeer(activePeer.deviceId, selectedLens, torchOn, includeMic, q)
                                    }
                                },
                                label = { Text(label) },
                            )
                        }
                    }

                    Text("Lens Selection", style = MaterialTheme.typography.titleSmall)
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        listOf("rear_wide" to "Rear Wide", "rear_ultrawide" to "Desk View", "front" to "Front").forEach { (id, label) ->
                            FilterChip(
                                selected = selectedLens == id,
                                onClick = {
                                    selectedLens = id
                                    if (cameraState.active && activePeer != null) {
                                        WeaveService.instance?.startCameraForPeer(activePeer.deviceId, id, torchOn, includeMic, selectedQuality)
                                    }
                                },
                                label = { Text(label) },
                            )
                        }
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                            Icon(Icons.Rounded.FlashlightOn, contentDescription = null, tint = MaterialTheme.colorScheme.primary)
                            Text("Studio Light (Torch)", style = MaterialTheme.typography.bodyMedium)
                        }
                        Switch(
                            checked = torchOn,
                            onCheckedChange = {
                                torchOn = it
                                if (cameraState.active && activePeer != null) {
                                    WeaveService.instance?.startCameraForPeer(activePeer.deviceId, selectedLens, it, includeMic, selectedQuality)
                                }
                            },
                        )
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                            Icon(Icons.Rounded.Mic, contentDescription = null, tint = MaterialTheme.colorScheme.primary)
                            Text("Stream Phone Microphone", style = MaterialTheme.typography.bodyMedium)
                        }
                        Switch(
                            checked = includeMic,
                            onCheckedChange = { includeMic = it },
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun ShareTab(
    padding: PaddingValues,
    peers: List<PeerUiState>,
    onPickFile: (String, String) -> Unit,
    onPushClipboard: () -> Unit,
) {
    val activePeer = peers.firstOrNull { it.connected && it.trusted }
    var handoffUrl by remember { mutableStateOf("") }

    LazyColumn(
        modifier = Modifier
            .fillMaxSize()
            .padding(padding)
            .padding(horizontal = 18.dp),
        contentPadding = PaddingValues(vertical = 18.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        item {
            Text("AirDrop & Handoff", style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.Bold)
            Text(
                if (activePeer != null) "Target: ${activePeer.deviceName} (Encrypted local transfer)"
                else "Connect to your GNOME laptop or desktop to share instantly.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }

        item {
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp), modifier = Modifier.fillMaxWidth()) {
                ActionTile(
                    icon = Icons.Rounded.PhotoLibrary,
                    title = "Send Photo",
                    subtitle = "Original quality",
                    enabled = activePeer != null,
                    modifier = Modifier.weight(1f),
                    onClick = { activePeer?.let { onPickFile(it.deviceId, "image/*") } },
                )
                ActionTile(
                    icon = Icons.Rounded.UploadFile,
                    title = "Send File",
                    subtitle = "Any document",
                    enabled = activePeer != null,
                    modifier = Modifier.weight(1f),
                    onClick = { activePeer?.let { onPickFile(it.deviceId, "*/*") } },
                )
            }
        }

        item {
            Card(
                shape = RoundedCornerShape(20.dp),
                colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Text("Hand Off URL to GNOME Top Bar", style = MaterialTheme.typography.titleSmall)
                    OutlinedTextField(
                        value = handoffUrl,
                        onValueChange = { handoffUrl = it },
                        placeholder = { Text("https://example.com") },
                        singleLine = true,
                        shape = RoundedCornerShape(14.dp),
                        modifier = Modifier.fillMaxWidth(),
                    )
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Button(
                            enabled = activePeer != null && handoffUrl.isNotBlank(),
                            onClick = {
                                WeaveService.instance?.sendHandoffUri("Phone Link", handoffUrl.trim())
                                handoffUrl = ""
                            },
                            shape = RoundedCornerShape(12.dp),
                        ) { Text("Push Handoff") }
                        OutlinedButton(onClick = onPushClipboard, shape = RoundedCornerShape(12.dp)) {
                            Text("Sync Clipboard")
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun ActionTile(
    icon: ImageVector,
    title: String,
    subtitle: String,
    enabled: Boolean,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    Card(
        onClick = onClick,
        enabled = enabled,
        shape = RoundedCornerShape(20.dp),
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
        modifier = modifier,
    ) {
        Column(modifier = Modifier.padding(18.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Icon(icon, contentDescription = null, tint = MaterialTheme.colorScheme.primary, modifier = Modifier.size(28.dp))
            Text(title, style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold)
            Text(subtitle, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

@Composable
private fun SetupTab(
    padding: PaddingValues,
    onRequestRuntimePerms: () -> Unit,
    onOpenNotifAccess: () -> Unit,
    onOpenNotifAppPicker: () -> Unit,
    onOpenAccessibilitySettings: () -> Unit,
    onOpenDndAccess: () -> Unit,
    onRequestBatteryUnrestricted: () -> Unit,
) {
    val ctx = LocalContext.current
    LaunchedEffect(Unit) { NotificationFilterStore.ensureLoaded(ctx) }
    val notifFilter by NotificationFilterStore.stateFlow.collectAsState()
    val pm = ctx.getSystemService(PowerManager::class.java)
    val batteryUnrestricted = pm?.isIgnoringBatteryOptimizations(ctx.packageName) == true
    val nm = ctx.getSystemService(NotificationManager::class.java)
    val dndGranted = nm?.isNotificationPolicyAccessGranted == true
    val camGranted = ContextCompat.checkSelfPermission(ctx, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED
    val photosPerm = if (Build.VERSION.SDK_INT >= 33) Manifest.permission.READ_MEDIA_IMAGES else Manifest.permission.READ_EXTERNAL_STORAGE
    val photosGranted = ContextCompat.checkSelfPermission(ctx, photosPerm) == PackageManager.PERMISSION_GRANTED
    val enabledListeners = Settings.Secure.getString(ctx.contentResolver, "enabled_notification_listeners").orEmpty()
    val notifBridgeGranted = enabledListeners.contains(ComponentName(ctx, WeaveNotificationListener::class.java).flattenToString())
    val enabledAcc = Settings.Secure.getString(ctx.contentResolver, Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES).orEmpty()
    val autoClipGranted = enabledAcc.contains(ComponentName(ctx, WeaveClipboardAccessibilityService::class.java).flattenToString())

    LazyColumn(
        modifier = Modifier
            .fillMaxSize()
            .padding(padding)
            .padding(horizontal = 18.dp),
        contentPadding = PaddingValues(vertical = 18.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        item {
            Text("Seamless Setup", style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.Bold)
            Text(
                "Grant these once so Weave stays connected invisibly in the background without opening the app.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }

        item {
            PermissionRow(
                icon = Icons.Rounded.BatteryChargingFull,
                title = "Always-On Background Mesh",
                subtitle = "Disable Android battery throttling so GNOME auto-connects on login",
                granted = batteryUnrestricted,
                onClick = onRequestBatteryUnrestricted,
            )
        }
        item {
            PermissionRow(
                icon = Icons.Rounded.Videocam,
                title = "Camera, Mic & Photos Access",
                subtitle = "Required for PipeWire Continuity Camera & wireless GNOME Photo Gallery",
                granted = camGranted && photosGranted,
                onClick = onRequestRuntimePerms,
            )
        }
        item {
            PermissionRow(
                icon = Icons.Rounded.ContentPaste,
                title = "Auto-Sync Phone Clipboard",
                subtitle = "Enable Weave Auto Clipboard in Accessibility so copying in any app syncs straight to GNOME",
                granted = autoClipGranted,
                onClick = onOpenAccessibilitySettings,
            )
        }
        item {
            PermissionRow(
                icon = Icons.Rounded.NotificationsActive,
                title = "Notification & Inline Reply Bridge",
                subtitle = "Mirror phone alerts to your desktop & laptop and reply inline",
                granted = notifBridgeGranted,
                onClick = onOpenNotifAccess,
            )
        }
        item {
            Card(
                onClick = onOpenNotifAppPicker,
                shape = RoundedCornerShape(18.dp),
                colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Row(
                    modifier = Modifier.padding(15.dp).fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    Icon(Icons.Rounded.Tune, contentDescription = null, tint = MaterialTheme.colorScheme.primary)
                    Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Text(
                            "Notification App Filter",
                            style = MaterialTheme.typography.titleSmall,
                            fontWeight = FontWeight.SemiBold,
                        )
                        Text(
                            "Choose which apps mirror to your desktop & laptop • ${notifFilter.summaryText()}",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    FilledTonalButton(
                        onClick = onOpenNotifAppPicker,
                        shape = RoundedCornerShape(12.dp),
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                    ) {
                        Text("Apps")
                    }
                }
            }
        }
        item {
            PermissionRow(
                icon = Icons.Rounded.DoNotDisturbOn,
                title = "Two-Way Focus / DND Sync",
                subtitle = "Sync Linux Do Not Disturb with Android Focus mode",
                granted = dndGranted,
                onClick = onOpenDndAccess,
            )
        }
        item {
            val prefs = remember { ctx.getSharedPreferences("weave_prefs", android.content.Context.MODE_PRIVATE) }
            var passphrase by remember { mutableStateOf(prefs.getString("mesh_account_key", null).orEmpty()) }
            var savedPass by remember { mutableStateOf(passphrase.isNotBlank()) }
            Card(
                shape = RoundedCornerShape(18.dp),
                colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text("Weave Mesh Passphrase", style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold)
                        if (savedPass) {
                            Surface(
                                shape = RoundedCornerShape(999.dp),
                                color = Color(0xFF14B8A6).copy(alpha = 0.16f),
                            ) {
                                Text(
                                    "Active",
                                    modifier = Modifier.padding(horizontal = 8.dp, vertical = 3.dp),
                                    style = MaterialTheme.typography.labelSmall,
                                    color = Color(0xFF2DD4BF),
                                    fontWeight = FontWeight.SemiBold,
                                )
                            }
                        }
                    }
                    Text(
                        "Enter the exact same passphrase on CachyOS, Ubuntu & Android for automatic trust, BLE proximity, and seamless Tailscale cross-network linking.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    OutlinedTextField(
                        value = passphrase,
                        onValueChange = { passphrase = it },
                        placeholder = { Text("Enter shared secret passphrase") },
                        singleLine = true,
                        shape = RoundedCornerShape(12.dp),
                        modifier = Modifier.fillMaxWidth(),
                    )
                    Button(
                        onClick = {
                            WeaveService.instance?.setMeshAccountKey(passphrase.trim())
                            savedPass = passphrase.trim().isNotEmpty()
                            Toast.makeText(ctx, if (savedPass) "Weave Mesh Passphrase saved" else "Passphrase cleared", Toast.LENGTH_SHORT).show()
                        },
                        shape = RoundedCornerShape(12.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text("Save Mesh Passphrase")
                    }
                }
            }
        }
        item {
            val prefs = remember { ctx.getSharedPreferences("weave_prefs", android.content.Context.MODE_PRIVATE) }
            var repoSlug by remember { mutableStateOf(prefs.getString("update_repo", null) ?: "arjunsingh0-0/weave") }
            Card(
                shape = RoundedCornerShape(18.dp),
                colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Text("Seamless App Updates (GitHub Releases)", style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold)
                    Text(
                        "Enter your GitHub repo (e.g. username/weave) to download new APK releases directly without USB.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    OutlinedTextField(
                        value = repoSlug,
                        onValueChange = {
                            repoSlug = it
                            prefs.edit().putString("update_repo", it.trim()).apply()
                        },
                        placeholder = { Text("username/weave") },
                        singleLine = true,
                        shape = RoundedCornerShape(12.dp),
                        modifier = Modifier.fillMaxWidth(),
                    )
                    Button(
                        enabled = repoSlug.trim().contains("/"),
                        onClick = {
                            WeaveService.instance?.checkUpdateNow(repoSlug.trim())
                        },
                        shape = RoundedCornerShape(12.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text("Check for Updates Now")
                    }
                }
            }
        }
    }
}

@Composable
private fun PermissionRow(
    icon: ImageVector,
    title: String,
    subtitle: String,
    granted: Boolean,
    onClick: () -> Unit,
) {
    Card(
        shape = RoundedCornerShape(18.dp),
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Row(
            modifier = Modifier.padding(15.dp).fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Icon(icon, contentDescription = null, tint = MaterialTheme.colorScheme.primary)
            Column(modifier = Modifier.weight(1f)) {
                Text(title, style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold)
                Text(subtitle, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            if (granted) {
                Icon(Icons.Rounded.CheckCircle, contentDescription = "Granted", tint = Color(0xFF22C55E))
            } else {
                FilledTonalButton(onClick = onClick, shape = RoundedCornerShape(12.dp)) {
                    Text("Enable")
                }
            }
        }
    }
}

private data class InstalledAppItem(
    val packageName: String,
    val label: String,
    val isSystem: Boolean,
    val icon: ImageBitmap?,
)

@Composable
private fun NotificationAppsScreen(onBack: () -> Unit) {
    BackHandler(onBack = onBack)

    val ctx = LocalContext.current
    LaunchedEffect(Unit) { NotificationFilterStore.ensureLoaded(ctx) }
    val filter by NotificationFilterStore.stateFlow.collectAsState()

    var searchQuery by remember { mutableStateOf("") }
    var showSystemApps by remember { mutableStateOf(false) }
    var loading by remember { mutableStateOf(true) }
    var allApps by remember { mutableStateOf<List<InstalledAppItem>>(emptyList()) }

    LaunchedEffect(Unit) {
        val loaded = withContext(Dispatchers.IO) {
            val pm = ctx.packageManager
            val selfPkg = ctx.packageName
            val launcherPkgs = runCatching {
                val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
                pm.queryIntentActivities(intent, 0).map { it.activityInfo.packageName }.toSet()
            }.getOrDefault(emptySet())

            val installed = runCatching {
                pm.getInstalledApplications(PackageManager.GET_META_DATA)
            }.getOrDefault(emptyList())

            installed
                .filter { it.packageName != selfPkg }
                .mapNotNull { info ->
                    val isSysFlag = (info.flags and ApplicationInfo.FLAG_SYSTEM) != 0 &&
                        (info.flags and ApplicationInfo.FLAG_UPDATED_SYSTEM_APP) == 0
                    val hasLauncher = info.packageName in launcherPkgs
                    // Keep all launcher apps as non-system user-facing apps; background system services go under "System Apps"
                    val isSystemOnly = isSysFlag && !hasLauncher
                    val label = runCatching { pm.getApplicationLabel(info).toString().trim() }
                        .getOrDefault(info.packageName)
                        .ifEmpty { info.packageName }
                    val bmp = runCatching {
                        pm.getApplicationIcon(info).toBitmap(width = 72, height = 72).asImageBitmap()
                    }.getOrNull()
                    InstalledAppItem(
                        packageName = info.packageName,
                        label = label,
                        isSystem = isSystemOnly,
                        icon = bmp,
                    )
                }
                .distinctBy { it.packageName }
                .sortedWith(compareBy<InstalledAppItem> { it.label.lowercase() }.thenBy { it.packageName })
        }
        allApps = loaded
        loading = false
    }

    val visibleApps = remember(allApps, searchQuery, showSystemApps, filter) {
        val q = searchQuery.trim().lowercase()
        allApps.filter { app ->
            (showSystemApps || !app.isSystem || (filter.mode == NotificationFilterMode.ONLY_SELECTED && app.packageName in filter.allowedPackages)) &&
                (q.isEmpty() || app.label.lowercase().contains(q) || app.packageName.lowercase().contains(q))
        }
    }

    Scaffold(
        containerColor = MaterialTheme.colorScheme.background,
    ) { innerPadding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(innerPadding)
                .padding(horizontal = 16.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            // Top bar
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                IconButton(onClick = onBack) {
                    Icon(Icons.AutoMirrored.Rounded.ArrowBack, contentDescription = "Back")
                }
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        "Notification Apps",
                        style = MaterialTheme.typography.titleLarge,
                        fontWeight = FontWeight.Bold,
                    )
                    Text(
                        filter.summaryText(),
                        style = MaterialTheme.typography.bodySmall,
                        color = Color(0xFF2DD4BF),
                    )
                }
            }

            // Search bar
            OutlinedTextField(
                value = searchQuery,
                onValueChange = { searchQuery = it },
                placeholder = { Text("Search apps (e.g. WhatsApp, Gmail…)") },
                leadingIcon = { Icon(Icons.Rounded.Search, contentDescription = null) },
                trailingIcon = {
                    if (searchQuery.isNotEmpty()) {
                        IconButton(onClick = { searchQuery = "" }) {
                            Icon(Icons.Rounded.Close, contentDescription = "Clear search")
                        }
                    }
                },
                singleLine = true,
                shape = RoundedCornerShape(14.dp),
                modifier = Modifier.fillMaxWidth(),
            )

            // Mode selector chips: All Except Muted vs Only Selected
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                FilterChip(
                    selected = filter.mode == NotificationFilterMode.ALL_EXCEPT_BLOCKED,
                    onClick = { NotificationFilterStore.setMode(ctx, NotificationFilterMode.ALL_EXCEPT_BLOCKED) },
                    label = { Text("All Except Muted") },
                    modifier = Modifier.weight(1f),
                )
                FilterChip(
                    selected = filter.mode == NotificationFilterMode.ONLY_SELECTED,
                    onClick = { NotificationFilterStore.setMode(ctx, NotificationFilterMode.ONLY_SELECTED) },
                    label = { Text("Only Selected") },
                    modifier = Modifier.weight(1f),
                )
            }

            // Quick actions: Allow All / Mute All / Show System Apps
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                FilledTonalButton(
                    onClick = { NotificationFilterStore.allowAll(ctx) },
                    shape = RoundedCornerShape(11.dp),
                    contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                ) {
                    Text("Allow All", style = MaterialTheme.typography.labelMedium)
                }
                OutlinedButton(
                    onClick = { NotificationFilterStore.muteAll(ctx) },
                    shape = RoundedCornerShape(11.dp),
                    contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                ) {
                    Text("Mute All", style = MaterialTheme.typography.labelMedium)
                }
                Spacer(Modifier.weight(1f))
                FilterChip(
                    selected = showSystemApps,
                    onClick = { showSystemApps = !showSystemApps },
                    label = { Text("System", style = MaterialTheme.typography.labelMedium) },
                )
            }

            if (loading) {
                Box(
                    modifier = Modifier.fillMaxSize(),
                    contentAlignment = Alignment.Center,
                ) {
                    Column(
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        CircularProgressIndicator(color = MaterialTheme.colorScheme.primary)
                        Text(
                            "Loading installed apps…",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            } else {
                LazyColumn(
                    modifier = Modifier.fillMaxSize(),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                    contentPadding = PaddingValues(bottom = 20.dp),
                ) {
                    items(visibleApps, key = { it.packageName }) { app ->
                        val allowed = filter.isPackageAllowed(app.packageName)
                        Card(
                            shape = RoundedCornerShape(16.dp),
                            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                            modifier = Modifier
                                .fillMaxWidth()
                                .clickable {
                                    NotificationFilterStore.setAppAllowed(ctx, app.packageName, !allowed)
                                },
                        ) {
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(horizontal = 14.dp, vertical = 10.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(12.dp),
                            ) {
                                if (app.icon != null) {
                                    Image(
                                        bitmap = app.icon,
                                        contentDescription = app.label,
                                        modifier = Modifier
                                            .size(38.dp)
                                            .clip(RoundedCornerShape(10.dp)),
                                    )
                                } else {
                                    Box(
                                        modifier = Modifier
                                            .size(38.dp)
                                            .clip(RoundedCornerShape(10.dp))
                                            .background(Color(0xFF27272B)),
                                        contentAlignment = Alignment.Center,
                                    ) {
                                        Icon(
                                            Icons.Rounded.Apps,
                                            contentDescription = null,
                                            tint = Color(0xFF2DD4BF),
                                            modifier = Modifier.size(20.dp),
                                        )
                                    }
                                }
                                Column(modifier = Modifier.weight(1f)) {
                                    Text(
                                        app.label,
                                        style = MaterialTheme.typography.bodyLarge,
                                        fontWeight = FontWeight.Medium,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                    Text(
                                        app.packageName,
                                        style = MaterialTheme.typography.bodySmall,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                                Switch(
                                    checked = allowed,
                                    onCheckedChange = { checked ->
                                        NotificationFilterStore.setAppAllowed(ctx, app.packageName, checked)
                                    },
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}
