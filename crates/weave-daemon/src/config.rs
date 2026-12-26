use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use weave_protocol::{
    DeviceCapabilities, DeviceIdentity, DeviceInfo, DeviceKind, PROTOCOL_VERSION,
    derive_mesh_tag_hex,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrustedPeer {
    pub device_id: String,
    pub device_name: String,
    pub kind: DeviceKind,
    pub os_name: String,
    pub public_key_b64: String,
    pub last_address: Option<String>,
    #[serde(default)]
    pub alt_addresses: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeaveSettings {
    pub clipboard_sync: bool,
    pub airdrop_auto_accept: bool,
    pub handoff_sync: bool,
    pub focus_sync: bool,
    pub notifications_sync: bool,
    pub calls_audio: bool,
    pub continuity_camera: bool,
    pub instant_hotspot: bool,
    pub proximity_unlock: bool,
    pub downloads_dir: String,
    #[serde(default)]
    pub mesh_account_key: Option<String>,
    #[serde(default = "default_audio_mode")]
    pub audio_relay_mode: String,
    #[serde(default = "default_update_repo")]
    pub update_repo: Option<String>,
    #[serde(default = "default_true")]
    pub auto_update: bool,
    /// Deskflow-style Seamless Mouse & Keyboard Sharing role: "off", "server", or "client"
    #[serde(default = "default_uc_role")]
    pub uc_role: String,
    /// Target peer device ID for Seamless Mouse & Keyboard Sharing (empty = auto-pick Linux peer)
    #[serde(default)]
    pub uc_peer_id: String,
    /// Screen edge on THIS PC facing the other PC: "top", "bottom", "left", "right"
    #[serde(default = "default_uc_edge")]
    pub uc_edge: String,
}

fn default_audio_mode() -> String {
    "exclusive".to_string()
}

fn default_update_repo() -> Option<String> {
    Some("arjunsingh0-0/weave".to_string())
}

fn default_true() -> bool {
    true
}

fn default_uc_role() -> String {
    "off".to_string()
}

fn default_uc_edge() -> String {
    // Laptop (battery present) defaults to "top" (below Desktop); Desktop defaults to "bottom" (above Laptop)
    if read_linux_battery().0.is_some() {
        "top".to_string()
    } else {
        "bottom".to_string()
    }
}

impl Default for WeaveSettings {
    fn default() -> Self {
        let dl = dirs::download_dir()
            .unwrap_or_else(|| PathBuf::from("/tmp"))
            .join("Weave");
        Self {
            clipboard_sync: true,
            airdrop_auto_accept: true,
            handoff_sync: true,
            focus_sync: true,
            notifications_sync: true,
            calls_audio: true,
            continuity_camera: true,
            instant_hotspot: true,
            proximity_unlock: true,
            downloads_dir: dl.to_string_lossy().to_string(),
            mesh_account_key: None,
            audio_relay_mode: default_audio_mode(),
            update_repo: default_update_repo(),
            auto_update: true,
            uc_role: default_uc_role(),
            uc_peer_id: String::new(),
            uc_edge: default_uc_edge(),
        }
    }
}

pub struct ConfigStore {
    pub dir: PathBuf,
}

impl ConfigStore {
    pub fn new(custom_dir: Option<PathBuf>) -> Result<Self> {
        let dir = match custom_dir {
            Some(d) => d,
            None => dirs::config_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("weave"),
        };
        fs::create_dir_all(&dir)
            .with_context(|| format!("failed to create config dir {}", dir.display()))?;
        Ok(Self { dir })
    }

    pub fn load_or_create_identity(&self, name_override: Option<String>) -> Result<DeviceIdentity> {
        let path = self.dir.join("identity.json");
        if path.exists() {
            let raw = fs::read_to_string(&path)?;
            let mut id: DeviceIdentity = serde_json::from_str(&raw)?;
            if let Some(name) = name_override {
                id.device_name = name;
                self.save_identity(&id)?;
            }
            return Ok(id);
        }
        let default_name = name_override.unwrap_or_else(detect_default_device_name);
        let id = DeviceIdentity::generate(default_name);
        self.save_identity(&id)?;
        Ok(id)
    }

    pub fn save_identity(&self, identity: &DeviceIdentity) -> Result<()> {
        let path = self.dir.join("identity.json");
        fs::write(&path, serde_json::to_string_pretty(identity)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    pub fn load_trusted_peers(&self) -> HashMap<String, TrustedPeer> {
        let path = self.dir.join("trusted_peers.json");
        fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save_trusted_peers(&self, peers: &HashMap<String, TrustedPeer>) -> Result<()> {
        let path = self.dir.join("trusted_peers.json");
        fs::write(path, serde_json::to_string_pretty(peers)?)?;
        Ok(())
    }

    pub fn load_settings(&self) -> WeaveSettings {
        let path = self.dir.join("settings.json");
        fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save_settings(&self, settings: &WeaveSettings) -> Result<()> {
        let path = self.dir.join("settings.json");
        fs::write(path, serde_json::to_string_pretty(settings)?)?;
        Ok(())
    }
}

pub fn build_local_device_info(identity: &DeviceIdentity, settings: &WeaveSettings) -> DeviceInfo {
    let (battery_percent, charging) = read_linux_battery();
    let kind = if battery_percent.is_some() {
        DeviceKind::Laptop
    } else {
        DeviceKind::Desktop
    };
    DeviceInfo {
        device_id: identity.device_id.clone(),
        device_name: identity.device_name.clone(),
        kind,
        os_name: detect_os_pretty_name(),
        public_key_b64: identity.verifying_key_b64.clone(),
        protocol_version: PROTOCOL_VERSION,
        battery_percent,
        charging,
        capabilities: DeviceCapabilities {
            clipboard: settings.clipboard_sync,
            airdrop: true,
            handoff: settings.handoff_sync,
            focus_sync: settings.focus_sync,
            notifications: settings.notifications_sync,
            calls_audio: settings.calls_audio,
            continuity_camera: settings.continuity_camera,
            instant_hotspot: settings.instant_hotspot,
            proximity_unlock: settings.proximity_unlock,
        },
        mesh_tag: settings
            .mesh_account_key
            .as_deref()
            .and_then(derive_mesh_tag_hex),
        alt_addresses: Vec::new(),
    }
}

pub fn detect_os_pretty_name() -> String {
    if let Ok(content) = fs::read_to_string("/etc/os-release") {
        for line in content.lines() {
            if let Some(val) = line.strip_prefix("PRETTY_NAME=") {
                return val.trim_matches('"').to_string();
            }
        }
    }
    "Linux GNOME".to_string()
}

fn detect_default_device_name() -> String {
    let host = fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Linux".to_string());
    let distro = detect_os_pretty_name();
    let (battery, _) = read_linux_battery();
    let form = if battery.is_some() { "Laptop" } else { "Desktop" };
    if host.eq_ignore_ascii_case("localhost") || host.eq_ignore_ascii_case("sandbox") {
        format!("{distro} {form}")
    } else {
        format!("{host} ({distro})")
    }
}

pub fn read_linux_battery() -> (Option<u8>, Option<bool>) {
    let ps_dir = Path::new("/sys/class/power_supply");
    let Ok(entries) = fs::read_dir(ps_dir) else {
        return (None, None);
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("BAT") {
            continue;
        }
        let cap = fs::read_to_string(entry.path().join("capacity"))
            .ok()
            .and_then(|s| s.trim().parse::<u8>().ok());
        let charging = fs::read_to_string(entry.path().join("status"))
            .ok()
            .map(|s| matches!(s.trim(), "Charging" | "Full"));
        if cap.is_some() {
            return (cap, charging);
        }
    }
    (None, None)
}
