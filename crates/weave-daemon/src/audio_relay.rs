use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::net::SocketAddr;
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UdpSocket;
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tracing::{info, warn};

pub const AUDIO_RELAY_UDP_PORT: u16 = 42423;
pub const AUDIO_MAGIC: &[u8; 4] = b"WVAU";
/// 7ms of 48kHz stereo s16le PCM = 1344 bytes (+ 12B header = 1356B < 1472B MTU -> zero IP fragmentation!)
pub const PCM_PACKET_BYTES: usize = 1344;
const VIRTUAL_SINK_NAME: &str = "weave_audio_relay";

pub fn token_tag4(token: &str) -> [u8; 4] {
    let digest = Sha256::digest(token.as_bytes());
    [digest[0], digest[1], digest[2], digest[3]]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioOutputMode {
    /// Creates native PipeWire output device "Weave: <Peer>", switches default output to it,
    /// moves active streams -> laptop speakers go silent, audio plays ONLY on peer, and laptop volume keys control it!
    Exclusive,
    /// Keeps laptop speakers playing AND streams simultaneously to peer (multi-room / mirror).
    Both,
    /// Creates "Weave: <Peer>" virtual output device WITHOUT changing system default,
    /// so user can route specific apps in KDE Plasma Audio Volume / GNOME Sound.
    VirtualOnly,
}

impl AudioOutputMode {
    pub fn parse(raw: &str) -> Self {
        match raw.to_ascii_lowercase().as_str() {
            "both" | "simultaneous" | "mirror" => Self::Both,
            "virtual_only" | "app_only" | "per_app" | "manual" => Self::VirtualOnly,
            _ => Self::Exclusive,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Exclusive => "exclusive",
            Self::Both => "both",
            Self::VirtualOnly => "virtual_only",
        }
    }
}

struct ActiveSender {
    child: Child,
    task: JoinHandle<()>,
    mode: AudioOutputMode,
    null_sink_module_id: Option<String>,
    previous_default_sink: Option<String>,
    volume_percent: u8,
}

struct ActiveReceiver {
    child: Child,
    task: JoinHandle<()>,
}

/// Real-time AudioRelay-style audio streamer & receiver using `parec` / `pacat` (PipeWire-Pulse)
/// over authenticated low-latency UDP (7ms PCM frames @ 48kHz stereo).
///
/// Using `parec -d weave_audio_relay.monitor` wakes the virtual sink immediately (never `SUSPENDED`!),
/// captures post-volume PCM so laptop volume keys & Plasma/GNOME volume sliders scale the remote
/// device's volume in real time, and works identically on both KDE Plasma 6 and Ubuntu GNOME.
pub struct AudioRelayEngine {
    sender: Mutex<Option<ActiveSender>>,
    receiver: Mutex<Option<ActiveReceiver>>,
}

impl AudioRelayEngine {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            sender: Mutex::new(None),
            receiver: Mutex::new(None),
        })
    }

    /// Capture live desktop PipeWire audio and stream to `target_ip:udp_port`.
    pub async fn start_sending(
        &self,
        target_ip: &str,
        udp_port: u16,
        token: &str,
        peer_name: &str,
        mode_str: &str,
    ) -> Result<AudioOutputMode> {
        self.stop_sending().await;

        let mode = AudioOutputMode::parse(mode_str);
        let target: SocketAddr = format!("{target_ip}:{udp_port}")
            .parse()
            .context("invalid audio relay target address")?;
        let udp = UdpSocket::bind("0.0.0.0:0").await?;
        udp.connect(target).await?;

        let previous_default_sink = get_default_sink().await;
        let mut null_sink_module_id: Option<String> = None;

        if matches!(mode, AudioOutputMode::Exclusive | AudioOutputMode::VirtualOnly) {
            unload_existing_weave_sinks().await;

            let clean_desc: String = peer_name
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == ' ' || c == '-' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            let desc = format!("Weave: {}", clean_desc.trim());
            let sink_props = format!(
                "device.description=\"{desc}\" node.description=\"{desc}\" device.icon_name=audio-headphones"
            );

            if let Ok(out) = pactl(&[
                    "load-module",
                    "module-null-sink",
                    &format!("sink_name={VIRTUAL_SINK_NAME}"),
                    &format!("sink_properties={sink_props}"),
                    "rate=48000",
                    "channels=2",
                ]).await
            {
                if out.status.success() {
                    let mod_id = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if !mod_id.is_empty() {
                        null_sink_module_id = Some(mod_id);
                        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                        let _ = pactl(&["set-sink-mute", VIRTUAL_SINK_NAME, "0"]).await;
                        let _ = pactl(&["set-sink-volume", VIRTUAL_SINK_NAME, "100%"]).await;

                        if mode == AudioOutputMode::Exclusive {
                            if let (Some(p), Some(prev)) = (saved_sink_path(), &previous_default_sink) {
                                let _ = std::fs::write(p, prev);
                            }
                            let _ = pactl(&["set-default-sink", VIRTUAL_SINK_NAME]).await;
                            move_all_sink_inputs_to(VIRTUAL_SINK_NAME).await;
                        }
                    }
                }
            }
        }

        // Determine exact monitor source to capture via `parec` (direct PipeWire-Pulse monitor!)
        let monitor_source = if null_sink_module_id.is_some() {
            format!("{VIRTUAL_SINK_NAME}.monitor")
        } else if let Some(ref def_sink) = previous_default_sink {
            format!("{def_sink}.monitor")
        } else {
            "@DEFAULT_MONITOR@".to_string()
        };

        // Prefer `parec` (binds directly to `*.monitor` and wakes null-sink immediately);
        // fall back to `pw-record` only if `parec` is unavailable.
        let mut child = match Command::new("parec")
            .args([
                "--raw",
                "--rate=48000",
                "--channels=2",
                "--format=s16le",
                "--latency-msec=20",
                "-d",
                &monitor_source,
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
        {
            Ok(c) => c,
            Err(_) => Command::new("pw-record")
                .args([
                    "--raw",
                    "--rate=48000",
                    "--channels=2",
                    "--format=s16",
                    "--latency=25ms",
                    "-P",
                    "stream.capture.sink=true",
                    "-",
                ])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .context("failed to spawn parec/pw-record for Audio Relay")?,
        };

        let mut stdout = child
            .stdout
            .take()
            .context("failed to open stdout from parec/pw-record")?;

        let tag = token_tag4(token);
        let target_label = target.to_string();
        let task = tokio::spawn(async move {
            let mut pcm = [0u8; PCM_PACKET_BYTES];
            let mut packet = [0u8; 12 + PCM_PACKET_BYTES];
            packet[0..4].copy_from_slice(AUDIO_MAGIC);
            packet[4..8].copy_from_slice(&tag);
            let mut seq: u32 = 0;

            loop {
                match stdout.read_exact(&mut pcm).await {
                    Ok(_) => {
                        packet[8..12].copy_from_slice(&seq.to_be_bytes());
                        packet[12..].copy_from_slice(&pcm);
                        if seq == 0 {
                            info!("Audio Relay sender streaming live PCM frames → {target_label}");
                        }
                        seq = seq.wrapping_add(1);
                        let _ = udp.send(&packet).await;
                    }
                    Err(e) => {
                        warn!("Audio Relay sender stream ended: {e}");
                        break;
                    }
                }
            }
        });

        let effective_mode = if null_sink_module_id.is_some() {
            mode
        } else {
            AudioOutputMode::Both
        };

        *self.sender.lock().await = Some(ActiveSender {
            child,
            task,
            mode: effective_mode,
            null_sink_module_id,
            previous_default_sink,
            volume_percent: 100,
        });
        info!(
            "Audio Relay sending '{monitor_source}' → {target} (mode={}, 48kHz stereo 7ms UDP)",
            effective_mode.as_str()
        );
        Ok(effective_mode)
    }

    /// Adjust the live Audio Relay output volume (0..=150%) on the virtual sink (or default sink).
    pub async fn set_volume_percent(&self, percent: u8) -> Result<u8> {
        let clamped = percent.min(150);
        let mut guard = self.sender.lock().await;
        if let Some(s) = guard.as_mut() {
            s.volume_percent = clamped;
            let sink = if s.null_sink_module_id.is_some() {
                VIRTUAL_SINK_NAME
            } else {
                "@DEFAULT_SINK@"
            };
            let _ = pactl(&["set-sink-mute", sink, if clamped == 0 { "1" } else { "0" }]).await;
            let _ = pactl(&["set-sink-volume", sink, &format!("{clamped}%")]).await;
        }
        Ok(clamped)
    }

    pub async fn current_mode_and_volume(&self) -> (String, u8) {
        let guard = self.sender.lock().await;
        if let Some(s) = guard.as_ref() {
            let live_vol = if s.null_sink_module_id.is_some() {
                get_sink_volume_percent(VIRTUAL_SINK_NAME)
                    .await
                    .unwrap_or(s.volume_percent)
            } else {
                s.volume_percent
            };
            (s.mode.as_str().to_string(), live_vol)
        } else {
            ("exclusive".to_string(), 100)
        }
    }

    /// Listen on UDP `AUDIO_RELAY_UDP_PORT` for authenticated 48kHz stereo PCM and play via PipeWire/Pulse.
    pub async fn start_receiving(&self, token: &str, peer_name: &str) -> Result<()> {
        self.stop_receiving().await;

        let udp = UdpSocket::bind(("0.0.0.0", AUDIO_RELAY_UDP_PORT))
            .await
            .with_context(|| format!("failed to bind UDP :{AUDIO_RELAY_UDP_PORT} for Audio Relay"))?;

        let stream_label = format!("Weave Audio ({peer_name})");
        let mut child = match Command::new("pacat")
            .args([
                "--playback",
                "--raw",
                "--rate=48000",
                "--channels=2",
                "--format=s16le",
                "--latency-msec=50",
                "--stream-name",
                &stream_label,
                "--client-name",
                "Weave",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
        {
            Ok(c) => c,
            Err(_) => {
                let safe_name: String = peer_name
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                    .collect();
                let props = format!("node.description=Weave_Audio_{safe_name}");
                Command::new("pw-play")
                    .args([
                        "--raw",
                        "--rate=48000",
                        "--channels=2",
                        "--format=s16",
                        "--latency=60ms",
                        "-P",
                        &props,
                        "-",
                    ])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .kill_on_drop(true)
                    .spawn()
                    .context("failed to spawn pacat/pw-play for Audio Relay")?
            }
        };

        let mut stdin = child
            .stdin
            .take()
            .context("failed to open stdin to pacat/pw-play")?;

        let expected_tag = token_tag4(token);
        let peer_lbl = peer_name.to_string();
        let task = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            let mut prebuf: Vec<u8> = Vec::with_capacity(16 * 1024);
            let mut primed = false;
            // ~42ms jitter pre-buffer (8064 bytes @ 48kHz stereo s16le) eliminates Wi-Fi burst stutters
            const PRIME_BYTES: usize = 8064;
            loop {
                match udp.recv(&mut buf).await {
                    Ok(n) if n > 12 => {
                        if &buf[0..4] != AUDIO_MAGIC || &buf[4..8] != &expected_tag {
                            continue;
                        }
                        if !primed {
                            prebuf.extend_from_slice(&buf[12..n]);
                            if prebuf.len() >= PRIME_BYTES {
                                primed = true;
                                info!("Audio Relay receiver playing live audio from {peer_lbl}");
                                if stdin.write_all(&prebuf).await.is_err() {
                                    break;
                                }
                                prebuf.clear();
                            }
                        } else if stdin.write_all(&buf[12..n]).await.is_err() {
                            break;
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        warn!("Audio Relay receiver UDP error: {e}");
                        break;
                    }
                }
            }
        });

        *self.receiver.lock().await = Some(ActiveReceiver { child, task });
        info!("Audio Relay listening on UDP :{AUDIO_RELAY_UDP_PORT} for {peer_name} → PipeWire");
        Ok(())
    }

    pub async fn stop_sending(&self) {
        if let Some(mut s) = self.sender.lock().await.take() {
            s.task.abort();
            let _ = s.child.kill().await;

            // Restore previous default speaker/headphone sink and move active streams back!
            if let Some(prev) = s.previous_default_sink.as_deref() {
                if s.mode == AudioOutputMode::Exclusive && !prev.is_empty() && prev != VIRTUAL_SINK_NAME {
                    let _ = pactl(&["set-default-sink", prev]).await;
                    move_all_sink_inputs_to(prev).await;
                }
            }
            if let Some(mod_id) = s.null_sink_module_id {
                let _ = pactl(&["unload-module", &mod_id]).await;
            }
            if let Some(p) = saved_sink_path() {
                let _ = std::fs::remove_file(p);
            }
            info!("Audio Relay sender stopped and default PipeWire output restored");
        }
    }

    pub async fn stop_receiving(&self) {
        if let Some(mut r) = self.receiver.lock().await.take() {
            r.task.abort();
            let _ = r.child.kill().await;
            info!("Audio Relay receiver stopped");
        }
    }

    pub async fn stop_all(&self) {
        self.stop_sending().await;
        self.stop_receiving().await;
    }

    /// True when a sender is registered but its capture stream has died (e.g. PipeWire restarted).
    pub async fn sender_died(&self) -> bool {
        self.sender.lock().await.as_ref().is_some_and(|s| s.task.is_finished())
    }

    pub async fn is_sending(&self) -> bool {
        self.sender.lock().await.is_some()
    }
}

/// `pactl` with a hard limit: it can block indefinitely while PipeWire is shutting down.
async fn pactl(args: &[&str]) -> std::io::Result<std::process::Output> {
    crate::proc::output_timeout("pactl", args, std::time::Duration::from_millis(1500)).await
}

/// Remembers the user's real output while the virtual sink is the default, so a crash or a
/// killed session can be repaired on the next start instead of leaving the PC silent.
fn saved_sink_path() -> Option<std::path::PathBuf> {
    dirs::config_dir().map(|d| d.join("weave").join("previous_default_sink"))
}

/// Repairs audio routing left behind by a previous daemon that did not exit cleanly.
pub async fn recover_audio_routing() {
    unload_existing_weave_sinks().await;
    let Some(path) = saved_sink_path() else { return };
    let Ok(prev) = std::fs::read_to_string(&path) else { return };
    let prev = prev.trim();
    if !prev.is_empty() {
        match pactl(&["set-default-sink", prev]).await {
            Ok(o) if o.status.success() => info!("restored default audio output '{prev}' after unclean exit"),
            _ => warn!("could not restore previous audio output '{prev}'"),
        }
    }
    let _ = std::fs::remove_file(path);
}

async fn get_default_sink() -> Option<String> {
    let out = pactl(&["get-default-sink"]).await
        .ok()?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if name.is_empty() || name == VIRTUAL_SINK_NAME {
        None
    } else {
        Some(name)
    }
}

async fn get_sink_volume_percent(sink: &str) -> Option<u8> {
    let out = pactl(&["get-sink-volume", sink]).await
        .ok()?;
    let txt = String::from_utf8_lossy(&out.stdout);
    for tok in txt.split_whitespace() {
        if let Some(pct_str) = tok.strip_suffix('%') {
            if let Ok(v) = pct_str.parse::<u16>() {
                return Some(v.min(150) as u8);
            }
        }
    }
    None
}

async fn move_all_sink_inputs_to(sink_name: &str) {
    let Ok(out) = pactl(&["list", "short", "sink-inputs"]).await
    else {
        return;
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    for line in stdout.lines() {
        if let Some(id) = line.split_whitespace().next() {
            if id.chars().all(|c| c.is_ascii_digit()) {
                let _ = pactl(&["move-sink-input", id, sink_name]).await;
            }
        }
    }
}

async fn unload_existing_weave_sinks() {
    let Ok(out) = pactl(&["list", "short", "modules"]).await
    else {
        return;
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    for line in stdout.lines() {
        if line.contains(VIRTUAL_SINK_NAME) {
            if let Some(mod_id) = line.split_whitespace().next() {
                let _ = pactl(&["unload-module", mod_id]).await;
            }
        }
    }
}
