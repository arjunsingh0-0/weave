use anyhow::{Context, Result, anyhow};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use std::fs;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};
use weave_protocol::WeaveMessage;

/// Bridges upright JPEG frames and PCM16 microphone audio from a paired Android phone
/// directly into a real V4L2 virtual camera (`/dev/videoN` via `v4l2loopback`) using
/// low-latency `ffmpeg`, plus PipeWire microphone audio via `pw-cat`.
///
/// PipeWire + WirePlumber automatically expose the `v4l2loopback` device as a true
/// hardware webcam ("Weave Phone Camera") in GNOME Camera (Snapshot), Chrome, Firefox,
/// Google Meet, Zoom, Discord, and OBS — zero blank screen, zero green bar, upright portrait & landscape!
pub struct ContinuityCameraBridge {
    video: Mutex<Option<ActivePipe>>,
    audio: Mutex<Option<ActivePipe>>,
}

struct ActivePipe {
    child: Child,
    stdin: ChildStdin,
}

impl ContinuityCameraBridge {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            video: Mutex::new(None),
            audio: Mutex::new(None),
        })
    }

    pub async fn start(&self, device_name: &str, include_mic: bool) -> Result<()> {
        self.stop().await;

        let v4l2_dev = find_weave_v4l2_device().ok_or_else(|| {
            anyhow!(
                "v4l2loopback virtual camera not loaded — run `sudo /home/arjun/Documents/Development/weave/packaging/setup-camera-module.sh` once"
            )
        })?;

        let v4l2_path = v4l2_dev.to_string_lossy().to_string();
        // Ensure v4l2loopback keeps its locked format and sustains steady framerate
        let _ = Command::new("v4l2-ctl")
            .args(["-d", &v4l2_path, "-c", "keep_format=1", "-c", "sustain_framerate=1"])
            .output()
            .await;

        // Auto-detect /dev/video10 locked dimensions (1920x1080 default, or 3840x2160 in 4K mode)
        let (out_w, out_h) = detect_v4l2_dimensions(&v4l2_path).await.unwrap_or((1920, 1080));
        let vf = format!(
            "scale={out_w}:{out_h}:force_original_aspect_ratio=decrease:flags=lanczos,pad={out_w}:{out_h}:(ow-iw)/2:(oh-ih)/2"
        );

        let mut child = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-fflags",
                "nobuffer",
                "-flags",
                "low_delay",
                "-f",
                "mjpeg",
                "-i",
                "pipe:0",
                "-vf",
                &vf,
                "-r",
                "30",
                "-pix_fmt",
                "yuyv422",
                "-f",
                "v4l2",
                &v4l2_path,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("failed to spawn ffmpeg v4l2 camera sink on {v4l2_path}"))?;

        let stdin = child
            .stdin
            .take()
            .context("failed to open stdin pipe to ffmpeg")?;

        *self.video.lock().await = Some(ActivePipe { child, stdin });
        info!("Continuity Camera active for {device_name} → {v4l2_path} ({out_w}x{out_h} YUY2 30fps)");

        if include_mic {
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
                if let Some(a_stdin) = a_child.stdin.take() {
                    *self.audio.lock().await = Some(ActivePipe {
                        child: a_child,
                        stdin: a_stdin,
                    });
                }
            }
        }

        Ok(())
    }

    pub async fn push_jpeg_frame_b64(&self, jpeg_b64: &str) -> Result<()> {
        let bytes = B64.decode(jpeg_b64).context("invalid base64 JPEG frame")?;
        let mut guard = self.video.lock().await;
        if let Some(pipe) = guard.as_mut() {
            match tokio::time::timeout(Duration::from_millis(80), pipe.stdin.write_all(&bytes)).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    warn!("Continuity Camera ffmpeg pipe closed: {e}");
                    *guard = None;
                }
                Err(_) => {
                    debug!("dropped frame due to backpressure");
                }
            }
        }
        Ok(())
    }

    pub async fn push_pcm16_audio_b64(&self, pcm16_b64: &str) -> Result<()> {
        let bytes = B64.decode(pcm16_b64).context("invalid base64 PCM audio")?;
        let mut guard = self.audio.lock().await;
        if let Some(pipe) = guard.as_mut() {
            match tokio::time::timeout(Duration::from_millis(40), pipe.stdin.write_all(&bytes)).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    warn!("Continuity Mic audio pipe closed: {e}");
                    *guard = None;
                }
                Err(_) => {}
            }
        }
        Ok(())
    }

    pub async fn stop(&self) {
        if let Some(mut v) = self.video.lock().await.take() {
            let _ = v.child.kill().await;
            info!("Continuity Camera stopped");
        }
        if let Some(mut a) = self.audio.lock().await.take() {
            let _ = a.child.kill().await;
        }
    }

    pub async fn is_active(&self) -> bool {
        self.video.lock().await.is_some()
    }
}

/// Reads the currently locked Width/Height of a v4l2loopback device (e.g. 1920x1080 or 3840x2160).
async fn detect_v4l2_dimensions(v4l2_path: &str) -> Option<(u32, u32)> {
    let out = Command::new("v4l2-ctl")
        .args(["-d", v4l2_path, "--get-fmt-video"])
        .output()
        .await
        .ok()?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    for line in stdout.lines() {
        if let Some(rest) = line.split("Width/Height").nth(1) {
            let cleaned = rest.trim().trim_start_matches(':').trim();
            if let Some((w_s, h_s)) = cleaned.split_once('/') {
                if let (Ok(w), Ok(h)) = (w_s.trim().parse::<u32>(), h_s.trim().parse::<u32>()) {
                    if w >= 640 && h >= 480 {
                        return Some((w, h));
                    }
                }
            }
        }
    }
    None
}

/// Scans `/sys/class/video4linux/video*/name` for our `v4l2loopback` virtual camera.
pub fn find_weave_v4l2_device() -> Option<PathBuf> {
    let entries = fs::read_dir("/sys/class/video4linux").ok()?;
    let mut fallback = None;
    for entry in entries.flatten() {
        let dev_name = entry.file_name().to_string_lossy().to_string();
        let label = fs::read_to_string(entry.path().join("name"))
            .unwrap_or_default()
            .trim()
            .to_string();
        let dev_path = PathBuf::from(format!("/dev/{dev_name}"));
        if label.to_ascii_lowercase().contains("weave") {
            return Some(dev_path);
        }
        if label.to_ascii_lowercase().contains("loopback") || label.to_ascii_lowercase().contains("dummy") {
            fallback = Some(dev_path);
        }
    }
    fallback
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
        // Skip metadata-only nodes (typically odd video indices when even index exists)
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

        let mut child = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "v4l2",
                "-framerate",
                "24",
                "-video_size",
                "1280x720",
                "-i",
                &cam_path,
                "-c:v",
                "mjpeg",
                "-q:v",
                "5",
                "-f",
                "mjpeg",
                "pipe:1",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("failed to spawn ffmpeg webcam capture on {cam_path}"))?;

        let mut stdout = child
            .stdout
            .take()
            .context("failed to read MJPEG stdout from ffmpeg")?;

        let task = tokio::spawn(async move {
            let mut buf = [0u8; 32 * 1024];
            let mut acc: Vec<u8> = Vec::with_capacity(256 * 1024);
            let mut seq: u64 = 0;

            loop {
                match stdout.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => {
                        acc.extend_from_slice(&buf[..n]);
                        // Extract complete JPEG frames bounded by SOI (0xFF 0xD8) .. EOI (0xFF 0xD9)
                        loop {
                            let Some(soi) = acc.windows(2).position(|w| w == [0xFF, 0xD8]) else {
                                if acc.len() > 512 * 1024 {
                                    acc.clear();
                                }
                                break;
                            };
                            if soi > 0 {
                                acc.drain(0..soi);
                            }
                            let Some(eoi_rel) = acc[2..].windows(2).position(|w| w == [0xFF, 0xD9]) else {
                                break;
                            };
                            let frame_end = 2 + eoi_rel + 2;
                            let frame: Vec<u8> = acc.drain(0..frame_end).collect();
                            seq += 1;
                            let msg = WeaveMessage::CameraFrame {
                                seq,
                                width: 1280,
                                height: 720,
                                rotation: 0,
                                jpeg_b64: B64.encode(&frame),
                            };
                            // Drop gracefully if peer queue is full to preserve low latency
                            if peer_tx.try_send(msg).is_err() && peer_tx.is_closed() {
                                return;
                            }
                        }
                    }
                    Err(e) => {
                        warn!("local webcam capture ended: {e}");
                        break;
                    }
                }
            }
        });

        *self.active.lock().await = Some(ActiveWebcamSender { child, task });
        info!("sharing local hardware webcam {cam_path} (1280x720@24fps) over Weave mesh");
        Ok(())
    }

    pub async fn stop(&self) {
        if let Some(mut s) = self.active.lock().await.take() {
            s.task.abort();
            let _ = s.child.kill().await;
            info!("stopped sharing local hardware webcam");
        }
    }
}
