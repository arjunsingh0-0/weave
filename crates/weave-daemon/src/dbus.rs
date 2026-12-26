use anyhow::Result;
use std::path::PathBuf;
use std::sync::Arc;
use tracing::{info, warn};
use zbus::object_server::SignalEmitter;
use zbus::{Connection, interface};

use crate::config::WeaveSettings;
use crate::state::{DaemonEvent, WeaveCore};

pub const DBUS_BUS_NAME: &str = "org.weave.Daemon1";
pub const DBUS_OBJECT_PATH: &str = "/org/weave/Daemon1";

pub struct WeaveDbusService {
    core: Arc<WeaveCore>,
}

#[interface(name = "org.weave.Daemon1")]
impl WeaveDbusService {
    async fn get_local_device(&self) -> String {
        let info = self.core.local_device_info().await;
        serde_json::to_string(&info).unwrap_or_else(|_| "{}".into())
    }

    async fn list_devices(&self) -> String {
        let list = self.core.list_devices().await;
        serde_json::to_string(&list).unwrap_or_else(|_| "[]".into())
    }

    async fn get_settings(&self) -> String {
        let s = self.core.get_settings().await;
        serde_json::to_string(&s).unwrap_or_else(|_| "{}".into())
    }

    async fn update_settings(&self, settings_json: &str) -> zbus::fdo::Result<bool> {
        let parsed: WeaveSettings = serde_json::from_str(settings_json)
            .map_err(|e| zbus::fdo::Error::InvalidArgs(e.to_string()))?;
        self.core
            .update_settings(parsed)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn connect_peer(&self, address: &str) -> zbus::fdo::Result<String> {
        self.core
            .connect_to_address(address)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))
    }

    async fn request_pair(&self, device_id: &str) -> zbus::fdo::Result<String> {
        self.core
            .request_pair(device_id)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))
    }

    async fn accept_pair(&self, device_id: &str) -> zbus::fdo::Result<bool> {
        self.core
            .accept_pair(device_id)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn reject_pair(&self, device_id: &str) -> zbus::fdo::Result<bool> {
        self.core
            .reject_pair(device_id)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn unpair(&self, device_id: &str) -> zbus::fdo::Result<bool> {
        self.core
            .unpair(device_id)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn push_clipboard(&self, text: &str) -> zbus::fdo::Result<bool> {
        self.core
            .push_clipboard(text.to_string())
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn send_file(&self, device_id: &str, file_path: &str) -> zbus::fdo::Result<String> {
        self.core
            .send_file(device_id, PathBuf::from(file_path))
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))
    }

    async fn accept_transfer(&self, transfer_id: &str) -> zbus::fdo::Result<bool> {
        self.core
            .accept_transfer(transfer_id)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn reject_transfer(&self, transfer_id: &str) -> zbus::fdo::Result<bool> {
        self.core
            .reject_transfer(transfer_id)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn publish_handoff(
        &self,
        app_id: &str,
        title: &str,
        uri: &str,
    ) -> zbus::fdo::Result<bool> {
        self.core
            .publish_handoff(app_id.into(), title.into(), uri.into())
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn set_dnd(&self, enabled: bool) -> zbus::fdo::Result<bool> {
        self.core
            .set_dnd(enabled)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn ring_device(&self, device_id: &str) -> zbus::fdo::Result<bool> {
        self.core
            .ring_device(device_id)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn reply_notification(
        &self,
        device_id: &str,
        notification_id: &str,
        reply_text: &str,
    ) -> zbus::fdo::Result<bool> {
        self.core
            .reply_notification(device_id, notification_id.into(), reply_text.into())
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn dismiss_notification(
        &self,
        device_id: &str,
        notification_id: &str,
    ) -> zbus::fdo::Result<bool> {
        self.core
            .dismiss_notification(device_id, notification_id.into())
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn send_call_action(
        &self,
        device_id: &str,
        call_id: &str,
        action: &str,
        sms_text: &str,
    ) -> zbus::fdo::Result<bool> {
        let sms = if sms_text.is_empty() {
            None
        } else {
            Some(sms_text.to_string())
        };
        self.core
            .send_call_action(device_id, call_id.into(), action.into(), sms)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn trigger_demo_notification(
        &self,
        app_name: &str,
        title: &str,
        body: &str,
    ) -> zbus::fdo::Result<bool> {
        self.core
            .trigger_local_demo_notification(app_name.into(), title.into(), body.into())
            .await;
        Ok(true)
    }

    async fn trigger_demo_call(
        &self,
        caller_name: &str,
        caller_number: &str,
    ) -> zbus::fdo::Result<bool> {
        self.core
            .trigger_local_demo_call(caller_name.into(), caller_number.into())
            .await;
        Ok(true)
    }

    async fn push_clipboard_image(&self, png_b64: &str) -> zbus::fdo::Result<bool> {
        self.core
            .push_clipboard_image_png(png_b64.to_string())
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn control_camera(
        &self,
        device_id: &str,
        action: &str,
        lens: &str,
        torch: bool,
        include_mic: bool,
    ) -> zbus::fdo::Result<bool> {
        let lens_opt = if lens.is_empty() {
            None
        } else {
            Some(lens.to_string())
        };
        self.core
            .control_camera(device_id, action.into(), lens_opt, Some(torch), include_mic)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn request_hotspot(&self, device_id: &str, enable: bool) -> zbus::fdo::Result<bool> {
        self.core
            .request_hotspot(device_id, enable)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn proximity_check(&self, device_id: &str, lock_now: bool) -> zbus::fdo::Result<bool> {
        self.core
            .check_proximity_or_lock(device_id, lock_now)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn list_remote_files(&self, device_id: &str, path: &str) -> zbus::fdo::Result<String> {
        let entries = self
            .core
            .list_remote_files(device_id, path.into())
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        serde_json::to_string(&entries).map_err(|e| zbus::fdo::Error::Failed(e.to_string()))
    }

    async fn pull_remote_file(&self, device_id: &str, remote_path: &str) -> zbus::fdo::Result<bool> {
        self.core
            .pull_remote_file(device_id, remote_path.into())
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn start_audio_relay(&self, device_id: &str, direction: &str) -> zbus::fdo::Result<bool> {
        self.core
            .start_audio_relay(device_id, direction)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn start_audio_relay_mode(
        &self,
        device_id: &str,
        direction: &str,
        mode: &str,
    ) -> zbus::fdo::Result<bool> {
        self.core
            .start_audio_relay_with_mode(device_id, direction, mode)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn set_audio_relay_volume(&self, percent: u8) -> zbus::fdo::Result<u8> {
        self.core
            .set_audio_relay_volume(percent)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))
    }

    async fn stop_audio_relay(&self) -> zbus::fdo::Result<bool> {
        self.core.stop_audio_relay().await;
        Ok(true)
    }

    async fn get_audio_relay_status(&self) -> String {
        self.core.audio_relay_status_json().await
    }

    async fn stop_camera(&self) -> zbus::fdo::Result<bool> {
        self.core.stop_all_camera().await;
        Ok(true)
    }

    async fn get_camera_status(&self) -> String {
        self.core.camera_status_json().await
    }

    async fn start_deskflow(&self, device_id: &str, edge: &str) -> zbus::fdo::Result<String> {
        self.core
            .start_deskflow_server(device_id, edge)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))
    }

    async fn stop_deskflow(&self) -> zbus::fdo::Result<bool> {
        self.core.stop_deskflow().await;
        Ok(true)
    }

    async fn get_deskflow_status(&self) -> String {
        self.core.deskflow_status_json().await
    }

    async fn get_status_snapshot(&self) -> String {
        self.core.status_snapshot_json().await
    }

    async fn start_universal_control(&self, device_id: &str) -> zbus::fdo::Result<bool> {
        self.core
            .start_universal_control(device_id)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn stop_universal_control(&self, device_id: &str) -> zbus::fdo::Result<bool> {
        self.core
            .stop_universal_control(device_id)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn send_input_event(
        &self,
        device_id: &str,
        kind: &str,
        dx: f64,
        dy: f64,
        code: u32,
        state: u32,
    ) -> zbus::fdo::Result<bool> {
        self.core
            .send_input_event(device_id, kind.into(), dx, dy, code, state)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(true)
    }

    async fn check_for_updates(&self, repo_override: &str) -> zbus::fdo::Result<String> {
        self.core
            .check_for_updates(repo_override)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))
    }

    async fn apply_update(&self, repo_override: &str) -> zbus::fdo::Result<String> {
        self.core
            .apply_update(repo_override)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))
    }

    #[zbus(signal)]
    async fn devices_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn pairing_requested(
        emitter: &SignalEmitter<'_>,
        device_id: &str,
        device_name: &str,
        sas_code: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn clipboard_received(
        emitter: &SignalEmitter<'_>,
        from_device_id: &str,
        from_device_name: &str,
        text: &str,
        otp_code: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn file_offer_received(
        emitter: &SignalEmitter<'_>,
        transfer_id: &str,
        from_device_id: &str,
        from_device_name: &str,
        file_name: &str,
        size_bytes: u64,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn transfer_progress(
        emitter: &SignalEmitter<'_>,
        transfer_id: &str,
        file_name: &str,
        percent: u8,
        direction: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn transfer_completed(
        emitter: &SignalEmitter<'_>,
        transfer_id: &str,
        file_name: &str,
        saved_path: &str,
        direction: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn handoff_updated(
        emitter: &SignalEmitter<'_>,
        from_device_id: &str,
        from_device_name: &str,
        app_id: &str,
        title: &str,
        uri: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn dnd_changed(
        emitter: &SignalEmitter<'_>,
        from_device_name: &str,
        enabled: bool,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn ring_received(
        emitter: &SignalEmitter<'_>,
        from_device_name: &str,
        reason: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn notification_received(
        emitter: &SignalEmitter<'_>,
        from_device_id: &str,
        from_device_name: &str,
        notification_id: &str,
        app_name: &str,
        title: &str,
        body: &str,
        can_reply: bool,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn notification_dismissed(
        emitter: &SignalEmitter<'_>,
        notification_id: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn call_state_changed(
        emitter: &SignalEmitter<'_>,
        from_device_id: &str,
        from_device_name: &str,
        call_id: &str,
        caller_name: &str,
        caller_number: &str,
        state: &str,
        audio_device: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn clipboard_image_received(
        emitter: &SignalEmitter<'_>,
        from_device_id: &str,
        from_device_name: &str,
        mime_type: &str,
        data_b64: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn camera_status_changed(
        emitter: &SignalEmitter<'_>,
        from_device_id: &str,
        from_device_name: &str,
        active: bool,
        lens: &str,
        torch: bool,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn hotspot_status_changed(
        emitter: &SignalEmitter<'_>,
        from_device_id: &str,
        from_device_name: &str,
        active: bool,
        ssid: &str,
        network_type: &str,
        signal_bars: u8,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn proximity_changed(
        emitter: &SignalEmitter<'_>,
        device_id: &str,
        device_name: &str,
        nearby: bool,
        rssi_dbm: i16,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn audio_relay_changed(
        emitter: &SignalEmitter<'_>,
        active: bool,
        peer_name: &str,
        direction: &str,
    ) -> zbus::Result<()>;
}

pub async fn start_dbus_service(core: Arc<WeaveCore>) -> Result<Connection> {
    let conn = zbus::connection::Builder::session()?
        .name(DBUS_BUS_NAME)?
        .serve_at(DBUS_OBJECT_PATH, WeaveDbusService { core: Arc::clone(&core) })?
        .build()
        .await?;

    info!("D-Bus service active on {DBUS_BUS_NAME} ({DBUS_OBJECT_PATH})");

    let iface_ref = conn
        .object_server()
        .interface::<_, WeaveDbusService>(DBUS_OBJECT_PATH)
        .await?;
    let mut rx = core.events.subscribe();

    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(evt) => {
                    let emitter = iface_ref.signal_emitter();
                    let res = match evt {
                        DaemonEvent::DevicesChanged => {
                            WeaveDbusService::devices_changed(emitter).await
                        }
                        DaemonEvent::PairingRequested {
                            device_id,
                            device_name,
                            sas_code,
                        } => {
                            WeaveDbusService::pairing_requested(
                                emitter,
                                &device_id,
                                &device_name,
                                &sas_code,
                            )
                            .await
                        }
                        DaemonEvent::ClipboardReceived {
                            from_device_id,
                            from_device_name,
                            text,
                            otp_code,
                        } => {
                            WeaveDbusService::clipboard_received(
                                emitter,
                                &from_device_id,
                                &from_device_name,
                                &text,
                                &otp_code,
                            )
                            .await
                        }
                        DaemonEvent::FileOfferReceived {
                            transfer_id,
                            from_device_id,
                            from_device_name,
                            file_name,
                            size_bytes,
                        } => {
                            WeaveDbusService::file_offer_received(
                                emitter,
                                &transfer_id,
                                &from_device_id,
                                &from_device_name,
                                &file_name,
                                size_bytes,
                            )
                            .await
                        }
                        DaemonEvent::TransferProgress {
                            transfer_id,
                            file_name,
                            percent,
                            direction,
                        } => {
                            WeaveDbusService::transfer_progress(
                                emitter,
                                &transfer_id,
                                &file_name,
                                percent,
                                &direction,
                            )
                            .await
                        }
                        DaemonEvent::TransferCompleted {
                            transfer_id,
                            file_name,
                            saved_path,
                            direction,
                        } => {
                            WeaveDbusService::transfer_completed(
                                emitter,
                                &transfer_id,
                                &file_name,
                                &saved_path,
                                &direction,
                            )
                            .await
                        }
                        DaemonEvent::HandoffUpdated {
                            from_device_id,
                            from_device_name,
                            app_id,
                            title,
                            uri,
                        } => {
                            WeaveDbusService::handoff_updated(
                                emitter,
                                &from_device_id,
                                &from_device_name,
                                &app_id,
                                &title,
                                &uri,
                            )
                            .await
                        }
                        DaemonEvent::DndChanged {
                            from_device_name,
                            enabled,
                        } => {
                            WeaveDbusService::dnd_changed(emitter, &from_device_name, enabled).await
                        }
                        DaemonEvent::RingReceived {
                            from_device_name,
                            reason,
                        } => {
                            WeaveDbusService::ring_received(emitter, &from_device_name, &reason)
                                .await
                        }
                        DaemonEvent::NotificationReceived {
                            from_device_id,
                            from_device_name,
                            notification_id,
                            app_name,
                            title,
                            body,
                            can_reply,
                        } => {
                            WeaveDbusService::notification_received(
                                emitter,
                                &from_device_id,
                                &from_device_name,
                                &notification_id,
                                &app_name,
                                &title,
                                &body,
                                can_reply,
                            )
                            .await
                        }
                        DaemonEvent::NotificationDismissed { notification_id } => {
                            WeaveDbusService::notification_dismissed(emitter, &notification_id)
                                .await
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
                            WeaveDbusService::call_state_changed(
                                emitter,
                                &from_device_id,
                                &from_device_name,
                                &call_id,
                                &caller_name,
                                &caller_number,
                                &state,
                                &audio_device,
                            )
                            .await
                        }
                        DaemonEvent::ClipboardImageReceived {
                            from_device_id,
                            from_device_name,
                            mime_type,
                            data_b64,
                        } => {
                            WeaveDbusService::clipboard_image_received(
                                emitter,
                                &from_device_id,
                                &from_device_name,
                                &mime_type,
                                &data_b64,
                            )
                            .await
                        }
                        DaemonEvent::CameraStatusChanged {
                            from_device_id,
                            from_device_name,
                            active,
                            lens,
                            torch,
                        } => {
                            WeaveDbusService::camera_status_changed(
                                emitter,
                                &from_device_id,
                                &from_device_name,
                                active,
                                &lens,
                                torch,
                            )
                            .await
                        }
                        DaemonEvent::HotspotStatusChanged {
                            from_device_id,
                            from_device_name,
                            active,
                            ssid,
                            network_type,
                            signal_bars,
                        } => {
                            WeaveDbusService::hotspot_status_changed(
                                emitter,
                                &from_device_id,
                                &from_device_name,
                                active,
                                &ssid,
                                &network_type,
                                signal_bars,
                            )
                            .await
                        }
                        DaemonEvent::ProximityChanged {
                            device_id,
                            device_name,
                            nearby,
                            rssi_dbm,
                        } => {
                            WeaveDbusService::proximity_changed(
                                emitter,
                                &device_id,
                                &device_name,
                                nearby,
                                rssi_dbm,
                            )
                            .await
                        }
                        DaemonEvent::AudioRelayChanged {
                            active,
                            peer_name,
                            direction,
                        } => {
                            WeaveDbusService::audio_relay_changed(
                                emitter,
                                active,
                                &peer_name,
                                &direction,
                            )
                            .await
                        }
                        DaemonEvent::RemoteFilesListed { .. } => Ok(()),
                    };
                    if let Err(e) = res {
                        warn!("failed to emit D-Bus signal: {e}");
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    warn!("D-Bus signal bridge lagged by {n} events");
                }
                Err(_) => break,
            }
        }
    });

    Ok(conn)
}
