use anyhow::{Context, Result, anyhow};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use std::collections::HashMap;
use std::ffi::{CString, c_int, c_void};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};
use weave_protocol::WeaveMessage;

// ============================================================================
// Linux `inotify` FFI for zero-CPU kernel-event on-demand camera activation!
// Cameras stay 100% OFF until Google Meet / Chrome / Firefox / OBS actually
// opens `/dev/video10` or `/dev/video11`, and shut OFF 1.4s after close.
// ============================================================================
const IN_OPEN: u32 = 0x0000_0020;
const IN_CLOSE_WRITE: u32 = 0x0000_0008;
const IN_CLOSE_NOWRITE: u32 = 0x0000_0010;
const IN_NONBLOCK: c_int = 0o0004000;
const IN_CLOEXEC: c_int = 0o2000000;
const POLLIN: i16 = 0x0001;

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

unsafe extern "C" {
    fn inotify_init1(flags: c_int) -> c_int;
    fn inotify_add_watch(fd: c_int, pathname: *const std::ffi::c_char, mask: u32) -> c_int;
    fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
    fn poll(fds: *mut PollFd, nfds: usize, timeout: c_int) -> c_int;
    fn close(fd: c_int) -> c_int;
}

/// Separate virtual camera slots so Phone & Desktop cameras have distinct names
/// in Google Meet (`Weave Phone Camera` vs `Weave Desktop Webcam`) and NEVER interleave/flash!
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CameraSlot {
    Phone,
    Desktop,
}

impl CameraSlot {
    pub fn from_device_kind(kind: &str) -> Self {
        if kind.eq_ignore_ascii_case("phone") {
            Self::Phone
        } else {
            Self::Desktop
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Phone => "Weave Phone Camera",
            Self::Desktop => "Weave Desktop Webcam",
        }
    }
}

#[derive(Debug, Clone)]
pub enum CameraDemandEvent {
    Start {
        slot: CameraSlot,
        peer_id: String,
        include_mic: bool,
    },
    Stop {
        slot: CameraSlot,
        peer_id: String,
    },
}

struct ActivePipe {
    child: Child,
    stdin: ChildStdin,
    pid: u32,
}

struct SlotState {
    peer_id: String,
    peer_name: String,
    v4l2_path: String,
    include_mic: bool,
    streaming: bool,
    video: ActivePipe,
    audio: Option<ActivePipe>,
    watcher_running: Arc<AtomicBool>,
    _watcher_thread: Option<std::thread::JoinHandle<()>>,
    rx_frames: u64,
}

/// Dual-slot, on-demand Continuity Camera & Desktop Webcam virtual camera bridge.
///
/// Guarantees:
///  1. **Distinct names**: Phone -> `/dev/video10` ("Weave Phone Camera"),
///     Desktop -> `/dev/video11` ("Weave Desktop Webcam").
///  2. **Zero flashing**: Strict per-slot/per-peer ownership — incoming frames are routed
///     ONLY to the slot owned by `from_peer_id`, and two peers never share a live pipe.
///  3. **On-demand power/LED**: Arms `/dev/video10` & `/dev/video11` in zero-CPU standby
///     with 2 dark seed frames so Google Meet/Chrome list them immediately while remote
///     cameras stay OFF; kernel `inotify` starts recording ONLY when an app opens the device,
///     and automatically stops recording 1.4s after the app closes it!
pub struct ContinuityCameraBridge {
    slots: Mutex<HashMap<CameraSlot, SlotState>>,
    total_rx_frames: AtomicU64,
}

impl ContinuityCameraBridge {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            slots: Mutex::new(HashMap::new()),
            total_rx_frames: AtomicU64::new(0),
        })
    }

    /// Arms a virtual camera slot in **zero-CPU standby** so Google Meet / Chrome / OBS
    /// lists it immediately while keeping the remote webcam/phone LED OFF until opened!
    /// Returns `(v4l2_path, already_has_consumer, replaced_peer_id)`.
    pub async fn arm_slot(
        &self,
        slot: CameraSlot,
        peer_id: &str,
        peer_name: &str,
        include_mic: bool,
        demand_tx: mpsc::Sender<CameraDemandEvent>,
    ) -> Result<(String, bool, Option<String>)> {
        let v4l2_dev = find_weave_v4l2_device_for_slot(slot).ok_or_else(|| {
            anyhow!(
                "v4l2loopback virtual camera not loaded — run `sudo ./packaging/setup-camera-module.sh` once"
            )
        })?;
        let v4l2_path = v4l2_dev.to_string_lossy().to_string();

        let mut guard = self.slots.lock().await;

        // If already armed for the exact same peer on this slot, reuse it!
        if let Some(existing) = guard.get(&slot) {
            if existing.peer_id == peer_id && existing.v4l2_path == v4l2_path {
                let busy = has_external_v4l2_consumer(&v4l2_path, existing.video.pid);
                return Ok((v4l2_path, busy, None));
            }
        }

        // Anti-flash guard: if another slot was forced onto the exact same /dev/video10
        // (e.g. user hasn't run dual-camera setup yet), tear down that slot first!
        let mut replaced_peer: Option<String> = None;
        let conflicting: Vec<CameraSlot> = guard
            .iter()
            .filter(|(s, st)| **s == slot || st.v4l2_path == v4l2_path)
            .map(|(s, _)| *s)
            .collect();
        for old_slot in conflicting {
            if let Some(mut old) = guard.remove(&old_slot) {
                old.watcher_running.store(false, Ordering::SeqCst);
                let _ = old.video.child.kill().await;
                if let Some(mut a) = old.audio.take() {
                    let _ = a.child.kill().await;
                }
                if old.streaming && old.peer_id != peer_id {
                    replaced_peer = Some(old.peer_id);
                }
            }
        }

        // Unlock format so ffmpeg configures clean 1920x1080 YUYV
        let _ = Command::new("v4l2-ctl")
            .args(["-d", &v4l2_path, "-c", "keep_format=0", "-c", "sustain_framerate=1"])
            .output()
            .await;

        let (out_w, out_h) = (1920u32, 1080u32);
        let vf = format!(
            "scale={out_w}:{out_h}:force_original_aspect_ratio=decrease:flags=lanczos,pad={out_w}:{out_h}:(ow-iw)/2:(oh-ih)/2"
        );

        let mut child = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-fflags",
                "nobuffer",
                "-flags",
                "low_delay",
                "-use_wallclock_as_timestamps",
                "1",
                "-probesize",
                "8192",
                "-analyzeduration",
                "0",
                "-f",
                "mjpeg",
                "-i",
                "pipe:0",
                "-vf",
                &vf,
                "-fps_mode",
                "passthrough",
                "-pix_fmt",
                "yuyv422",
                "-f",
                "v4l2",
                &v4l2_path,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("failed to spawn ffmpeg v4l2 camera sink on {v4l2_path}"))?;

        let ffmpeg_pid = child.id().unwrap_or(0);
        let mut stdin = child
            .stdin
            .take()
            .context("failed to open stdin pipe to ffmpeg")?;
        if let Some(stderr) = child.stderr.take() {
            let log_path = v4l2_path.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if !line.trim().is_empty() {
                        warn!("camera receiver ffmpeg ({log_path}): {line}");
                    }
                }
            });
        }

        // Write 2 black baseline JPEG seed frames so exclusive_caps=1 immediately advertises
        // pure CAPTURE capability to Google Meet / Chrome / Firefox while remote camera stays OFF!
        if let Some(seed_bytes) = generate_standby_seed_jpeg().await {
            let _ = stdin.write_all(&seed_bytes).await;
            let _ = stdin.flush().await;
        }

        let watcher_running = Arc::new(AtomicBool::new(true));
        let watcher_thread = spawn_v4l2_demand_watcher(
            v4l2_path.clone(),
            ffmpeg_pid,
            slot,
            peer_id.to_string(),
            include_mic,
            Arc::clone(&watcher_running),
            demand_tx,
        );

        let already_busy = has_external_v4l2_consumer(&v4l2_path, ffmpeg_pid);
        info!(
            "Armed {} for {} on {} (standby, consumer_open={already_busy})",
            slot.label(),
            peer_name,
            v4l2_path
        );

        guard.insert(
            slot,
            SlotState {
                peer_id: peer_id.to_string(),
                peer_name: peer_name.to_string(),
                v4l2_path: v4l2_path.clone(),
                include_mic,
                streaming: false,
                video: ActivePipe {
                    child,
                    stdin,
                    pid: ffmpeg_pid,
                },
                audio: None,
                watcher_running,
                _watcher_thread: watcher_thread,
                rx_frames: 0,
            },
        );

        Ok((v4l2_path, already_busy, replaced_peer))
    }

    /// Marks a slot as actively streaming (opens optional mic pipe when live, or closes it on idle).
    pub async fn set_slot_streaming(&self, slot: CameraSlot, peer_id: &str, streaming: bool) {
        let mut guard = self.slots.lock().await;
        let Some(st) = guard.get_mut(&slot) else {
            return;
        };
        if st.peer_id != peer_id {
            return;
        }
        st.streaming = streaming;
        if streaming {
            st.rx_frames = 0;
            if st.include_mic && st.audio.is_none() {
                if let Ok(mut a_child) = Command::new("pw-cat")
                    .args([
                        "--playback",
                        "--raw",
                        "--rate=48000",
                        "--channels=1",
                        "--format=s16",
                        "--media-role=Communication",
                        "-P",
                        "node.name=weave_continuity_mic",
                        "-",
                    ])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                {
                    let apid = a_child.id().unwrap_or(0);
                    if let Some(a_stdin) = a_child.stdin.take() {
                        st.audio = Some(ActivePipe {
                            child: a_child,
                            stdin: a_stdin,
                            pid: apid,
                        });
                    }
                }
            }
        } else {
            // Stop mic pipe and push a clean dark frame so last video frame doesn't freeze in previews
            if let Some(mut a) = st.audio.take() {
                let _ = a.child.kill().await;
            }
            if let Some(seed) = generate_standby_seed_jpeg().await {
                let _ = tokio::time::timeout(
                    Duration::from_millis(80),
                    st.video.stdin.write_all(&seed),
                )
                .await;
            }
        }
    }

    pub async fn push_jpeg_frame_b64(&self, from_peer_id: &str, jpeg_b64: &str) -> Result<()> {
        let bytes = B64.decode(jpeg_b64).context("invalid base64 JPEG frame")?;
        let mut guard = self.slots.lock().await;
        // Route strictly to the slot owned by `from_peer_id` -> ZERO frame interleaving/flashing!
        let Some((slot, st)) = guard
            .iter_mut()
            .find(|(_, st)| st.peer_id == from_peer_id)
        else {
            return Ok(());
        };
        if !st.streaming {
            // Ignore trailing frames after auto-stop so idle camera stays clean black
            return Ok(());
        }
        st.rx_frames += 1;
        self.total_rx_frames.fetch_add(1, Ordering::Relaxed);
        if st.rx_frames == 1 {
            info!(
                "{} receiving live frames from {} ({} bytes)",
                slot.label(),
                st.peer_name,
                bytes.len()
            );
        }
        match tokio::time::timeout(Duration::from_millis(80), st.video.stdin.write_all(&bytes)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                warn!("{} ffmpeg pipe closed: {e}", slot.label());
                st.streaming = false;
            }
            Err(_) => {
                debug!("dropped frame due to backpressure");
            }
        }
        Ok(())
    }

    pub async fn push_pcm16_audio_b64(&self, from_peer_id: &str, pcm16_b64: &str) -> Result<()> {
        let bytes = B64.decode(pcm16_b64).context("invalid base64 PCM audio")?;
        let mut guard = self.slots.lock().await;
        let Some((_, st)) = guard
            .iter_mut()
            .find(|(_, st)| st.peer_id == from_peer_id && st.streaming)
        else {
            return Ok(());
        };
        if let Some(pipe) = st.audio.as_mut() {
            match tokio::time::timeout(Duration::from_millis(40), pipe.stdin.write_all(&bytes)).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    warn!("Continuity Mic audio pipe closed: {e}");
                    st.audio = None;
                }
                Err(_) => {}
            }
        }
        Ok(())
    }

    pub async fn disarm_peer(&self, peer_id: &str) {
        let mut guard = self.slots.lock().await;
        let targets: Vec<CameraSlot> = guard
            .iter()
            .filter(|(_, st)| st.peer_id == peer_id)
            .map(|(s, _)| *s)
            .collect();
        for s in targets {
            if let Some(mut st) = guard.remove(&s) {
                st.watcher_running.store(false, Ordering::SeqCst);
                let _ = st.video.child.kill().await;
                if let Some(mut a) = st.audio.take() {
                    let _ = a.child.kill().await;
                }
                info!("Disarmed {} ({})", s.label(), st.peer_name);
            }
        }
    }

    pub async fn stop(&self) {
        let mut guard = self.slots.lock().await;
        for (slot, mut st) in guard.drain() {
            st.watcher_running.store(false, Ordering::SeqCst);
            let _ = st.video.child.kill().await;
            if let Some(mut a) = st.audio.take() {
                let _ = a.child.kill().await;
            }
            info!("{} stopped", slot.label());
        }
    }

    /// Returns active streaming summary `(peer_id, peer_name, v4l2_path)` if ANY slot is actively live.
    pub async fn active_streaming_info(&self) -> Option<(String, String, String)> {
        let guard = self.slots.lock().await;
        for st in guard.values() {
            if st.streaming {
                return Some((
                    st.peer_id.clone(),
                    st.peer_name.clone(),
                    st.v4l2_path.clone(),
                ));
            }
        }
        None
    }

    /// Returns armed standby devices list `Vec<(label, peer_name, v4l2_path, streaming)>`.
    pub async fn slots_summary(&self) -> Vec<(String, String, String, bool)> {
        let guard = self.slots.lock().await;
        guard
            .iter()
            .map(|(slot, st)| {
                (
                    slot.label().to_string(),
                    st.peer_name.clone(),
                    st.v4l2_path.clone(),
                    st.streaming,
                )
            })
            .collect()
    }

    pub async fn is_active(&self) -> bool {
        self.slots.lock().await.values().any(|s| s.streaming)
    }

    pub async fn is_peer_armed(&self, peer_id: &str) -> bool {
        self.slots.lock().await.values().any(|s| s.peer_id == peer_id)
    }
}

async fn generate_standby_seed_jpeg() -> Option<Vec<u8>> {
    // Emit 8 crisp frames (~48KB > probesize 8192) using valid 0xRRGGBB lavfi syntax so ffmpeg
    // ALWAYS completes probe immediately, opens /dev/video10 & /dev/video11 for output, and flips
    // v4l2loopback (exclusive_caps=1) into Video Capture right away for Google Meet / Chrome / OBS!
    let seed_out = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=0x131315:s=1280x720:r=24",
            "-frames:v",
            "8",
            "-vf",
            "format=yuvj420p",
            "-c:v",
            "mjpeg",
            "-q:v",
            "5",
            "-f",
            "mjpeg",
            "pipe:1",
        ])
        .output()
        .await
        .ok()?;
    if seed_out.status.success() && !seed_out.stdout.is_empty() {
        Some(seed_out.stdout)
    } else {
        None
    }
}

/// Checks `/proc/<pid>/fd/*` once on kernel inotify events to verify whether an external app
/// (Chrome, Google Meet, Firefox/Zen, OBS, Kamoso, Zoom) currently holds `v4l2_path` open.
fn has_external_v4l2_consumer(v4l2_path: &str, ignore_ffmpeg_pid: u32) -> bool {
    let self_pid = std::process::id();
    let target = Path::new(v4l2_path);
    let Ok(proc_entries) = fs::read_dir("/proc") else {
        return false;
    };
    for entry in proc_entries.flatten() {
        let fname = entry.file_name();
        let Some(pid_str) = fname.to_str() else {
            continue;
        };
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };
        if pid == self_pid || pid == ignore_ffmpeg_pid {
            continue;
        }
        let fd_dir = entry.path().join("fd");
        let Ok(fds) = fs::read_dir(fd_dir) else {
            continue;
        };
        for fd_ent in fds.flatten() {
            if let Ok(link) = fs::read_link(fd_ent.path()) {
                if link == target {
                    return true;
                }
            }
        }
    }
    false
}

/// Spawns a zero-CPU kernel `inotify` watcher for a virtual camera device (`/dev/video10` or `/dev/video11`).
/// Automatically requests the peer to START recording when Google Meet / Chrome / OBS opens the camera,
/// and STOP recording 1.4s after all apps close it!
fn spawn_v4l2_demand_watcher(
    v4l2_path: String,
    ffmpeg_pid: u32,
    slot: CameraSlot,
    peer_id: String,
    include_mic: bool,
    running: Arc<AtomicBool>,
    demand_tx: mpsc::Sender<CameraDemandEvent>,
) -> Option<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name(format!("weave-cam-watch-{}", slot.label()))
        .spawn(move || unsafe {
            let ifd = inotify_init1(IN_NONBLOCK | IN_CLOEXEC);
            if ifd < 0 {
                return;
            }
            let Ok(cpath) = CString::new(v4l2_path.as_str()) else {
                let _ = close(ifd);
                return;
            };
            let wd = inotify_add_watch(
                ifd,
                cpath.as_ptr(),
                IN_OPEN | IN_CLOSE_WRITE | IN_CLOSE_NOWRITE,
            );
            if wd < 0 {
                let _ = close(ifd);
                return;
            }

            let mut buf = [0u8; 4096];
            let mut is_demanded = false;

            while running.load(Ordering::Relaxed) {
                let mut pfd = PollFd {
                    fd: ifd,
                    events: POLLIN,
                    revents: 0,
                };
                let rc = poll(&mut pfd, 1, 500);
                if rc <= 0 {
                    continue;
                }
                // Drain all pending inotify events
                while read(ifd, buf.as_mut_ptr() as *mut c_void, buf.len()) > 0 {}

                if !is_demanded {
                    // Wait 350ms so brief Chrome/Firefox device-enumeration probes (<50ms) don't trigger camera LED!
                    std::thread::sleep(Duration::from_millis(350));
                    if !running.load(Ordering::Relaxed) {
                        break;
                    }
                    if has_external_v4l2_consumer(&v4l2_path, ffmpeg_pid) {
                        is_demanded = true;
                        let _ = demand_tx.try_send(CameraDemandEvent::Start {
                            slot,
                            peer_id: peer_id.clone(),
                            include_mic,
                        });
                    }
                } else {
                    // Wait 1.4s debounce before turning OFF camera (handles browser format renegotiation cleanly)
                    std::thread::sleep(Duration::from_millis(1400));
                    if !running.load(Ordering::Relaxed) {
                        break;
                    }
                    if !has_external_v4l2_consumer(&v4l2_path, ffmpeg_pid) {
                        is_demanded = false;
                        let _ = demand_tx.try_send(CameraDemandEvent::Stop {
                            slot,
                            peer_id: peer_id.clone(),
                        });
                    }
                }
            }

            let _ = close(ifd);
        })
        .ok()
}

/// Scans `/sys/class/video4linux/video*/name` for the slot's dedicated Weave virtual camera:
///  - `CameraSlot::Phone`   -> `"Weave Phone Camera"` (`/dev/video10`)
///  - `CameraSlot::Desktop` -> `"Weave Desktop Webcam"` (`/dev/video11`)
/// Falls back cleanly to any `"Weave"` loopback device if only 1 virtual camera is loaded.
pub fn find_weave_v4l2_device_for_slot(slot: CameraSlot) -> Option<PathBuf> {
    let entries = fs::read_dir("/sys/class/video4linux").ok()?;
    let mut all_weave: Vec<(u32, String, PathBuf)> = Vec::new();
    let mut fallback = None;

    for entry in entries.flatten() {
        let dev_name = entry.file_name().to_string_lossy().to_string();
        let idx = dev_name
            .strip_prefix("video")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(999);
        let label = fs::read_to_string(entry.path().join("name"))
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let dev_path = PathBuf::from(format!("/dev/{dev_name}"));
        if label.contains("weave") {
            all_weave.push((idx, label, dev_path));
        } else if label.contains("loopback") || label.contains("dummy") {
            fallback = Some(dev_path);
        }
    }
    all_weave.sort_by_key(|(idx, _, _)| *idx);

    match slot {
        CameraSlot::Phone => {
            if let Some((_, _, p)) = all_weave.iter().find(|(_, l, _)| l.contains("phone")) {
                return Some(p.clone());
            }
            all_weave.first().map(|(_, _, p)| p.clone()).or(fallback)
        }
        CameraSlot::Desktop => {
            if let Some((_, _, p)) = all_weave
                .iter()
                .find(|(_, l, _)| l.contains("desktop") || l.contains("webcam"))
            {
                return Some(p.clone());
            }
            // If 2 Weave cameras exist without desktop label, use the second one
            if all_weave.len() >= 2 {
                return Some(all_weave[1].2.clone());
            }
            all_weave.first().map(|(_, _, p)| p.clone()).or(fallback)
        }
    }
}

/// Scans `/sys/class/video4linux/video*/name` for the first REAL hardware webcam
/// (skipping `v4l2loopback` / `Weave` virtual cameras so we never loop back into ourselves!).
pub fn find_local_hardware_webcam() -> Option<PathBuf> {
    let entries = fs::read_dir("/sys/class/video4linux").ok()?;
    let mut candidates: Vec<(u32, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let dev_name = entry.file_name().to_string_lossy().to_string();
        let Some(idx_str) = dev_name.strip_prefix("video") else {
            continue;
        };
        let Ok(idx) = idx_str.parse::<u32>() else {
            continue;
        };
        let label = fs::read_to_string(entry.path().join("name"))
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if label.contains("weave") || label.contains("loopback") || label.contains("dummy") {
            continue;
        }
        candidates.push((idx, PathBuf::from(format!("/dev/{dev_name}"))));
    }
    candidates.sort_by_key(|(idx, _)| *idx);
    candidates.into_iter().next().map(|(_, p)| p)
}

struct ActiveWebcamSender {
    child: Child,
    task: JoinHandle<()>,
}

/// Captures this Linux PC's real hardware webcam (`/dev/video0`) via `ffmpeg` MJPEG and streams
/// encrypted `WeaveMessage::CameraFrame` packets to another Linux peer's virtual camera!
pub struct LocalWebcamStreamer {
    active: Mutex<Option<ActiveWebcamSender>>,
}

impl LocalWebcamStreamer {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            active: Mutex::new(None),
        })
    }

    pub async fn start(&self, peer_tx: mpsc::Sender<WeaveMessage>) -> Result<()> {
        self.stop().await;

        let cam_dev = find_local_hardware_webcam()
            .ok_or_else(|| anyhow!("no physical hardware webcam found under /dev/video*"))?;
        let cam_path = cam_dev.to_string_lossy().to_string();

        let supports_mjpg = Command::new("v4l2-ctl")
            .args(["-d", &cam_path, "--list-formats-ext"])
            .output()
            .await
            .map(|o| String::from_utf8_lossy(&o.stdout).contains("MJPG"))
            .unwrap_or(false);

        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-nostdin", "-hide_banner", "-loglevel", "warning", "-f", "v4l2"]);
        if supports_mjpg {
            cmd.args([
                "-input_format",
                "mjpeg",
                "-video_size",
                "1280x720",
                "-framerate",
                "30",
                "-i",
                &cam_path,
                "-vf",
                "fps=24,format=yuvj420p",
                "-c:v",
                "mjpeg",
                "-q:v",
                "6",
                "-f",
                "mjpeg",
                "pipe:1",
            ]);
        } else {
            cmd.args([
                "-i",
                &cam_path,
                "-vf",
                "scale=1280:-2,fps=24,format=yuvj420p",
                "-c:v",
                "mjpeg",
                "-q:v",
                "6",
                "-f",
                "mjpeg",
                "pipe:1",
            ]);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .with_context(|| format!("failed to capture webcam {cam_path} via ffmpeg"))?;
        let mut stdout = child
            .stdout
            .take()
            .context("failed to read webcam ffmpeg stdout")?;
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if !line.trim().is_empty() {
                        warn!("webcam sender ffmpeg: {line}");
                    }
                }
            });
        }

        let task = tokio::spawn(async move {
            let mut buf = [0u8; 32768];
            let mut acc: Vec<u8> = Vec::with_capacity(131072);
            let mut sent_count: u64 = 0;

            loop {
                match stdout.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => {
                        acc.extend_from_slice(&buf[..n]);
                        loop {
                            let Some(soi) = acc.windows(2).position(|w| w == [0xFF, 0xD8]) else {
                                if acc.len() > 262_144 {
                                    acc.clear();
                                }
                                break;
                            };
                            if soi > 0 {
                                acc.drain(..soi);
                            }
                            let Some(eoi_rel) = acc[2..].windows(2).position(|w| w == [0xFF, 0xD9])
                            else {
                                break;
                            };
                            let frame_end = 2 + eoi_rel + 2;
                            let frame: Vec<u8> = acc.drain(..frame_end).collect();
                            sent_count += 1;
                            if sent_count == 1 {
                                info!("Webcam streamer encoded first frame ({} bytes)", frame.len());
                            }
                            let _ = peer_tx.try_send(WeaveMessage::CameraFrame {
                                seq: sent_count,
                                jpeg_b64: B64.encode(&frame),
                                width: 1280,
                                height: 720,
                                rotation: 0,
                            });
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        *self.active.lock().await = Some(ActiveWebcamSender { child, task });
        info!("Streaming local hardware webcam ({cam_path}) to peer");
        Ok(())
    }

    pub async fn stop(&self) {
        if let Some(mut s) = self.active.lock().await.take() {
            s.task.abort();
            let _ = s.child.kill().await;
            info!("Local hardware webcam sharing stopped");
        }
    }

    pub async fn is_active(&self) -> bool {
        self.active.lock().await.is_some()
    }
}
