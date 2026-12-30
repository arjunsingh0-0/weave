use anyhow::{Result, anyhow};
use fuser::{
    BackgroundSession, FileAttr, FileType, Filesystem, MountOption, ReplyAttr, ReplyData,
    ReplyDirectory, ReplyEntry, ReplyOpen, Request,
};
use serde::Deserialize;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpStream as StdTcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tracing::{info, warn};

use crate::state::{PeerFileServerEndpoint, WeaveCore};

const TTL: Duration = Duration::from_secs(30);
const ROOT_INO: u64 = 1;
const CONNECT_TIMEOUT: Duration = Duration::from_millis(1200);
const JSON_READ_TIMEOUT: Duration = Duration::from_secs(3);
const FILE_READ_TIMEOUT: Duration = Duration::from_secs(4);
const FILE_TOTAL_DEADLINE: Duration = Duration::from_secs(12);
const PEER_FAILURE_BACKOFF: Duration = Duration::from_secs(15);
const RT_LOCK_TIMEOUT: Duration = Duration::from_millis(500);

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
    #[allow(dead_code)]
    mime_type: String,
    modified_epoch_secs: i64,
    is_video: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum NodeKey {
    Root,
    /// Virtual 0-byte marker files (`.nomedia`, `.trackerignore`) so GNOME `localsearch-3`
    /// and media scanners immediately skip crawling `~/Weave`!
    IndexerIgnore {
        name: String,
    },
    Device {
        dev_id: String,
    },
    PhotosRoot {
        dev_id: String,
    },
    DownloadsRoot {
        dev_id: String,
    },
    Album {
        dev_id: String,
        album: String,
    },
    PhotoFile {
        dev_id: String,
        album: String,
        name: String,
        media_id: i64,
        is_video: bool,
    },
    DownloadFile {
        dev_id: String,
        name: String,
    },
}

#[derive(Debug, Clone)]
struct NodeMeta {
    ino: u64,
    key: NodeKey,
    display_name: String,
    kind: FileType,
    size: u64,
    mtime: SystemTime,
}

struct CachedAlbums {
    fetched_at: Instant,
    albums: Vec<AlbumEntry>,
}

struct CachedItems {
    fetched_at: Instant,
    items: Vec<MediaItem>,
}

/// Native local FUSE3 filesystem mounted at `~/Weave`.
///
/// Because GNOME Files (Nautilus) sees `~/Weave` as a real local `file://` filesystem:
///  1. Native photo & video thumbnails render automatically (even with `local-only` thumbnails!)
///  2. Only ONE clean `Weave Devices` entry appears in the Nautilus sidebar (zero IP mounts!)
///  3. Organized by real phone albums (`Camera`, `Screenshots`, `WhatsApp Images`, etc.)
///  4. Streams binary files on-demand over Android port 42422 with local NVMe disk caching.
pub struct WeaveFuseFs {
    core: Arc<WeaveCore>,
    rt: tokio::runtime::Handle,
    uid: u32,
    gid: u32,
    cache_dir: PathBuf,
    next_ino: RwLock<u64>,
    key_to_ino: RwLock<HashMap<NodeKey, u64>>,
    ino_to_node: RwLock<HashMap<u64, NodeMeta>>,
    dir_entries_cache: RwLock<HashMap<u64, (Instant, Vec<NodeMeta>)>>,
    ram_file_cache: RwLock<HashMap<u64, Arc<Vec<u8>>>>,
    albums_cache: RwLock<HashMap<String, CachedAlbums>>,
    items_cache: RwLock<HashMap<(String, String), CachedItems>>,
    failed_peers: RwLock<HashMap<String, Instant>>,
}

impl WeaveFuseFs {
    pub fn unmount() {
        if let Some(home) = dirs::home_dir() {
            let mountpoint = home.join("Weave");
            let _ = std::process::Command::new("fusermount3")
                .args(["-uz", &mountpoint.to_string_lossy()])
                .output();
        }
    }

    pub fn mount(core: Arc<WeaveCore>, rt: tokio::runtime::Handle) -> Option<BackgroundSession> {
        let home = dirs::home_dir()?;
        let mountpoint = home.join("Weave");

        // Clean up any stale FUSE mount or old GVfs WebDAV mount before mounting
        let _ = std::process::Command::new("fusermount3")
            .args(["-uz", &mountpoint.to_string_lossy()])
            .output();
        let _ = std::process::Command::new("gio")
            .args(["mount", "-u", "dav://127.0.0.1:42429/"])
            .output();

        // Ensure KDE Baloo never recursively indexes ~/Weave!
        exclude_from_kde_baloo(&mountpoint);

        if let Err(e) = fs::create_dir_all(&mountpoint) {
            warn!("failed to create ~/Weave mountpoint: {e}");
            return None;
        }

        let cache_dir = std::env::temp_dir().join("weave-fs-cache");
        let _ = fs::create_dir_all(&cache_dir);
        // Cached copies of private photos live here; keep other local users out.
        let _ = fs::set_permissions(&cache_dir, std::os::unix::fs::PermissionsExt::from_mode(0o700));

        let uid = unsafe { libc_geteuid() };
        let gid = unsafe { libc_getegid() };

        let mut ino_to_node = HashMap::new();
        let mut key_to_ino = HashMap::new();
        ino_to_node.insert(
            ROOT_INO,
            NodeMeta {
                ino: ROOT_INO,
                key: NodeKey::Root,
                display_name: "Weave".into(),
                kind: FileType::Directory,
                size: 0,
                mtime: SystemTime::now(),
            },
        );
        key_to_ino.insert(NodeKey::Root, ROOT_INO);

        let fs_impl = Self {
            core,
            rt,
            uid,
            gid,
            cache_dir,
            next_ino: RwLock::new(2),
            key_to_ino: RwLock::new(key_to_ino),
            ino_to_node: RwLock::new(ino_to_node),
            dir_entries_cache: RwLock::new(HashMap::new()),
            ram_file_cache: RwLock::new(HashMap::new()),
            albums_cache: RwLock::new(HashMap::new()),
            items_cache: RwLock::new(HashMap::new()),
            failed_peers: RwLock::new(HashMap::new()),
        };

        let opts = vec![
            MountOption::FSName("weave".into()),
            MountOption::RO,
            MountOption::NoAtime,
        ];

        match fuser::spawn_mount2(fs_impl, &mountpoint, &opts) {
            Ok(session) => {
                info!("Native FUSE3 filesystem mounted at {}", mountpoint.display());
                update_nautilus_bookmark(&mountpoint);
                crate::desktop_bridge::ensure_dolphin_places_bookmark(&mountpoint);
                Some(session)
            }
            Err(e) => {
                warn!("FUSE3 mount at {} failed: {e}", mountpoint.display());
                None
            }
        }
    }

    fn intern_node(
        &self,
        key: NodeKey,
        display_name: String,
        kind: FileType,
        size: u64,
        mtime: SystemTime,
    ) -> NodeMeta {
        if let Some(&ino) = self.key_to_ino.read().unwrap().get(&key) {
            let mut map = self.ino_to_node.write().unwrap();
            if let Some(existing) = map.get_mut(&ino) {
                existing.size = size;
                existing.mtime = mtime;
                return existing.clone();
            }
        }
        let mut next = self.next_ino.write().unwrap();
        let ino = *next;
        *next += 1;
        let meta = NodeMeta {
            ino,
            key: key.clone(),
            display_name,
            kind,
            size,
            mtime,
        };
        self.key_to_ino.write().unwrap().insert(key, ino);
        self.ino_to_node.write().unwrap().insert(ino, meta.clone());
        meta
    }

    fn make_attr(&self, meta: &NodeMeta) -> FileAttr {
        let perm = if meta.kind == FileType::Directory {
            0o555
        } else {
            0o444
        };
        FileAttr {
            ino: meta.ino,
            size: meta.size,
            blocks: meta.size.div_ceil(512),
            atime: meta.mtime,
            mtime: meta.mtime,
            ctime: meta.mtime,
            crtime: meta.mtime,
            kind: meta.kind,
            perm,
            nlink: if meta.kind == FileType::Directory { 2 } else { 1 },
            uid: self.uid,
            gid: self.gid,
            rdev: 0,
            blksize: 65536,
            flags: 0,
        }
    }

    fn children_of(&self, parent_ino: u64) -> Vec<NodeMeta> {
        let cache_ttl = if parent_ino == ROOT_INO {
            Duration::from_secs(3)
        } else {
            Duration::from_secs(30)
        };
        if let Some((ts, cached)) = self.dir_entries_cache.read().unwrap().get(&parent_ino) {
            if ts.elapsed() < cache_ttl {
                return cached.clone();
            }
        }
        let Some(parent) = self.ino_to_node.read().unwrap().get(&parent_ino).cloned() else {
            return Vec::new();
        };
        let now = SystemTime::now();

        let result: Vec<NodeMeta> = match parent.key {
            NodeKey::Root => {
                let devices = self
                    .rt
                    .block_on(async {
                        tokio::time::timeout(RT_LOCK_TIMEOUT, self.core.list_devices()).await
                    })
                    .unwrap_or_default();
                let mut entries: Vec<NodeMeta> = vec![
                    self.intern_node(
                        NodeKey::IndexerIgnore {
                            name: ".nomedia".into(),
                        },
                        ".nomedia".into(),
                        FileType::RegularFile,
                        0,
                        now,
                    ),
                    self.intern_node(
                        NodeKey::IndexerIgnore {
                            name: ".trackerignore".into(),
                        },
                        ".trackerignore".into(),
                        FileType::RegularFile,
                        0,
                        now,
                    ),
                ];
                entries.extend(
                    devices
                        .into_iter()
                        .filter(|d| d.trusted && d.connected)
                        .map(|d| {
                            self.intern_node(
                                NodeKey::Device {
                                    dev_id: d.device_id,
                                },
                                sanitize_entry_name(&d.device_name),
                                FileType::Directory,
                                0,
                                now,
                            )
                        }),
                );
                entries
            }
            NodeKey::Device { dev_id } => vec![
                self.intern_node(
                    NodeKey::PhotosRoot {
                        dev_id: dev_id.clone(),
                    },
                    "Photos".into(),
                    FileType::Directory,
                    0,
                    now,
                ),
                self.intern_node(
                    NodeKey::DownloadsRoot { dev_id },
                    "Downloads".into(),
                    FileType::Directory,
                    0,
                    now,
                ),
            ],
            NodeKey::PhotosRoot { dev_id } => {
                let albums = self.get_albums(&dev_id);
                albums
                    .into_iter()
                    .map(|a| {
                        let clean = sanitize_entry_name(&a.name);
                        self.intern_node(
                            NodeKey::Album {
                                dev_id: dev_id.clone(),
                                album: a.name,
                            },
                            clean,
                            FileType::Directory,
                            0,
                            now,
                        )
                    })
                    .collect()
            }
            NodeKey::Album { dev_id, album } => {
                let items = self.get_album_items(&dev_id, &album);
                items
                    .into_iter()
                    .map(|item| {
                        let mtime = UNIX_EPOCH
                            + Duration::from_secs(item.modified_epoch_secs.max(0) as u64);
                        let clean = sanitize_entry_name(&item.name);
                        self.intern_node(
                            NodeKey::PhotoFile {
                                dev_id: dev_id.clone(),
                                album: album.clone(),
                                name: clean.clone(),
                                media_id: item.id,
                                is_video: item.is_video,
                            },
                            clean,
                            FileType::RegularFile,
                            item.size_bytes,
                            mtime,
                        )
                    })
                    .collect()
            }
            NodeKey::DownloadsRoot { dev_id } => {
                let items = self.get_downloads(&dev_id);
                items
                    .into_iter()
                    .map(|item| {
                        let mtime = UNIX_EPOCH
                            + Duration::from_secs(item.modified_epoch_secs.max(0) as u64);
                        let clean = sanitize_entry_name(&item.name);
                        self.intern_node(
                            NodeKey::DownloadFile {
                                dev_id: dev_id.clone(),
                                name: item.name,
                            },
                            clean,
                            FileType::RegularFile,
                            item.size_bytes,
                            mtime,
                        )
                    })
                    .collect()
            }
            _ => Vec::new(),
        };
        if !result.is_empty() || parent_ino == ROOT_INO {
            self.dir_entries_cache
                .write()
                .unwrap()
                .insert(parent_ino, (Instant::now(), result.clone()));
        }
        result
    }

    fn is_peer_backed_off(&self, dev_id: &str) -> bool {
        if let Some(failed_at) = self.failed_peers.read().unwrap().get(dev_id) {
            if failed_at.elapsed() < PEER_FAILURE_BACKOFF {
                return true;
            }
        }
        false
    }

    fn note_peer_failure(&self, dev_id: &str) {
        self.failed_peers
            .write()
            .unwrap()
            .insert(dev_id.to_string(), Instant::now());
    }

    fn clear_peer_failure(&self, dev_id: &str) {
        self.failed_peers.write().unwrap().remove(dev_id);
    }

    fn get_endpoint_nonblocking(&self, dev_id: &str) -> Option<PeerFileServerEndpoint> {
        if self.is_peer_backed_off(dev_id) {
            return None;
        }
        self.rt
            .block_on(async {
                tokio::time::timeout(RT_LOCK_TIMEOUT, self.core.get_peer_file_server(dev_id)).await
            })
            .ok()
            .flatten()
    }

    fn get_albums(&self, dev_id: &str) -> Vec<AlbumEntry> {
        if let Some(hit) = self.albums_cache.read().unwrap().get(dev_id) {
            if hit.fetched_at.elapsed() < Duration::from_secs(60) {
                return hit.albums.clone();
            }
        }
        let Some(ep) = self.get_endpoint_nonblocking(dev_id) else {
            return Vec::new();
        };
        match fetch_json_sync::<Vec<AlbumEntry>>(&ep, "/albums") {
            Ok(albums) => {
                self.clear_peer_failure(dev_id);
                self.albums_cache.write().unwrap().insert(
                    dev_id.to_string(),
                    CachedAlbums {
                        fetched_at: Instant::now(),
                        albums: albums.clone(),
                    },
                );
                albums
            }
            Err(e) => {
                self.note_peer_failure(dev_id);
                warn!("FUSE get_albums failed (backing off 15s): {e}");
                Vec::new()
            }
        }
    }

    fn get_album_items(&self, dev_id: &str, album: &str) -> Vec<MediaItem> {
        let key = (dev_id.to_string(), format!("album:{album}"));
        if let Some(hit) = self.items_cache.read().unwrap().get(&key) {
            if hit.fetched_at.elapsed() < Duration::from_secs(60) {
                return hit.items.clone();
            }
        }
        let Some(ep) = self.get_endpoint_nonblocking(dev_id) else {
            return Vec::new();
        };
        let path = format!("/album?name={}", percent_encode(album));
        match fetch_json_sync::<Vec<MediaItem>>(&ep, &path) {
            Ok(items) => {
                self.clear_peer_failure(dev_id);
                self.items_cache.write().unwrap().insert(
                    key,
                    CachedItems {
                        fetched_at: Instant::now(),
                        items: items.clone(),
                    },
                );
                items
            }
            Err(e) => {
                self.note_peer_failure(dev_id);
                warn!("FUSE get_album_items('{album}') failed (backing off 15s): {e}");
                Vec::new()
            }
        }
    }

    fn get_downloads(&self, dev_id: &str) -> Vec<MediaItem> {
        let key = (dev_id.to_string(), "downloads".to_string());
        if let Some(hit) = self.items_cache.read().unwrap().get(&key) {
            if hit.fetched_at.elapsed() < Duration::from_secs(60) {
                return hit.items.clone();
            }
        }
        let Some(ep) = self.get_endpoint_nonblocking(dev_id) else {
            return Vec::new();
        };
        match fetch_json_sync::<Vec<MediaItem>>(&ep, "/downloads") {
            Ok(items) => {
                self.clear_peer_failure(dev_id);
                self.items_cache.write().unwrap().insert(
                    key,
                    CachedItems {
                        fetched_at: Instant::now(),
                        items: items.clone(),
                    },
                );
                items
            }
            Err(e) => {
                self.note_peer_failure(dev_id);
                warn!("FUSE get_downloads failed (backing off 15s): {e}");
                Vec::new()
            }
        }
    }

    /// Downloads the requested remote file once into local NVMe `/tmp/weave-fs-cache`
    /// with strict connect & total-deadline timeouts so Nautilus/Dolphin NEVER freeze!
    fn ensure_cached_file(&self, node: &NodeMeta) -> Result<PathBuf> {
        let (dev_id, url_path, cache_name) = match &node.key {
            NodeKey::PhotoFile {
                dev_id,
                media_id,
                is_video,
                ..
            } => (
                dev_id.as_str(),
                format!("/media?id={media_id}&video={}", if *is_video { 1 } else { 0 }),
                format!("{dev_id}_m_{media_id}_{}", if *is_video { "v" } else { "i" }),
            ),
            NodeKey::DownloadFile { dev_id, name } => (
                dev_id.as_str(),
                format!("/download?name={}", percent_encode(name)),
                format!("{dev_id}_d_{}", sanitize_entry_name(name)),
            ),
            _ => return Err(anyhow!("not a readable file")),
        };

        let cached_path = self.cache_dir.join(cache_name);
        if cached_path.is_file() {
            return Ok(cached_path);
        }

        let ep = self
            .get_endpoint_nonblocking(dev_id)
            .ok_or_else(|| anyhow!("peer file server offline or backed off"))?;

        let tmp_path = cached_path.with_extension("part");
        if let Err(e) = download_http_to_file(&ep, &url_path, &tmp_path) {
            let _ = fs::remove_file(&tmp_path);
            self.note_peer_failure(dev_id);
            return Err(e);
        }
        self.clear_peer_failure(dev_id);
        fs::rename(&tmp_path, &cached_path)?;
        Ok(cached_path)
    }
}

impl Filesystem for WeaveFuseFs {
    fn lookup(&mut self, _req: &Request<'_>, parent: u64, name: &OsStr, reply: ReplyEntry) {
        let target = name.to_string_lossy();
        for child in self.children_of(parent) {
            if child.display_name == target {
                reply.entry(&TTL, &self.make_attr(&child), 0);
                return;
            }
        }
        reply.error(2); // ENOENT
    }

    fn getattr(&mut self, _req: &Request<'_>, ino: u64, _fh: Option<u64>, reply: ReplyAttr) {
        if let Some(meta) = self.ino_to_node.read().unwrap().get(&ino) {
            reply.attr(&TTL, &self.make_attr(meta));
        } else {
            reply.error(2); // ENOENT
        }
    }

    fn readdir(
        &mut self,
        _req: &Request<'_>,
        ino: u64,
        _fh: u64,
        offset: i64,
        mut reply: ReplyDirectory,
    ) {
        let mut entries: Vec<(u64, FileType, String)> = vec![
            (ino, FileType::Directory, ".".into()),
            (ROOT_INO, FileType::Directory, "..".into()),
        ];
        for child in self.children_of(ino) {
            entries.push((child.ino, child.kind, child.display_name));
        }
        for (idx, (e_ino, kind, name)) in entries.into_iter().enumerate().skip(offset as usize) {
            if reply.add(e_ino, (idx + 1) as i64, kind, name) {
                break;
            }
        }
        reply.ok();
    }

    fn open(&mut self, _req: &Request<'_>, ino: u64, _flags: i32, reply: ReplyOpen) {
        if self.ino_to_node.read().unwrap().contains_key(&ino) {
            reply.opened(0, 0);
        } else {
            reply.error(2);
        }
    }

    fn read(
        &mut self,
        _req: &Request<'_>,
        ino: u64,
        _fh: u64,
        offset: i64,
        size: u32,
        _flags: i32,
        _lock_owner: Option<u64>,
        reply: ReplyData,
    ) {
        let Some(node) = self.ino_to_node.read().unwrap().get(&ino).cloned() else {
            reply.error(2);
            return;
        };
        if matches!(node.key, NodeKey::IndexerIgnore { .. }) {
            reply.data(&[]);
            return;
        }
        // Fast path: serve consecutive 128KB FUSE reads directly from RAM without re-opening disk
        if let Some(mem) = self.ram_file_cache.read().unwrap().get(&ino).cloned() {
            let start = (offset.max(0) as usize).min(mem.len());
            let end = (start + size as usize).min(mem.len());
            reply.data(&mem[start..end]);
            return;
        }
        let path = match self.ensure_cached_file(&node) {
            Ok(p) => p,
            Err(e) => {
                warn!("FUSE read failed for {}: {e}", node.display_name);
                reply.error(5); // EIO
                return;
            }
        };
        // Cache files <= 12MB in RAM for instant thumbnailer + viewer reads
        if node.size <= 12 * 1024 * 1024 {
            if let Ok(all_bytes) = fs::read(&path) {
                let arc = Arc::new(all_bytes);
                let start = (offset.max(0) as usize).min(arc.len());
                let end = (start + size as usize).min(arc.len());
                reply.data(&arc[start..end]);
                let mut cache = self.ram_file_cache.write().unwrap();
                if cache.len() >= 16 {
                    cache.clear();
                }
                cache.insert(ino, arc);
                return;
            }
        }
        let Ok(mut file) = fs::File::open(&path) else {
            reply.error(5);
            return;
        };
        if file.seek(SeekFrom::Start(offset.max(0) as u64)).is_err() {
            reply.data(&[]);
            return;
        }
        let mut buf = vec![0u8; size as usize];
        match file.read(&mut buf) {
            Ok(n) => reply.data(&buf[..n]),
            Err(_) => reply.error(5),
        }
    }
}

fn connect_with_strict_timeout(ep: &PeerFileServerEndpoint) -> Result<StdTcpStream> {
    let addr: SocketAddr = (ep.host_ip.as_str(), ep.port)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| anyhow!("could not resolve {}:{}", ep.host_ip, ep.port))?;
    let sock = StdTcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)?;
    let _ = sock.set_nodelay(true);
    Ok(sock)
}

fn fetch_json_sync<T: serde::de::DeserializeOwned>(
    ep: &PeerFileServerEndpoint,
    path: &str,
) -> Result<T> {
    let mut sock = connect_with_strict_timeout(ep)?;
    sock.set_read_timeout(Some(JSON_READ_TIMEOUT))?;
    sock.set_write_timeout(Some(JSON_READ_TIMEOUT))?;
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {}:{}\r\nX-Weave-Token: {}\r\nConnection: close\r\n\r\n",
        ep.host_ip, ep.port, ep.token
    );
    sock.write_all(req.as_bytes())?;
    sock.flush()?;
    let mut raw = Vec::new();
    sock.read_to_end(&mut raw)?;
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| anyhow!("malformed HTTP response"))?;
    Ok(serde_json::from_slice(&raw[sep + 4..])?)
}

fn download_http_to_file(
    ep: &PeerFileServerEndpoint,
    path: &str,
    dest: &PathBuf,
) -> Result<()> {
    let started = Instant::now();
    let mut sock = connect_with_strict_timeout(ep)?;
    sock.set_read_timeout(Some(FILE_READ_TIMEOUT))?;
    sock.set_write_timeout(Some(FILE_READ_TIMEOUT))?;
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {}:{}\r\nX-Weave-Token: {}\r\nConnection: close\r\n\r\n",
        ep.host_ip, ep.port, ep.token
    );
    sock.write_all(req.as_bytes())?;
    sock.flush()?;

    // Read headers first
    let mut header_buf = Vec::with_capacity(1024);
    let mut one = [0u8; 1];
    loop {
        if started.elapsed() > FILE_TOTAL_DEADLINE {
            return Err(anyhow!("HTTP header deadline exceeded"));
        }
        if sock.read_exact(&mut one).is_err() {
            return Err(anyhow!("EOF before HTTP headers completed"));
        }
        header_buf.push(one[0]);
        if header_buf.ends_with(b"\r\n\r\n") {
            break;
        }
        if header_buf.len() > 16 * 1024 {
            return Err(anyhow!("HTTP headers too large"));
        }
    }
    let status_line = String::from_utf8_lossy(&header_buf);
    if !status_line.starts_with("HTTP/1.1 200") && !status_line.starts_with("HTTP/1.0 200") {
        return Err(anyhow!("upstream HTTP error: {}", status_line.lines().next().unwrap_or("")));
    }

    let mut out = fs::File::create(dest)?;
    let mut buf = [0u8; 65536];
    loop {
        if started.elapsed() > FILE_TOTAL_DEADLINE {
            return Err(anyhow!("file download exceeded 12s FUSE safety deadline"));
        }
        match sock.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => out.write_all(&buf[..n])?,
            Err(e) => return Err(e.into()),
        }
    }
    out.flush()?;
    Ok(())
}

/// Ensures KDE Plasma's Baloo file indexer excludes `~/Weave` so it NEVER recursively crawls
/// remote phones/PCs over FUSE and hangs Dolphin or plasmashell!
fn exclude_from_kde_baloo(mountpoint: &PathBuf) {
    let Some(cfg) = dirs::config_dir() else {
        return;
    };
    let baloo_path = cfg.join("baloofilerc");
    let mp_str = mountpoint.to_string_lossy().to_string();
    let existing = fs::read_to_string(&baloo_path).unwrap_or_default();
    if existing.contains(&mp_str) || existing.contains("$HOME/Weave") {
        return;
    }

    let updated = if existing.contains("exclude folders[$e]=") {
        existing
            .lines()
            .map(|line| {
                if let Some(rest) = line.strip_prefix("exclude folders[$e]=") {
                    if rest.trim().is_empty() {
                        format!("exclude folders[$e]=$HOME/Weave/")
                    } else {
                        format!("exclude folders[$e]={rest},$HOME/Weave/")
                    }
                } else {
                    line.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"
    } else if existing.contains("[General]") {
        existing.replacen(
            "[General]",
            "[General]\nexclude folders[$e]=$HOME/Weave/",
            1,
        )
    } else {
        format!("{existing}\n[General]\nexclude folders[$e]=$HOME/Weave/\n")
    };

    if let Some(parent) = baloo_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(&baloo_path, updated);
}

/// Replaces any legacy `dav://127.0.0.1:42429` bookmark with a single clean
/// `file:///home/<user>/Weave Weave Devices` entry in Nautilus's sidebar!
fn update_nautilus_bookmark(mountpoint: &PathBuf) {
    let Some(cfg) = dirs::config_dir() else {
        return;
    };
    let bookmarks_path = cfg.join("gtk-3.0").join("bookmarks");
    let target_line = format!("file://{} Weave Devices", mountpoint.display());
    let existing = fs::read_to_string(&bookmarks_path).unwrap_or_default();

    let mut lines: Vec<String> = existing
        .lines()
        .filter(|l| {
            !l.contains("dav://127.0.0.1:42429")
                && !l.trim_end().ends_with(" Weave Devices")
                && !l.starts_with(&format!("file://{}", mountpoint.display()))
        })
        .map(String::from)
        .collect();
    lines.push(target_line);

    if let Some(parent) = bookmarks_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(&bookmarks_path, format!("{}\n", lines.join("\n")));
}

fn sanitize_entry_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c == '/' || c == '\0' { '_' } else { c })
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "item".into()
    } else {
        cleaned
    }
}

fn percent_encode(s: &str) -> String {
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

unsafe extern "C" {
    #[link_name = "geteuid"]
    fn libc_geteuid() -> u32;
    #[link_name = "getegid"]
    fn libc_getegid() -> u32;
}
