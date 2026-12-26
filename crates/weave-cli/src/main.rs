use anyhow::{Context, Result, anyhow};
use clap::{Parser, Subcommand};
use serde::Deserialize;
use std::path::PathBuf;
use zbus::{Connection, proxy};

#[proxy(
    interface = "org.weave.Daemon1",
    default_service = "org.weave.Daemon1",
    default_path = "/org/weave/Daemon1"
)]
trait WeaveDaemon {
    fn get_local_device(&self) -> zbus::Result<String>;
    fn list_devices(&self) -> zbus::Result<String>;
    fn connect_peer(&self, address: &str) -> zbus::Result<String>;
    fn request_pair(&self, device_id: &str) -> zbus::Result<String>;
    fn accept_pair(&self, device_id: &str) -> zbus::Result<bool>;
    fn reject_pair(&self, device_id: &str) -> zbus::Result<bool>;
    fn unpair(&self, device_id: &str) -> zbus::Result<bool>;
    fn push_clipboard(&self, text: &str) -> zbus::Result<bool>;
    fn send_file(&self, device_id: &str, file_path: &str) -> zbus::Result<String>;
    fn accept_transfer(&self, transfer_id: &str) -> zbus::Result<bool>;
    fn reject_transfer(&self, transfer_id: &str) -> zbus::Result<bool>;
    fn publish_handoff(&self, app_id: &str, title: &str, uri: &str) -> zbus::Result<bool>;
    fn set_dnd(&self, enabled: bool) -> zbus::Result<bool>;
    fn ring_device(&self, device_id: &str) -> zbus::Result<bool>;
    fn trigger_demo_notification(&self, app_name: &str, title: &str, body: &str) -> zbus::Result<bool>;
    fn trigger_demo_call(&self, caller_name: &str, caller_number: &str) -> zbus::Result<bool>;
    fn push_clipboard_image(&self, png_b64: &str) -> zbus::Result<bool>;
    fn control_camera(
        &self,
        device_id: &str,
        action: &str,
        lens: &str,
        torch: bool,
        include_mic: bool,
    ) -> zbus::Result<bool>;
    fn request_hotspot(&self, device_id: &str, enable: bool) -> zbus::Result<bool>;
    fn proximity_check(&self, device_id: &str, lock_now: bool) -> zbus::Result<bool>;
    fn list_remote_files(&self, device_id: &str, path: &str) -> zbus::Result<String>;
    fn pull_remote_file(&self, device_id: &str, remote_path: &str) -> zbus::Result<bool>;
    fn start_audio_relay(&self, device_id: &str, direction: &str) -> zbus::Result<bool>;
    fn start_audio_relay_mode(
        &self,
        device_id: &str,
        direction: &str,
        mode: &str,
    ) -> zbus::Result<bool>;
    fn set_audio_relay_volume(&self, percent: u8) -> zbus::Result<u8>;
    fn stop_audio_relay(&self) -> zbus::Result<bool>;
    fn get_audio_relay_status(&self) -> zbus::Result<String>;
    fn stop_camera(&self) -> zbus::Result<bool>;
    fn get_camera_status(&self) -> zbus::Result<String>;
    fn start_deskflow(&self, device_id: &str, edge: &str) -> zbus::Result<String>;
    fn stop_deskflow(&self) -> zbus::Result<bool>;
    fn get_deskflow_status(&self) -> zbus::Result<String>;
    fn check_for_updates(&self, repo_override: &str) -> zbus::Result<String>;
    fn apply_update(&self, repo_override: &str) -> zbus::Result<String>;
}

#[derive(Debug, Deserialize)]
struct LocalDevice {
    device_id: String,
    device_name: String,
    os_name: String,
    battery_percent: Option<u8>,
}

#[derive(Debug, Deserialize)]
struct PeerSummary {
    device_id: String,
    device_name: String,
    os_name: String,
    address: Option<String>,
    trusted: bool,
    connected: bool,
    pairing_pending: bool,
    sas_code: Option<String>,
    battery_percent: Option<u8>,
}

#[derive(Debug, Parser)]
#[command(name = "weave", about = "Weave — Seamless Linux (KDE & GNOME) & Phone Continuity CLI")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Show local device info and discovered/trusted mesh peers
    Status,
    /// Connect directly to a peer by host:port (useful over VPN/Tailscale)
    Connect { address: String },
    /// Request pairing with a discovered device (by ID or name)
    Pair { device: String },
    /// Accept an incoming pairing request
    Accept { device: String },
    /// Reject an incoming pairing request
    Reject { device: String },
    /// Unpair and remove trust for a device
    Unpair { device: String },
    /// Send a file via encrypted AirDrop to a paired device
    Send {
        file: PathBuf,
        #[arg(long, short = 't')]
        to: Option<String>,
        /// Automatically pick connected peer (or show a KDE/GNOME chooser if multiple peers are online)
        #[arg(long, default_value_t = false)]
        auto: bool,
    },
    /// Push text or a PNG image to Universal Clipboard across all paired devices
    Clip {
        text: Option<String>,
        #[arg(long)]
        image: Option<PathBuf>,
    },
    /// Publish an App Handoff URL/item to paired devices
    Handoff {
        uri: String,
        #[arg(long, default_value = "Shared Activity")]
        title: String,
        #[arg(long, default_value = "org.gnome.Epiphany")]
        app: String,
    },
    /// Toggle Do Not Disturb / Focus sync across the mesh
    Dnd { state: String },
    /// Ring a paired device (Find My Device)
    Ring { device: String },
    /// Test the GNOME Shell inline-reply phone notification banner locally
    DemoNotif {
        #[arg(long, default_value = "WhatsApp")]
        app: String,
        #[arg(long, default_value = "Rohan")]
        title: String,
        #[arg(long, default_value = "Are we testing Weave tonight?")]
        body: String,
    },
    /// Test the GNOME Shell incoming call banner & Live Green Call Pill locally
    DemoCall {
        #[arg(long, default_value = "Priya Menon")]
        caller: String,
        #[arg(long, default_value = "+1 555-0192")]
        number: String,
    },
    /// Phase 3: Start, configure, or stop Continuity Camera on a paired phone
    Camera {
        /// One of: start, stop, configure
        action: String,
        #[arg(long, short = 'd')]
        device: String,
        /// rear_wide, rear_ultrawide (Desk View), or front
        #[arg(long, default_value = "rear_wide")]
        lens: String,
        #[arg(long, default_value_t = false)]
        torch: bool,
        #[arg(long, default_value_t = true)]
        mic: bool,
    },
    /// Phase 4: Toggle Instant Hotspot on a paired phone
    Hotspot {
        /// on or off
        state: String,
        #[arg(long, short = 'd')]
        device: String,
    },
    /// Phase 4: Trigger proximity verification or lock GNOME session
    Proximity {
        #[arg(long, short = 'd')]
        device: String,
        #[arg(long, default_value_t = false)]
        lock: bool,
    },
    /// Phase 5: Browse or pull photos/downloads wirelessly from a paired phone or desktop
    Photos {
        #[arg(long, short = 'd')]
        device: String,
        #[arg(long, default_value = "photos")]
        path: String,
        #[arg(long)]
        pull: Option<String>,
    },
    /// AudioRelay-style real-time audio streaming between devices
    Audio {
        /// One of: start, stop, status, volume
        action: String,
        /// Target device ID or name (for `start`) or volume percent 0-150 (for `volume`)
        #[arg(long, short = 'd')]
        device: Option<String>,
        /// Direction: `send` (stream this PC's audio to peer) or `receive` (play peer's audio here)
        #[arg(long, default_value = "send")]
        direction: String,
        /// Output mode: `exclusive` (peer only + laptop volume control), `both` (PC + peer), `virtual_only` (per-app sink)
        #[arg(long, default_value = "exclusive")]
        mode: String,
        /// Volume percent (0-150) when action is `volume`
        #[arg(long)]
        level: Option<u8>,
    },
    /// Phase 6: Deskflow-style seamless screen-edge mouse & keyboard sharing
    Control {
        /// One of: start, stop, status
        action: String,
        /// Target paired Linux PC ID or name (optional: auto-picks connected Linux PC)
        #[arg(long, short = 'd')]
        device: Option<String>,
        /// Physical edge of THIS PC facing the other PC: top, bottom, left, right
        #[arg(long, default_value = "")]
        edge: String,
    },
    /// Check for or apply seamless GitHub Releases updates without manual reinstall
    Update {
        /// Only check if an update is available without installing
        #[arg(long, default_value_t = false)]
        check: bool,
        /// Optional GitHub repository slug (e.g. username/weave)
        #[arg(long, default_value = "")]
        repo: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let conn = Connection::session()
        .await
        .context("failed to connect to session D-Bus")?;
    let proxy = WeaveDaemonProxy::new(&conn)
        .await
        .context("is `weaved` running? Start it with `systemctl --user start weaved`")?;

    match cli.command {
        Commands::Status => {
            let local_raw = proxy.get_local_device().await?;
            let local: LocalDevice = serde_json::from_str(&local_raw)?;
            let bat = local
                .battery_percent
                .map(|b| format!(" • {b}%"))
                .unwrap_or_default();
            println!("Local Device: {} ({}{})", local.device_name, local.os_name, bat);
            println!("  ID: {}\n", local.device_id);

            let peers_raw = proxy.list_devices().await?;
            let peers: Vec<PeerSummary> = serde_json::from_str(&peers_raw)?;
            if peers.is_empty() {
                println!("No nearby or paired devices discovered yet.");
            } else {
                println!("Mesh Devices:");
                for p in peers {
                    let state = if p.connected && p.trusted {
                        "connected • trusted"
                    } else if p.pairing_pending {
                        "pairing requested"
                    } else if p.connected {
                        "connected • unpaired"
                    } else if p.trusted {
                        "trusted • offline"
                    } else {
                        "nearby"
                    };
                    let bat = p
                        .battery_percent
                        .map(|b| format!(" • {b}%"))
                        .unwrap_or_default();
                    let sas = p
                        .sas_code
                        .as_deref()
                        .map(|s| format!(" • SAS [{s}]"))
                        .unwrap_or_default();
                    println!(
                        "  • {} [{}] ({}{}{} — {})",
                        p.device_name,
                        &p.device_id[..8.min(p.device_id.len())],
                        p.os_name,
                        bat,
                        sas,
                        state
                    );
                    if let Some(addr) = p.address {
                        println!("      addr: {addr}  id: {}", p.device_id);
                    }
                }
            }
        }
        Commands::Connect { address } => {
            let id = proxy.connect_peer(&address).await?;
            println!("Connected to peer {id} at {address}");
        }
        Commands::Pair { device } => {
            let id = resolve_device_id(&proxy, &device).await?;
            let sas = proxy.request_pair(&id).await?;
            println!("Pairing requested with {id}. Verify SAS code on both devices: [{sas}]");
        }
        Commands::Accept { device } => {
            let id = resolve_device_id(&proxy, &device).await?;
            proxy.accept_pair(&id).await?;
            println!("Paired and trusted device {id}");
        }
        Commands::Reject { device } => {
            let id = resolve_device_id(&proxy, &device).await?;
            proxy.reject_pair(&id).await?;
            println!("Rejected pairing from {id}");
        }
        Commands::Unpair { device } => {
            let id = resolve_device_id(&proxy, &device).await?;
            proxy.unpair(&id).await?;
            println!("Unpaired device {id}");
        }
        Commands::Send { file, to, auto } => {
            let abs = std::fs::canonicalize(&file)
                .with_context(|| format!("file not found: {}", file.display()))?;
            let id = if let Some(target) = to {
                resolve_device_id(&proxy, &target).await?
            } else if auto {
                pick_connected_peer_auto(&proxy).await?
            } else {
                return Err(anyhow!("specify --to <device> or --auto"));
            };
            let tid = proxy.send_file(&id, &abs.to_string_lossy()).await?;
            println!("Offered {} to {} (transfer {})", abs.display(), id, tid);
        }
        Commands::Clip { text, image } => {
            if let Some(img_path) = image {
                let bytes = std::fs::read(&img_path)
                    .with_context(|| format!("failed to read image {}", img_path.display()))?;
                let encoded = base64_encode(&bytes);
                proxy.push_clipboard_image(&encoded).await?;
                println!("Synced PNG image ({} bytes) to Universal Clipboard.", bytes.len());
            } else if let Some(t) = text {
                proxy.push_clipboard(&t).await?;
                println!("Synced clipboard to all connected trusted devices.");
            } else {
                return Err(anyhow!("provide text or --image <file.png>"));
            }
        }
        Commands::Handoff { uri, title, app } => {
            proxy.publish_handoff(&app, &title, &uri).await?;
            println!("Published Handoff activity '{title}' ({uri})");
        }
        Commands::Dnd { state } => {
            let enabled = matches!(state.to_ascii_lowercase().as_str(), "on" | "true" | "1");
            proxy.set_dnd(enabled).await?;
            println!(
                "Synced Focus / Do Not Disturb: {}",
                if enabled { "ON" } else { "OFF" }
            );
        }
        Commands::Ring { device } => {
            let id = resolve_device_id(&proxy, &device).await?;
            proxy.ring_device(&id).await?;
            println!("Ringing device {id}");
        }
        Commands::DemoNotif { app, title, body } => {
            proxy.trigger_demo_notification(&app, &title, &body).await?;
            println!("Triggered GNOME Shell phone notification banner ({app}: {title})");
        }
        Commands::DemoCall { caller, number } => {
            proxy.trigger_demo_call(&caller, &number).await?;
            println!("Triggered GNOME Shell incoming call banner ({caller}) — click Answer to see the live Call Pill!");
        }
        Commands::Camera {
            action,
            device,
            lens,
            torch,
            mic,
        } => {
            let id = resolve_device_id(&proxy, &device).await?;
            proxy
                .control_camera(&id, &action, &lens, torch, mic)
                .await?;
            println!("Continuity Camera '{action}' sent to {device} (lens={lens}, torch={torch})");
        }
        Commands::Hotspot { state, device } => {
            let id = resolve_device_id(&proxy, &device).await?;
            let enable = matches!(state.to_ascii_lowercase().as_str(), "on" | "true" | "1");
            proxy.request_hotspot(&id, enable).await?;
            println!(
                "Instant Hotspot {} requested for {device}",
                if enable { "ON" } else { "OFF" }
            );
        }
        Commands::Proximity { device, lock } => {
            let id = resolve_device_id(&proxy, &device).await?;
            proxy.proximity_check(&id, lock).await?;
            println!(
                "{}",
                if lock {
                    "Locked GNOME session via Weave Proximity Guard."
                } else {
                    "Sent cryptographic proximity ping to verify nearby phone."
                }
            );
        }
        Commands::Photos { device, path, pull } => {
            let id = resolve_device_id(&proxy, &device).await?;
            if let Some(remote_path) = pull {
                proxy.pull_remote_file(&id, &remote_path).await?;
                println!("Requested wireless pull of {remote_path} → ~/Downloads/Weave/");
            } else {
                let raw = proxy.list_remote_files(&id, &path).await?;
                let entries: Vec<serde_json::Value> = serde_json::from_str(&raw)?;
                if entries.is_empty() {
                    println!("No files found under '{path}' on {device}.");
                } else {
                    println!("Remote files ({path}) on {device}:");
                    for e in entries.iter().take(25) {
                        println!(
                            "  • {} ({} bytes) — {}",
                            e["name"].as_str().unwrap_or(""),
                            e["size_bytes"].as_u64().unwrap_or(0),
                            e["path"].as_str().unwrap_or("")
                        );
                    }
                }
            }
        }
        Commands::Audio {
            action,
            device,
            direction,
            mode,
            level,
        } => match action.to_ascii_lowercase().as_str() {
            "start" => {
                let target = match device {
                    Some(d) => resolve_device_id(&proxy, &d).await?,
                    None => pick_connected_peer_auto(&proxy).await?,
                };
                let dir_arg = if direction == "receive" || direction == "receive_from_peer" {
                    "receive_from_peer"
                } else {
                    "send_to_peer"
                };
                proxy
                    .start_audio_relay_mode(&target, dir_arg, &mode)
                    .await?;
                println!(
                    "Audio Relay started ({}, mode={mode}) with {target}",
                    if dir_arg == "send_to_peer" {
                        "streaming this PC's audio → peer"
                    } else {
                        "playing peer's audio on this PC"
                    }
                );
            }
            "volume" | "vol" => {
                let pct = level
                    .or_else(|| device.as_deref().and_then(|s| s.parse::<u8>().ok()))
                    .ok_or_else(|| anyhow!("specify --level <0..150>"))?;
                let applied = proxy.set_audio_relay_volume(pct).await?;
                println!("Audio Relay volume set to {applied}%");
            }
            "stop" => {
                proxy.stop_audio_relay().await?;
                println!("Audio Relay stopped and default speaker output restored.");
            }
            _ => {
                let raw = proxy.get_audio_relay_status().await?;
                println!("Audio Relay status: {raw}");
            }
        },
        Commands::Control {
            action,
            device,
            edge,
        } => match action.to_ascii_lowercase().as_str() {
            "start" | "on" => {
                let id = match device {
                    Some(d) => resolve_device_id(&proxy, &d).await?,
                    None => String::new(),
                };
                let msg = proxy.start_deskflow(&id, &edge).await?;
                println!("{msg}");
            }
            "stop" | "off" => {
                proxy.stop_deskflow().await?;
                println!("Deskflow seamless mouse & keyboard sharing stopped.");
            }
            _ => {
                let raw = proxy.get_deskflow_status().await?;
                println!("Deskflow status: {raw}");
            }
        },
        Commands::Update { check, repo } => {
            if check {
                let raw = proxy.check_for_updates(&repo).await?;
                println!("{raw}");
            } else {
                println!("Checking GitHub Releases and updating Weave...");
                let msg = proxy.apply_update(&repo).await?;
                println!("{msg}");
            }
        }
    }

    Ok(())
}

async fn pick_connected_peer_auto(proxy: &WeaveDaemonProxy<'_>) -> Result<String> {
    let raw = proxy.list_devices().await?;
    let peers: Vec<PeerSummary> = serde_json::from_str(&raw)?;
    let online: Vec<PeerSummary> = peers
        .into_iter()
        .filter(|p| p.connected && p.trusted)
        .collect();
    match online.len() {
        0 => Err(anyhow!("no connected paired devices available")),
        1 => Ok(online[0].device_id.clone()),
        _ => {
            // Show native KDE kdialog picker if available, else pick first connected peer
            let mut args = vec![
                "--title".to_string(),
                "Weave AirDrop".to_string(),
                "--menu".to_string(),
                "Choose a Weave device:".to_string(),
            ];
            for p in &online {
                args.push(p.device_id.clone());
                args.push(format!("{} ({})", p.device_name, p.os_name));
            }
            if let Ok(out) = std::process::Command::new("kdialog").args(&args).output() {
                if out.status.success() {
                    let chosen = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if !chosen.is_empty() {
                        return Ok(chosen);
                    }
                } else {
                    return Err(anyhow!("cancelled by user"));
                }
            }
            Ok(online[0].device_id.clone())
        }
    }
}

async fn resolve_device_id(proxy: &WeaveDaemonProxy<'_>, query: &str) -> Result<String> {
    let raw = proxy.list_devices().await?;
    let peers: Vec<PeerSummary> = serde_json::from_str(&raw)?;
    let q = query.to_ascii_lowercase();
    if let Some(exact) = peers.iter().find(|p| p.device_id == query) {
        return Ok(exact.device_id.clone());
    }
    let matches: Vec<&PeerSummary> = peers
        .iter()
        .filter(|p| {
            p.device_id.to_ascii_lowercase().starts_with(&q)
                || p.device_name.to_ascii_lowercase().contains(&q)
        })
        .collect();
    match matches.len() {
        1 => Ok(matches[0].device_id.clone()),
        0 => Err(anyhow!("no device matching '{query}' — run `weave status` to see devices")),
        _ => Err(anyhow!(
            "multiple devices match '{query}'; please specify a longer device ID prefix"
        )),
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 63) as usize] as char } else { '=' });
    }
    out
}
