use anyhow::{Context, Result};
use std::time::Duration;
use tracing::{info, warn};

use crate::proc::output_timeout;

const NMCLI_TIMEOUT: Duration = Duration::from_secs(45);

/// Connects or disconnects Linux NetworkManager Wi-Fi to a paired phone's Instant Hotspot.
pub async fn connect_wifi_hotspot(ssid: &str, passphrase: &str) -> Result<()> {
    if ssid.is_empty() {
        return Ok(());
    }
    info!("connecting NetworkManager to Instant Hotspot SSID '{ssid}'");
    let mut args = vec!["dev", "wifi", "connect", ssid];
    if !passphrase.is_empty() {
        args.extend(["password", passphrase]);
    }
    let out = output_timeout("nmcli", &args, NMCLI_TIMEOUT)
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
    let _ = output_timeout("nmcli", &["connection", "down", ssid], NMCLI_TIMEOUT).await;
}
