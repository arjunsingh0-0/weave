use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::process::Command;
use tracing::{debug, info};
use zbus::Connection;

/// Locks the active KDE Plasma / GNOME / systemd-logind session cleanly when a paired phone walks away.
pub async fn lock_desktop_session() {
    info!("proximity guard: locking desktop session");
    if let Ok(conn) = Connection::session().await {
        for (dest, path, iface) in [
            ("org.freedesktop.ScreenSaver", "/ScreenSaver", "org.freedesktop.ScreenSaver"),
            ("org.gnome.ScreenSaver", "/org/gnome/ScreenSaver", "org.gnome.ScreenSaver"),
        ] {
            if let Ok(proxy) = zbus::Proxy::new(&conn, dest, path, iface).await {
                if proxy.call_method("Lock", &()).await.is_ok() {
                    return;
                }
            }
        }
    }
    let _ = Command::new("loginctl").arg("lock-session").output().await;
}

/// Unlocks the active session and refreshes a short-lived PAM proximity proof in $XDG_RUNTIME_DIR.
pub async fn unlock_desktop_session(device_id: &str) {
    info!("proximity guard: verified trusted phone {device_id}, unlocking session");
    write_pam_proximity_token(device_id);

    if let Ok(conn) = Connection::session().await {
        if let Ok(proxy) = zbus::Proxy::new(
            &conn,
            "org.gnome.ScreenSaver",
            "/org/gnome/ScreenSaver",
            "org.gnome.ScreenSaver",
        )
        .await
        {
            let _ = proxy.call_method("SetActive", &(false,)).await;
        }
    }
    let _ = Command::new("loginctl").arg("unlock-session").output().await;
}

/// Writes a 30-second ephemeral proximity attestation file in `$XDG_RUNTIME_DIR/weave-proximity`
/// readable only by the current user (`0600`) for optional `pam_exec` GDM/sudo unlock.
pub fn write_pam_proximity_token(device_id: &str) {
    let Some(runtime_dir) = dirs::runtime_dir() else {
        return;
    };
    let path: PathBuf = runtime_dir.join("weave-proximity");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let content = format!("{device_id}:{now}\n");
    if std::fs::write(&path, content).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        debug!("updated proximity attestation token at {}", path.display());
    }
}

pub fn clear_pam_proximity_token() {
    if let Some(runtime_dir) = dirs::runtime_dir() {
        let _ = std::fs::remove_file(runtime_dir.join("weave-proximity"));
    }
}
