use futures_util::StreamExt;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::process::Command;
use tokio::sync::Mutex;
use tracing::{debug, info, warn};
use zbus::Connection;
use zbus::zvariant::Value;

use crate::state::{DaemonEvent, WeaveCore};

#[derive(Debug, Clone)]
enum NotifAction {
    AcceptPair(String),
    RejectPair(String),
    OpenUri(String),
    CallAction { device_id: String, call_id: String, action: String },
    StopAudioRelay,
}

pub fn is_gnome_session() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .to_ascii_uppercase()
        .contains("GNOME")
}

/// Native desktop bridge for KDE Plasma 6 (and other non-GNOME desktops like Hyprland/Sway).
///
/// On GNOME, the native `weave@weave.local` GNOME Shell extension handles Wayland clipboard
/// (`Meta.Selection`), Quick Settings, and Shell notifications.
/// On KDE Plasma 6, this bridge integrates directly into:
///  - `org.kde.klipper` (`/klipper`) for zero-dependency two-way Universal Clipboard
///  - `org.freedesktop.Notifications` with interactive Plasma action buttons
///    (Trust & Pair, Open File, Resume Handoff, Answer/Decline Call, Stop Audio Relay)
pub fn spawn_desktop_bridge(core: Arc<WeaveCore>) {
    if is_gnome_session() {
        debug!("GNOME session detected; leaving Shell UI & clipboard to weave@weave.local");
        return;
    }

    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_else(|_| "Linux".into());
    info!("starting native desktop bridge for '{desktop}' (Klipper + Freedesktop Notifications)");

    let ignore_next_clip = Arc::new(Mutex::new(Option::<String>::None));
    let action_map = Arc::new(Mutex::new(HashMap::<(u32, String), NotifAction>::new()));

    // 1. KDE Klipper Clipboard Watcher (Desktop -> Mesh)
    {
        let c = Arc::clone(&core);
        let ignore = Arc::clone(&ignore_next_clip);
        tokio::spawn(async move {
            let Ok(conn) = Connection::session().await else {
                return;
            };
            let Ok(klipper) = zbus::Proxy::new(
                &conn,
                "org.kde.klipper",
                "/klipper",
                "org.kde.klipper.klipper",
            )
            .await
            else {
                return;
            };
            let Ok(mut stream) = klipper.receive_signal("clipboardHistoryUpdated").await else {
                debug!("KDE Klipper D-Bus not available on this session");
                return;
            };
            info!("KDE Klipper Universal Clipboard watcher active");

            while stream.next().await.is_some() {
                let Ok(text) = klipper
                    .call::<_, _, String>("getClipboardContents", &())
                    .await
                else {
                    continue;
                };
                if text.is_empty() {
                    continue;
                }
                {
                    let mut ig = ignore.lock().await;
                    if ig.as_deref() == Some(text.as_str()) {
                        *ig = None;
                        continue;
                    }
                }
                let _ = c.push_clipboard(text).await;
            }
        });
    }

    // 2. Notification ActionInvoked Listener (clicks on Plasma notification buttons)
    {
        let c = Arc::clone(&core);
        let actions = Arc::clone(&action_map);
        tokio::spawn(async move {
            let Ok(conn) = Connection::session().await else {
                return;
            };
            let Ok(notif) = zbus::Proxy::new(
                &conn,
                "org.freedesktop.Notifications",
                "/org/freedesktop/Notifications",
                "org.freedesktop.Notifications",
            )
            .await
            else {
                return;
            };
            let Ok(mut stream) = notif.receive_signal("ActionInvoked").await else {
                return;
            };
            while let Some(sig) = stream.next().await {
                let Ok((nid, key)) = sig.body().deserialize::<(u32, String)>() else {
                    continue;
                };
                let maybe_act = actions.lock().await.remove(&(nid, key));
                if let Some(act) = maybe_act {
                    match act {
                        NotifAction::AcceptPair(dev_id) => {
                            let _ = c.accept_pair(&dev_id).await;
                        }
                        NotifAction::RejectPair(dev_id) => {
                            let _ = c.reject_pair(&dev_id).await;
                        }
                        NotifAction::OpenUri(uri) => {
                            let _ = Command::new("xdg-open").arg(&uri).spawn();
                        }
                        NotifAction::CallAction {
                            device_id,
                            call_id,
                            action,
                        } => {
                            let _ = c.send_call_action(&device_id, call_id, action, None).await;
                        }
                        NotifAction::StopAudioRelay => {
                            c.stop_audio_relay().await;
                        }
                    }
                }
            }
        });
    }

    // 3. DaemonEvent -> Klipper & Plasma Notifications Dispatcher
    {
        let c = Arc::clone(&core);
        let ignore = Arc::clone(&ignore_next_clip);
        let actions = Arc::clone(&action_map);
        tokio::spawn(async move {
            let Ok(conn) = Connection::session().await else {
                return;
            };
            let mut rx = c.events.subscribe();
            loop {
                let Ok(evt) = rx.recv().await else {
                    continue;
                };
                match evt {
                    DaemonEvent::ClipboardReceived {
                        from_device_name,
                        text,
                        otp_code,
                        ..
                    } => {
                        *ignore.lock().await = Some(text.clone());
                        if let Ok(klipper) = zbus::Proxy::new(
                            &conn,
                            "org.kde.klipper",
                            "/klipper",
                            "org.kde.klipper.klipper",
                        )
                        .await
                        {
                            let _ = klipper.call_method("setClipboardContents", &(text.as_str(),)).await;
                        }
                        let body = if !otp_code.is_empty() {
                            format!("2FA code {otp_code} ready to paste ({from_device_name})")
                        } else {
                            format!("Synced from {from_device_name}")
                        };
                        let _ = send_fdo_notification(&conn, "Weave Clipboard", &body, &[], &actions).await;
                    }
                    DaemonEvent::PairingRequested {
                        device_id,
                        device_name,
                        sas_code,
                    } => {
                        let body = format!("Verify encrypted code: {sas_code}");
                        let _ = send_fdo_notification(
                            &conn,
                            &format!("Pair with {device_name}?"),
                            &body,
                            &[
                                ("accept", "Trust & Pair", NotifAction::AcceptPair(device_id.clone())),
                                ("reject", "Decline", NotifAction::RejectPair(device_id)),
                            ],
                            &actions,
                        )
                        .await;
                    }
                    DaemonEvent::TransferCompleted {
                        file_name,
                        saved_path,
                        direction,
                        ..
                    } => {
                        if direction == "incoming" {
                            let uri = format!("file://{saved_path}");
                            let _ = send_fdo_notification(
                                &conn,
                                "Weave AirDrop Received",
                                &format!("Saved {file_name}"),
                                &[("open", "Open File", NotifAction::OpenUri(uri))],
                                &actions,
                            )
                            .await;
                        }
                    }
                    DaemonEvent::HandoffUpdated {
                        from_device_name,
                        title,
                        uri,
                        ..
                    } => {
                        let normalized = if uri.contains("://") {
                            uri
                        } else {
                            format!("https://{uri}")
                        };
                        let _ = send_fdo_notification(
                            &conn,
                            &format!("Handoff from {from_device_name}"),
                            &title,
                            &[("open", "Open Link", NotifAction::OpenUri(normalized))],
                            &actions,
                        )
                        .await;
                    }
                    DaemonEvent::NotificationReceived {
                        from_device_name,
                        app_name,
                        title,
                        body,
                        ..
                    } => {
                        let _ = send_fdo_notification(
                            &conn,
                            &format!("{app_name} • {from_device_name}"),
                            &format!("{title}: {body}"),
                            &[],
                            &actions,
                        )
                        .await;
                    }
                    DaemonEvent::CallStateChanged {
                        from_device_id,
                        from_device_name,
                        call_id,
                        caller_name,
                        caller_number,
                        state,
                        audio_device,
                    } => {
                        if state == "ringing" {
                            let _ = send_fdo_notification(
                                &conn,
                                &format!("Incoming Call • {caller_name}"),
                                &format!("{caller_number} via {from_device_name} • {audio_device}"),
                                &[
                                    (
                                        "answer",
                                        "Answer",
                                        NotifAction::CallAction {
                                            device_id: from_device_id.clone(),
                                            call_id: call_id.clone(),
                                            action: "answer".into(),
                                        },
                                    ),
                                    (
                                        "decline",
                                        "Decline",
                                        NotifAction::CallAction {
                                            device_id: from_device_id,
                                            call_id,
                                            action: "decline".into(),
                                        },
                                    ),
                                ],
                                &actions,
                            )
                            .await;
                        }
                    }
                    DaemonEvent::RingReceived {
                        from_device_name,
                        reason,
                    } => {
                        let _ = send_fdo_notification(
                            &conn,
                            &format!("Find My Device • {from_device_name}"),
                            &reason,
                            &[],
                            &actions,
                        )
                        .await;
                    }
                    DaemonEvent::AudioRelayChanged {
                        active,
                        peer_name,
                        direction,
                    } => {
                        if active {
                            let body = if direction == "send_to_peer" {
                                format!("Streaming desktop audio → {peer_name}")
                            } else {
                                format!("Playing audio from {peer_name}")
                            };
                            let _ = send_fdo_notification(
                                &conn,
                                "Weave Audio Relay",
                                &body,
                                &[("stop", "Stop Relay", NotifAction::StopAudioRelay)],
                                &actions,
                            )
                            .await;
                        }
                    }
                    _ => {}
                }
            }
        });
    }
}

async fn send_fdo_notification(
    conn: &Connection,
    summary: &str,
    body: &str,
    buttons: &[(&str, &str, NotifAction)],
    action_map: &Arc<Mutex<HashMap<(u32, String), NotifAction>>>,
) -> Result<(), zbus::Error> {
    let proxy = zbus::Proxy::new(
        conn,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
    )
    .await?;

    let mut action_pairs: Vec<&str> = Vec::with_capacity(buttons.len() * 2);
    for (key, label, _) in buttons {
        action_pairs.push(*key);
        action_pairs.push(*label);
    }
    let hints: HashMap<&str, Value<'_>> = HashMap::new();

    let id: u32 = proxy
        .call(
            "Notify",
            &(
                "Weave",
                0u32,
                "network-wireless-signal-excellent-symbolic",
                summary,
                body,
                action_pairs,
                hints,
                6000i32,
            ),
        )
        .await?;

    if !buttons.is_empty() {
        let mut map = action_map.lock().await;
        if map.len() > 64 {
            map.clear();
        }
        for (key, _, act) in buttons {
            map.insert((id, (*key).to_string()), act.clone());
        }
    }
    Ok(())
}

/// Ensures `Weave Devices` (`file:///home/<user>/Weave`) appears in KDE Dolphin's Places sidebar!
pub fn ensure_dolphin_places_bookmark(mountpoint: &std::path::Path) {
    let Some(data_dir) = dirs::data_dir() else {
        return;
    };
    let xbel_path = data_dir.join("user-places.xbel");
    let target_href = format!("file://{}", mountpoint.display());
    let existing = match std::fs::read_to_string(&xbel_path) {
        Ok(s) => s,
        Err(_) => {
            warn!("Dolphin user-places.xbel not initialized yet; skipping bookmark");
            return;
        }
    };
    if existing.contains(&target_href) {
        return;
    }
    let snippet = format!(
        " <bookmark href=\"{target_href}\">\n\
         \x20 <title>Weave Devices</title>\n\
         \x20 <info>\n\
         \x20  <metadata owner=\"http://freedesktop.org\">\n\
         \x20   <bookmark:icon name=\"smartphone\"/>\n\
         \x20  </metadata>\n\
         \x20  <metadata owner=\"http://www.kde.org\">\n\
         \x20   <ID>weave-devices-mount</ID>\n\
         \x20   <isSystemItem>false</isSystemItem>\n\
         \x20  </metadata>\n\
         \x20 </info>\n\
         </bookmark>\n"
    );
    if let Some(pos) = existing.rfind("</xbel>") {
        let mut updated = String::with_capacity(existing.len() + snippet.len());
        updated.push_str(&existing[..pos]);
        updated.push_str(&snippet);
        updated.push_str(&existing[pos..]);
        let _ = std::fs::write(&xbel_path, updated);
    }
}
