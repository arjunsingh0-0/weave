pub mod audio;
pub mod audio_relay;
pub mod ble;
pub mod camera;
pub mod config;
pub mod dbus;
pub mod desktop_bridge;
pub mod discovery;
pub mod file_server;
pub mod fuse_fs;
pub mod hotspot;
pub mod proximity;
pub mod state;
pub mod transfer;
pub mod uinput_injector;
pub mod universal_control;
pub mod updater;

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use tokio::net::TcpListener;
    use tokio::time::{Duration, timeout};
    use weave_protocol::DeviceIdentity;

    use crate::config::ConfigStore;
    use crate::state::{DaemonEvent, WeaveCore};

    #[tokio::test]
    async fn two_daemons_pair_sync_clipboard_handoff_dnd_and_transfer_file() {
        let tmp_a = std::env::temp_dir().join(format!("weave-test-a-{}", uuid::Uuid::new_v4()));
        let tmp_b = std::env::temp_dir().join(format!("weave-test-b-{}", uuid::Uuid::new_v4()));
        let dl_b = tmp_b.join("Downloads");

        let cfg_a = ConfigStore::new(Some(tmp_a.clone())).unwrap();
        let cfg_b = ConfigStore::new(Some(tmp_b.clone())).unwrap();
        let id_a = DeviceIdentity::generate("CachyOS Laptop");
        let id_b = DeviceIdentity::generate("Ubuntu Desktop");

        let listener_b = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_b = listener_b.local_addr().unwrap();

        let core_a = WeaveCore::new(cfg_a, id_a, 0);
        let core_b = WeaveCore::new(cfg_b, id_b, addr_b.port());

        let mut settings_b = core_b.get_settings().await;
        settings_b.downloads_dir = dl_b.to_string_lossy().to_string();
        settings_b.airdrop_auto_accept = true;
        core_b.update_settings(settings_b).await.unwrap();

        let core_b_srv = Arc::clone(&core_b);
        tokio::spawn(async move {
            let (sock, remote) = listener_b.accept().await.unwrap();
            core_b_srv.accept_incoming_tcp(sock, remote).await.unwrap();
        });

        let mut rx_b = core_b.events.subscribe();

        // 1. Connect and pair via E2EE SAS handshake
        let peer_b_id = core_a.connect_to_address(&addr_b.to_string()).await.unwrap();
        let sas_a = core_a.request_pair(&peer_b_id).await.unwrap();

        let (req_id, sas_b) = timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(DaemonEvent::PairingRequested {
                    device_id,
                    sas_code,
                    ..
                }) = rx_b.recv().await
                {
                    break (device_id, sas_code);
                }
            }
        })
        .await
        .expect("timed out waiting for PairingRequested");

        assert_eq!(sas_a, sas_b);
        core_b.accept_pair(&req_id).await.unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;

        // 2. Universal Clipboard with 2FA OTP auto-detection
        core_a.push_clipboard("Your verification code is 849-201".into()).await.unwrap();
        let (clip_text, otp) = timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(DaemonEvent::ClipboardReceived { text, otp_code, .. }) = rx_b.recv().await {
                    break (text, otp_code);
                }
            }
        })
        .await
        .expect("timed out waiting for ClipboardReceived");
        assert_eq!(clip_text, "Your verification code is 849-201");
        assert_eq!(otp, "849201");

        // 3. App Handoff + Two-way Focus Sync
        core_a
            .publish_handoff("org.mozilla.firefox".into(), "Wayland Docs".into(), "https://wayland.app".into())
            .await
            .unwrap();
        let handoff_uri = timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(DaemonEvent::HandoffUpdated { uri, .. }) = rx_b.recv().await {
                    break uri;
                }
            }
        })
        .await
        .expect("timed out waiting for HandoffUpdated");
        assert_eq!(handoff_uri, "https://wayland.app");

        core_a.set_dnd(true).await.unwrap();
        let dnd_state = timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(DaemonEvent::DndChanged { enabled, .. }) = rx_b.recv().await {
                    break enabled;
                }
            }
        })
        .await
        .expect("timed out waiting for DndChanged");
        assert!(dnd_state);

        // 4. AirDrop File Transfer with SHA-256 verification
        let src_file = tmp_a.join("hello_weave.txt");
        let payload = b"Seamless GNOME + Android Continuity powered by Weave!";
        tokio::fs::write(&src_file, payload).await.unwrap();

        core_a.send_file(&peer_b_id, src_file).await.unwrap();
        let saved_path = timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(DaemonEvent::TransferCompleted {
                    saved_path,
                    direction,
                    ..
                }) = rx_b.recv().await
                {
                    if direction == "incoming" {
                        break saved_path;
                    }
                }
            }
        })
        .await
        .expect("timed out waiting for TransferCompleted");

        let received_bytes = tokio::fs::read(&saved_path).await.unwrap();
        assert_eq!(received_bytes, payload);

        // 5. Phase 2: Phone Notification (with SMS OTP auto-sync!) -> Linux
        core_a
            .broadcast_notification(
                "Messages".into(),
                "Bank Alert".into(),
                "Your verification code is 731905".into(),
                true,
            )
            .await;

        let (notif_app, notif_title) = timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(DaemonEvent::NotificationReceived {
                    app_name, title, ..
                }) = rx_b.recv().await
                {
                    break (app_name, title);
                }
            }
        })
        .await
        .expect("timed out waiting for NotificationReceived");
        assert_eq!(notif_app, "Messages");
        assert_eq!(notif_title, "Bank Alert");

        // 6. Phase 5: Rich Image Clipboard + Remote Files Listing across encrypted mesh
        let fake_png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
        core_a
            .push_clipboard_image_png(fake_png_b64.into())
            .await
            .unwrap();
        let recv_img = timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(DaemonEvent::ClipboardImageReceived { data_b64, .. }) = rx_b.recv().await {
                    break data_b64;
                }
            }
        })
        .await
        .expect("timed out waiting for ClipboardImageReceived");
        assert_eq!(recv_img, fake_png_b64);

        let _ = std::fs::remove_dir_all(&tmp_a);
        let _ = std::fs::remove_dir_all(&tmp_b);
    }
}
