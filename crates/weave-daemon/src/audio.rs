use std::sync::Arc;
use tokio::process::Command;
use tokio::sync::Mutex;
use tracing::{debug, info};
use zbus::Connection;

/// Coordinates Linux desktop audio during incoming/active phone calls:
/// - Automatically pauses active MPRIS2 media players when a call rings/answers
/// - Resumes those exact players when the call ends or hands back to the phone
/// - Queries PipeWire (`wpctl`) default sink/source so GNOME call UI knows active headset
pub struct CallAudioCoordinator {
    paused_players: Mutex<Vec<String>>,
}

impl CallAudioCoordinator {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            paused_players: Mutex::new(Vec::new()),
        })
    }

    /// Pause any currently playing MPRIS2 media players (Spotify, Firefox, Rhythmbox, etc.)
    pub async fn on_call_started(&self) {
        let Ok(conn) = Connection::session().await else {
            return;
        };
        let Ok(dbus_proxy) = zbus::fdo::DBusProxy::new(&conn).await else {
            return;
        };
        let Ok(names) = dbus_proxy.list_names().await else {
            return;
        };

        let mut paused = Vec::new();
        for name in names {
            let bus_name = name.as_str();
            if !bus_name.starts_with("org.mpris.MediaPlayer2.") {
                continue;
            }
            let Ok(proxy) = zbus::Proxy::new(
                &conn,
                bus_name,
                "/org/mpris/MediaPlayer2",
                "org.mpris.MediaPlayer2.Player",
            )
            .await
            else {
                continue;
            };
            if let Ok(status) = proxy.get_property::<String>("PlaybackStatus").await {
                if status == "Playing" {
                    if proxy.call_method("Pause", &()).await.is_ok() {
                        debug!("paused MPRIS player {bus_name} for incoming phone call");
                        paused.push(bus_name.to_string());
                    }
                }
            }
        }

        if !paused.is_empty() {
            info!("paused {} desktop media player(s) for call", paused.len());
            *self.paused_players.lock().await = paused;
        }
    }

    /// Resume media players that Weave paused for the call.
    pub async fn on_call_ended(&self) {
        let players = {
            let mut guard = self.paused_players.lock().await;
            std::mem::take(&mut *guard)
        };
        if players.is_empty() {
            return;
        }
        let Ok(conn) = Connection::session().await else {
            return;
        };
        for bus_name in players {
            if let Ok(proxy) = zbus::Proxy::new(
                &conn,
                bus_name.as_str(),
                "/org/mpris/MediaPlayer2",
                "org.mpris.MediaPlayer2.Player",
            )
            .await
            {
                let _ = proxy.call_method("Play", &()).await;
                debug!("resumed MPRIS player {bus_name} after call ended");
            }
        }
    }

    /// Mute or unmute default PipeWire microphone source via `wpctl`.
    pub async fn set_mic_muted(&self, muted: bool) {
        let arg = if muted { "1" } else { "0" };
        let _ = Command::new("wpctl")
            .args(["set-mute", "@DEFAULT_AUDIO_SOURCE@", arg])
            .output()
            .await;
    }

    /// Read friendly name of default PipeWire audio output device (e.g. headset).
    pub async fn default_audio_device_name() -> String {
        let Ok(out) = Command::new("wpctl")
            .args(["inspect", "@DEFAULT_AUDIO_SINK@"])
            .output()
            .await
        else {
            return "PipeWire Audio".to_string();
        };
        let stdout = String::from_utf8_lossy(&out.stdout);
        for line in stdout.lines() {
            if let Some(rest) = line.split("node.description = ").nth(1) {
                return rest.trim().trim_matches('"').to_string();
            }
        }
        "PipeWire Audio".to_string()
    }
}
