use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    Laptop,
    Desktop,
    Phone,
    Tablet,
}

impl DeviceKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            DeviceKind::Laptop => "laptop",
            DeviceKind::Desktop => "desktop",
            DeviceKind::Phone => "phone",
            DeviceKind::Tablet => "tablet",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceCapabilities {
    pub clipboard: bool,
    pub airdrop: bool,
    pub handoff: bool,
    pub focus_sync: bool,
    pub notifications: bool,
    pub calls_audio: bool,
    pub continuity_camera: bool,
    pub instant_hotspot: bool,
    pub proximity_unlock: bool,
}

impl Default for DeviceCapabilities {
    fn default() -> Self {
        Self {
            clipboard: true,
            airdrop: true,
            handoff: true,
            focus_sync: true,
            notifications: true,
            calls_audio: true,
            continuity_camera: true,
            instant_hotspot: true,
            proximity_unlock: true,
        }
    }
}

/// Derives a privacy-preserving 16-char lowercase hex Mesh Account Tag from the user's shared
/// Weave Mesh Passphrase (`SHA-256("weave-mesh-account-v1:" + passphrase)[..8]`).
/// Devices configured with the exact same passphrase automatically recognize and trust each other
/// across LAN, BLE, and Tailscale — just like being signed into the same Apple Account!
pub fn derive_mesh_tag_hex(passphrase: &str) -> Option<String> {
    let trimmed = passphrase.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut hasher = Sha256::new();
    hasher.update(b"weave-mesh-account-v1:");
    hasher.update(trimmed.as_bytes());
    let digest = hasher.finalize();
    Some(
        digest[..8]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>(),
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub device_id: String,
    pub device_name: String,
    pub kind: DeviceKind,
    pub os_name: String,
    pub public_key_b64: String,
    pub protocol_version: u16,
    pub battery_percent: Option<u8>,
    pub charging: Option<bool>,
    pub capabilities: DeviceCapabilities,
    #[serde(default)]
    pub mesh_tag: Option<String>,
    #[serde(default)]
    pub alt_addresses: Vec<String>,
}

/// UDP LAN multicast/broadcast discovery packet.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveryBeacon {
    pub magic: String,
    pub protocol_version: u16,
    pub device_id: String,
    pub device_name: String,
    pub kind: DeviceKind,
    pub os_name: String,
    pub public_key_b64: String,
    pub tcp_port: u16,
    pub battery_percent: Option<u8>,
}

impl DiscoveryBeacon {
    pub const MAGIC: &'static str = "WEAVE_DISCOVERY_V1";
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipboardPayload {
    pub mime_type: String,
    pub text: Option<String>,
    /// Optional base64-encoded binary payload (e.g. image/png)
    pub data_b64: Option<String>,
    pub content_hash: String,
    pub otp_code: Option<String>,
    pub timestamp: DateTime<Utc>,
}

impl ClipboardPayload {
    pub fn from_text(text: String) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(text.as_bytes());
        let hash = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let otp_code = detect_otp_code(&text);
        Self {
            mime_type: "text/plain;charset=utf-8".to_string(),
            text: Some(text),
            data_b64: None,
            content_hash: hash,
            otp_code,
            timestamp: Utc::now(),
        }
    }

    pub fn from_image_png(png_b64: String) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(b"image/png:");
        hasher.update(png_b64.as_bytes());
        let hash = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        Self {
            mime_type: "image/png".to_string(),
            text: None,
            data_b64: Some(png_b64),
            content_hash: hash,
            otp_code: None,
            timestamp: Utc::now(),
        }
    }
}

/// Lightweight detector for 4-to-8-digit verification / 2FA codes copied on a phone.
pub fn detect_otp_code(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.len() > 160 {
        return None;
    }
    let normalized: String = trimmed
        .chars()
        .filter(|c| !matches!(c, '-' | ' '))
        .collect();
    if (4..=8).contains(&normalized.len()) && normalized.chars().all(|c| c.is_ascii_digit()) {
        return Some(normalized);
    }

    let lower = trimmed.to_ascii_lowercase();
    let has_otp_hint = ["code", "otp", "verification", "verify", "pin", "2fa", "passcode"]
        .iter()
        .any(|k| lower.contains(k));
    if !has_otp_hint {
        return None;
    }
    for token in trimmed.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')) {
        let digits: String = token.chars().filter(|c| c.is_ascii_digit()).collect();
        if (4..=8).contains(&digits.len()) && token.chars().all(|c| c.is_ascii_digit() || c == '-') {
            return Some(digits);
        }
    }
    None
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileOffer {
    pub transfer_id: String,
    pub file_name: String,
    pub size_bytes: u64,
    pub mime_type: String,
    pub sha256_hex: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandoffItem {
    pub handoff_id: String,
    pub app_id: String,
    pub title: String,
    pub uri: String,
    pub timestamp: DateTime<Utc>,
}

/// All encrypted application-level messages exchanged over an established Weave session.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WeaveMessage {
    /// Pair handshake messages
    PairRequest {
        device: DeviceInfo,
    },
    PairAccept {
        device: DeviceInfo,
    },
    PairReject {
        reason: String,
    },
    Unpair,

    /// Status heartbeat
    Heartbeat {
        battery_percent: Option<u8>,
        charging: Option<bool>,
        active_desktop: bool,
    },

    /// Universal Clipboard
    ClipboardSync(ClipboardPayload),

    /// AirDrop / High-speed File Transfer
    FileOffer(FileOffer),
    FileAccept {
        transfer_id: String,
    },
    FileReject {
        transfer_id: String,
        reason: String,
    },
    FileChunk {
        transfer_id: String,
        offset: u64,
        data_b64: String,
    },
    FileComplete {
        transfer_id: String,
        sha256_hex: String,
    },

    /// App Handoff (tabs, notes, media)
    HandoffUpdate(HandoffItem),
    HandoffClear,

    /// Two-Way Focus / Do Not Disturb Sync
    FocusSync {
        dnd_enabled: bool,
    },

    /// Find My Device
    RingRequest {
        reason: String,
    },

    /// Phase 2 Phone Notification & Call hooks
    NotificationEvent {
        notification_id: String,
        app_name: String,
        title: String,
        body: String,
        can_reply: bool,
    },
    NotificationReply {
        notification_id: String,
        reply_text: String,
    },
    NotificationDismiss {
        notification_id: String,
    },
    CallEvent {
        call_id: String,
        caller_name: String,
        caller_number: String,
        /// One of: "ringing", "answered", "ended", "missed"
        state: String,
    },
    CallAction {
        call_id: String,
        /// One of: "answer", "decline", "hangup", "mute", "unmute", "handoff_to_phone", "quick_reply_sms"
        action: String,
        sms_text: Option<String>,
    },

    /// Phase 3: Continuity Camera & Microphone (PipeWire virtual webcam/mic)
    CameraControl {
        /// One of: "start", "stop", "configure"
        action: String,
        /// One of: "rear_wide", "rear_ultrawide", "front"
        lens: Option<String>,
        torch: Option<bool>,
        include_mic: Option<bool>,
    },
    CameraStatus {
        active: bool,
        lens: String,
        torch: bool,
        width: u32,
        height: u32,
        fps: u8,
    },
    CameraFrame {
        seq: u64,
        width: u32,
        height: u32,
        #[serde(default)]
        rotation: u16,
        /// Base64-encoded JPEG frame
        jpeg_b64: String,
    },
    CameraAudioFrame {
        seq: u64,
        sample_rate: u32,
        channels: u8,
        /// Base64-encoded 16-bit signed little-endian PCM
        pcm16_b64: String,
    },

    /// Phase 4: Instant Hotspot & Proximity Auto-Lock/Unlock
    HotspotRequest {
        enable: bool,
    },
    HotspotStatus {
        active: bool,
        ssid: String,
        passphrase: String,
        network_type: String,
        signal_bars: u8,
    },
    ProximityPing {
        /// Cryptographic nonce for freshness
        nonce: String,
        rssi_dbm: Option<i16>,
    },
    ProximityPong {
        nonce: String,
        unlocked_phone: bool,
        rssi_dbm: Option<i16>,
    },

    /// Phase 5: Wireless Camera Roll / Remote Files Browser
    ListRemoteFiles {
        request_id: String,
        /// Logical root: "photos", "downloads", or relative subpath
        path: String,
    },
    RemoteFilesList {
        request_id: String,
        path: String,
        entries: Vec<RemoteFileEntry>,
    },
    PullRemoteFile {
        remote_path: String,
    },
    /// On-demand encrypted file read backing the native GNOME Files (GVfs WebDAV) mount
    ReadRemoteFile {
        request_id: String,
        remote_path: String,
    },
    RemoteFileData {
        request_id: String,
        mime_type: String,
        data_b64: String,
        error: Option<String>,
    },
    /// Announces the peer's high-speed authenticated binary media/file server (port 42422)
    /// over the E2EE control channel so GNOME Files / Dolphin stream full albums at wire speed.
    FileServerInfo {
        port: u16,
        token: String,
    },
    /// AudioRelay-style low-latency real-time audio streaming (48kHz stereo s16le over UDP 42423)
    AudioRelayControl {
        /// One of: "start", "stop"
        action: String,
        /// Relative to sender: "send_to_peer" (peer should play) or "receive_from_peer" (peer should capture & send)
        direction: String,
        udp_port: u16,
        sample_rate: u32,
        channels: u8,
        token: String,
        /// Output routing mode on sender: "exclusive" (virtual sink = peer only), "both" (PC + peer), "virtual_only" (per-app sink)
        #[serde(default)]
        mode: String,
    },
    AudioRelayStatus {
        active: bool,
        direction: String,
        sample_rate: u32,
        channels: u8,
        #[serde(default)]
        mode: String,
        #[serde(default)]
        volume_percent: u8,
    },

    /// Phase 6: Deskflow-style Universal Control (Desktop <-> Laptop Seamless Mouse & Keyboard Sharing)
    UniversalControl {
        /// One of: "start", "stop", "ready", "enter", "leave", "error"
        action: String,
        #[serde(default)]
        message: String,
        /// Screen edge being entered/left: "top", "bottom", "left", "right"
        #[serde(default)]
        edge: String,
        /// Normalized 0.0..=1.0 coordinate along the shared edge
        #[serde(default)]
        pos_norm: f64,
    },
    InputEvent {
        /// One of: "motion", "button", "scroll", "key"
        kind: String,
        /// Relative pointer delta or scroll delta
        #[serde(default)]
        dx: f64,
        #[serde(default)]
        dy: f64,
        /// Linux evdev button code (272=Left, 273=Right, 274=Middle) or evdev keycode
        #[serde(default)]
        code: u32,
        /// 1 = pressed, 0 = released
        #[serde(default)]
        state: u32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteFileEntry {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    pub mime_type: String,
    pub modified_epoch_secs: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn otp_detection_works() {
        assert_eq!(detect_otp_code("849-201"), Some("849201".to_string()));
        assert_eq!(
            detect_otp_code("Your GitHub verification code is 519204."),
            Some("519204".to_string())
        );
        assert_eq!(detect_otp_code("Meet at 7pm for dinner"), None);
    }
}
