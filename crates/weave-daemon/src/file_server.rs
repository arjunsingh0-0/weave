use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::RwLock;
use tracing::{info, warn};
use uuid::Uuid;
use weave_protocol::SecureStream;

pub const LINUX_FILE_SERVER_PORT: u16 = 42422;
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
const MAX_REQUEST_BYTES: usize = 16 * 1024;

#[derive(Clone)]
struct MediaEntry {
    id: i64,
    album: String,
    name: String,
    size_bytes: u64,
    mime_type: String,
    modified_epoch_secs: i64,
    is_video: bool,
}

/// High-speed authenticated binary HTTP file & photo album server for Linux-to-Linux `~/Weave`!
///
/// Implements the exact same `/albums`, `/album`, `/downloads`, `/media`, `/download` wire API as
/// Android's `WeaveFileServer.kt` inside `SecureStream` (keyed by a per-run 256-bit token), so
/// CachyOS Dolphin and Ubuntu GNOME Files browse each other's `~/Pictures` and `~/Downloads`
/// with native thumbnails at full gigabit/Wi-Fi speed!
pub struct LinuxFileServer {
    pub port: u16,
    pub token: String,
    index: RwLock<HashMap<i64, PathBuf>>,
}

impl LinuxFileServer {
    pub async fn start() -> Option<Arc<Self>> {
        let listener = match TcpListener::bind(("0.0.0.0", LINUX_FILE_SERVER_PORT)).await {
            Ok(l) => l,
            Err(_) => match TcpListener::bind(("0.0.0.0", 0)).await {
                Ok(l) => l,
                Err(e) => {
                    warn!("failed to bind LinuxFileServer: {e}");
                    return None;
                }
            },
        };
        let port = listener.local_addr().ok()?.port();
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let srv = Arc::new(Self {
            port,
            token,
            index: RwLock::new(HashMap::new()),
        });
        info!("Linux-to-Linux binary file server active on 0.0.0.0:{port}");

        let srv_loop = Arc::clone(&srv);
        tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((sock, _)) => {
                        let s = Arc::clone(&srv_loop);
                        tokio::spawn(async move {
                            let _ = s.handle_client(sock).await;
                        });
                    }
                    Err(e) => warn!("LinuxFileServer accept error: {e}"),
                }
            }
        });
        Some(srv)
    }

    async fn handle_client(&self, sock: TcpStream) -> anyhow::Result<()> {
        // Only a peer holding our token can produce a request that decrypts.
        let (mut stream, request) =
            tokio::time::timeout(REQUEST_TIMEOUT, read_request(sock, &self.token)).await??;
        self.respond(&mut stream, &request).await?;
        stream.finish().await
    }

    async fn respond(
        &self,
        out: &mut SecureStream<TcpStream>,
        request: &str,
    ) -> anyhow::Result<()> {
        let mut parts = request.split_whitespace();
        let method = parts.next().unwrap_or("GET").to_string();
        let target = parts.next().unwrap_or("/").to_string();

        let (path, query_str) = target.split_once('?').unwrap_or((&target, ""));
        let query = parse_query(query_str);
        let head_only = method.eq_ignore_ascii_case("HEAD");

        match path {
            "/albums" => {
                let entries = self.scan_pictures_and_index().await;
                let mut counts: HashMap<String, u32> = HashMap::new();
                for e in entries {
                    *counts.entry(e.album).or_insert(0) += 1;
                }
                let mut sorted: Vec<(String, u32)> = counts.into_iter().collect();
                sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                let json: Vec<serde_json::Value> = sorted
                    .into_iter()
                    .map(|(name, count)| serde_json::json!({ "name": name, "count": count }))
                    .collect();
                let body = serde_json::to_vec(&json)?;
                write_response(out, "200 OK", "application/json; charset=utf-8", &body).await?;
            }
            "/album" => {
                let album_name = query.get("name").cloned().unwrap_or_default();
                let entries = self.scan_pictures_and_index().await;
                let json: Vec<serde_json::Value> = entries
                    .into_iter()
                    .filter(|e| e.album == album_name)
                    .map(|e| {
                        serde_json::json!({
                            "id": e.id,
                            "name": e.name,
                            "size_bytes": e.size_bytes,
                            "mime_type": e.mime_type,
                            "modified_epoch_secs": e.modified_epoch_secs,
                            "is_video": e.is_video,
                        })
                    })
                    .collect();
                let body = serde_json::to_vec(&json)?;
                write_response(out, "200 OK", "application/json; charset=utf-8", &body).await?;
            }
            "/downloads" => {
                let dl_dir = dirs::download_dir().unwrap_or_else(|| PathBuf::from("."));
                let mut items = Vec::new();
                if let Ok(rd) = fs::read_dir(&dl_dir) {
                    for entry in rd.flatten() {
                        let p = entry.path();
                        let Ok(meta) = entry.metadata() else { continue };
                        if !meta.is_file() {
                            continue;
                        }
                        let name = entry.file_name().to_string_lossy().to_string();
                        let mtime = meta
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_secs() as i64)
                            .unwrap_or(0);
                        items.push(serde_json::json!({
                            "id": 0,
                            "name": name,
                            "size_bytes": meta.len(),
                            "mime_type": guess_mime(&p),
                            "modified_epoch_secs": mtime,
                            "is_video": false,
                        }));
                    }
                }
                let body = serde_json::to_vec(&items)?;
                write_response(out, "200 OK", "application/json; charset=utf-8", &body).await?;
            }
            "/media" => {
                let id = query.get("id").and_then(|s| s.parse::<i64>().ok());
                let file_path = match id {
                    Some(i) => self.index.read().await.get(&i).cloned(),
                    None => None,
                };
                if let Some(p) = file_path {
                    stream_file(out, &p, head_only).await?;
                } else {
                    write_response(out, "404 Not Found", "text/plain", b"not found").await?;
                }
            }
            "/download" => {
                let raw_name = query.get("name").cloned().unwrap_or_default();
                let safe_name = Path::new(&raw_name)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                let dl_dir = dirs::download_dir().unwrap_or_else(|| PathBuf::from("."));
                let p = dl_dir.join(safe_name);
                if !safe_name.is_empty() && p.is_file() {
                    stream_file(out, &p, head_only).await?;
                } else {
                    write_response(out, "404 Not Found", "text/plain", b"not found").await?;
                }
            }
            _ => {
                write_response(out, "404 Not Found", "text/plain", b"not found").await?;
            }
        }
        Ok(())
    }

    async fn scan_pictures_and_index(&self) -> Vec<MediaEntry> {
        let pic_dir = dirs::picture_dir().unwrap_or_else(|| PathBuf::from("."));
        let mut entries = Vec::new();
        let mut map = HashMap::new();

        collect_dir(&pic_dir, "Pictures", &mut entries, &mut map);
        if let Ok(rd) = fs::read_dir(&pic_dir) {
            for entry in rd.flatten() {
                let sub = entry.path();
                if sub.is_dir() {
                    let album = entry.file_name().to_string_lossy().to_string();
                    if !album.starts_with('.') {
                        collect_dir(&sub, &album, &mut entries, &mut map);
                    }
                }
            }
        }
        entries.sort_by(|a, b| b.modified_epoch_secs.cmp(&a.modified_epoch_secs));
        *self.index.write().await = map;
        entries
    }
}

async fn read_request(
    sock: TcpStream,
    token: &str,
) -> anyhow::Result<(SecureStream<TcpStream>, String)> {
    let mut stream = SecureStream::accept(sock, token).await?;
    let mut raw = Vec::new();
    while !raw.ends_with(b"\r\n\r\n") {
        let Some(chunk) = stream.read_chunk().await? else {
            break;
        };
        raw.extend_from_slice(&chunk);
        if raw.len() > MAX_REQUEST_BYTES {
            anyhow::bail!("request too large");
        }
    }
    Ok((stream, String::from_utf8_lossy(&raw).into_owned()))
}

fn collect_dir(
    dir: &Path,
    album: &str,
    out: &mut Vec<MediaEntry>,
    index: &mut HashMap<i64, PathBuf>,
) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let id = stable_path_id(&path);
        let mime = guess_mime(&path);
        let is_video = mime.starts_with("video/");
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        index.insert(id, path);
        out.push(MediaEntry {
            id,
            album: album.to_string(),
            name,
            size_bytes: meta.len(),
            mime_type: mime,
            modified_epoch_secs: mtime,
            is_video,
        });
    }
}

fn stable_path_id(p: &Path) -> i64 {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(p.to_string_lossy().as_bytes());
    let mut b = [0u8; 8];
    b.copy_from_slice(&hash[0..8]);
    (u64::from_be_bytes(b) & 0x7FFF_FFFF_FFFF_FFFF) as i64
}

fn guess_mime(p: &Path) -> String {
    match p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
    .to_string()
}

async fn write_response(
    out: &mut SecureStream<TcpStream>,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> anyhow::Result<()> {
    let hdr = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    out.write_all(hdr.as_bytes()).await?;
    out.write_all(body).await?;
    Ok(())
}

async fn stream_file(
    out: &mut SecureStream<TcpStream>,
    path: &Path,
    head_only: bool,
) -> anyhow::Result<()> {
    let meta = tokio::fs::metadata(path).await?;
    let mime = guess_mime(path);
    let hdr = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        meta.len()
    );
    out.write_all(hdr.as_bytes()).await?;
    if !head_only {
        let mut f = tokio::fs::File::open(path).await?;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = f.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).await?;
        }
    }
    Ok(())
}

fn parse_query(q: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(percent_decode(k), percent_decode(v));
        }
    }
    map
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}
