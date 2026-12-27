use anyhow::{Context, Result, anyhow};
use futures_util::StreamExt;
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString, c_char, c_double, c_int, c_void};
use std::os::fd::IntoRawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;
use tracing::{info, warn};
use uuid::Uuid;
use weave_protocol::WeaveMessage;
use zbus::Connection;
use zbus::proxy::CacheProperties;
use zbus::zvariant::{ObjectPath, OwnedFd, OwnedObjectPath, OwnedValue, Value};

const PORTAL_BUS: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_REG_IFACE: &str = "org.freedesktop.portal.Registry";
const PORTAL_RD_IFACE: &str = "org.freedesktop.portal.RemoteDesktop";
const PORTAL_SC_IFACE: &str = "org.freedesktop.portal.ScreenCast";
const PORTAL_IC_IFACE: &str = "org.freedesktop.portal.InputCapture";
const PORTAL_REQ_IFACE: &str = "org.freedesktop.portal.Request";
const PORTAL_SESSION_IFACE: &str = "org.freedesktop.portal.Session";

/// Registers our `.desktop` app ID (`org.weave.Settings`) with `xdg-desktop-portal` so KDE & GNOME
/// identify us as "Weave" (with our Tri-Mesh Knot icon) instead of "An unidentifiable application",
/// enabling persistent permission storage!
async fn register_portal_app_id(conn: &Connection) {
    if let Ok(builder) = zbus::proxy::Builder::<zbus::Proxy<'static>>::new(conn)
        .destination(PORTAL_BUS)
        .and_then(|b| b.path(PORTAL_PATH))
        .and_then(|b| b.interface(PORTAL_REG_IFACE))
        .map(|b| b.cache_properties(CacheProperties::No))
    {
        if let Ok(reg) = builder.build().await {
            let empty: HashMap<&str, Value<'_>> = HashMap::new();
            let _ = reg
                .call_method("Register", &("org.weave.Settings", empty))
                .await;
        }
    }
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct PortalTokens {
    #[serde(default)]
    remote_desktop: Option<String>,
    #[serde(default)]
    input_capture: Option<String>,
}

fn portal_tokens_path() -> Option<std::path::PathBuf> {
    dirs::config_dir().map(|d| d.join("weave").join("portal_tokens.json"))
}

fn load_portal_tokens() -> PortalTokens {
    let Some(p) = portal_tokens_path() else {
        return PortalTokens::default();
    };
    std::fs::read_to_string(p)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_portal_tokens(tokens: &PortalTokens) {
    let Some(p) = portal_tokens_path() else {
        return;
    };
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(tokens) {
        let _ = std::fs::write(p, json);
    }
}

fn extract_restore_token(results: &HashMap<String, OwnedValue>) -> Option<String> {
    results
        .get("restore_token")
        .and_then(|v| String::try_from(v.clone()).ok())
        .filter(|s| !s.is_empty())
}

// Linux evdev keycodes for emergency cursor release
const KEY_ESC: u32 = 1;
const KEY_LEFTCTRL: u32 = 29;
const KEY_RIGHTCTRL: u32 = 97;
const KEY_LEFTALT: u32 = 56;
const KEY_RIGHTALT: u32 = 100;
const KEY_SCROLLLOCK: u32 = 70;
const KEY_PAUSE: u32 = 119;

pub fn opposite_edge(edge: &str) -> &'static str {
    match edge {
        "top" => "bottom",
        "bottom" => "top",
        "left" => "right",
        "right" => "left",
        _ => "bottom",
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Default for ScreenRect {
    fn default() -> Self {
        Self {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        }
    }
}

// ============================================================================
// Dynamic FFI loader for `libei.so.1` (zero compile-time C link dependency!)
// ============================================================================
const RTLD_LAZY: c_int = 1;
const POLLIN: i16 = 0x0001;

const EI_DEVICE_CAP_POINTER: u32 = 1 << 0;
const EI_DEVICE_CAP_KEYBOARD: u32 = 1 << 2;
const EI_DEVICE_CAP_SCROLL: u32 = 1 << 4;
const EI_DEVICE_CAP_BUTTON: u32 = 1 << 5;

const EI_EVENT_DISCONNECT: u32 = 2;
const EI_EVENT_SEAT_ADDED: u32 = 3;
const EI_EVENT_POINTER_MOTION: u32 = 300;
const EI_EVENT_BUTTON_BUTTON: u32 = 500;
const EI_EVENT_SCROLL_DELTA: u32 = 600;
const EI_EVENT_SCROLL_DISCRETE: u32 = 603;
const EI_EVENT_KEYBOARD_KEY: u32 = 700;

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
    fn poll(fds: *mut PollFd, nfds: usize, timeout: c_int) -> c_int;
    fn close(fd: c_int) -> c_int;
}

struct LibEi {
    handle: *mut c_void,
    ei_new_receiver: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    ei_unref: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    ei_configure_name: unsafe extern "C" fn(*mut c_void, *const c_char),
    ei_setup_backend_fd: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    ei_get_fd: unsafe extern "C" fn(*mut c_void) -> c_int,
    ei_dispatch: unsafe extern "C" fn(*mut c_void),
    ei_get_event: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    ei_event_unref: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    ei_event_get_type: unsafe extern "C" fn(*mut c_void) -> u32,
    ei_event_get_seat: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    ei_seat_bind_capabilities: unsafe extern "C" fn(*mut c_void, ...),
    ei_event_pointer_get_dx: unsafe extern "C" fn(*mut c_void) -> c_double,
    ei_event_pointer_get_dy: unsafe extern "C" fn(*mut c_void) -> c_double,
    ei_event_button_get_button: unsafe extern "C" fn(*mut c_void) -> u32,
    ei_event_button_get_is_press: unsafe extern "C" fn(*mut c_void) -> bool,
    ei_event_scroll_get_dx: unsafe extern "C" fn(*mut c_void) -> c_double,
    ei_event_scroll_get_dy: unsafe extern "C" fn(*mut c_void) -> c_double,
    ei_event_scroll_get_discrete_dx: unsafe extern "C" fn(*mut c_void) -> i32,
    ei_event_scroll_get_discrete_dy: unsafe extern "C" fn(*mut c_void) -> i32,
    ei_event_keyboard_get_key: unsafe extern "C" fn(*mut c_void) -> u32,
    ei_event_keyboard_get_key_is_press: unsafe extern "C" fn(*mut c_void) -> bool,
}

unsafe impl Send for LibEi {}

impl LibEi {
    fn load() -> Result<Self> {
        unsafe {
            let names = [c"libei.so.1", c"libei.so"];
            let mut handle = std::ptr::null_mut();
            for n in names {
                handle = dlopen(n.as_ptr(), RTLD_LAZY);
                if !handle.is_null() {
                    break;
                }
            }
            if handle.is_null() {
                return Err(anyhow!(
                    "libei.so.1 not found — install `libei` (Arch/CachyOS) or `libei1` (Ubuntu)"
                ));
            }
            macro_rules! sym {
                ($name:literal) => {{
                    let cname = CStr::from_bytes_with_nul(concat!($name, "\0").as_bytes()).unwrap();
                    let ptr = dlsym(handle, cname.as_ptr());
                    if ptr.is_null() {
                        dlclose(handle);
                        return Err(anyhow!("missing symbol {} in libei.so.1", $name));
                    }
                    std::mem::transmute(ptr)
                }};
            }
            Ok(Self {
                handle,
                ei_new_receiver: sym!("ei_new_receiver"),
                ei_unref: sym!("ei_unref"),
                ei_configure_name: sym!("ei_configure_name"),
                ei_setup_backend_fd: sym!("ei_setup_backend_fd"),
                ei_get_fd: sym!("ei_get_fd"),
                ei_dispatch: sym!("ei_dispatch"),
                ei_get_event: sym!("ei_get_event"),
                ei_event_unref: sym!("ei_event_unref"),
                ei_event_get_type: sym!("ei_event_get_type"),
                ei_event_get_seat: sym!("ei_event_get_seat"),
                ei_seat_bind_capabilities: sym!("ei_seat_bind_capabilities"),
                ei_event_pointer_get_dx: sym!("ei_event_pointer_get_dx"),
                ei_event_pointer_get_dy: sym!("ei_event_pointer_get_dy"),
                ei_event_button_get_button: sym!("ei_event_button_get_button"),
                ei_event_button_get_is_press: sym!("ei_event_button_get_is_press"),
                ei_event_scroll_get_dx: sym!("ei_event_scroll_get_dx"),
                ei_event_scroll_get_dy: sym!("ei_event_scroll_get_dy"),
                ei_event_scroll_get_discrete_dx: sym!("ei_event_scroll_get_discrete_dx"),
                ei_event_scroll_get_discrete_dy: sym!("ei_event_scroll_get_discrete_dy"),
                ei_event_keyboard_get_key: sym!("ei_event_keyboard_get_key"),
                ei_event_keyboard_get_key_is_press: sym!("ei_event_keyboard_get_key_is_press"),
            })
        }
    }
}

impl Drop for LibEi {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                dlclose(self.handle);
            }
        }
    }
}

// ============================================================================
// Server Side: Seamless Screen-Edge Capture (`org.freedesktop.portal.InputCapture` + `libei`)
// ============================================================================
struct ActiveCaptureServer {
    conn: Connection,
    ic_proxy: zbus::Proxy<'static>,
    session_path: OwnedObjectPath,
    peer_id: String,
    peer_name: String,
    edge: String,
    bounds: ScreenRect,
    peer_tx: Arc<std::sync::RwLock<mpsc::Sender<WeaveMessage>>>,
    running: Arc<AtomicBool>,
    capturing: Arc<AtomicBool>,
    enter_acked: Arc<AtomicBool>,
    activation_id: Arc<AtomicU32>,
    release_tx: mpsc::Sender<f64>,
    signal_task: JoinHandle<()>,
    ei_thread: Option<std::thread::JoinHandle<()>>,
}

// ============================================================================
// Client Side: Dedicated Non-Blocking Wayland Input Injector (`RemoteDesktop`)
// ============================================================================
enum ClientCmd {
    Enter { edge: String, pos_norm: f64 },
    Event { kind: String, dx: f64, dy: f64, code: u32, state: u32 },
    ReleaseAllInputs,
    Shutdown,
}

struct ActiveRemoteClient {
    server_peer_id: String,
    return_edge: String,
    in_control: Arc<AtomicBool>,
    cmd_tx: mpsc::Sender<ClientCmd>,
    worker_task: JoinHandle<()>,
}

/// Hardened Deskflow-style Seamless Mouse & Keyboard Sharing engine for Wayland
/// (KDE Plasma 6 + GNOME Wayland).
///
/// Key stability guarantees:
///  1. **Zero per-event D-Bus Proxy creation**: creates ONE `Proxy` with `CacheProperties::No` per session.
///  2. **125Hz (8ms) motion coalescing** on both sender (`libei`) and receiver (injector queue) — never floods compositors.
///  3. **Non-blocking bounded queue (`cap=64`)** on receiver — TCP mesh reader NEVER stalls or deadlocks.
///  4. **Stuck-key/button guard**: tracks every pressed key & button and releases all of them on leave, stop, or disconnect.
///  5. **1.5s `enter_ack` watchdog + peer-disconnect release + 4 escape hotkeys** (`ScrollLock`, `Pause`, `Ctrl+Alt+Esc`, double-tap `Esc`) — server PC can NEVER get trapped!
pub struct UniversalControlEngine {
    server: Mutex<Option<ActiveCaptureServer>>,
    client: Mutex<Option<ActiveRemoteClient>>,
}

impl UniversalControlEngine {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            server: Mutex::new(None),
            client: Mutex::new(None),
        })
    }

    /// Start **Server Mode** on this PC.
    pub async fn start_server(
        self: &Arc<Self>,
        peer_id: String,
        peer_name: String,
        edge: String,
        peer_tx: mpsc::Sender<WeaveMessage>,
    ) -> Result<String> {
        self.stop_server().await;
        let libei = LibEi::load()?;

        let conn = Connection::session()
            .await
            .context("failed to connect to session D-Bus for InputCapture portal")?;
        register_portal_app_id(&conn).await;
        let proxy: zbus::Proxy<'static> = zbus::proxy::Builder::<zbus::Proxy<'static>>::new(&conn)
            .destination(PORTAL_BUS)?
            .path(PORTAL_PATH)?
            .interface(PORTAL_IC_IFACE)?
            .cache_properties(CacheProperties::No)
            .build()
            .await?;

        // 1. CreateSession (pass persist_mode=2 + saved restore_token when supported so KDE/GNOME
        // remembers approval and stops showing the "Allow" dialog every time!)
        let mut tokens = load_portal_tokens();
        let req_tok = format!("weave_ic_cs_{}", Uuid::new_v4().simple());
        let sess_tok = format!("weave_ic_sess_{}", Uuid::new_v4().simple());
        let mut resp1 = subscribe_portal_request(&conn, &req_tok).await?;

        let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
        opts.insert("handle_token", Value::from(req_tok.as_str()));
        opts.insert("session_handle_token", Value::from(sess_tok.as_str()));
        opts.insert("capabilities", Value::from(3u32));
        opts.insert("persist_mode", Value::from(2u32));
        if let Some(ref rt) = tokens.input_capture {
            opts.insert("restore_token", Value::from(rt.as_str()));
        }

        let _req_path: OwnedObjectPath = proxy.call("CreateSession", &("", opts)).await?;
        let (code, results) = recv_portal_response(&mut resp1).await?;
        if code != 0 {
            if tokens.input_capture.is_some() {
                // Stale restore token — clear and let user re-authorize cleanly once
                tokens.input_capture = None;
                save_portal_tokens(&tokens);
            }
            return Err(anyhow!(
                "InputCapture permission declined or unavailable (code {code})"
            ));
        }
        if let Some(new_tok) = extract_restore_token(&results) {
            tokens.input_capture = Some(new_tok);
            save_portal_tokens(&tokens);
            info!("Saved persistent InputCapture restore_token (no more repeated Allow dialogs!)");
        }
        let session_path = extract_session_path(&results)?;
        info!("InputCapture session created: {session_path}");

        // 2. GetZones
        let req_tok2 = format!("weave_ic_gz_{}", Uuid::new_v4().simple());
        let mut resp2 = subscribe_portal_request(&conn, &req_tok2).await?;
        let mut opts2: HashMap<&str, Value<'_>> = HashMap::new();
        opts2.insert("handle_token", Value::from(req_tok2.as_str()));
        let _req_path2: OwnedObjectPath = proxy
            .call("GetZones", &(ObjectPath::from(session_path.clone()), opts2))
            .await?;
        let (code2, res2) = recv_portal_response(&mut resp2).await?;
        if code2 != 0 {
            return Err(anyhow!("InputCapture GetZones failed (code {code2})"));
        }
        let zone_set: u32 = res2
            .get("zone_set")
            .and_then(|v| u32::try_from(v.clone()).ok())
            .unwrap_or(0);
        let bounds = extract_zones_bounds(&res2).unwrap_or_default();
        info!(
            "InputCapture monitor bounds: {}x{} at ({},{}) zone_set={zone_set}",
            bounds.width, bounds.height, bounds.x, bounds.y
        );

        // 3. SetPointerBarriers
        let barrier_pos = compute_edge_barrier(bounds, &edge);
        let req_tok3 = format!("weave_ic_sb_{}", Uuid::new_v4().simple());
        let mut resp3 = subscribe_portal_request(&conn, &req_tok3).await?;
        let mut opts3: HashMap<&str, Value<'_>> = HashMap::new();
        opts3.insert("handle_token", Value::from(req_tok3.as_str()));

        let mut barrier_map: HashMap<&str, Value<'_>> = HashMap::new();
        barrier_map.insert("barrier_id", Value::from(1u32));
        barrier_map.insert("position", Value::from(barrier_pos));
        let barriers = vec![barrier_map];

        let _req_path3: OwnedObjectPath = proxy
            .call(
                "SetPointerBarriers",
                &(
                    ObjectPath::from(session_path.clone()),
                    opts3,
                    barriers,
                    zone_set,
                ),
            )
            .await?;
        let (code3, _) = recv_portal_response(&mut resp3).await?;
        if code3 != 0 {
            return Err(anyhow!("SetPointerBarriers failed (code {code3})"));
        }

        // 4. ConnectToEIS -> attach coalesced libei receiver thread
        let empty_opts: HashMap<&str, Value<'_>> = HashMap::new();
        let eis_owned_fd: OwnedFd = proxy
            .call(
                "ConnectToEIS",
                &(ObjectPath::from(session_path.clone()), empty_opts),
            )
            .await
            .context("InputCapture ConnectToEIS failed")?;
        let eis_raw_fd = std::os::fd::OwnedFd::from(eis_owned_fd).into_raw_fd();

        let running = Arc::new(AtomicBool::new(true));
        let capturing = Arc::new(AtomicBool::new(false));
        let enter_acked = Arc::new(AtomicBool::new(false));
        let activation_id = Arc::new(AtomicU32::new(0));
        let (release_tx, mut release_rx) = mpsc::channel::<f64>(8);

        let shared_peer_tx = Arc::new(std::sync::RwLock::new(peer_tx.clone()));
        let ei_running = Arc::clone(&running);
        let ei_capturing = Arc::clone(&capturing);
        let ei_peer_tx = Arc::clone(&shared_peer_tx);
        let ei_rel_tx = release_tx.clone();
        let ei_thread = std::thread::Builder::new()
            .name("weave-libei-rx".into())
            .spawn(move || {
                run_libei_receiver_loop(
                    libei,
                    eis_raw_fd,
                    ei_running,
                    ei_capturing,
                    ei_peer_tx,
                    ei_rel_tx,
                );
            })
            .context("failed to spawn libei receiver thread")?;

        // 5. Subscribe to Activated & Deactivated + handle guaranteed Release + 1.5s ACK watchdog
        let sig_proxy = proxy.clone();
        let sig_sess = session_path.clone();
        let sig_capturing = Arc::clone(&capturing);
        let sig_acked = Arc::clone(&enter_acked);
        let sig_act_id = Arc::clone(&activation_id);
        let sig_edge = edge.clone();
        let sig_tx = Arc::clone(&shared_peer_tx);
        let sig_running = Arc::clone(&running);
        let sig_rel_tx = release_tx.clone();

        let signal_task = tokio::spawn(async move {
            let Ok(mut act_stream) = sig_proxy.receive_signal("Activated").await else {
                return;
            };
            let Ok(mut deact_stream) = sig_proxy.receive_signal("Deactivated").await else {
                return;
            };

            loop {
                if !sig_running.load(Ordering::Relaxed) {
                    break;
                }
                tokio::select! {
                    Some(sig) = act_stream.next() => {
                        if let Ok((_sp, map)) = sig.body().deserialize::<(OwnedObjectPath, HashMap<String, OwnedValue>)>() {
                            let aid = map.get("activation_id")
                                .and_then(|v| u32::try_from(v.clone()).ok())
                                .unwrap_or(0);
                            let (cx, cy) = map.get("cursor_position")
                                .and_then(|v| <(f64, f64)>::try_from(v.clone()).ok())
                                .unwrap_or((bounds.width as f64 / 2.0, bounds.height as f64 / 2.0));
                            let pos_norm = normalize_edge_pos(bounds, &sig_edge, cx, cy);
                            sig_act_id.store(aid, Ordering::SeqCst);
                            sig_acked.store(false, Ordering::SeqCst);
                            sig_capturing.store(true, Ordering::SeqCst);
                            info!("Deskflow cursor crossed '{sig_edge}' edge (aid={aid}, pos={pos_norm:.2})");
                            if let Ok(tx) = sig_tx.read() {
                                let _ = tx.try_send(WeaveMessage::UniversalControl {
                                    action: "enter".into(),
                                    message: String::new(),
                                    edge: opposite_edge(&sig_edge).into(),
                                    pos_norm,
                                });
                            }

                            // Anti-freeze watchdog: if client PC doesn't confirm RemoteDesktop ready
                            // within 1.5s, immediately release cursor back so laptop NEVER freezes!
                            let wd_acked = Arc::clone(&sig_acked);
                            let wd_cap = Arc::clone(&sig_capturing);
                            let wd_aid = Arc::clone(&sig_act_id);
                            let wd_rel = sig_rel_tx.clone();
                            tokio::spawn(async move {
                                tokio::time::sleep(Duration::from_millis(1500)).await;
                                if wd_cap.load(Ordering::SeqCst)
                                    && wd_aid.load(Ordering::SeqCst) == aid
                                    && !wd_acked.load(Ordering::SeqCst)
                                {
                                    warn!("Deskflow client did not ACK enter within 1.5s — auto-releasing cursor to prevent freeze!");
                                    let _ = wd_rel.try_send(pos_norm);
                                }
                            });
                        }
                    }
                    Some(_sig) = deact_stream.next() => {
                        sig_capturing.store(false, Ordering::SeqCst);
                        sig_acked.store(false, Ordering::SeqCst);
                    }
                    Some(pos_norm) = release_rx.recv() => {
                        if sig_capturing.swap(false, Ordering::SeqCst) {
                            sig_acked.store(false, Ordering::SeqCst);
                            // Tell client to release any held keys/mouse buttons immediately
                            if let Ok(tx) = sig_tx.read() {
                                let _ = tx.try_send(WeaveMessage::UniversalControl {
                                    action: "release_keys".into(),
                                    message: String::new(),
                                    edge: String::new(),
                                    pos_norm,
                                });
                            }
                            let aid = sig_act_id.load(Ordering::SeqCst);
                            let (rx, ry) = return_cursor_pos(bounds, &sig_edge, pos_norm);
                            let mut rel_opts: HashMap<&str, Value<'_>> = HashMap::new();
                            rel_opts.insert("activation_id", Value::from(aid));
                            rel_opts.insert("cursor_position", Value::from((rx, ry)));
                            let _ = tokio::time::timeout(
                                Duration::from_millis(500),
                                sig_proxy.call_method("Release", &(ObjectPath::from(sig_sess.clone()), rel_opts)),
                            )
                            .await;
                            info!("Deskflow cursor returned to local PC ({rx:.0}, {ry:.0})");
                        }
                    }
                    else => break,
                }
            }
        });

        // 6. Enable the pointer barrier
        let enable_opts: HashMap<&str, Value<'_>> = HashMap::new();
        proxy
            .call_method("Enable", &(ObjectPath::from(session_path.clone()), enable_opts))
            .await
            .context("InputCapture Enable failed")?;

        let _ = peer_tx
            .send(WeaveMessage::UniversalControl {
                action: "start".into(),
                message: String::new(),
                edge: opposite_edge(&edge).into(),
                pos_norm: 0.5,
            })
            .await;

        let summary = format!(
            "Deskflow active: glide mouse {} to control {peer_name} (ScrollLock / double-Esc returns)",
            edge.to_ascii_uppercase()
        );
        info!("{summary}");

        *self.server.lock().await = Some(ActiveCaptureServer {
            conn,
            ic_proxy: proxy,
            session_path,
            peer_id,
            peer_name,
            edge,
            bounds,
            peer_tx: shared_peer_tx,
            running,
            capturing,
            enter_acked,
            activation_id,
            release_tx,
            signal_task,
            ei_thread: Some(ei_thread),
        });
        Ok(summary)
    }

    pub async fn handle_enter_ack(&self) {
        if let Some(srv) = self.server.lock().await.as_ref() {
            srv.enter_acked.store(true, Ordering::SeqCst);
        }
    }

    /// Called on the Server PC when the Client PC reports the user glided back across the return edge!
    pub async fn handle_peer_leave(&self, pos_norm: f64) {
        if let Some(srv) = self.server.lock().await.as_ref() {
            let _ = srv.release_tx.try_send(pos_norm);
        }
    }

    /// Safety guard: called whenever ANY peer disconnects so neither PC can ever remain stuck!
    pub async fn on_peer_disconnected(&self, peer_id: &str) {
        if let Some(srv) = self.server.lock().await.as_ref() {
            if srv.peer_id == peer_id && srv.capturing.load(Ordering::SeqCst) {
                warn!("Deskflow peer disconnected during capture — releasing local cursor immediately!");
                let _ = srv.release_tx.try_send(0.5);
            }
        }
        if let Some(cli) = self.client.lock().await.as_ref() {
            if cli.server_peer_id == peer_id {
                let _ = cli.cmd_tx.try_send(ClientCmd::ReleaseAllInputs);
            }
        }
    }

    pub async fn stop_server(&self) {
        if let Some(mut srv) = self.server.lock().await.take() {
            if srv.capturing.swap(false, Ordering::SeqCst) {
                let aid = srv.activation_id.load(Ordering::SeqCst);
                let (rx, ry) = return_cursor_pos(srv.bounds, &srv.edge, 0.5);
                let mut rel_opts: HashMap<&str, Value<'_>> = HashMap::new();
                rel_opts.insert("activation_id", Value::from(aid));
                rel_opts.insert("cursor_position", Value::from((rx, ry)));
                let _ = tokio::time::timeout(
                    Duration::from_millis(400),
                    srv.ic_proxy
                        .call_method("Release", &(ObjectPath::from(srv.session_path.clone()), rel_opts)),
                )
                .await;
            }
            srv.running.store(false, Ordering::SeqCst);
            srv.signal_task.abort();
            let empty: HashMap<&str, Value<'_>> = HashMap::new();
            let _ = tokio::time::timeout(
                Duration::from_millis(400),
                srv.ic_proxy
                    .call_method("Disable", &(ObjectPath::from(srv.session_path.clone()), empty)),
            )
            .await;
            if let Ok(b) = zbus::proxy::Builder::<zbus::Proxy<'static>>::new(&srv.conn)
                .destination(PORTAL_BUS)
                .and_then(|b| b.path(srv.session_path.clone()))
                .and_then(|b| b.interface(PORTAL_SESSION_IFACE))
                .map(|b| b.cache_properties(CacheProperties::No))
            {
                if let Ok(p) = b.build().await {
                    let _ = tokio::time::timeout(Duration::from_millis(400), p.call_method("Close", &())).await;
                }
            }
            if let Some(t) = srv.ei_thread.take() {
                let _ = t.join();
            }
            info!("Deskflow server stopped cleanly");
        }
    }

    /// Start **Client Mode** on this PC.
    ///
    /// Fast path: tries kernel `/dev/uinput` first (ZERO Wayland portal "Allow" dialogs! Works on
    /// SDDM/GDM login screens, lock screens, KDE Plasma 6, and GNOME Wayland!).
    /// Fallback: `org.freedesktop.portal.RemoteDesktop` + `ScreenCast` with persistent `restore_token`.
    pub async fn start_client(
        &self,
        server_peer_id: String,
        return_edge: String,
        leave_tx: mpsc::Sender<WeaveMessage>,
    ) -> Result<()> {
        {
            let guard = self.client.lock().await;
            if let Some(existing) = guard.as_ref() {
                if existing.server_peer_id == server_peer_id {
                    return Ok(());
                }
            }
        }
        self.stop_client().await;

        let norm_edge = if return_edge.is_empty() {
            "bottom".to_string()
        } else {
            return_edge.clone()
        };

        // Fast path: Kernel `/dev/uinput` (works on login screen, lock screen & desktop with zero popups!)
        if let Ok(mut uinput) = crate::uinput_injector::UinputInjector::try_new() {
            let (sw, sh) = detect_primary_screen_size().await;
            info!("Deskflow /dev/uinput client ready ({sw:.0}x{sh:.0}, return_edge={norm_edge}, zero portal popups)");

            let in_control = Arc::new(AtomicBool::new(false));
            let (cmd_tx, mut cmd_rx) = mpsc::channel::<ClientCmd>(64);
            let worker_in_ctrl = Arc::clone(&in_control);
            let worker_edge = norm_edge.clone();

            let worker_task = tokio::spawn(async move {
                let mut cur_edge = worker_edge;
                let mut cx = sw / 2.0;
                let mut cy = sh / 2.0;
                let mut edge_overshoot: f64 = 0.0;

                while let Some(first_cmd) = cmd_rx.recv().await {
                    match first_cmd {
                        ClientCmd::Shutdown => {
                            uinput.release_all();
                            break;
                        }
                        ClientCmd::ReleaseAllInputs => {
                            worker_in_ctrl.store(false, Ordering::SeqCst);
                            edge_overshoot = 0.0;
                            uinput.release_all();
                        }
                        ClientCmd::Enter { edge, pos_norm } => {
                            if !edge.is_empty() {
                                cur_edge = edge;
                            }
                            let norm = pos_norm.clamp(0.05, 0.95);
                            edge_overshoot = 0.0;
                            match cur_edge.as_str() {
                                "top" => { cx = norm * sw; cy = 12.0; }
                                "bottom" => { cx = norm * sw; cy = sh - 12.0; }
                                "left" => { cx = 12.0; cy = norm * sh; }
                                "right" => { cx = sw - 12.0; cy = norm * sh; }
                                _ => { cx = sw / 2.0; cy = sh / 2.0; }
                            }
                            uinput.warp_abs_norm(cx / sw, cy / sh);
                            worker_in_ctrl.store(true, Ordering::SeqCst);
                            let _ = leave_tx.try_send(WeaveMessage::UniversalControl {
                                action: "enter_ack".into(),
                                message: String::new(),
                                edge: cur_edge.clone(),
                                pos_norm: norm,
                            });
                        }
                        ClientCmd::Event { kind, mut dx, mut dy, code, state } => {
                            if !worker_in_ctrl.load(Ordering::Relaxed) && kind == "motion" {
                                continue;
                            }
                            match kind.as_str() {
                                "motion" => {
                                    let mut deferred: Option<ClientCmd> = None;
                                    while let Ok(next) = cmd_rx.try_recv() {
                                        match next {
                                            ClientCmd::Event { kind: ref k, dx: ndx, dy: ndy, .. } if k == "motion" => {
                                                dx += ndx;
                                                dy += ndy;
                                            }
                                            other => {
                                                deferred = Some(other);
                                                break;
                                            }
                                        }
                                    }
                                    let raw_x = cx + dx;
                                    let raw_y = cy + dy;
                                    cx = raw_x.clamp(0.0, sw);
                                    cy = raw_y.clamp(0.0, sh);
                                    // 1:1 absolute mapping across 100% of display (zero drift,
                                    // works identically on 1080p/1440p/4K/SDDM/KDE/GNOME!)
                                    uinput.move_abs_norm(cx / sw, cy / sh);

                                    if worker_in_ctrl.load(Ordering::Relaxed) {
                                        let past = match cur_edge.as_str() {
                                            "bottom" => if raw_y > sh && dy > 0.0 { raw_y - sh } else { 0.0 },
                                            "top" => if raw_y < 0.0 && dy < 0.0 { -raw_y } else { 0.0 },
                                            "left" => if raw_x < 0.0 && dx < 0.0 { -raw_x } else { 0.0 },
                                            "right" => if raw_x > sw && dx > 0.0 { raw_x - sw } else { 0.0 },
                                            _ => 0.0,
                                        };
                                        if past > 0.0 {
                                            edge_overshoot += past;
                                        } else {
                                            edge_overshoot = 0.0;
                                        }
                                        if edge_overshoot >= 28.0 {
                                            edge_overshoot = 0.0;
                                            worker_in_ctrl.store(false, Ordering::SeqCst);
                                            uinput.release_all();
                                            let pos_norm = match cur_edge.as_str() {
                                                "top" | "bottom" => (cx / sw).clamp(0.05, 0.95),
                                                _ => (cy / sh).clamp(0.05, 0.95),
                                            };
                                            let _ = leave_tx.try_send(WeaveMessage::UniversalControl {
                                                action: "leave".into(),
                                                message: String::new(),
                                                edge: cur_edge.clone(),
                                                pos_norm,
                                            });
                                        }
                                    }

                                    if let Some(def) = deferred {
                                        match def {
                                            ClientCmd::Event { kind: k, dx: ddx, dy: ddy, code: c, state: s } => match k.as_str() {
                                                "button" => uinput.button(c, s),
                                                "scroll" => uinput.scroll(ddx, ddy),
                                                "key" => uinput.key(c, s),
                                                _ => {}
                                            },
                                            ClientCmd::ReleaseAllInputs => {
                                                worker_in_ctrl.store(false, Ordering::SeqCst);
                                                uinput.release_all();
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                                "button" => uinput.button(code, state),
                                "scroll" => uinput.scroll(dx, dy),
                                "key" => uinput.key(code, state),
                                _ => {}
                            }
                        }
                    }
                }
                uinput.release_all();
                info!("Deskflow /dev/uinput client stopped cleanly");
            });

            *self.client.lock().await = Some(ActiveRemoteClient {
                server_peer_id,
                return_edge: norm_edge,
                in_control,
                cmd_tx,
                worker_task,
            });
            return Ok(());
        }

        // Portal fallback when `/dev/uinput` is not writable by current user:

        let conn = Connection::session()
            .await
            .context("failed to connect to session D-Bus for RemoteDesktop portal")?;
        register_portal_app_id(&conn).await;
        let rd_proxy: zbus::Proxy<'static> = zbus::proxy::Builder::<zbus::Proxy<'static>>::new(&conn)
            .destination(PORTAL_BUS)?
            .path(PORTAL_PATH)?
            .interface(PORTAL_RD_IFACE)?
            .cache_properties(CacheProperties::No)
            .build()
            .await?;

        let mut tokens = load_portal_tokens();

        // 1. CreateSession
        let req_tok = format!("weave_rd_cs_{}", Uuid::new_v4().simple());
        let sess_tok = format!("weave_rd_sess_{}", Uuid::new_v4().simple());
        let mut resp1 = subscribe_portal_request(&conn, &req_tok).await?;
        let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
        opts.insert("handle_token", Value::from(req_tok.as_str()));
        opts.insert("session_handle_token", Value::from(sess_tok.as_str()));

        let _req_path: OwnedObjectPath = rd_proxy.call("CreateSession", &(opts,)).await?;
        let (code, results) = recv_portal_response(&mut resp1).await?;
        if code != 0 {
            return Err(anyhow!("RemoteDesktop CreateSession failed (code {code})"));
        }
        let session_path = extract_session_path(&results)?;

        // 2. SelectDevices (persist_mode=2 + saved restore_token so Ubuntu/KDE NEVER asks again!)
        let req_tok2 = format!("weave_rd_sd_{}", Uuid::new_v4().simple());
        let mut resp2 = subscribe_portal_request(&conn, &req_tok2).await?;
        let mut opts2: HashMap<&str, Value<'_>> = HashMap::new();
        opts2.insert("handle_token", Value::from(req_tok2.as_str()));
        opts2.insert("types", Value::from(3u32));
        opts2.insert("persist_mode", Value::from(2u32));
        if let Some(ref rt) = tokens.remote_desktop {
            opts2.insert("restore_token", Value::from(rt.as_str()));
        }

        let _req_path2: OwnedObjectPath = rd_proxy
            .call("SelectDevices", &(ObjectPath::from(session_path.clone()), opts2))
            .await?;
        let (code2, _) = recv_portal_response(&mut resp2).await?;
        if code2 != 0 {
            return Err(anyhow!("RemoteDesktop SelectDevices failed (code {code2})"));
        }

        // 2b. Attach ScreenCast.SelectSources on the SAME RemoteDesktop session so GNOME & KDE
        // return `streams: [(stream_id, {size: (w, h)})]` and unlock exact-pixel
        // `NotifyPointerMotionAbsolute` (NOTE: per xdg-desktop-portal spec, DO NOT pass
        // persist_mode / restore_token twice on SelectSources when SelectDevices already set them!)
        let mut screencast_attached = false;
        if let Ok(sc_proxy) = zbus::proxy::Builder::<zbus::Proxy<'static>>::new(&conn)
            .destination(PORTAL_BUS)
            .and_then(|b| b.path(PORTAL_PATH))
            .and_then(|b| b.interface(PORTAL_SC_IFACE))
            .map(|b| b.cache_properties(CacheProperties::No))
        {
            if let Ok(sc_proxy) = sc_proxy.build().await {
                let req_sc = format!("weave_sc_ss_{}", Uuid::new_v4().simple());
                if let Ok(mut resp_sc) = subscribe_portal_request(&conn, &req_sc).await {
                    let mut sc_opts: HashMap<&str, Value<'_>> = HashMap::new();
                    sc_opts.insert("handle_token", Value::from(req_sc.as_str()));
                    sc_opts.insert("types", Value::from(1u32)); // MONITOR
                    sc_opts.insert("multiple", Value::from(false));
                    sc_opts.insert("cursor_mode", Value::from(2u32)); // Embedded
                    if sc_proxy
                        .call::<_, _, OwnedObjectPath>(
                            "SelectSources",
                            &(ObjectPath::from(session_path.clone()), sc_opts),
                        )
                        .await
                        .is_ok()
                    {
                        if let Ok((0, _)) = recv_portal_response(&mut resp_sc).await {
                            screencast_attached = true;
                        }
                    }
                }
            }
        }

        // 3. Start (extract & persist restore_token + exact monitor stream_id & size!)
        let req_tok3 = format!("weave_rd_st_{}", Uuid::new_v4().simple());
        let mut resp3 = subscribe_portal_request(&conn, &req_tok3).await?;
        let mut opts3: HashMap<&str, Value<'_>> = HashMap::new();
        opts3.insert("handle_token", Value::from(req_tok3.as_str()));

        let _req_path3: OwnedObjectPath = rd_proxy
            .call("Start", &(ObjectPath::from(session_path.clone()), "", opts3))
            .await?;
        let (code3, res3) = recv_portal_response(&mut resp3).await?;
        if code3 != 0 {
            if tokens.remote_desktop.is_some() {
                tokens.remote_desktop = None;
                save_portal_tokens(&tokens);
            }
            return Err(anyhow!("RemoteDesktop permission declined by user (code {code3})"));
        }

        if let Some(new_tok) = extract_restore_token(&res3) {
            tokens.remote_desktop = Some(new_tok);
            save_portal_tokens(&tokens);
            info!("Saved persistent RemoteDesktop restore_token (auto-approved on future connections!)");
        }

        let stream_info = if screencast_attached {
            extract_screencast_stream(&res3)
        } else {
            None
        };

        let (abs_stream_id, sw, sh) = if let Some((sid, w, h)) = stream_info {
            (Some(sid), w, h)
        } else {
            let (fw, fh) = detect_primary_screen_size().await;
            (None, fw, fh)
        };

        let norm_edge = if return_edge.is_empty() {
            "bottom".to_string()
        } else {
            return_edge
        };
        info!(
            "Deskflow RemoteDesktop client ready ({sw:.0}x{sh:.0}, return_edge={norm_edge}, absolute_stream={abs_stream_id:?})"
        );

        let in_control = Arc::new(AtomicBool::new(false));
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<ClientCmd>(64);
        let worker_in_ctrl = Arc::clone(&in_control);
        let worker_edge = norm_edge.clone();

        let worker_task = tokio::spawn(async move {
            let mut cur_edge = worker_edge;
            let mut cx = sw / 2.0;
            let mut cy = sh / 2.0;
            // Requires a deliberate 28px push past the true monitor edge so touching the bottom
            // dock/panel NEVER accidentally snaps back to the laptop!
            let mut edge_overshoot: f64 = 0.0;
            let mut pressed_keys: HashSet<u32> = HashSet::new();
            let mut pressed_buttons: HashSet<u32> = HashSet::new();
            let sp = ObjectPath::from(session_path.clone());

            while let Some(first_cmd) = cmd_rx.recv().await {
                match first_cmd {
                    ClientCmd::Shutdown => {
                        release_all_held(&rd_proxy, &sp, &mut pressed_keys, &mut pressed_buttons).await;
                        break;
                    }
                    ClientCmd::ReleaseAllInputs => {
                        worker_in_ctrl.store(false, Ordering::SeqCst);
                        edge_overshoot = 0.0;
                        release_all_held(&rd_proxy, &sp, &mut pressed_keys, &mut pressed_buttons).await;
                    }
                    ClientCmd::Enter { edge, pos_norm } => {
                        if !edge.is_empty() {
                            cur_edge = edge;
                        }
                        let norm = pos_norm.clamp(0.05, 0.95);
                        edge_overshoot = 0.0;
                        match cur_edge.as_str() {
                            "top" => {
                                cx = norm * sw;
                                cy = 12.0;
                            }
                            "bottom" => {
                                cx = norm * sw;
                                cy = sh - 12.0;
                            }
                            "left" => {
                                cx = 12.0;
                                cy = norm * sh;
                            }
                            "right" => {
                                cx = sw - 12.0;
                                cy = norm * sh;
                            }
                            _ => {
                                cx = sw / 2.0;
                                cy = sh / 2.0;
                            }
                        }
                        // Warp the REAL Wayland cursor to the exact physical entry coordinate!
                        // Even if the desktop's own mouse was left at the very top of the monitor,
                        // this synchronizes the real visible cursor right to the shared edge!
                        let empty: HashMap<&str, Value<'_>> = HashMap::new();
                        if let Some(sid) = abs_stream_id {
                            let _ = tokio::time::timeout(
                                Duration::from_millis(200),
                                rd_proxy.call_method(
                                    "NotifyPointerMotionAbsolute",
                                    &(sp.clone(), empty, sid, cx, cy),
                                ),
                            )
                            .await;
                        } else {
                            // Relative fallback physical edge-sync: slam cursor to exact corner,
                            // then place it at (cx, cy) so it NEVER gets stuck at top of screen!
                            let _ = tokio::time::timeout(
                                Duration::from_millis(200),
                                rd_proxy.call_method(
                                    "NotifyPointerMotion",
                                    &(sp.clone(), empty.clone(), -(sw * 2.0), -(sh * 2.0)),
                                ),
                            )
                            .await;
                            let _ = tokio::time::timeout(
                                Duration::from_millis(200),
                                rd_proxy.call_method(
                                    "NotifyPointerMotion",
                                    &(sp.clone(), empty, cx, cy),
                                ),
                            )
                            .await;
                        }
                        worker_in_ctrl.store(true, Ordering::SeqCst);
                        // Acknowledge immediately so Server's anti-freeze watchdog knows Client is live!
                        let _ = leave_tx.try_send(WeaveMessage::UniversalControl {
                            action: "enter_ack".into(),
                            message: String::new(),
                            edge: cur_edge.clone(),
                            pos_norm: norm,
                        });
                    }
                    ClientCmd::Event {
                        kind,
                        mut dx,
                        mut dy,
                        code,
                        state,
                    } => {
                        if !worker_in_ctrl.load(Ordering::Relaxed) && kind == "motion" {
                            continue;
                        }
                        let empty: HashMap<&str, Value<'_>> = HashMap::new();
                        match kind.as_str() {
                            "motion" => {
                                // Coalesce any additional back-to-back motion events already queued!
                                let mut deferred: Option<ClientCmd> = None;
                                while let Ok(next) = cmd_rx.try_recv() {
                                    match next {
                                        ClientCmd::Event {
                                            kind: ref k,
                                            dx: ndx,
                                            dy: ndy,
                                            ..
                                        } if k == "motion" => {
                                            dx += ndx;
                                            dy += ndy;
                                        }
                                        other => {
                                            deferred = Some(other);
                                            break;
                                        }
                                    }
                                }

                                let raw_x = cx + dx;
                                let raw_y = cy + dy;
                                cx = raw_x.clamp(0.0, (sw - 1.0).max(1.0));
                                cy = raw_y.clamp(0.0, (sh - 1.0).max(1.0));

                                if let Some(sid) = abs_stream_id {
                                    // Ground-truth absolute positioning: ZERO drift, 100% locked to visible cursor!
                                    let _ = tokio::time::timeout(
                                        Duration::from_millis(200),
                                        rd_proxy.call_method(
                                            "NotifyPointerMotionAbsolute",
                                            &(sp.clone(), empty.clone(), sid, cx, cy),
                                        ),
                                    )
                                    .await;
                                } else {
                                    let _ = tokio::time::timeout(
                                        Duration::from_millis(200),
                                        rd_proxy.call_method(
                                            "NotifyPointerMotion",
                                            &(sp.clone(), empty.clone(), dx, dy),
                                        ),
                                    )
                                    .await;
                                }

                                if worker_in_ctrl.load(Ordering::Relaxed) {
                                    // Accumulate overshoot ONLY while genuinely pressing past the true edge
                                    let past = match cur_edge.as_str() {
                                        "bottom" => if raw_y > sh - 1.0 && dy > 0.0 { raw_y - (sh - 1.0) } else { 0.0 },
                                        "top" => if raw_y < 0.0 && dy < 0.0 { -raw_y } else { 0.0 },
                                        "left" => if raw_x < 0.0 && dx < 0.0 { -raw_x } else { 0.0 },
                                        "right" => if raw_x > sw - 1.0 && dx > 0.0 { raw_x - (sw - 1.0) } else { 0.0 },
                                        _ => 0.0,
                                    };
                                    if past > 0.0 {
                                        edge_overshoot += past;
                                    } else {
                                        edge_overshoot = 0.0;
                                    }

                                    let threshold = if abs_stream_id.is_some() { 26.0 } else { 44.0 };
                                    if edge_overshoot >= threshold {
                                        edge_overshoot = 0.0;
                                        worker_in_ctrl.store(false, Ordering::SeqCst);
                                        release_all_held(&rd_proxy, &sp, &mut pressed_keys, &mut pressed_buttons).await;
                                        let pos_norm = match cur_edge.as_str() {
                                            "top" | "bottom" => (cx / sw).clamp(0.05, 0.95),
                                            _ => (cy / sh).clamp(0.05, 0.95),
                                        };
                                        let _ = leave_tx.try_send(WeaveMessage::UniversalControl {
                                            action: "leave".into(),
                                            message: String::new(),
                                            edge: cur_edge.clone(),
                                            pos_norm,
                                        });
                                    }
                                }

                                if let Some(def) = deferred {
                                    apply_non_motion_cmd(
                                        &rd_proxy,
                                        &sp,
                                        def,
                                        &mut pressed_keys,
                                        &mut pressed_buttons,
                                        &worker_in_ctrl,
                                    )
                                    .await;
                                }
                            }
                            _ => {
                                apply_non_motion_cmd(
                                    &rd_proxy,
                                    &sp,
                                    ClientCmd::Event {
                                        kind,
                                        dx,
                                        dy,
                                        code,
                                        state,
                                    },
                                    &mut pressed_keys,
                                    &mut pressed_buttons,
                                    &worker_in_ctrl,
                                )
                                .await;
                            }
                        }
                    }
                }
            }

            if let Ok(b) = zbus::proxy::Builder::<zbus::Proxy<'static>>::new(&conn)
                .destination(PORTAL_BUS)
                .and_then(|b| b.path(session_path.clone()))
                .and_then(|b| b.interface(PORTAL_SESSION_IFACE))
                .map(|b| b.cache_properties(CacheProperties::No))
            {
                if let Ok(p) = b.build().await {
                    let _ = tokio::time::timeout(Duration::from_millis(400), p.call_method("Close", &())).await;
                }
            }
            info!("Deskflow RemoteDesktop client stopped cleanly");
        });

        *self.client.lock().await = Some(ActiveRemoteClient {
            server_peer_id,
            return_edge: norm_edge,
            in_control,
            cmd_tx,
            worker_task,
        });
        Ok(())
    }

    /// Non-blocking enqueue of `enter` onto the Client injector worker.
    pub async fn handle_client_enter(&self, edge: &str, pos_norm: f64) -> bool {
        if let Some(cli) = self.client.lock().await.as_ref() {
            let _ = cli.cmd_tx.try_send(ClientCmd::Enter {
                edge: edge.to_string(),
                pos_norm,
            });
            true
        } else {
            false
        }
    }

    pub async fn handle_release_keys(&self) {
        if let Some(cli) = self.client.lock().await.as_ref() {
            let _ = cli.cmd_tx.try_send(ClientCmd::ReleaseAllInputs);
        }
    }

    /// Non-blocking enqueue of incoming mouse/keyboard events (NEVER blocks Weave TCP reader!).
    pub async fn enqueue_event(&self, kind: String, dx: f64, dy: f64, code: u32, state: u32) {
        if let Some(cli) = self.client.lock().await.as_ref() {
            let _ = cli.cmd_tx.try_send(ClientCmd::Event {
                kind,
                dx,
                dy,
                code,
                state,
            });
        }
    }

    pub async fn stop_client(&self) {
        if let Some(cli) = self.client.lock().await.take() {
            let _ = cli.cmd_tx.try_send(ClientCmd::Shutdown);
            let _ = tokio::time::timeout(Duration::from_millis(800), cli.worker_task).await;
        }
    }

    pub async fn stop_all(&self) {
        self.stop_server().await;
        self.stop_client().await;
    }

    /// Hot-swaps the active Server's outgoing channel when the peer reconnects (e.g. boot login
    /// screen -> logged-in desktop -> logout screen) and returns `Some(edge)` so the caller can
    /// immediately re-send `UniversalControl { action: "start" }`!
    pub async fn reattach_server_peer(
        &self,
        peer_id: &str,
        new_tx: mpsc::Sender<WeaveMessage>,
    ) -> Option<String> {
        let guard = self.server.lock().await;
        if let Some(srv) = guard.as_ref() {
            if srv.peer_id == peer_id {
                if let Ok(mut slot) = srv.peer_tx.write() {
                    *slot = new_tx;
                }
                return Some(srv.edge.clone());
            }
        }
        None
    }

    pub async fn status_json(&self) -> String {
        if let Some(srv) = self.server.lock().await.as_ref() {
            return serde_json::json!({
                "active": true,
                "role": "server",
                "peer_id": srv.peer_id,
                "peer_name": srv.peer_name,
                "edge": srv.edge,
                "capturing": srv.capturing.load(Ordering::Relaxed),
            })
            .to_string();
        }
        if let Some(cli) = self.client.lock().await.as_ref() {
            return serde_json::json!({
                "active": true,
                "role": "client",
                "peer_id": cli.server_peer_id,
                "peer_name": "",
                "edge": cli.return_edge,
                "capturing": cli.in_control.load(Ordering::Relaxed),
            })
            .to_string();
        }
        serde_json::json!({
            "active": false,
            "role": "off",
            "peer_id": "",
            "peer_name": "",
            "edge": "",
            "capturing": false,
        })
        .to_string()
    }
}

async fn apply_non_motion_cmd(
    rd_proxy: &zbus::Proxy<'_>,
    sp: &ObjectPath<'_>,
    cmd: ClientCmd,
    pressed_keys: &mut HashSet<u32>,
    pressed_buttons: &mut HashSet<u32>,
    in_ctrl: &Arc<AtomicBool>,
) {
    let empty: HashMap<&str, Value<'_>> = HashMap::new();
    match cmd {
        ClientCmd::Event {
            kind,
            dx,
            dy,
            code,
            state,
        } => match kind.as_str() {
            "button" => {
                if state == 1 {
                    pressed_buttons.insert(code);
                } else {
                    pressed_buttons.remove(&code);
                }
                let _ = tokio::time::timeout(
                    Duration::from_millis(200),
                    rd_proxy.call_method("NotifyPointerButton", &(sp.clone(), empty, code as i32, state)),
                )
                .await;
            }
            "scroll" => {
                // `libei` reports scroll deltas in wl_pointer::axis sign convention (+dy = down),
                // whereas xdg-desktop-portal RemoteDesktop.NotifyPointerAxis expects inverted sign
                // (-dy = down) on both KDE KWin and GNOME Mutter!
                let _ = tokio::time::timeout(
                    Duration::from_millis(200),
                    rd_proxy.call_method("NotifyPointerAxis", &(sp.clone(), empty, -dx, -dy)),
                )
                .await;
            }
            "key" => {
                if state == 1 {
                    pressed_keys.insert(code);
                } else {
                    pressed_keys.remove(&code);
                }
                let _ = tokio::time::timeout(
                    Duration::from_millis(200),
                    rd_proxy.call_method("NotifyKeyboardKeycode", &(sp.clone(), empty, code as i32, state)),
                )
                .await;
            }
            _ => {}
        },
        ClientCmd::ReleaseAllInputs => {
            in_ctrl.store(false, Ordering::SeqCst);
            release_all_held(rd_proxy, sp, pressed_keys, pressed_buttons).await;
        }
        _ => {}
    }
}

async fn release_all_held(
    rd_proxy: &zbus::Proxy<'_>,
    sp: &ObjectPath<'_>,
    pressed_keys: &mut HashSet<u32>,
    pressed_buttons: &mut HashSet<u32>,
) {
    let empty: HashMap<&str, Value<'_>> = HashMap::new();
    for btn in pressed_buttons.drain() {
        let _ = tokio::time::timeout(
            Duration::from_millis(150),
            rd_proxy.call_method("NotifyPointerButton", &(sp.clone(), empty.clone(), btn as i32, 0u32)),
        )
        .await;
    }
    for key in pressed_keys.drain() {
        let _ = tokio::time::timeout(
            Duration::from_millis(150),
            rd_proxy.call_method("NotifyKeyboardKeycode", &(sp.clone(), empty.clone(), key as i32, 0u32)),
        )
        .await;
    }
}

/// 125Hz (8ms) motion-coalesced libei receiver loop with 4 guaranteed escape hotkeys:
/// `ScrollLock`, `Pause/Break`, `Ctrl+Alt+Esc`, or rapid double-tap `Esc` (<300ms).
fn run_libei_receiver_loop(
    libei: LibEi,
    eis_fd: c_int,
    running: Arc<AtomicBool>,
    capturing: Arc<AtomicBool>,
    peer_tx: Arc<std::sync::RwLock<mpsc::Sender<WeaveMessage>>>,
    release_tx: mpsc::Sender<f64>,
) {
    let send_peer = |msg: WeaveMessage| {
        if let Ok(tx) = peer_tx.read() {
            let _ = tx.try_send(msg);
        }
    };
    unsafe {
        let ei = (libei.ei_new_receiver)(std::ptr::null_mut());
        if ei.is_null() {
            let _ = close(eis_fd);
            return;
        }
        let cname = CString::new("Weave Universal Control").unwrap();
        (libei.ei_configure_name)(ei, cname.as_ptr());

        if (libei.ei_setup_backend_fd)(ei, eis_fd) != 0 {
            warn!("libei ei_setup_backend_fd failed");
            (libei.ei_unref)(ei);
            return;
        }

        let fd = (libei.ei_get_fd)(ei);
        let mut ctrl_down = false;
        let mut alt_down = false;
        let mut last_esc_press: Option<Instant> = None;

        // 125Hz motion coalescing buffer (prevents 1000Hz gaming mice from flooding network/D-Bus!)
        let mut acc_dx: f64 = 0.0;
        let mut acc_dy: f64 = 0.0;
        let mut last_flush = Instant::now();
        let flush_interval = Duration::from_millis(8);

        let flush_motion = |dx: &mut f64, dy: &mut f64, lf: &mut Instant| {
            if dx.abs() > 0.01 || dy.abs() > 0.01 {
                send_peer(WeaveMessage::InputEvent {
                    kind: "motion".into(),
                    dx: *dx,
                    dy: *dy,
                    code: 0,
                    state: 0,
                });
                *dx = 0.0;
                *dy = 0.0;
                *lf = Instant::now();
            }
        };

        while running.load(Ordering::Relaxed) {
            let poll_ms = if acc_dx != 0.0 || acc_dy != 0.0 { 4 } else { 50 };
            let mut pfd = PollFd {
                fd,
                events: POLLIN,
                revents: 0,
            };
            let rc = poll(&mut pfd, 1, poll_ms);

            if rc > 0 {
                (libei.ei_dispatch)(ei);
                loop {
                    let ev = (libei.ei_get_event)(ei);
                    if ev.is_null() {
                        break;
                    }
                    let etype = (libei.ei_event_get_type)(ev);
                    match etype {
                        EI_EVENT_SEAT_ADDED => {
                            let seat = (libei.ei_event_get_seat)(ev);
                            if !seat.is_null() {
                                (libei.ei_seat_bind_capabilities)(
                                    seat,
                                    EI_DEVICE_CAP_POINTER,
                                    EI_DEVICE_CAP_KEYBOARD,
                                    EI_DEVICE_CAP_BUTTON,
                                    EI_DEVICE_CAP_SCROLL,
                                    0u32,
                                );
                            }
                        }
                        EI_EVENT_DISCONNECT => {
                            (libei.ei_event_unref)(ev);
                            (libei.ei_unref)(ei);
                            return;
                        }
                        EI_EVENT_POINTER_MOTION if capturing.load(Ordering::Relaxed) => {
                            acc_dx += (libei.ei_event_pointer_get_dx)(ev);
                            acc_dy += (libei.ei_event_pointer_get_dy)(ev);
                        }
                        EI_EVENT_BUTTON_BUTTON if capturing.load(Ordering::Relaxed) => {
                            flush_motion(&mut acc_dx, &mut acc_dy, &mut last_flush);
                            let btn = (libei.ei_event_button_get_button)(ev);
                            let press = (libei.ei_event_button_get_is_press)(ev);
                            send_peer(WeaveMessage::InputEvent {
                                kind: "button".into(),
                                dx: 0.0,
                                dy: 0.0,
                                code: btn,
                                state: if press { 1 } else { 0 },
                            });
                        }
                        EI_EVENT_SCROLL_DELTA if capturing.load(Ordering::Relaxed) => {
                            flush_motion(&mut acc_dx, &mut acc_dy, &mut last_flush);
                            let dx = (libei.ei_event_scroll_get_dx)(ev);
                            let dy = (libei.ei_event_scroll_get_dy)(ev);
                            send_peer(WeaveMessage::InputEvent {
                                kind: "scroll".into(),
                                dx,
                                dy,
                                code: 0,
                                state: 0,
                            });
                        }
                        EI_EVENT_SCROLL_DISCRETE if capturing.load(Ordering::Relaxed) => {
                            flush_motion(&mut acc_dx, &mut acc_dy, &mut last_flush);
                            let dx = (libei.ei_event_scroll_get_discrete_dx)(ev) as f64 / 120.0 * 15.0;
                            let dy = (libei.ei_event_scroll_get_discrete_dy)(ev) as f64 / 120.0 * 15.0;
                            send_peer(WeaveMessage::InputEvent {
                                kind: "scroll".into(),
                                dx,
                                dy,
                                code: 0,
                                state: 0,
                            });
                        }
                        EI_EVENT_KEYBOARD_KEY if capturing.load(Ordering::Relaxed) => {
                            let key = (libei.ei_event_keyboard_get_key)(ev);
                            let press = (libei.ei_event_keyboard_get_key_is_press)(ev);
                            if key == KEY_LEFTCTRL || key == KEY_RIGHTCTRL {
                                ctrl_down = press;
                            } else if key == KEY_LEFTALT || key == KEY_RIGHTALT {
                                alt_down = press;
                            }

                            let double_esc = if press && key == KEY_ESC {
                                let now = Instant::now();
                                let hit = last_esc_press
                                    .is_some_and(|prev| now.duration_since(prev) < Duration::from_millis(320));
                                last_esc_press = if hit { None } else { Some(now) };
                                hit
                            } else {
                                false
                            };

                            if press
                                && (key == KEY_SCROLLLOCK
                                    || key == KEY_PAUSE
                                    || double_esc
                                    || (ctrl_down && alt_down && key == KEY_ESC))
                            {
                                acc_dx = 0.0;
                                acc_dy = 0.0;
                                ctrl_down = false;
                                alt_down = false;
                                let _ = release_tx.try_send(0.5);
                            } else {
                                send_peer(WeaveMessage::InputEvent {
                                    kind: "key".into(),
                                    dx: 0.0,
                                    dy: 0.0,
                                    code: key,
                                    state: if press { 1 } else { 0 },
                                });
                            }
                        }
                        _ => {}
                    }
                    (libei.ei_event_unref)(ev);
                }
            }

            if capturing.load(Ordering::Relaxed) && last_flush.elapsed() >= flush_interval {
                flush_motion(&mut acc_dx, &mut acc_dy, &mut last_flush);
            } else if !capturing.load(Ordering::Relaxed) {
                acc_dx = 0.0;
                acc_dy = 0.0;
            }
        }
        (libei.ei_unref)(ei);
    }
}

fn extract_session_path(results: &HashMap<String, OwnedValue>) -> Result<OwnedObjectPath> {
    let val = results.get("session_handle").ok_or_else(|| {
        anyhow!(
            "portal did not return session_handle (keys={:?})",
            results.keys().collect::<Vec<_>>()
        )
    })?;
    if let Ok(p) = OwnedObjectPath::try_from(val.clone()) {
        return Ok(p);
    }
    if let Ok(s) = String::try_from(val.clone()) {
        return Ok(OwnedObjectPath::try_from(s)?);
    }
    Err(anyhow!("unexpected session_handle type: {val:?}"))
}

fn extract_zones_bounds(map: &HashMap<String, OwnedValue>) -> Option<ScreenRect> {
    let val = map.get("zones")?;
    let zones: Vec<(u32, u32, i32, i32)> = val.clone().try_into().ok()?;
    if zones.is_empty() {
        return None;
    }
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    for (w, h, x, y) in zones {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x + w as i32);
        max_y = max_y.max(y + h as i32);
    }
    Some(ScreenRect {
        x: min_x,
        y: min_y,
        width: (max_x - min_x).max(640),
        height: (max_y - min_y).max(480),
    })
}

fn compute_edge_barrier(b: ScreenRect, edge: &str) -> (i32, i32, i32, i32) {
    let x1 = b.x;
    let y1 = b.y;
    let x2 = b.x + b.width;
    let y2 = b.y + b.height;
    match edge {
        "top" => (x1, y1, x2 - 1, y1),
        "bottom" => (x1, y2, x2 - 1, y2),
        "left" => (x1, y1, x1, y2 - 1),
        "right" => (x2, y1, x2, y2 - 1),
        _ => (x1, y1, x2 - 1, y1),
    }
}

fn normalize_edge_pos(b: ScreenRect, edge: &str, cx: f64, cy: f64) -> f64 {
    match edge {
        "top" | "bottom" => ((cx - b.x as f64) / b.width as f64).clamp(0.05, 0.95),
        _ => ((cy - b.y as f64) / b.height as f64).clamp(0.05, 0.95),
    }
}

fn return_cursor_pos(b: ScreenRect, edge: &str, pos_norm: f64) -> (f64, f64) {
    let n = pos_norm.clamp(0.05, 0.95);
    match edge {
        "top" => (b.x as f64 + n * b.width as f64, b.y as f64 + 12.0),
        "bottom" => (
            b.x as f64 + n * b.width as f64,
            (b.y + b.height) as f64 - 12.0,
        ),
        "left" => (b.x as f64 + 12.0, b.y as f64 + n * b.height as f64),
        "right" => (
            (b.x + b.width) as f64 - 12.0,
            b.y as f64 + n * b.height as f64,
        ),
        _ => (b.x as f64 + b.width as f64 / 2.0, b.y as f64 + b.height as f64 / 2.0),
    }
}

fn extract_screencast_stream(map: &HashMap<String, OwnedValue>) -> Option<(u32, f64, f64)> {
    let val = map.get("streams")?;
    let streams: Vec<(u32, HashMap<String, OwnedValue>)> = val.clone().try_into().ok()?;
    let (stream_id, props) = streams.into_iter().next()?;
    let (w, h) = props
        .get("size")
        .and_then(|v| <(i32, i32)>::try_from(v.clone()).ok())
        .map(|(w, h)| (w as f64, h as f64))
        .unwrap_or((1920.0, 1080.0));
    if w >= 640.0 && h >= 480.0 {
        Some((stream_id, w, h))
    } else {
        Some((stream_id, 1920.0, 1080.0))
    }
}

async fn detect_primary_screen_size() -> (f64, f64) {
    // 1. Try KDE Plasma kscreen-doctor (Wayland logical resolution)
    if let Ok(out) = tokio::process::Command::new("kscreen-doctor")
        .arg("-j")
        .output()
        .await
    {
        if let Ok(json) = serde_json::from_slice::<serde_json::Value>(&out.stdout) {
            if let Some(outputs) = json.get("outputs").and_then(|o| o.as_array()) {
                for o in outputs {
                    if o.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false) {
                        if let (Some(w), Some(h)) = (
                            o.pointer("/size/width").and_then(|v| v.as_f64()),
                            o.pointer("/size/height").and_then(|v| v.as_f64()),
                        ) {
                            let scale = o.get("scale").and_then(|v| v.as_f64()).unwrap_or(1.0).max(0.5);
                            if w >= 800.0 && h >= 600.0 {
                                return ((w / scale).round(), (h / scale).round());
                            }
                        }
                    }
                }
            }
        }
    }
    // 2. Try xrandr (GNOME XWayland / X11 fallback)
    if let Ok(out) = tokio::process::Command::new("xrandr")
        .arg("--current")
        .output()
        .await
    {
        let txt = String::from_utf8_lossy(&out.stdout);
        for line in txt.lines() {
            if line.contains('*') {
                if let Some(res) = line.split_whitespace().next() {
                    if let Some((w, h)) = res.split_once('x') {
                        if let (Ok(wf), Ok(hf)) = (w.parse::<f64>(), h.parse::<f64>()) {
                            if wf >= 800.0 && hf >= 600.0 {
                                return (wf, hf);
                            }
                        }
                    }
                }
            }
        }
    }
    (1920.0, 1080.0)
}

async fn subscribe_portal_request(
    conn: &Connection,
    handle_token: &str,
) -> Result<zbus::proxy::SignalStream<'static>> {
    let unique = conn
        .unique_name()
        .ok_or_else(|| anyhow!("D-Bus connection has no unique name"))?;
    let sender = unique.as_str().trim_start_matches(':').replace('.', "_");
    let req_path = format!("/org/freedesktop/portal/desktop/request/{sender}/{handle_token}");
    let req_proxy: zbus::Proxy<'static> = zbus::proxy::Builder::<zbus::Proxy<'static>>::new(conn)
        .destination(PORTAL_BUS)?
        .path(req_path)?
        .interface(PORTAL_REQ_IFACE)?
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    Ok(req_proxy.receive_signal("Response").await?)
}

async fn recv_portal_response(
    stream: &mut zbus::proxy::SignalStream<'static>,
) -> Result<(u32, HashMap<String, OwnedValue>)> {
    let msg = tokio::time::timeout(Duration::from_secs(60), stream.next())
        .await
        .context("timed out waiting for Wayland portal approval")?
        .ok_or_else(|| anyhow!("portal response stream ended"))?;
    let (code, map): (u32, HashMap<String, OwnedValue>) = msg.body().deserialize()?;
    if code != 0 {
        warn!("portal request returned status {code}");
    }
    Ok((code, map))
}
