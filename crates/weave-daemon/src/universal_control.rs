use anyhow::{Context, Result, anyhow};
use futures_util::StreamExt;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_double, c_int, c_void};
use std::os::fd::IntoRawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};
use uuid::Uuid;
use weave_protocol::WeaveMessage;
use zbus::Connection;
use zbus::zvariant::{ObjectPath, OwnedFd, OwnedObjectPath, OwnedValue, Value};

const PORTAL_BUS: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_RD_IFACE: &str = "org.freedesktop.portal.RemoteDesktop";
const PORTAL_IC_IFACE: &str = "org.freedesktop.portal.InputCapture";
const PORTAL_REQ_IFACE: &str = "org.freedesktop.portal.Request";
const PORTAL_SESSION_IFACE: &str = "org.freedesktop.portal.Session";

// Linux evdev keycodes for emergency cursor release
const KEY_ESC: u32 = 1;
const KEY_LEFTCTRL: u32 = 29;
const KEY_RIGHTCTRL: u32 = 97;
const KEY_LEFTALT: u32 = 56;
const KEY_RIGHTALT: u32 = 100;
const KEY_SCROLLLOCK: u32 = 70;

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
    session_path: OwnedObjectPath,
    peer_id: String,
    peer_name: String,
    edge: String,
    bounds: ScreenRect,
    running: Arc<AtomicBool>,
    capturing: Arc<AtomicBool>,
    activation_id: Arc<AtomicU32>,
    signal_task: JoinHandle<()>,
    ei_thread: Option<std::thread::JoinHandle<()>>,
}

// ============================================================================
// Client Side: Wayland Input Injection (`org.freedesktop.portal.RemoteDesktop`)
// ============================================================================
struct ActiveRemoteClient {
    conn: Connection,
    session_path: OwnedObjectPath,
    screen_w: f64,
    screen_h: f64,
    in_control: bool,
    return_edge: String,
    cx: f64,
    cy: f64,
    server_peer_id: String,
}

/// Complete Deskflow-style Seamless Mouse & Keyboard Sharing engine for Wayland
/// (KDE Plasma 6 + GNOME Wayland).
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

    /// Start **Server Mode** on this PC: sets a physical screen-edge pointer barrier (`edge`)
    /// so gliding your mouse off that edge smoothly controls `peer_name`.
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
        let proxy = zbus::Proxy::new(&conn, PORTAL_BUS, PORTAL_PATH, PORTAL_IC_IFACE).await?;

        // 1. CreateSession (pre-subscribe to Request::Response BEFORE invoking to eliminate race!)
        let req_tok = format!("weave_ic_cs_{}", Uuid::new_v4().simple());
        let sess_tok = format!("weave_ic_sess_{}", Uuid::new_v4().simple());
        let mut resp1 = subscribe_portal_request(&conn, &req_tok).await?;

        let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
        opts.insert("handle_token", Value::from(req_tok.as_str()));
        opts.insert("session_handle_token", Value::from(sess_tok.as_str()));
        opts.insert("capabilities", Value::from(3u32));

        let _req_path: OwnedObjectPath = proxy.call("CreateSession", &("", opts)).await?;
        let (code, results) = recv_portal_response(&mut resp1).await?;
        if code != 0 {
            return Err(anyhow!(
                "InputCapture permission declined or unavailable (code {code})"
            ));
        }
        let session_path = extract_session_path(&results)?;
        info!("InputCapture session created: {session_path}");

        // 2. GetZones -> discover exact monitor bounding box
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

        // 3. SetPointerBarriers on the chosen physical screen edge!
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
        let (code3, res3) = recv_portal_response(&mut resp3).await?;
        if code3 != 0 {
            return Err(anyhow!("SetPointerBarriers failed (code {code3})"));
        }
        info!("SetPointerBarriers succeeded for edge='{edge}' pos={barrier_pos:?} res={res3:?}");

        // 4. ConnectToEIS -> attach libei receiver thread!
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
        let activation_id = Arc::new(AtomicU32::new(0));

        let (release_tx, mut release_rx) = mpsc::channel::<()>(4);

        let ei_running = Arc::clone(&running);
        let ei_capturing = Arc::clone(&capturing);
        let ei_peer_tx = peer_tx.clone();
        let ei_thread = std::thread::Builder::new()
            .name("weave-libei-rx".into())
            .spawn(move || {
                run_libei_receiver_loop(
                    libei,
                    eis_raw_fd,
                    ei_running,
                    ei_capturing,
                    ei_peer_tx,
                    release_tx,
                );
            })
            .context("failed to spawn libei receiver thread")?;

        // 5. Subscribe to Activated & Deactivated signals on InputCapture portal
        let sig_conn = conn.clone();
        let sig_sess = session_path.clone();
        let sig_capturing = Arc::clone(&capturing);
        let sig_act_id = Arc::clone(&activation_id);
        let sig_edge = edge.clone();
        let sig_tx = peer_tx.clone();
        let sig_running = Arc::clone(&running);

        let signal_task = tokio::spawn(async move {
            let Ok(ic_proxy) =
                zbus::Proxy::new(&sig_conn, PORTAL_BUS, PORTAL_PATH, PORTAL_IC_IFACE).await
            else {
                return;
            };
            let Ok(mut act_stream) = ic_proxy.receive_signal("Activated").await else {
                return;
            };
            let Ok(mut deact_stream) = ic_proxy.receive_signal("Deactivated").await else {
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
                            sig_capturing.store(true, Ordering::SeqCst);
                            info!("Universal Control cursor crossed '{sig_edge}' edge (aid={aid}, pos={pos_norm:.2}) -> controlling peer");
                            let _ = sig_tx.try_send(WeaveMessage::UniversalControl {
                                action: "enter".into(),
                                message: String::new(),
                                edge: opposite_edge(&sig_edge).into(),
                                pos_norm,
                            });
                        }
                    }
                    Some(_sig) = deact_stream.next() => {
                        sig_capturing.store(false, Ordering::SeqCst);
                        debug!("InputCapture deactivated by compositor");
                    }
                    Some(()) = release_rx.recv() => {
                        sig_capturing.store(false, Ordering::SeqCst);
                        let aid = sig_act_id.load(Ordering::SeqCst);
                        let mut rel_opts: HashMap<&str, Value<'_>> = HashMap::new();
                        rel_opts.insert("activation_id", Value::from(aid));
                        let (rx, ry) = return_cursor_pos(bounds, &sig_edge, 0.5);
                        rel_opts.insert("cursor_position", Value::from((rx, ry)));
                        let _ = ic_proxy
                            .call_method("Release", &(ObjectPath::from(sig_sess.clone()), rel_opts))
                            .await;
                        info!("Universal Control released back to local PC via hotkey");
                    }
                    else => break,
                }
            }
        });

        // 6. Enable the pointer barrier!
        let enable_opts: HashMap<&str, Value<'_>> = HashMap::new();
        proxy
            .call_method("Enable", &(ObjectPath::from(session_path.clone()), enable_opts))
            .await
            .context("InputCapture Enable failed")?;

        // Tell the remote PC to prepare its RemoteDesktop receiver session
        let _ = peer_tx
            .send(WeaveMessage::UniversalControl {
                action: "start".into(),
                message: String::new(),
                edge: opposite_edge(&edge).into(),
                pos_norm: 0.5,
            })
            .await;

        let summary = format!(
            "Deskflow active: glide mouse {} to control {peer_name} (ScrollLock or Ctrl+Alt+Esc returns)",
            edge.to_ascii_uppercase()
        );
        info!("{summary}");

        *self.server.lock().await = Some(ActiveCaptureServer {
            conn,
            session_path,
            peer_id,
            peer_name,
            edge,
            bounds,
            running,
            capturing,
            activation_id,
            signal_task,
            ei_thread: Some(ei_thread),
        });
        Ok(summary)
    }

    /// Called on the Server PC when the Client PC reports the user glided back across the return edge!
    pub async fn handle_peer_leave(&self, pos_norm: f64) {
        let guard = self.server.lock().await;
        let Some(srv) = guard.as_ref() else {
            return;
        };
        if !srv.capturing.swap(false, Ordering::SeqCst) {
            return;
        }
        let aid = srv.activation_id.load(Ordering::SeqCst);
        let (rx, ry) = return_cursor_pos(srv.bounds, &srv.edge, pos_norm);
        if let Ok(ic_proxy) =
            zbus::Proxy::new(&srv.conn, PORTAL_BUS, PORTAL_PATH, PORTAL_IC_IFACE).await
        {
            let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
            opts.insert("activation_id", Value::from(aid));
            opts.insert("cursor_position", Value::from((rx, ry)));
            let _ = ic_proxy
                .call_method(
                    "Release",
                    &(ObjectPath::from(srv.session_path.clone()), opts),
                )
                .await;
            info!("Universal Control cursor glided back from {} ({rx:.0}, {ry:.0})", srv.peer_name);
        }
    }

    pub async fn stop_server(&self) {
        if let Some(mut srv) = self.server.lock().await.take() {
            srv.running.store(false, Ordering::SeqCst);
            srv.capturing.store(false, Ordering::SeqCst);
            srv.signal_task.abort();
            if let Ok(ic_proxy) =
                zbus::Proxy::new(&srv.conn, PORTAL_BUS, PORTAL_PATH, PORTAL_IC_IFACE).await
            {
                let empty: HashMap<&str, Value<'_>> = HashMap::new();
                let _ = ic_proxy
                    .call_method(
                        "Disable",
                        &(ObjectPath::from(srv.session_path.clone()), empty),
                    )
                    .await;
            }
            if let Ok(sess) = zbus::Proxy::new(
                &srv.conn,
                PORTAL_BUS,
                srv.session_path.as_str(),
                PORTAL_SESSION_IFACE,
            )
            .await
            {
                let _ = sess.call_method("Close", &()).await;
            }
            if let Some(t) = srv.ei_thread.take() {
                let _ = t.join();
            }
            info!("Universal Control server stopped");
        }
    }

    /// Start **Client Mode** on this PC (`org.freedesktop.portal.RemoteDesktop`).
    pub async fn start_client(&self, server_peer_id: String, return_edge: String) -> Result<()> {
        {
            let mut guard = self.client.lock().await;
            if let Some(existing) = guard.as_mut() {
                existing.server_peer_id = server_peer_id;
                if !return_edge.is_empty() {
                    existing.return_edge = return_edge;
                }
                return Ok(());
            }
        }

        let conn = Connection::session()
            .await
            .context("failed to connect to session D-Bus for RemoteDesktop portal")?;
        let proxy = zbus::Proxy::new(&conn, PORTAL_BUS, PORTAL_PATH, PORTAL_RD_IFACE).await?;

        // 1. CreateSession
        let req_tok = format!("weave_rd_cs_{}", Uuid::new_v4().simple());
        let sess_tok = format!("weave_rd_sess_{}", Uuid::new_v4().simple());
        let mut resp1 = subscribe_portal_request(&conn, &req_tok).await?;
        let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
        opts.insert("handle_token", Value::from(req_tok.as_str()));
        opts.insert("session_handle_token", Value::from(sess_tok.as_str()));

        let _req_path: OwnedObjectPath = proxy.call("CreateSession", &(opts,)).await?;
        let (code, results) = recv_portal_response(&mut resp1).await?;
        if code != 0 {
            return Err(anyhow!("RemoteDesktop CreateSession failed (code {code})"));
        }
        let session_path = extract_session_path(&results)?;

        // 2. SelectDevices
        let req_tok2 = format!("weave_rd_sd_{}", Uuid::new_v4().simple());
        let mut resp2 = subscribe_portal_request(&conn, &req_tok2).await?;
        let mut opts2: HashMap<&str, Value<'_>> = HashMap::new();
        opts2.insert("handle_token", Value::from(req_tok2.as_str()));
        opts2.insert("types", Value::from(3u32));
        opts2.insert("persist_mode", Value::from(2u32));

        let _req_path2: OwnedObjectPath = proxy
            .call("SelectDevices", &(ObjectPath::from(session_path.clone()), opts2))
            .await?;
        let (code2, _) = recv_portal_response(&mut resp2).await?;
        if code2 != 0 {
            return Err(anyhow!("RemoteDesktop SelectDevices failed (code {code2})"));
        }

        // 3. Start (triggers one-time GNOME/KDE Remote Desktop allow dialog)
        let req_tok3 = format!("weave_rd_st_{}", Uuid::new_v4().simple());
        let mut resp3 = subscribe_portal_request(&conn, &req_tok3).await?;
        let mut opts3: HashMap<&str, Value<'_>> = HashMap::new();
        opts3.insert("handle_token", Value::from(req_tok3.as_str()));

        let _req_path3: OwnedObjectPath = proxy
            .call("Start", &(ObjectPath::from(session_path.clone()), "", opts3))
            .await?;
        let (code3, _) = recv_portal_response(&mut resp3).await?;
        if code3 != 0 {
            return Err(anyhow!("RemoteDesktop permission declined by user (code {code3})"));
        }

        let (sw, sh) = detect_primary_screen_size().await;
        info!("Universal Control RemoteDesktop client active ({sw:.0}x{sh:.0}, return_edge={return_edge})");

        *self.client.lock().await = Some(ActiveRemoteClient {
            conn,
            session_path,
            screen_w: sw,
            screen_h: sh,
            in_control: false,
            return_edge: if return_edge.is_empty() {
                "bottom".into()
            } else {
                return_edge
            },
            cx: sw / 2.0,
            cy: sh / 2.0,
            server_peer_id,
        });
        Ok(())
    }

    /// Called on the Client PC when the Server PC's cursor glides onto this PC's screen!
    pub async fn handle_client_enter(&self, edge: &str, pos_norm: f64) {
        let mut guard = self.client.lock().await;
        let Some(cli) = guard.as_mut() else {
            return;
        };
        if !edge.is_empty() {
            cli.return_edge = edge.to_string();
        }
        let norm = pos_norm.clamp(0.05, 0.95);
        match cli.return_edge.as_str() {
            "top" => {
                cli.cx = norm * cli.screen_w;
                cli.cy = 12.0;
            }
            "bottom" => {
                cli.cx = norm * cli.screen_w;
                cli.cy = cli.screen_h - 12.0;
            }
            "left" => {
                cli.cx = 12.0;
                cli.cy = norm * cli.screen_h;
            }
            "right" => {
                cli.cx = cli.screen_w - 12.0;
                cli.cy = norm * cli.screen_h;
            }
            _ => {
                cli.cx = cli.screen_w / 2.0;
                cli.cy = cli.screen_h / 2.0;
            }
        }
        cli.in_control = true;

        // Nudge OS cursor cleanly toward the entry edge so real cursor aligns with our edge tracker
        if let Ok(proxy) =
            zbus::Proxy::new(&cli.conn, PORTAL_BUS, PORTAL_PATH, PORTAL_RD_IFACE).await
        {
            let sp = ObjectPath::from(cli.session_path.clone());
            let empty: HashMap<&str, Value<'_>> = HashMap::new();
            let (push_x, push_y) = match cli.return_edge.as_str() {
                "bottom" => (0.0, 2000.0),
                "top" => (0.0, -2000.0),
                "left" => (-2000.0, 0.0),
                "right" => (2000.0, 0.0),
                _ => (0.0, 0.0),
            };
            let _ = proxy
                .call_method("NotifyPointerMotion", &(sp, empty, push_x, push_y))
                .await;
        }
    }

    /// Injects an incoming event on the Client PC and returns `Some((server_peer_id, pos_norm))`
    /// when the user glides back across the return edge toward the Server PC!
    pub async fn inject_event(
        &self,
        kind: &str,
        dx: f64,
        dy: f64,
        code: u32,
        state: u32,
    ) -> Option<(String, f64)> {
        let mut guard = self.client.lock().await;
        let cli = guard.as_mut()?;

        let proxy =
            zbus::Proxy::new(&cli.conn, PORTAL_BUS, PORTAL_PATH, PORTAL_RD_IFACE)
                .await
                .ok()?;
        let sp = ObjectPath::from(cli.session_path.clone());
        let empty: HashMap<&str, Value<'_>> = HashMap::new();

        match kind {
            "motion" => {
                let _ = proxy
                    .call_method("NotifyPointerMotion", &(sp, empty, dx, dy))
                    .await;
                if cli.in_control {
                    cli.cx = (cli.cx + dx).clamp(-20.0, cli.screen_w + 20.0);
                    cli.cy = (cli.cy + dy).clamp(-20.0, cli.screen_h + 20.0);

                    let crossed = match cli.return_edge.as_str() {
                        "bottom" => cli.cy > cli.screen_h + 8.0,
                        "top" => cli.cy < -8.0,
                        "left" => cli.cx < -8.0,
                        "right" => cli.cx > cli.screen_w + 8.0,
                        _ => false,
                    };
                    if crossed {
                        cli.in_control = false;
                        let pos_norm = match cli.return_edge.as_str() {
                            "top" | "bottom" => (cli.cx / cli.screen_w).clamp(0.05, 0.95),
                            _ => (cli.cy / cli.screen_h).clamp(0.05, 0.95),
                        };
                        return Some((cli.server_peer_id.clone(), pos_norm));
                    }
                }
            }
            "button" => {
                let _ = proxy
                    .call_method("NotifyPointerButton", &(sp, empty, code as i32, state))
                    .await;
            }
            "scroll" => {
                let _ = proxy
                    .call_method("NotifyPointerAxis", &(sp, empty, dx, dy))
                    .await;
            }
            "key" => {
                let _ = proxy
                    .call_method("NotifyKeyboardKeycode", &(sp, empty, code as i32, state))
                    .await;
            }
            _ => {}
        }
        None
    }

    pub async fn stop_client(&self) {
        if let Some(active) = self.client.lock().await.take() {
            if let Ok(sess) = zbus::Proxy::new(
                &active.conn,
                PORTAL_BUS,
                active.session_path.as_str(),
                PORTAL_SESSION_IFACE,
            )
            .await
            {
                let _ = sess.call_method("Close", &()).await;
            }
            info!("Universal Control RemoteDesktop client stopped");
        }
    }

    pub async fn stop_all(&self) {
        self.stop_server().await;
        self.stop_client().await;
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
                "capturing": cli.in_control,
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

fn run_libei_receiver_loop(
    libei: LibEi,
    eis_fd: c_int,
    running: Arc<AtomicBool>,
    capturing: Arc<AtomicBool>,
    peer_tx: mpsc::Sender<WeaveMessage>,
    release_tx: mpsc::Sender<()>,
) {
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

        while running.load(Ordering::Relaxed) {
            let mut pfd = PollFd {
                fd,
                events: POLLIN,
                revents: 0,
            };
            let rc = poll(&mut pfd, 1, 100);
            if rc <= 0 {
                continue;
            }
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
                        let dx = (libei.ei_event_pointer_get_dx)(ev);
                        let dy = (libei.ei_event_pointer_get_dy)(ev);
                        let _ = peer_tx.try_send(WeaveMessage::InputEvent {
                            kind: "motion".into(),
                            dx,
                            dy,
                            code: 0,
                            state: 0,
                        });
                    }
                    EI_EVENT_BUTTON_BUTTON if capturing.load(Ordering::Relaxed) => {
                        let btn = (libei.ei_event_button_get_button)(ev);
                        let press = (libei.ei_event_button_get_is_press)(ev);
                        let _ = peer_tx.try_send(WeaveMessage::InputEvent {
                            kind: "button".into(),
                            dx: 0.0,
                            dy: 0.0,
                            code: btn,
                            state: if press { 1 } else { 0 },
                        });
                    }
                    EI_EVENT_SCROLL_DELTA if capturing.load(Ordering::Relaxed) => {
                        let dx = (libei.ei_event_scroll_get_dx)(ev);
                        let dy = (libei.ei_event_scroll_get_dy)(ev);
                        let _ = peer_tx.try_send(WeaveMessage::InputEvent {
                            kind: "scroll".into(),
                            dx,
                            dy,
                            code: 0,
                            state: 0,
                        });
                    }
                    EI_EVENT_SCROLL_DISCRETE if capturing.load(Ordering::Relaxed) => {
                        let dx = (libei.ei_event_scroll_get_discrete_dx)(ev) as f64 / 120.0 * 15.0;
                        let dy = (libei.ei_event_scroll_get_discrete_dy)(ev) as f64 / 120.0 * 15.0;
                        let _ = peer_tx.try_send(WeaveMessage::InputEvent {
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
                        if press && (key == KEY_SCROLLLOCK || (ctrl_down && alt_down && key == KEY_ESC)) {
                            let _ = release_tx.try_send(());
                        } else {
                            let _ = peer_tx.try_send(WeaveMessage::InputEvent {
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
        (libei.ei_unref)(ei);
    }
}

/// Properly extracts `session_handle` whether the portal returns `ObjectPath` (`o`) OR `Str` (`s`).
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
        "top" => (b.x as f64 + n * b.width as f64, b.y as f64 + 8.0),
        "bottom" => (
            b.x as f64 + n * b.width as f64,
            (b.y + b.height) as f64 - 8.0,
        ),
        "left" => (b.x as f64 + 8.0, b.y as f64 + n * b.height as f64),
        "right" => (
            (b.x + b.width) as f64 - 8.0,
            b.y as f64 + n * b.height as f64,
        ),
        _ => (b.x as f64 + b.width as f64 / 2.0, b.y as f64 + b.height as f64 / 2.0),
    }
}

async fn detect_primary_screen_size() -> (f64, f64) {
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

/// Pre-subscribes to the predictable Freedesktop Portal `Request::Response` signal path
/// BEFORE calling the portal method (eliminates race conditions on fast responses!).
async fn subscribe_portal_request(
    conn: &Connection,
    handle_token: &str,
) -> Result<zbus::proxy::SignalStream<'static>> {
    let unique = conn
        .unique_name()
        .ok_or_else(|| anyhow!("D-Bus connection has no unique name"))?;
    let sender = unique.as_str().trim_start_matches(':').replace('.', "_");
    let req_path = format!("/org/freedesktop/portal/desktop/request/{sender}/{handle_token}");
    let req_proxy = zbus::Proxy::new(conn, PORTAL_BUS, req_path, PORTAL_REQ_IFACE).await?;
    Ok(req_proxy.receive_signal("Response").await?)
}

async fn recv_portal_response(
    stream: &mut zbus::proxy::SignalStream<'static>,
) -> Result<(u32, HashMap<String, OwnedValue>)> {
    let msg = tokio::time::timeout(std::time::Duration::from_secs(60), stream.next())
        .await
        .context("timed out waiting for Wayland portal approval")?
        .ok_or_else(|| anyhow!("portal response stream ended"))?;
    let (code, map): (u32, HashMap<String, OwnedValue>) = msg.body().deserialize()?;
    if code != 0 {
        warn!("portal request returned status {code}");
    }
    Ok((code, map))
}
