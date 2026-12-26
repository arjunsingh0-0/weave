use anyhow::{Context, Result};
use tokio::process::Command;
use tracing::{info, warn};

/// Connects or disconnects Linux NetworkManager Wi-Fi to a paired phone's Instant Hotspot.
pub async fn connect_wifi_hotspot(ssid: &str, passphrase: &str) -> Result<()> {
    if ssid.is_empty() {
        return Ok(());
    }
    info!("connecting NetworkManager to Instant Hotspot SSID '{ssid}'");
    let mut cmd = Command::new("nmcli");
    cmd.args(["dev", "wifi", "connect", ssid]);
    if !passphrase.is_empty() {
        cmd.args(["password", passphrase]);
    }
    let out = cmd
        .output()
        .await
        .context("failed to execute nmcli for Instant Hotspot")?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        warn!("nmcli hotspot connect warning: {stderr}");
    }
    Ok(())
}

pub async fn disconnect_wifi_hotspot(ssid: &str) {
    if ssid.is_empty() {
        return;
    }
    let _ = Command::new("nmcli")
        .args(["connection", "down", ssid])
        .output()
        .await;
}
