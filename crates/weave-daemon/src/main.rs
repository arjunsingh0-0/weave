use anyhow::Result;
use clap::Parser;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;
use tracing::{info, warn};
use weave_daemon::config::ConfigStore;
use weave_daemon::dbus::start_dbus_service;
use weave_daemon::discovery::run_discovery;
use weave_daemon::state::WeaveCore;
use weave_protocol::{DEFAULT_DISCOVERY_PORT, DEFAULT_TCP_PORT};

#[derive(Debug, Parser)]
#[command(name = "weaved", about = "Weave — Seamless Linux (KDE & GNOME) & Phone Continuity Daemon")]
struct Args {
    /// TCP port for encrypted peer-to-peer mesh sessions
    #[arg(long, default_value_t = DEFAULT_TCP_PORT)]
    port: u16,

    /// UDP port for zero-config LAN multicast/broadcast discovery
    #[arg(long, default_value_t = DEFAULT_DISCOVERY_PORT)]
    discovery_port: u16,

    /// Custom configuration directory (defaults to ~/.config/weave)
    #[arg(long)]
    config_dir: Option<PathBuf>,

    /// Override friendly device name
    #[arg(long)]
    name: Option<String>,

    /// Disable session D-Bus service (useful for headless secondary test instances)
    #[arg(long, default_value_t = false)]
    no_dbus: bool,

    /// Optional peer address (host:port) to connect to on startup
    #[arg(long)]
    connect: Option<String>,

    /// Boot/Login-screen mode (SDDM/GDM): runs headless using /dev/uinput and automatically
    /// hands port 42421 over to the user's `weaved.service` once `--handover-uid` logs in!
    #[arg(long, default_value_t = false)]
    login_screen: bool,

    /// Numeric UID to watch in `--login-screen` mode (exits cleanly once /run/user/<uid>/bus appears)
    #[arg(long)]
    handover_uid: Option<u32>,
}

/// Returns true when the given UID currently has an active logged-in desktop session
/// (checked via `loginctl show-user <uid> -p State --value == active`).
/// Returns false on boot (SDDM/GDM login screen) AND right after logout!
async fn is_user_session_active(uid: u32) -> bool {
    if let Ok(out) = tokio::process::Command::new("loginctl")
        .args(["show-user", &uid.to_string(), "-p", "State", "--value"])
        .output()
        .await
    {
        if out.status.success() {
            return String::from_utf8_lossy(&out.stdout).trim() == "active";
        }
    }
    false
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "weaved=info,weave_daemon=info,weave_protocol=info".into()),
        )
        .init();

    let args = Args::parse();
    let headless = args.no_dbus || args.login_screen;

    // In `--login-screen` mode, wait silently at 0% CPU whenever the user IS logged in,
    // and wake up immediately on boot OR whenever the user logs out back to SDDM/GDM!
    if args.login_screen {
        if let Some(uid) = args.handover_uid {
            if is_user_session_active(uid).await {
                info!("user UID {uid} session is active; weave-login standing by at 0% CPU until logout/reboot");
                let mut tick = tokio::time::interval(std::time::Duration::from_secs(2));
                loop {
                    tick.tick().await;
                    if !is_user_session_active(uid).await {
                        info!("user UID {uid} logged out — activating login-screen Mouse & Keyboard sharing!");
                        // Brief settle so user weaved releases port 42421 cleanly
                        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
                        break;
                    }
                }
            }
        }
    }

    let store = ConfigStore::new(args.config_dir)?;
    let identity = store.load_or_create_identity(args.name)?;
    info!(
        "starting weaved{} as '{}' (id={}, fp={})",
        if args.login_screen { " [login-screen /dev/uinput mode]" } else { "" },
        identity.device_name,
        identity.device_id,
        identity.fingerprint()
    );

    // Retry bind briefly to make login <-> desktop port 42421 handover 100% race-free!
    let mut listener_opt = None;
    for attempt in 0..12 {
        match TcpListener::bind(("0.0.0.0", args.port)).await {
            Ok(l) => {
                listener_opt = Some(l);
                break;
            }
            Err(e) if attempt < 11 => {
                tracing::debug!("port {} busy during handover (attempt {}), retrying: {e}", args.port, attempt + 1);
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            }
            Err(e) => return Err(e.into()),
        }
    }
    let listener = listener_opt.expect("listener bound");
    let actual_port = listener.local_addr()?.port();
    info!("encrypted peer listener bound on 0.0.0.0:{actual_port}");

    let core = WeaveCore::new(store, identity, actual_port);
    if !headless {
        weave_daemon::audio_relay::recover_audio_routing().await;
    }

    // Start Linux-to-Linux authenticated binary HTTP file server (port 42422) for ~/Weave browsing
    if !headless {
        if let Some(fsrv) = weave_daemon::file_server::LinuxFileServer::start().await {
            core.set_local_file_server(fsrv).await;
        }
    }

    // Mount native local FUSE3 filesystem at ~/Weave (instant Dolphin & GNOME Files previews!)
    let mut fuse_session = if headless {
        None
    } else {
        weave_daemon::fuse_fs::WeaveFuseFs::mount(Arc::clone(&core), tokio::runtime::Handle::current())
    };
    if !args.login_screen {
        weave_daemon::ble::spawn_ble_continuity_monitor(Arc::clone(&core));
    }

    // Start D-Bus session service for KDE Plasma 6, GNOME Shell, Settings, Dolphin/Nautilus & CLI
    let _dbus_conn = if headless {
        None
    } else {
        match start_dbus_service(Arc::clone(&core)).await {
            Ok(conn) => Some(conn),
            Err(e) => {
                warn!("session D-Bus unavailable ({e}); continuing without D-Bus");
                None
            }
        }
    };

    // Start native KDE Plasma 6 / non-GNOME bridge (Klipper clipboard + interactive Plasma notifications)
    if !headless {
        weave_daemon::desktop_bridge::spawn_desktop_bridge(Arc::clone(&core));
        weave_daemon::updater::spawn_auto_update_loop(Arc::clone(&core));
    }

    // Start UDP LAN zero-config discovery
    let disc_core = Arc::clone(&core);
    let disc_port = args.discovery_port;
    tokio::spawn(async move {
        if let Err(e) = run_discovery(disc_core, disc_port).await {
            warn!("discovery loop stopped: {e}");
        }
    });

    // Optional startup peer connect + proactive reconnect to saved trusted peers
    if let Some(target) = args.connect {
        let conn_core = Arc::clone(&core);
        tokio::spawn(async move {
            if let Err(e) = conn_core.connect_to_address(&target).await {
                warn!("startup connect to {target} failed: {e}");
            }
        });
    } else {
        let reconn_core = Arc::clone(&core);
        tokio::spawn(async move {
            let devices = reconn_core.list_devices().await;
            for dev in devices {
                if dev.trusted && !dev.connected {
                    if let Some(addr) = dev.address {
                        if let Err(e) = reconn_core.connect_to_address(&addr).await {
                            tracing::debug!("startup reconnect to {} ({addr}) skipped: {e}", dev.device_name);
                        }
                    }
                }
            }
        });
    }

    // Main TCP accept loop
    let tcp_core = Arc::clone(&core);
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, remote)) => {
                    let c = Arc::clone(&tcp_core);
                    tokio::spawn(async move {
                        if let Err(e) = c.accept_incoming_tcp(stream, remote).await {
                            warn!("incoming peer handshake from {remote} failed: {e}");
                        }
                    });
                }
                Err(e) => warn!("TCP accept error: {e}"),
            }
        }
    });

    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = signal(SignalKind::terminate())?;
        let handover_uid = if args.login_screen { args.handover_uid } else { None };
        let wait_handover = async move {
            if let Some(uid) = handover_uid {
                let mut tick = tokio::time::interval(std::time::Duration::from_millis(800));
                loop {
                    tick.tick().await;
                    if is_user_session_active(uid).await {
                        info!("user UID {uid} logged in — handing port 42421 over to user weaved.service!");
                        break;
                    }
                }
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm.recv() => {}
            _ = wait_handover => {}
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await?;
    }
    info!("shutting down weaved cleanly (releasing Deskflow, Audio Relay, Camera & FUSE ~/Weave)");
    if tokio::time::timeout(std::time::Duration::from_secs(5), core.shutdown())
        .await
        .is_err()
    {
        warn!("cleanup exceeded 5s; exiting anyway");
    }
    // Lazy-unmount first: dropping the session while a file manager still uses ~/Weave can block.
    if !args.login_screen {
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            tokio::task::spawn_blocking(weave_daemon::fuse_fs::WeaveFuseFs::unmount),
        )
        .await;
    }
    std::mem::forget(fuse_session.take());
    // Exit directly: runtime teardown would otherwise wait on any stuck blocking thread.
    std::process::exit(0);
}
