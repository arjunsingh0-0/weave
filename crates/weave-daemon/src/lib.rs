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
pub mod proc;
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

    /// Two paired cores connected over loopback; returns (a, b, b's id, temp dirs).
    async fn paired() -> (Arc<WeaveCore>, Arc<WeaveCore>, String, [std::path::PathBuf; 2]) {
        let dirs = ["a", "b"].map(|n| {
            std::env::temp_dir().join(format!("weave-test-{n}-{}", uuid::Uuid::new_v4()))
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mk = |d: &std::path::PathBuf, name: &str, port| {
            WeaveCore::new(ConfigStore::new(Some(d.clone())).unwrap(), DeviceIdentity::generate(name), port)
        };
        let a = mk(&dirs[0], "Laptop", 0);
        let b = mk(&dirs[1], "Desktop", addr.port());
        let mut sb = b.get_settings().await;
        sb.downloads_dir = dirs[1].join("dl").to_string_lossy().to_string();
        sb.airdrop_auto_accept = true;
        b.update_settings(sb).await.unwrap();
        let srv = Arc::clone(&b);
        tokio::spawn(async move {
            while let Ok((sock, remote)) = listener.accept().await {
                let _ = srv.accept_incoming_tcp(sock, remote).await;
            }
        });
        let mut rx = b.events.subscribe();
        let bid = a.connect_to_address(&addr.to_string()).await.unwrap();
        a.request_pair(&bid).await.unwrap();
        let req = timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(DaemonEvent::PairingRequested { device_id, .. }) = rx.recv().await {
                    break device_id;
                }
            }
        })
        .await
        .unwrap();
        b.accept_pair(&req).await.unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        (a, b, bid, dirs)
    }

    async fn expect_clip(rx: &mut tokio::sync::broadcast::Receiver<DaemonEvent>, want: &str) {
        timeout(Duration::from_secs(5), async {
            loop {
                match rx.recv().await {
                    Ok(DaemonEvent::ClipboardReceived { text, .. }) if text == want => break,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => panic!("closed"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("clipboard '{want}' never arrived"));
    }

    #[tokio::test]
    async fn incoming_peer_is_saved_with_its_listening_port() {
        let (a, b, _, dirs) = paired().await;
        let dev = b.list_devices().await.remove(0);
        assert_eq!(dev.device_id, a.identity.device_id);
        assert_eq!(dev.address.as_deref(), Some("127.0.0.1:42421"));
        for d in dirs {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[tokio::test]
    async fn simultaneous_reconnects_keep_both_directions_working() {
        let (a, b, _, dirs) = paired().await;
        let addr = a.list_devices().await[0].address.clone().unwrap();
        let (r1, r2) = tokio::join!(a.connect_to_address(&addr), a.connect_to_address(&addr));
        r1.unwrap();
        r2.unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
        let (mut ra, mut rb) = (a.events.subscribe(), b.events.subscribe());
        a.push_clipboard("from a".into()).await.unwrap();
        expect_clip(&mut rb, "from a").await;
        b.push_clipboard("from b".into()).await.unwrap();
        expect_clip(&mut ra, "from b").await;
        for d in dirs {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    /// Large transfers both ways at once, with input and clipboard on top: must neither corrupt the
    /// stream, deadlock, nor delay the interactive messages behind the files.
    #[tokio::test(flavor = "multi_thread")]
    async fn heavy_two_way_traffic_stays_intact_and_responsive() {
        let (a, b, bid, dirs) = paired().await;
        let aid = a.identity.device_id.clone();
        let mut sa = a.get_settings().await;
        sa.downloads_dir = dirs[0].join("dl").to_string_lossy().to_string();
        sa.airdrop_auto_accept = true;
        a.update_settings(sa).await.unwrap();

        let blob: Vec<u8> = (0..24 * 1024 * 1024u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
        let (fa, fb) = (dirs[0].join("a.bin"), dirs[1].join("b.bin"));
        std::fs::write(&fa, &blob).unwrap();
        std::fs::write(&fb, &blob).unwrap();
        let (mut ra, mut rb, mut clip_rb) = (a.events.subscribe(), b.events.subscribe(), b.events.subscribe());
        a.send_file(&bid, fa).await.unwrap();
        b.send_file(&aid, fb).await.unwrap();

        for i in 0..2000u32 {
            a.send_input_event(&bid, "motion".into(), 1.0, 1.0, 0, 0).await.unwrap();
            if i % 20 == 0 {
                tokio::task::yield_now().await;
            }
        }
        a.push_clipboard("during transfer".into()).await.unwrap();
        expect_clip(&mut clip_rb, "during transfer").await;

        for rx in [&mut ra, &mut rb] {
            let saved = timeout(Duration::from_secs(60), async {
                loop {
                    match rx.recv().await {
                        Ok(DaemonEvent::TransferCompleted { saved_path, direction, .. }) if direction == "incoming" => break saved_path,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => panic!("closed"),
                        _ => {}
                    }
                }
            })
            .await
            .expect("transfer stalled");
            assert!(std::fs::read(saved).unwrap() == blob, "file corrupted");
        }
        for d in dirs {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}
