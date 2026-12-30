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

    struct Node {
        core: Arc<WeaveCore>,
        addr: String,
        dir: std::path::PathBuf,
    }

    impl Drop for Node {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    async fn node(name: &str, passphrase: Option<&str>) -> Node {
        let dir = std::env::temp_dir().join(format!("weave-test-{}", uuid::Uuid::new_v4()));
        let cfg = ConfigStore::new(Some(dir.clone())).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let core = WeaveCore::new(cfg, DeviceIdentity::generate(name), addr.port());
        let mut settings = core.get_settings().await;
        settings.downloads_dir = dir.join("Downloads").to_string_lossy().to_string();
        settings.continuity_camera = false; // keep tests away from real /dev/video* devices
        settings.mesh_account_key = passphrase.map(str::to_string);
        core.update_settings(settings).await.unwrap();
        let srv = Arc::clone(&core);
        tokio::spawn(async move {
            while let Ok((sock, remote)) = listener.accept().await {
                let _ = srv.accept_incoming_tcp(sock, remote).await;
            }
        });
        Node { core, addr: addr.to_string(), dir }
    }

    async fn trusts(node: &Node, device_id: &str) -> bool {
        node.core.list_devices().await.iter().any(|d| d.device_id == device_id && d.trusted)
    }

    async fn wait_until_trusted(node: &Node, device_id: &str) {
        timeout(Duration::from_secs(60), async {
            while !trusts(node, device_id).await {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("device was never trusted");
    }

    async fn pair(a: &Node, b: &Node) {
        let mut events = b.core.events.subscribe();
        let b_id = a.core.connect_to_address(&b.addr).await.unwrap();
        a.core.request_pair(&b_id).await.unwrap();
        loop {
            if let Ok(DaemonEvent::PairingRequested { device_id, .. }) = events.recv().await {
                b.core.accept_pair(&device_id).await.unwrap();
                break;
            }
        }
        wait_until_trusted(a, &b_id).await;
    }

    async fn attacker_session(
        victim: &Node,
        id: &DeviceIdentity,
    ) -> (weave_protocol::EncryptedChannel, weave_protocol::DeviceInfo) {
        let info = crate::config::build_local_device_info(id, &Default::default());
        let sock = tokio::net::TcpStream::connect(&victim.addr).await.unwrap();
        let hs = weave_protocol::perform_client_handshake(sock, id, info.clone()).await.unwrap();
        (hs.channel, info)
    }

    #[tokio::test]
    async fn unsolicited_pair_accept_is_ignored() {
        let victim = node("Victim", None).await;
        let friend = node("Friend", None).await;
        pair(&victim, &friend).await;
        let friend_id = friend.core.identity.device_id.clone();

        let mallory = DeviceIdentity::generate("Mallory");
        let (mut ch, own) = attacker_session(&victim, &mallory).await;
        ch.send(&weave_protocol::WeaveMessage::PairAccept { device: own.clone() }).await.unwrap();
        // Also try to replace the pinned key of an already trusted device.
        let mut forged = own.clone();
        forged.device_id = friend_id.clone();
        ch.send(&weave_protocol::WeaveMessage::PairAccept { device: forged }).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;

        assert!(!trusts(&victim, &mallory.device_id).await);
        let pinned = victim.core.config.load_trusted_peers();
        assert_eq!(pinned.len(), 1);
        assert_eq!(pinned[&friend_id].public_key_b64, friend.core.identity.verifying_key_b64);
    }

    #[tokio::test]
    async fn accepting_a_prompt_never_trusts_an_identity_that_replaced_it() {
        let victim = node("Victim", None).await;
        let phone = DeviceIdentity::generate("Phone");
        let (mut ch, info) = attacker_session(&victim, &phone).await;
        ch.send(&weave_protocol::WeaveMessage::PairRequest { device: info }).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;

        let mut imposter = DeviceIdentity::generate("Phone");
        imposter.device_id = phone.device_id.clone();
        let _imposter_session = attacker_session(&victim, &imposter).await;
        tokio::time::sleep(Duration::from_millis(200)).await;

        assert!(victim.core.accept_pair(&phone.device_id).await.is_err());
        assert!(!trusts(&victim, &phone.device_id).await);
    }

    #[tokio::test]
    async fn mesh_passphrase_links_only_matching_devices() {
        let a = node("A", Some("correct horse battery")).await;
        let b = node("B", Some(" correct horse battery ")).await;
        let c = node("C", Some("something else")).await;
        let (a_id, b_id) = (a.core.identity.device_id.clone(), b.core.identity.device_id.clone());

        a.core.connect_to_address(&c.addr).await.unwrap();
        a.core.connect_to_address(&b.addr).await.unwrap();
        wait_until_trusted(&a, &b_id).await;
        wait_until_trusted(&b, &a_id).await;
        assert!(!trusts(&a, &c.core.identity.device_id).await);
        assert!(!trusts(&c, &a_id).await);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn simultaneous_transfers_keep_the_session_intact() {
        let a = node("A", None).await;
        let b = node("B", None).await;
        pair(&a, &b).await;
        let data: Vec<u8> = (0..12 * 1024 * 1024u32).map(|i| (i * 31 >> 3) as u8).collect();
        let (fa, fb) = (a.dir.join("from_a.bin"), b.dir.join("from_b.bin"));
        std::fs::write(&fa, &data).unwrap();
        std::fs::write(&fb, &data).unwrap();
        let (mut ea, mut eb) = (a.core.events.subscribe(), b.core.events.subscribe());
        a.core.send_file(&b.core.identity.device_id, fa).await.unwrap();
        b.core.send_file(&a.core.identity.device_id, fb).await.unwrap();
        for ev in [&mut ea, &mut eb] {
            let saved = timeout(Duration::from_secs(90), async {
                loop {
                    if let Ok(DaemonEvent::TransferCompleted { saved_path, direction, .. }) =
                        ev.recv().await
                    {
                        if direction == "incoming" {
                            break saved_path;
                        }
                    }
                }
            })
            .await
            .expect("transfer did not finish");
            assert!(std::fs::read(saved).unwrap() == data);
        }
    }

    /// Delivers a frame in two pieces while the receiver is busy sending. Reading must resume
    /// where it stopped, or the encrypted stream is corrupted and the session dies.
    #[tokio::test]
    async fn frames_split_by_the_network_survive_concurrent_sends() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let a = node("A", None).await;
        let mut b = node("B", None).await;
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let real = std::mem::replace(&mut b.addr, proxy.local_addr().unwrap().to_string());
        tokio::spawn(async move {
            let (client, _) = proxy.accept().await.unwrap();
            let server = tokio::net::TcpStream::connect(real).await.unwrap();
            server.set_nodelay(true).unwrap();
            let (mut cr, mut cw) = client.into_split();
            let (mut sr, mut sw) = server.into_split();
            tokio::spawn(async move { tokio::io::copy(&mut sr, &mut cw).await });
            let mut buf = vec![0u8; 64 * 1024];
            while let Ok(n @ 1..) = cr.read(&mut buf).await {
                let cut = n.min(2);
                sw.write_all(&buf[..cut]).await.unwrap();
                tokio::time::sleep(Duration::from_millis(20)).await;
                sw.write_all(&buf[cut..n]).await.unwrap();
            }
        });
        pair(&a, &b).await;

        let mut events = b.core.events.subscribe();
        let sender = Arc::clone(&b.core);
        let noise = tokio::spawn(async move {
            for i in 0..100 {
                let _ = sender.publish_handoff("x".into(), format!("n{i}"), "https://x".into()).await;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        for i in 0..10 {
            a.core.push_clipboard(format!("clip {i}")).await.unwrap();
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(DaemonEvent::ClipboardReceived { text, .. }) = events.recv().await {
                    if text == "clip 9" {
                        break;
                    }
                }
            }
        })
        .await
        .expect("session was lost before the last message");
        noise.await.unwrap();
    }

    #[tokio::test]
    async fn file_server_answers_only_holders_of_the_token() {
        use weave_protocol::SecureStream;
        let srv = crate::file_server::LinuxFileServer::start().await.unwrap();
        for (token, allowed) in [(srv.token.as_str(), true), ("wrong", false)] {
            let sock = tokio::net::TcpStream::connect(("127.0.0.1", srv.port)).await.unwrap();
            let mut s = SecureStream::connect(sock, token).await.unwrap();
            s.write_all(b"GET /nope HTTP/1.1\r\n\r\n").await.unwrap();
            let reply = s.read_chunk().await;
            if allowed {
                assert!(reply.unwrap().unwrap().starts_with(b"HTTP/1.1 404"));
            } else {
                assert!(reply.is_err());
            }
        }
    }
}
