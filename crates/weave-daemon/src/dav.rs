use anyhow::{Result, anyhow};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;
use tokio::sync::RwLock;
use tracing::{debug, info, warn};

use weave_protocol::SecureStream;

use crate::state::{PeerFileServerEndpoint, WeaveCore};

pub const WEBDAV_PORT: u16 = 42429;

#[derive(Debug, Clone, Deserialize)]
struct AlbumEntry {
    name: String,
    #[allow(dead_code)]
    count: u32,
}

#[derive(Debug, Clone, Deserialize)]
struct MediaItem {
    id: i64,
    name: String,
    size_bytes: u64,
    mime_type: String,
    modified_epoch_secs: i64,
    is_video: bool,
}

struct CachedAlbums {
    fetched_at: Instant,
    albums: Vec<AlbumEntry>,
}

struct CachedItems {
    fetched_at: Instant,
    items: Vec<MediaItem>,
}

/// Loopback-only WebDAV server (`dav://127.0.0.1:42429/`) exposing connected Weave devices
/// natively inside GNOME Files (Nautilus) organized by real phone albums:
///
///   Weave Devices /
///     └── motorola edge 70 fusion /
///           ├── Photos /
///           │     ├── Camera /
///           │     ├── Screenshots /
///           │     ├── WhatsApp Images /
///           │     └── ...
///           └── Downloads /
///
/// Streams binary photo & video bytes directly from the phone's authenticated multi-threaded
/// port-42422 server with zero Base64/JSON overhead so Nautilus thumbnails and full files fly.
pub struct WeaveDavServer {
    core: Arc<WeaveCore>,
    albums_cache: RwLock<HashMap<String, CachedAlbums>>,
    items_cache: RwLock<HashMap<(String, String), CachedItems>>,
}

impl WeaveDavServer {
    pub fn spawn(core: Arc<WeaveCore>) {
        let server = Arc::new(Self {
            core,
            albums_cache: RwLock::new(HashMap::new()),
            items_cache: RwLock::new(HashMap::new()),
        });

        tokio::spawn(async move {
            let addr = format!("127.0.0.1:{WEBDAV_PORT}");
            let listener = match TcpListener::bind(&addr).await {
                Ok(l) => l,
                Err(e) => {
                    warn!("WebDAV server failed to bind {addr}: {e}");
                    return;
                }
            };
            info!("Native Nautilus WebDAV bridge listening on dav://{addr}/");
            ensure_nautilus_bookmark();

            loop {
                match listener.accept().await {
                    Ok((sock, _)) => {
                        let srv = Arc::clone(&server);
                        tokio::spawn(async move {
                            let _ = srv.handle_connection(sock).await;
                        });
                    }
                    Err(e) => warn!("WebDAV accept error: {e}"),
                }
            }
        });
    }

    pub async fn mount_in_gvfs() {
        let uri = format!("dav://127.0.0.1:{WEBDAV_PORT}/");
        let _ = Command::new("gio").args(["mount", &uri]).output().await;
    }

    async fn handle_connection(self: &Arc<Self>, mut stream: TcpStream) -> Result<()> {
        let mut buf = vec![0u8; 16 * 1024];
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            return Ok(());
        }
        let req_str = String::from_utf8_lossy(&buf[..n]);
        let mut lines = req_str.lines();
        let Some(first_line) = lines.next() else {
            return Ok(());
        };
        let parts: Vec<&str> = first_line.split_whitespace().collect();
        if parts.len() < 2 {
            return Ok(());
        }
        let method = parts[0];
        let raw_path = parts[1].split('?').next().unwrap_or("/");
        let mut depth = "1";
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("Depth") {
                    depth = v.trim();
                }
            }
        }

        let decoded = percent_decode(raw_path);
        let segments: Vec<&str> = decoded
            .trim_matches('/')
            .split('/')
            .filter(|s| !s.is_empty())
            .collect();
        debug!("WebDAV {method} /{:?} (Depth: {depth})", segments);

        match method {
            "OPTIONS" => {
                let resp = "HTTP/1.1 200 OK\r\n\
                    DAV: 1\r\n\
                    Allow: OPTIONS, PROPFIND, GET, HEAD\r\n\
                    Content-Length: 0\r\n\
                    Connection: close\r\n\r\n";
                stream.write_all(resp.as_bytes()).await?;
            }
            "PROPFIND" => {
                self.handle_propfind(&mut stream, &segments, depth).await?;
            }
            "GET" | "HEAD" => {
                self.handle_get(&mut stream, &segments, method == "HEAD").await?;
            }
            _ => {
                let resp = "HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                stream.write_all(resp.as_bytes()).await?;
            }
        }
        let _ = stream.flush().await;
        Ok(())
    }

    async fn handle_propfind(
        &self,
        stream: &mut TcpStream,
        segments: &[&str],
        depth: &str,
    ) -> Result<()> {
        let mut xml = String::from(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<D:multistatus xmlns:D=\"DAV:\">\n",
        );

        match segments {
            // `/` -> list connected trusted devices
            [] => {
                xml.push_str(&dav_dir_entry("/"));
                if depth != "0" {
                    for d in self.core.list_devices().await.into_iter().filter(|d| d.trusted && d.connected) {
                        let href = format!("/{}/", percent_encode_segment(&d.device_name));
                        xml.push_str(&dav_dir_entry(&href));
                    }
                }
            }
            // `/<device>/` -> Photos/ & Downloads/
            [dev_name] => {
                let Some(_) = self.resolve_connected_device(dev_name).await else {
                    return send_404(stream).await;
                };
                let base = format!("/{}/", percent_encode_segment(dev_name));
                xml.push_str(&dav_dir_entry(&base));
                if depth != "0" {
                    xml.push_str(&dav_dir_entry(&format!("{base}Photos/")));
                    xml.push_str(&dav_dir_entry(&format!("{base}Downloads/")));
                }
            }
            // `/<device>/Photos/` -> list REAL phone albums (Camera, Screenshots, WhatsApp Images, ...)
            // `/<device>/Downloads/` -> list downloaded files
            [dev_name, root] => {
                let Some(dev_id) = self.resolve_connected_device(dev_name).await else {
                    return send_404(stream).await;
                };
                let base = format!(
                    "/{}/{}/",
                    percent_encode_segment(dev_name),
                    percent_encode_segment(root)
                );
                xml.push_str(&dav_dir_entry(&base));
                if depth != "0" {
                    if root.eq_ignore_ascii_case("Photos") {
                        for album in self.get_albums(&dev_id).await {
                            let href = format!("{base}{}/", percent_encode_segment(&album.name));
                            xml.push_str(&dav_dir_entry(&href));
                        }
                    } else if root.eq_ignore_ascii_case("Downloads") {
                        for item in self.get_downloads(&dev_id).await {
                            let href = format!("{base}{}", percent_encode_segment(&item.name));
                            xml.push_str(&dav_file_entry(&href, &item));
                        }
                    } else {
                        return send_404(stream).await;
                    }
                }
            }
            // `/<device>/Photos/<album>/` -> ALL photos & videos inside that exact album!
            // OR `/<device>/Downloads/<file>` -> single download item metadata
            [dev_name, root, third] => {
                let Some(dev_id) = self.resolve_connected_device(dev_name).await else {
                    return send_404(stream).await;
                };
                if root.eq_ignore_ascii_case("Photos") {
                    let base = format!(
                        "/{}/Photos/{}/",
                        percent_encode_segment(dev_name),
                        percent_encode_segment(third)
                    );
                    xml.push_str(&dav_dir_entry(&base));
                    if depth != "0" {
                        for item in self.get_album_items(&dev_id, third).await {
                            let href = format!("{base}{}", percent_encode_segment(&item.name));
                            xml.push_str(&dav_file_entry(&href, &item));
                        }
                    }
                } else if root.eq_ignore_ascii_case("Downloads") {
                    let items = self.get_downloads(&dev_id).await;
                    let Some(item) = items.into_iter().find(|i| i.name == *third) else {
                        return send_404(stream).await;
                    };
                    let href = format!(
                        "/{}/Downloads/{}",
                        percent_encode_segment(dev_name),
                        percent_encode_segment(third)
                    );
                    xml.push_str(&dav_file_entry(&href, &item));
                } else {
                    return send_404(stream).await;
                }
            }
            // `/<device>/Photos/<album>/<file>` -> single media file metadata
            [dev_name, root, album, file_name] if root.eq_ignore_ascii_case("Photos") => {
                let Some(dev_id) = self.resolve_connected_device(dev_name).await else {
                    return send_404(stream).await;
                };
                let items = self.get_album_items(&dev_id, album).await;
                let Some(item) = items.into_iter().find(|i| i.name == *file_name) else {
                    return send_404(stream).await;
                };
                let href = format!(
                    "/{}/Photos/{}/{}",
                    percent_encode_segment(dev_name),
                    percent_encode_segment(album),
                    percent_encode_segment(file_name)
                );
                xml.push_str(&dav_file_entry(&href, &item));
            }
            _ => return send_404(stream).await,
        }

        xml.push_str("</D:multistatus>\n");
        let resp = format!(
            "HTTP/1.1 207 Multi-Status\r\n\
             Content-Type: application/xml; charset=\"utf-8\"\r\n\
             Content-Length: {}\r\n\
             Connection: close\r\n\r\n{}",
            xml.len(),
            xml
        );
        stream.write_all(resp.as_bytes()).await?;
        Ok(())
    }

    async fn handle_get(
        &self,
        stream: &mut TcpStream,
        segments: &[&str],
        head_only: bool,
    ) -> Result<()> {
        let method = if head_only { "HEAD" } else { "GET" };
        match segments {
            [dev_name, root, album, file_name] if root.eq_ignore_ascii_case("Photos") => {
                let Some(dev_id) = self.resolve_connected_device(dev_name).await else {
                    return send_404(stream).await;
                };
                let Some(ep) = self.core.get_peer_file_server(&dev_id).await else {
                    return send_404(stream).await;
                };
                let items = self.get_album_items(&dev_id, album).await;
                let Some(item) = items.into_iter().find(|i| i.name == *file_name) else {
                    return send_404(stream).await;
                };
                let path = format!("/media?id={}&video={}", item.id, if item.is_video { 1 } else { 0 });
                proxy_binary_http(&ep, method, &path, stream).await
            }
            [dev_name, root, file_name] if root.eq_ignore_ascii_case("Downloads") => {
                let Some(dev_id) = self.resolve_connected_device(dev_name).await else {
                    return send_404(stream).await;
                };
                let Some(ep) = self.core.get_peer_file_server(&dev_id).await else {
                    return send_404(stream).await;
                };
                let path = format!("/download?name={}", percent_encode_segment(file_name));
                proxy_binary_http(&ep, method, &path, stream).await
            }
            _ => send_404(stream).await,
        }
    }

    async fn resolve_connected_device(&self, name: &str) -> Option<String> {
        self.core
            .list_devices()
            .await
            .into_iter()
            .find(|d| d.trusted && d.connected && d.device_name == name)
            .map(|d| d.device_id)
    }

    async fn get_albums(&self, dev_id: &str) -> Vec<AlbumEntry> {
        if let Some(hit) = self.albums_cache.read().await.get(dev_id) {
            if hit.fetched_at.elapsed() < Duration::from_secs(60) {
                return hit.albums.clone();
            }
        }
        let Some(ep) = self.core.get_peer_file_server(dev_id).await else {
            return Vec::new();
        };
        match fetch_json::<Vec<AlbumEntry>>(&ep, "/albums").await {
            Ok(albums) => {
                self.albums_cache.write().await.insert(
                    dev_id.to_string(),
                    CachedAlbums {
                        fetched_at: Instant::now(),
                        albums: albums.clone(),
                    },
                );
                albums
            }
            Err(e) => {
                warn!("failed to fetch phone albums: {e}");
                Vec::new()
            }
        }
    }

    async fn get_album_items(&self, dev_id: &str, album: &str) -> Vec<MediaItem> {
        let key = (dev_id.to_string(), format!("album:{album}"));
        if let Some(hit) = self.items_cache.read().await.get(&key) {
            if hit.fetched_at.elapsed() < Duration::from_secs(60) {
                return hit.items.clone();
            }
        }
        let Some(ep) = self.core.get_peer_file_server(dev_id).await else {
            return Vec::new();
        };
        let path = format!("/album?name={}", percent_encode_segment(album));
        match fetch_json::<Vec<MediaItem>>(&ep, &path).await {
            Ok(items) => {
                self.items_cache.write().await.insert(
                    key,
                    CachedItems {
                        fetched_at: Instant::now(),
                        items: items.clone(),
                    },
                );
                items
            }
            Err(e) => {
                warn!("failed to fetch album '{album}': {e}");
                Vec::new()
            }
        }
    }

    async fn get_downloads(&self, dev_id: &str) -> Vec<MediaItem> {
        let key = (dev_id.to_string(), "downloads".to_string());
        if let Some(hit) = self.items_cache.read().await.get(&key) {
            if hit.fetched_at.elapsed() < Duration::from_secs(60) {
                return hit.items.clone();
            }
        }
        let Some(ep) = self.core.get_peer_file_server(dev_id).await else {
            return Vec::new();
        };
        match fetch_json::<Vec<MediaItem>>(&ep, "/downloads").await {
            Ok(items) => {
                self.items_cache.write().await.insert(
                    key,
                    CachedItems {
                        fetched_at: Instant::now(),
                        items: items.clone(),
                    },
                );
                items
            }
            Err(e) => {
                warn!("failed to fetch downloads: {e}");
                Vec::new()
            }
        }
    }
}

async fn fetch_json<T: serde::de::DeserializeOwned>(
    ep: &PeerFileServerEndpoint,
    path: &str,
) -> Result<T> {
    let sock = tokio::time::timeout(
        Duration::from_secs(5),
        TcpStream::connect((ep.host_ip.as_str(), ep.port)),
    )
    .await??;

    let mut sock = SecureStream::connect(sock, &ep.token).await?;
    sock.write_all(format!("GET {path} HTTP/1.1\r\n\r\n").as_bytes()).await?;
    sock.finish().await?;

    let mut raw = Vec::new();
    while let Some(chunk) = sock.read_chunk().await? {
        raw.extend_from_slice(&chunk);
    }
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| anyhow!("malformed HTTP response from phone"))?;
    let body = &raw[sep + 4..];
    Ok(serde_json::from_slice(body)?)
}

/// Decrypting HTTP proxy straight from Android port 42422 to Nautilus GVfs!
async fn proxy_binary_http(
    ep: &PeerFileServerEndpoint,
    method: &str,
    path: &str,
    client: &mut TcpStream,
) -> Result<()> {
    let upstream = match tokio::time::timeout(
        Duration::from_secs(5),
        TcpStream::connect((ep.host_ip.as_str(), ep.port)),
    )
    .await
    {
        Ok(Ok(s)) => s,
        _ => return send_404(client).await,
    };

    let mut upstream = SecureStream::connect(upstream, &ep.token).await?;
    upstream.write_all(format!("{method} {path} HTTP/1.1\r\n\r\n").as_bytes()).await?;
    upstream.finish().await?;

    while let Some(chunk) = upstream.read_chunk().await? {
        client.write_all(&chunk).await?;
    }
    Ok(())
}

fn ensure_nautilus_bookmark() {
    let Some(cfg) = dirs::config_dir() else {
        return;
    };
    let bookmarks_path = cfg.join("gtk-3.0").join("bookmarks");
    let line = format!("dav://127.0.0.1:{WEBDAV_PORT}/ Weave Devices");
    let existing = std::fs::read_to_string(&bookmarks_path).unwrap_or_default();
    if existing
        .lines()
        .any(|l| l.starts_with(&format!("dav://127.0.0.1:{WEBDAV_PORT}")))
    {
        return;
    }
    if let Some(parent) = bookmarks_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut updated = existing;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    updated.push_str(&line);
    updated.push('\n');
    let _ = std::fs::write(&bookmarks_path, updated);
}

async fn send_404(stream: &mut TcpStream) -> Result<()> {
    let resp = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    stream.write_all(resp.as_bytes()).await?;
    Ok(())
}

fn dav_dir_entry(href: &str) -> String {
    format!(
        "<D:response>\n\
         <D:href>{}</D:href>\n\
         <D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop>\
         <D:status>HTTP/1.1 200 OK</D:status></D:propstat>\n\
         </D:response>\n",
        xml_escape(href)
    )
}

fn dav_file_entry(href: &str, item: &MediaItem) -> String {
    let dt = DateTime::<Utc>::from_timestamp(item.modified_epoch_secs, 0)
        .unwrap_or_else(Utc::now)
        .format("%a, %d %b %Y %H:%M:%S GMT");
    format!(
        "<D:response>\n\
         <D:href>{}</D:href>\n\
         <D:propstat><D:prop>\
         <D:resourcetype/>\
         <D:getcontentlength>{}</D:getcontentlength>\
         <D:getcontenttype>{}</D:getcontenttype>\
         <D:getlastmodified>{}</D:getlastmodified>\
         </D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat>\n\
         </D:response>\n",
        xml_escape(href),
        item.size_bytes,
        xml_escape(&item.mime_type),
        dt
    )
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn percent_encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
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
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}
