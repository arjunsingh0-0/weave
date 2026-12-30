use anyhow::{Result, anyhow};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::fs::File;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::sync::{RwLock, broadcast, mpsc};
use tracing::{debug, info, warn};
use uuid::Uuid;
use weave_protocol::{
    ClipboardPayload, DeviceIdentity, DeviceInfo, DeviceKind, DiscoveryBeacon,
    FileOffer, HandoffItem, HandshakeResult, MeshRole, PROTOCOL_VERSION, RemoteFileEntry,
    WeaveMessage, derive_mesh_key, mesh_proof, perform_client_handshake, perform_server_handshake,
    verify_mesh_proof,
};

use crate::audio::CallAudioCoordinator;
use crate::audio_relay::{AUDIO_RELAY_UDP_PORT, AudioRelayEngine};
use crate::camera::{CameraDemandEvent, CameraSlot, ContinuityCameraBridge, LocalWebcamStreamer};
use crate::config::{ConfigStore, TrustedPeer, WeaveSettings, build_local_device_info};
use crate::file_server::LinuxFileServer;
use crate::hotspot;
use crate::proximity;
use crate::transfer::{CHUNK_SIZE, IncomingFileWriter, prepare_file_offer};
use crate::universal_control::UniversalControlEngine;
use crate::updater;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerSummary {
    pub device_id: String,
    pub device_name: String,
    pub kind: DeviceKind,
    pub os_name: String,
    pub address: Option<String>,
    pub trusted: bool,
    pub connected: bool,
    pub pairing_pending: bool,
    pub sas_code: Option<String>,
    pub battery_percent: Option<u8>,
    pub last_seen: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub enum DaemonEvent {
    DevicesChanged,
    PairingRequested {
        device_id: String,
        device_name: String,
        sas_code: String,
    },
    ClipboardReceived {
        from_device_id: String,
        from_device_name: String,
        text: String,
        otp_code: String,
    },
    ClipboardImageReceived {
        from_device_id: String,
        from_device_name: String,
        mime_type: String,
        data_b64: String,
    },
    FileOfferReceived {
        transfer_id: String,
        from_device_id: String,
        from_device_name: String,
        file_name: String,
        size_bytes: u64,
    },
    TransferProgress {
        transfer_id: String,
        file_name: String,
        percent: u8,
        direction: String,
    },
    TransferCompleted {
        transfer_id: String,
        file_name: String,
        saved_path: String,
        direction: String,
    },
    HandoffUpdated {
        from_device_id: String,
        from_device_name: String,
        app_id: String,
        title: String,
        uri: String,
    },
    DndChanged {
        from_device_name: String,
        enabled: bool,
    },
    RingReceived {
        from_device_name: String,
        reason: String,
    },
    NotificationReceived {
        from_device_id: String,
        from_device_name: String,
        notification_id: String,
        app_name: String,
        title: String,
        body: String,
        can_reply: bool,
    },
    NotificationDismissed {
        notification_id: String,
    },
    CallStateChanged {
        from_device_id: String,
        from_device_name: String,
        call_id: String,
        caller_name: String,
        caller_number: String,
        state: String,
        audio_device: String,
    },
    CameraStatusChanged {
        from_device_id: String,
        from_device_name: String,
        active: bool,
        lens: String,
        torch: bool,
    },
    HotspotStatusChanged {
        from_device_id: String,
        from_device_name: String,
        active: bool,
        ssid: String,
        network_type: String,
        signal_bars: u8,
    },
    ProximityChanged {
        device_id: String,
        device_name: String,
        nearby: bool,
        rssi_dbm: i16,
    },
    RemoteFilesListed {
        request_id: String,
        from_device_id: String,
        path: String,
        entries: Vec<RemoteFileEntry>,
    },
    AudioRelayChanged {
        active: bool,
        peer_name: String,
        direction: String,
    },
}

#[derive(Debug, Clone)]
pub struct PeerFileServerEndpoint {
    pub host_ip: String,
    pub port: u16,
    pub token: String,
}

struct LivePeer {
    info: DeviceInfo,
    address: Option<String>,
    sas_code: Option<String>,
    tx: Option<mpsc::Sender<WeaveMessage>>,
    session_id: u64,
    file_server: Option<PeerFileServerEndpoint>,
    pairing_pending: bool,
    /// Public key we sent a `PairRequest` to. Only a `PairAccept` from this key is honoured.
    pair_requested_key: Option<String>,
    last_seen: DateTime<Utc>,
}

/// Facts about one encrypted session, fixed by its handshake. Trust decisions use these rather
/// than anything the peer claims later.
struct SessionContext {
    peer_key_b64: String,
    channel_binding: [u8; 32],
    is_initiator: bool,
    mesh_proof_seen: AtomicBool,
}

/// First protocol version that understands `MeshProof`.
const MESH_PROOF_MIN_VERSION: u16 = 2;
/// Wrong passphrase proofs tolerated per minute, across all peers, to stop online guessing.
const MESH_MAX_FAILURES_PER_MINUTE: u32 = 5;

struct OutgoingTransfer {
    peer_id: String,
    file_path: PathBuf,
    offer: FileOffer,
}

struct PendingIncomingOffer {
    peer_id: String,
    offer: FileOffer,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClipboardVaultEntry {
    pub id: String,
    pub text: String,
    pub from_device: String,
    pub is_otp: bool,
    pub created_at: DateTime<Utc>,
}

pub struct WeaveCore {
    pub config: ConfigStore,
    pub identity: DeviceIdentity,
    pub tcp_port: u16,
    pub events: broadcast::Sender<DaemonEvent>,
    pub audio: Arc<CallAudioCoordinator>,
    pub audio_relay: Arc<AudioRelayEngine>,
    pub camera: Arc<ContinuityCameraBridge>,
    pub webcam_sender: Arc<LocalWebcamStreamer>,
    pub universal_control: Arc<UniversalControlEngine>,
    camera_demand_tx: mpsc::Sender<CameraDemandEvent>,
    local_file_server: RwLock<Option<Arc<LinuxFileServer>>>,
    audio_relay_peer: RwLock<Option<(String, String, String)>>, // (peer_id, peer_name, direction)
    camera_peer: RwLock<Option<(String, String, String)>>,      // (peer_id, peer_name, "receiving" | "sending")
    clipboard_vault: RwLock<VecDeque<ClipboardVaultEntry>>,
    low_battery_notified: RwLock<HashSet<String>>,
    local_tailscale_addr: RwLock<Option<String>>,
    settings: RwLock<WeaveSettings>,
    trusted: RwLock<HashMap<String, TrustedPeer>>,
    peers: RwLock<HashMap<String, LivePeer>>,
    outgoing_transfers: RwLock<HashMap<String, OutgoingTransfer>>,
    pending_offers: RwLock<HashMap<String, PendingIncomingOffer>>,
    active_writers: RwLock<HashMap<String, IncomingFileWriter>>,
    last_clipboard_hash: RwLock<Option<String>>,
    remote_file_waiters: RwLock<HashMap<String, tokio::sync::oneshot::Sender<Vec<RemoteFileEntry>>>>,
    remote_blob_waiters:
        RwLock<HashMap<String, tokio::sync::oneshot::Sender<Result<(String, Vec<u8>)>>>>,
    active_hotspot_ssid: RwLock<Option<String>>,
    pending_proximity_nonce: RwLock<Option<String>>,
    connecting_peers: RwLock<HashSet<String>>,
    next_session_id: AtomicU64,
    /// Stretched Mesh Passphrase, cached with the passphrase it came from (derivation is slow)
    mesh_key_cache: tokio::sync::Mutex<Option<(String, [u8; 32])>>,
    /// (window start, failures in window)
    mesh_failures: std::sync::Mutex<(Instant, u32)>,
}

impl WeaveCore {
    pub fn new(config: ConfigStore, identity: DeviceIdentity, tcp_port: u16) -> Arc<Self> {
        let settings = config.load_settings();
        let trusted_map = config.load_trusted_peers();
        let mut peers = HashMap::new();
        for (id, tp) in &trusted_map {
            peers.insert(
                id.clone(),
                LivePeer {
                    info: DeviceInfo {
                        device_id: tp.device_id.clone(),
                        device_name: tp.device_name.clone(),
                        kind: tp.kind,
                        os_name: tp.os_name.clone(),
                        public_key_b64: tp.public_key_b64.clone(),
                        protocol_version: PROTOCOL_VERSION,
                        battery_percent: None,
                        charging: None,
                        capabilities: Default::default(),
                        alt_addresses: tp.alt_addresses.clone(),
                    },
                    address: tp.last_address.clone(),
                    sas_code: None,
                    tx: None,
                    session_id: 0,
                    file_server: None,
                    pairing_pending: false,
                    pair_requested_key: None,
                    last_seen: Utc::now(),
                },
            );
        }

        let (events, _) = broadcast::channel(128);
        let (camera_demand_tx, mut camera_demand_rx) = mpsc::channel::<CameraDemandEvent>(32);
        let core = Arc::new(Self {
            config,
            identity,
            tcp_port,
            events,
            audio: CallAudioCoordinator::new(),
            audio_relay: AudioRelayEngine::new(),
            camera: ContinuityCameraBridge::new(),
            webcam_sender: LocalWebcamStreamer::new(),
            universal_control: UniversalControlEngine::new(),
            camera_demand_tx,
            local_file_server: RwLock::new(None),
            audio_relay_peer: RwLock::new(None),
            camera_peer: RwLock::new(None),
            clipboard_vault: RwLock::new(VecDeque::with_capacity(16)),
            low_battery_notified: RwLock::new(HashSet::new()),
            local_tailscale_addr: RwLock::new(None),
            settings: RwLock::new(settings),
            trusted: RwLock::new(trusted_map),
            peers: RwLock::new(peers),
            outgoing_transfers: RwLock::new(HashMap::new()),
            pending_offers: RwLock::new(HashMap::new()),
            active_writers: RwLock::new(HashMap::new()),
            last_clipboard_hash: RwLock::new(None),
            remote_file_waiters: RwLock::new(HashMap::new()),
            remote_blob_waiters: RwLock::new(HashMap::new()),
            active_hotspot_ssid: RwLock::new(None),
            pending_proximity_nonce: RwLock::new(None),
            connecting_peers: RwLock::new(HashSet::new()),
            next_session_id: AtomicU64::new(1),
            mesh_key_cache: tokio::sync::Mutex::new(None),
            mesh_failures: std::sync::Mutex::new((Instant::now(), 0)),
        });

        // On-demand kernel inotify camera activator: remote cameras stay OFF until Google Meet /
        // Chrome / OBS opens /dev/video10 or /dev/video11, and turn OFF automatically 1.4s after close!
        let cam_core = Arc::clone(&core);
        tokio::spawn(async move {
            while let Some(ev) = camera_demand_rx.recv().await {
                match ev {
                    CameraDemandEvent::Start {
                        slot,
                        peer_id,
                        include_mic,
                    } => {
                        if !cam_core.settings.read().await.continuity_camera {
                            continue;
                        }
                        let peer_name = cam_core
                            .peers
                            .read()
                            .await
                            .get(&peer_id)
                            .map(|p| p.info.device_name.clone())
                            .unwrap_or_else(|| slot.label().to_string());
                        info!(
                            "App opened {} — auto-starting live camera from {}",
                            slot.label(),
                            peer_name
                        );
                        cam_core.camera.set_slot_streaming(slot, &peer_id, true).await;
                        *cam_core.camera_peer.write().await =
                            Some((peer_id.clone(), peer_name.clone(), "receiving".into()));
                        let _ = cam_core
                            .send_to_peer(
                                &peer_id,
                                WeaveMessage::CameraControl {
                                    action: "start".into(),
                                    lens: Some("rear_wide".into()),
                                    torch: Some(false),
                                    include_mic: Some(include_mic),
                                },
                            )
                            .await;
                        let _ = cam_core.events.send(DaemonEvent::CameraStatusChanged {
                            from_device_id: peer_id,
                            from_device_name: peer_name,
                            active: true,
                            lens: slot.label().into(),
                            torch: false,
                        });
                    }
                    CameraDemandEvent::Stop { slot, peer_id } => {
                        let peer_name = cam_core
                            .peers
                            .read()
                            .await
                            .get(&peer_id)
                            .map(|p| p.info.device_name.clone())
                            .unwrap_or_else(|| slot.label().to_string());
                        info!(
                            "All apps closed {} — auto-stopping remote camera on {}",
                            slot.label(),
                            peer_name
                        );
                        cam_core.camera.set_slot_streaming(slot, &peer_id, false).await;
                        let _ = cam_core
                            .send_to_peer(
                                &peer_id,
                                WeaveMessage::CameraControl {
                                    action: "stop".into(),
                                    lens: None,
                                    torch: Some(false),
                                    include_mic: Some(false),
                                },
                            )
                            .await;
                        if !cam_core.camera.is_active().await && !cam_core.webcam_sender.is_active().await {
                            *cam_core.camera_peer.write().await = None;
                        }
                        let _ = cam_core.events.send(DaemonEvent::CameraStatusChanged {
                            from_device_id: peer_id,
                            from_device_name: peer_name,
                            active: false,
                            lens: slot.label().into(),
                            torch: false,
                        });
                    }
                }
            }
        });

        core
    }

    pub async fn set_local_file_server(&self, srv: Arc<LinuxFileServer>) {
        *self.local_file_server.write().await = Some(srv);
    }

    async fn announce_file_server_to(&self, peer_id: &str) {
        let info = self
            .local_file_server
            .read()
            .await
            .as_ref()
            .map(|srv| (srv.port, srv.token.clone()));
        if let Some((port, token)) = info {
            let _ = self
                .send_to_peer(peer_id, WeaveMessage::FileServerInfo { port, token, secure: true })
                .await;
        }
    }

    pub async fn set_local_tailscale_addr(&self, addr: Option<String>) {
        *self.local_tailscale_addr.write().await = addr;
    }

    pub async fn local_device_info(&self) -> DeviceInfo {
        let settings = self.settings.read().await;
        let mut info = build_local_device_info(&self.identity, &settings);
        if let Some(ts) = self.local_tailscale_addr.read().await.clone() {
            if !info.alt_addresses.contains(&ts) {
                info.alt_addresses.push(ts);
            }
        }
        info
    }

    /// Cross-network automatic reconnection & discovery over Tailscale (`100.x.y.z:42421`).
    /// Only dials disconnected peers or online Tailnet peers not yet linked on LAN!
    pub async fn try_cross_network_sync(self: &Arc<Self>, online_tailscale_addrs: Vec<String>) {
        let mut targets: Vec<String> = Vec::new();
        let connected_ips: HashSet<String> = {
            let peers = self.peers.read().await;
            let trusted = self.trusted.read().await;
            let mut set = HashSet::new();
            for (pid, p) in peers.iter() {
                if p.tx.is_some() {
                    if let Some(ref a) = p.address {
                        set.insert(a.clone());
                    }
                    for alt in &p.info.alt_addresses {
                        set.insert(alt.clone());
                    }
                    if let Some(tp) = trusted.get(pid) {
                        if let Some(ref la) = tp.last_address {
                            set.insert(la.clone());
                        }
                        for alt in &tp.alt_addresses {
                            set.insert(alt.clone());
                        }
                    }
                }
            }
            set
        };

        // 1. Collect known alt_addresses (Tailscale IPs) of disconnected trusted peers
        {
            let trusted = self.trusted.read().await;
            let peers = self.peers.read().await;
            for (pid, tp) in trusted.iter() {
                let is_connected = peers.get(pid).is_some_and(|p| p.tx.is_some());
                if !is_connected {
                    for alt in &tp.alt_addresses {
                        if !connected_ips.contains(alt) && !targets.contains(alt) {
                            targets.push(alt.clone());
                        }
                    }
                }
            }
        }

        // 2. Also probe online Tailnet peers that aren't already connected (enables zero-config
        // cross-network discovery + Mesh Passphrase auto-trust across 5G / remote Wi-Fi!)
        for addr in online_tailscale_addrs {
            if !connected_ips.contains(&addr) && !targets.contains(&addr) {
                targets.push(addr);
            }
        }

        for addr in targets {
            let core = Arc::clone(self);
            tokio::spawn(async move {
                let _ = tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    core.connect_to_address(&addr),
                )
                .await;
            });
        }
    }

    pub async fn get_settings(&self) -> WeaveSettings {
        self.settings.read().await.clone()
    }

    pub async fn update_settings(&self, next: WeaveSettings) -> Result<()> {
        self.config.save_settings(&next)?;
        *self.settings.write().await = next;
        Ok(())
    }

    pub async fn list_devices(&self) -> Vec<PeerSummary> {
        let peers = self.peers.read().await;
        let trusted = self.trusted.read().await;
        let mut list: Vec<PeerSummary> = peers
            .values()
            .map(|p| PeerSummary {
                device_id: p.info.device_id.clone(),
                device_name: p.info.device_name.clone(),
                kind: p.info.kind,
                os_name: p.info.os_name.clone(),
                address: p.address.clone(),
                trusted: trusted.contains_key(&p.info.device_id),
                connected: p.tx.is_some(),
                pairing_pending: p.pairing_pending,
                sas_code: p.sas_code.clone(),
                battery_percent: p.info.battery_percent,
                last_seen: p.last_seen,
            })
            .collect();
        list.sort_by(|a, b| {
            b.connected
                .cmp(&a.connected)
                .then_with(|| b.trusted.cmp(&a.trusted))
                .then_with(|| a.device_name.cmp(&b.device_name))
        });
        list
    }

    pub async fn handle_discovery_beacon(self: &Arc<Self>, beacon: DiscoveryBeacon, from: SocketAddr) {
        if beacon.device_id == self.identity.device_id {
            return;
        }
        let addr_str = format!("{}:{}", from.ip(), beacon.tcp_port);
        let is_trusted = self.trusted.read().await.contains_key(&beacon.device_id);
        let (should_connect, changed) = {
            let mut peers = self.peers.write().await;
            let existed = peers.contains_key(&beacon.device_id);
            let entry = peers.entry(beacon.device_id.clone()).or_insert_with(|| LivePeer {
                info: DeviceInfo {
                    device_id: beacon.device_id.clone(),
                    device_name: beacon.device_name.clone(),
                    kind: beacon.kind,
                    os_name: beacon.os_name.clone(),
                    public_key_b64: beacon.public_key_b64.clone(),
                    protocol_version: beacon.protocol_version,
                    battery_percent: beacon.battery_percent,
                    charging: None,
                    capabilities: Default::default(),
                    alt_addresses: Vec::new(),
                },
                address: Some(addr_str.clone()),
                sas_code: None,
                tx: None,
                session_id: 0,
                file_server: None,
                pairing_pending: false,
                pair_requested_key: None,
                last_seen: Utc::now(),
            });
            let mut dirty = !existed;
            if entry.info.device_name != beacon.device_name {
                entry.info.device_name = beacon.device_name;
                dirty = true;
            }
            if entry.info.battery_percent != beacon.battery_percent {
                entry.info.battery_percent = beacon.battery_percent;
                dirty = true;
            }
            if entry.address.as_deref() != Some(addr_str.as_str()) {
                entry.address = Some(addr_str.clone());
            }
            entry.last_seen = Utc::now();

            // Tie-breaker avoids simultaneous dual connections between two trusted peers.
            let conn_needed =
                is_trusted && entry.tx.is_none() && self.identity.device_id < beacon.device_id;
            (conn_needed, dirty)
        };

        if changed {
            let _ = self.events.send(DaemonEvent::DevicesChanged);
        }
        if should_connect {
            let mut in_flight = self.connecting_peers.write().await;
            if in_flight.insert(beacon.device_id.clone()) {
                drop(in_flight);
                let core = Arc::clone(self);
                let pid = beacon.device_id.clone();
                tokio::spawn(async move {
                    if let Err(e) = core.connect_to_address(&addr_str).await {
                        warn!("auto-connect to {addr_str} failed: {e}");
                    }
                    core.connecting_peers.write().await.remove(&pid);
                });
            }
        }
    }

    pub async fn connect_to_address(self: &Arc<Self>, addr: &str) -> Result<String> {
        let stream = TcpStream::connect(addr).await?;
        let _ = stream.set_nodelay(true);
        let local_info = self.local_device_info().await;
        let hs = perform_client_handshake(stream, &self.identity, local_info).await?;
        let peer_id = hs.peer.device_id.clone();
        self.register_connected_channel(hs, Some(addr.to_string())).await?;
        Ok(peer_id)
    }

    pub async fn accept_incoming_tcp(self: &Arc<Self>, stream: TcpStream, remote: SocketAddr) -> Result<()> {
        let _ = stream.set_nodelay(true);
        let local_info = self.local_device_info().await;
        let hs = perform_server_handshake(stream, &self.identity, local_info).await?;
        self.register_connected_channel(hs, Some(remote.to_string())).await
    }

    async fn register_connected_channel(
        self: &Arc<Self>,
        hs: HandshakeResult,
        address: Option<String>,
    ) -> Result<()> {
        let HandshakeResult { peer, sas_code, channel_binding, is_initiator, channel } = hs;
        let session = SessionContext {
            peer_key_b64: peer.public_key_b64.clone(),
            channel_binding,
            is_initiator,
            mesh_proof_seen: AtomicBool::new(false),
        };
        // If already trusted, verify public key matches pinned Ed25519 identity!
        if let Some(pinned) = self.trusted.read().await.get(&peer.device_id) {
            if pinned.public_key_b64 != peer.public_key_b64 {
                return Err(anyhow!(
                    "SECURITY: public key mismatch for trusted peer {}",
                    peer.device_id
                ));
            }
        }

        let peer_id = peer.device_id.clone();
        let peer_name = peer.device_name.clone();
        let my_session_id = self.next_session_id.fetch_add(1, Ordering::Relaxed);
        let (tx, mut rx) = mpsc::channel::<WeaveMessage>(128);

        {
            let mut peers = self.peers.write().await;
            let entry = peers.entry(peer_id.clone()).or_insert_with(|| LivePeer {
                info: peer.clone(),
                address: address.clone(),
                sas_code: Some(sas_code.clone()),
                tx: Some(tx.clone()),
                session_id: my_session_id,
                file_server: None,
                pairing_pending: false,
                pair_requested_key: None,
                last_seen: Utc::now(),
            });
            if entry.info.public_key_b64 != peer.public_key_b64 {
                // A different identity now holds this device ID: a pairing prompt raised by the
                // previous one must not carry over to it.
                entry.pairing_pending = false;
            }
            entry.info = peer.clone();
            if address.is_some() {
                entry.address = address.clone();
            }
            entry.sas_code = Some(sas_code.clone());
            entry.tx = Some(tx.clone());
            entry.session_id = my_session_id;
            entry.last_seen = Utc::now();
        }

        // Persist latest LAN + Tailscale alt_addresses for trusted peers so cross-network failover is instant!
        {
            let mut trusted = self.trusted.write().await;
            if let Some(tp) = trusted.get_mut(&peer_id) {
                let mut dirty = false;
                if let Some(ref addr) = address {
                    if addr.starts_with("100.") {
                        if !tp.alt_addresses.contains(addr) {
                            tp.alt_addresses.push(addr.clone());
                            dirty = true;
                        }
                    } else if tp.last_address.as_deref() != Some(addr.as_str()) {
                        tp.last_address = Some(addr.clone());
                        dirty = true;
                    }
                }
                for alt in &peer.alt_addresses {
                    if !alt.is_empty() && !tp.alt_addresses.contains(alt) {
                        tp.alt_addresses.push(alt.clone());
                        dirty = true;
                    }
                }
                if dirty {
                    let _ = self.config.save_trusted_peers(&trusted);
                }
            }
        }

        info!("encrypted session #{my_session_id} established with {peer_name} ({peer_id}), SAS={sas_code}");
        if self.is_trusted_key(&peer_id, &peer.public_key_b64).await {
            self.activate_trusted_session(&peer).await;
        }
        // The side that dialled proves the passphrase first; the other side answers only a valid
        // proof, so a stranger connecting to us learns nothing they could test guesses against.
        if session.is_initiator && peer.protocol_version >= MESH_PROOF_MIN_VERSION {
            let core = Arc::clone(self);
            let binding = session.channel_binding;
            let peer_key = session.peer_key_b64.clone();
            let proof_tx = tx.clone();
            tokio::spawn(async move {
                if let Some(key) = core.mesh_key().await {
                    let proof = mesh_proof(
                        &key,
                        MeshRole::Initiator,
                        &binding,
                        &core.identity.verifying_key_b64,
                        &peer_key,
                    );
                    let _ = proof_tx
                        .send(WeaveMessage::MeshProof { proof_b64: B64.encode(proof) })
                        .await;
                }
            });
        }
        drop(tx);
        let _ = self.events.send(DaemonEvent::DevicesChanged);

        let core = Arc::clone(self);
        tokio::spawn(async move {
            // Reading and writing run independently. `recv` must never be cancelled part-way
            // through a frame, so the select below may only drop it when the session is over.
            let (mut sender, mut receiver) = channel.split();
            let writer_name = peer_name.clone();
            let mut writer = tokio::spawn(async move {
                while let Some(msg) = rx.recv().await {
                    if let Err(e) = sender.send(&msg).await {
                        warn!("send to {writer_name} failed: {e}");
                        break;
                    }
                }
            });
            loop {
                let incoming = tokio::select! {
                    _ = &mut writer => break,
                    incoming = receiver.recv() => incoming,
                };
                match incoming {
                    Ok(Some(msg)) => {
                        if let Err(e) = core.handle_peer_message(&peer_id, &session, msg).await {
                            warn!("error handling message from {peer_name}: {e}");
                        }
                    }
                    Ok(None) => {
                        info!("peer {peer_name} session #{my_session_id} disconnected");
                        break;
                    }
                    Err(e) => {
                        warn!("recv from {peer_name} session #{my_session_id} failed: {e}");
                        break;
                    }
                }
            }
            writer.abort();

            // CRITICAL: Only clear live state if no newer session superseded this socket!
            let still_current = {
                let mut peers = core.peers.write().await;
                if let Some(p) = peers.get_mut(&peer_id) {
                    if p.session_id == my_session_id {
                        p.tx = None;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            };
            if still_current {
                core.universal_control.on_peer_disconnected(&peer_id).await;
                core.camera.disarm_peer(&peer_id).await;
                let clear_cam_peer = core
                    .camera_peer
                    .read()
                    .await
                    .as_ref()
                    .is_some_and(|(pid, _, _)| pid == &peer_id);
                if clear_cam_peer {
                    *core.camera_peer.write().await = None;
                }
                let stop_relay = core
                    .audio_relay_peer
                    .read()
                    .await
                    .as_ref()
                    .is_some_and(|(pid, _, _)| pid == &peer_id);
                if stop_relay {
                    core.audio_relay.stop_all().await;
                    *core.audio_relay_peer.write().await = None;
                    let _ = core.events.send(DaemonEvent::AudioRelayChanged {
                        active: false,
                        peer_name: peer_name.clone(),
                        direction: String::new(),
                    });
                }
                proximity::clear_pam_proximity_token();
                let _ = core.events.send(DaemonEvent::DevicesChanged);
            }
        });

        Ok(())
    }

    /// True when `device_id` is trusted *and* `key_b64` is the identity we pinned for it.
    async fn is_trusted_key(&self, device_id: &str, key_b64: &str) -> bool {
        self.trusted
            .read()
            .await
            .get(device_id)
            .is_some_and(|tp| tp.public_key_b64 == key_b64)
    }

    /// Stretched key for the configured Mesh Passphrase, or `None` when no passphrase is set.
    async fn mesh_key(&self) -> Option<[u8; 32]> {
        let passphrase = self.settings.read().await.mesh_account_key.clone()?;
        let mut cache = self.mesh_key_cache.lock().await;
        if let Some((cached_for, key)) = cache.as_ref() {
            if *cached_for == passphrase {
                return Some(*key);
            }
        }
        let input = passphrase.clone();
        let key = tokio::task::spawn_blocking(move || derive_mesh_key(&input))
            .await
            .ok()??;
        *cache = Some((passphrase, key));
        Some(key)
    }

    fn mesh_guessing_blocked(&self) -> bool {
        let mut f = self.mesh_failures.lock().unwrap();
        if f.0.elapsed() > Duration::from_secs(60) {
            *f = (Instant::now(), 0);
        }
        f.1 >= MESH_MAX_FAILURES_PER_MINUTE
    }

    /// Checks a peer's Mesh Passphrase proof and trusts the identity that owns this session.
    async fn handle_mesh_proof(
        self: &Arc<Self>,
        peer_id: &str,
        session: &SessionContext,
        proof_b64: &str,
    ) -> Result<()> {
        // One attempt per session, and a global limit on wrong answers.
        if session.mesh_proof_seen.swap(true, Ordering::Relaxed) || self.mesh_guessing_blocked() {
            return Ok(());
        }
        let Some(key) = self.mesh_key().await else {
            return Ok(());
        };
        let own_key = self.identity.verifying_key_b64.as_str();
        let peer_key = session.peer_key_b64.as_str();
        let (prover, initiator_key, responder_key) = if session.is_initiator {
            (MeshRole::Responder, own_key, peer_key)
        } else {
            (MeshRole::Initiator, peer_key, own_key)
        };
        let proof = B64.decode(proof_b64).unwrap_or_default();
        let binding = &session.channel_binding;
        if !verify_mesh_proof(&key, prover, binding, initiator_key, responder_key, &proof) {
            self.mesh_failures.lock().unwrap().1 += 1;
            warn!("Mesh Passphrase proof from {peer_id} did not match");
            return Ok(());
        }

        let (info, tx) = {
            let peers = self.peers.read().await;
            let p = peers.get(peer_id).ok_or_else(|| anyhow!("peer missing"))?;
            if p.info.public_key_b64 != session.peer_key_b64 {
                return Err(anyhow!("session was replaced by another identity"));
            }
            (p.info.clone(), p.tx.clone())
        };
        if !session.is_initiator {
            if let Some(tx) = tx {
                let reply =
                    mesh_proof(&key, MeshRole::Responder, binding, initiator_key, responder_key);
                tx.send(WeaveMessage::MeshProof { proof_b64: B64.encode(reply) }).await?;
            }
        }
        if !self.is_trusted_key(peer_id, &session.peer_key_b64).await {
            info!("Mesh Passphrase verified for {} ({peer_id}); trusting device", info.device_name);
            self.trust_peer(info.clone()).await?;
            self.activate_trusted_session(&info).await;
        }
        Ok(())
    }

    /// Work that starts once a connected peer is trusted: file server, Deskflow, standby camera.
    async fn activate_trusted_session(self: &Arc<Self>, peer: &DeviceInfo) {
        let peer_id = peer.device_id.as_str();
        let peer_name = peer.device_name.clone();
        self.announce_file_server_to(peer_id).await;
        // If Deskflow Server is already active on this PC for this peer (e.g. peer just booted
        // onto SDDM/GDM login screen, logged out, or handed over to user weaved),
        // hot-swap the live channel and automatically re-attach with zero clicks!
        let live_tx_opt = self.peers.read().await.get(peer_id).and_then(|p| p.tx.clone());
        if let Some(live_tx) = live_tx_opt {
            if let Some(edge) = self
                .universal_control
                .reattach_server_peer(peer_id, live_tx)
                .await
            {
                let opp = crate::universal_control::opposite_edge(&edge);
                info!("Auto-reattaching Deskflow to {peer_name} (return_edge={opp})");
                let _ = self
                    .send_to_peer(
                        peer_id,
                        WeaveMessage::UniversalControl {
                            action: "start".into(),
                            message: String::new(),
                            edge: opp.into(),
                            pos_norm: 0.5,
                        },
                    )
                    .await;
            }
        }
        // Auto-arm this trusted peer's dedicated standby virtual camera slot
        // (Phone -> /dev/video10, Desktop -> /dev/video11) with LED OFF until Meet/OBS opens it!
        if self.settings.read().await.continuity_camera {
            let slot = CameraSlot::from_device_kind(&format!("{:?}", peer.kind));
            let arm_core = Arc::clone(self);
            let arm_pid = peer_id.to_string();
            let arm_name = peer_name.clone();
            tokio::spawn(async move {
                if let Ok((path, already_busy, _)) = arm_core
                    .camera
                    .arm_slot(slot, &arm_pid, &arm_name, true, arm_core.camera_demand_tx.clone())
                    .await
                {
                    if already_busy {
                        let _ = arm_core
                            .camera_demand_tx
                            .try_send(CameraDemandEvent::Start {
                                slot,
                                peer_id: arm_pid,
                                include_mic: true,
                            });
                    } else {
                        debug!("Standby camera {} ready on {} for {}", slot.label(), path, arm_name);
                    }
                }
            });
        }
        // Gentle one-shot low-battery nudge (<= 15% and not charging)
        if let Some(pct) = peer.battery_percent {
            if pct <= 15 && peer.charging != Some(true) {
                let mut notified = self.low_battery_notified.write().await;
                if notified.insert(peer_id.to_string()) {
                    let _ = self.events.send(DaemonEvent::NotificationReceived {
                        from_device_id: peer_id.to_string(),
                        from_device_name: peer_name.clone(),
                        notification_id: format!("low-bat-{peer_id}"),
                        app_name: "Weave Battery".into(),
                        title: format!("{peer_name} Low Battery ({pct}%)"),
                        body: "Plug in soon to keep Continuity active.".into(),
                        can_reply: false,
                    });
                }
            } else if pct >= 25 {
                self.low_battery_notified.write().await.remove(peer_id);
            }
        }
    }

    async fn handle_peer_message(
        self: &Arc<Self>,
        peer_id: &str,
        session: &SessionContext,
        msg: WeaveMessage,
    ) -> Result<()> {
        let is_trusted = self.is_trusted_key(peer_id, &session.peer_key_b64).await;
        let peer_name = self
            .peers
            .read()
            .await
            .get(peer_id)
            .map(|p| p.info.device_name.clone())
            .unwrap_or_else(|| peer_id.to_string());

        match msg {
            WeaveMessage::PairRequest { device } => {
                if device.device_id != peer_id || device.public_key_b64 != session.peer_key_b64 {
                    return Err(anyhow!("SECURITY: PairRequest names a different device"));
                }
                let sas = {
                    let mut peers = self.peers.write().await;
                    let entry = peers
                        .get_mut(peer_id)
                        .ok_or_else(|| anyhow!("peer missing"))?;
                    if entry.info.public_key_b64 != session.peer_key_b64 {
                        return Err(anyhow!("session was replaced by another identity"));
                    }
                    entry.info = device;
                    entry.pairing_pending = true;
                    entry.sas_code.clone().unwrap_or_default()
                };
                let _ = self.events.send(DaemonEvent::PairingRequested {
                    device_id: peer_id.to_string(),
                    device_name: peer_name,
                    sas_code: sas,
                });
                let _ = self.events.send(DaemonEvent::DevicesChanged);
            }
            WeaveMessage::PairAccept { device } => {
                if device.device_id != peer_id || device.public_key_b64 != session.peer_key_b64 {
                    return Err(anyhow!("SECURITY: PairAccept names a different device"));
                }
                // Only an answer to a request the user made here counts as pairing.
                let requested = self.peers.write().await.get_mut(peer_id).is_some_and(|p| {
                    p.pair_requested_key
                        .take_if(|k| *k == session.peer_key_b64)
                        .is_some()
                });
                if !requested {
                    return Err(anyhow!("SECURITY: ignoring PairAccept that was never requested"));
                }
                self.trust_peer(device).await?;
                self.announce_file_server_to(peer_id).await;
            }
            WeaveMessage::MeshProof { proof_b64 } => {
                self.handle_mesh_proof(peer_id, session, &proof_b64).await?;
            }
            WeaveMessage::PairReject { reason } => {
                warn!("pair rejected by {peer_name}: {reason}");
                if let Some(p) = self.peers.write().await.get_mut(peer_id) {
                    p.pairing_pending = false;
                    p.pair_requested_key = None;
                }
                let _ = self.events.send(DaemonEvent::DevicesChanged);
            }
            // All operational messages strictly require the peer to be paired & trusted!
            _ if !is_trusted => {
                warn!("ignoring operational message from untrusted peer {peer_name}");
            }
            WeaveMessage::Unpair => {
                self.trusted.write().await.remove(peer_id);
                let _ = self
                    .config
                    .save_trusted_peers(&*self.trusted.read().await);
                let _ = self.events.send(DaemonEvent::DevicesChanged);
            }
            WeaveMessage::Heartbeat {
                battery_percent,
                charging,
                ..
            } => {
                if let Some(p) = self.peers.write().await.get_mut(peer_id) {
                    p.info.battery_percent = battery_percent;
                    p.info.charging = charging;
                    p.last_seen = Utc::now();
                }
                let _ = self.events.send(DaemonEvent::DevicesChanged);
            }
            WeaveMessage::ClipboardSync(payload) => {
                if !self.settings.read().await.clipboard_sync {
                    return Ok(());
                }
                {
                    let mut last = self.last_clipboard_hash.write().await;
                    if last.as_deref() == Some(payload.content_hash.as_str()) {
                        return Ok(());
                    }
                    *last = Some(payload.content_hash.clone());
                }
                if let Some(text) = payload.text {
                    let otp_code = payload.otp_code.unwrap_or_default();
                    self.record_clipboard_vault(text.clone(), peer_name.clone(), !otp_code.is_empty())
                        .await;
                    let _ = self.events.send(DaemonEvent::ClipboardReceived {
                        from_device_id: peer_id.to_string(),
                        from_device_name: peer_name,
                        text,
                        otp_code,
                    });
                } else if let Some(data_b64) = payload.data_b64 {
                    let _ = self.events.send(DaemonEvent::ClipboardImageReceived {
                        from_device_id: peer_id.to_string(),
                        from_device_name: peer_name,
                        mime_type: payload.mime_type,
                        data_b64,
                    });
                }
            }
            WeaveMessage::FileOffer(offer) => {
                let auto_accept = self.settings.read().await.airdrop_auto_accept;
                let tid = offer.transfer_id.clone();
                let fname = offer.file_name.clone();
                let size = offer.size_bytes;

                self.pending_offers.write().await.insert(
                    tid.clone(),
                    PendingIncomingOffer {
                        peer_id: peer_id.to_string(),
                        offer,
                    },
                );

                let _ = self.events.send(DaemonEvent::FileOfferReceived {
                    transfer_id: tid.clone(),
                    from_device_id: peer_id.to_string(),
                    from_device_name: peer_name,
                    file_name: fname,
                    size_bytes: size,
                });

                if auto_accept {
                    self.accept_transfer(&tid).await?;
                }
            }
            WeaveMessage::FileAccept { transfer_id } => {
                if let Some(out) = self.outgoing_transfers.write().await.remove(&transfer_id) {
                    let core = Arc::clone(self);
                    tokio::spawn(async move {
                        if let Err(e) = core.stream_outgoing_file(out).await {
                            warn!("file stream failed: {e}");
                        }
                    });
                }
            }
            WeaveMessage::FileReject { transfer_id, reason } => {
                warn!("file transfer {transfer_id} rejected: {reason}");
                self.outgoing_transfers.write().await.remove(&transfer_id);
            }
            WeaveMessage::FileChunk {
                transfer_id,
                data_b64,
                ..
            } => {
                let progress = {
                    let mut writers = self.active_writers.write().await;
                    if let Some(writer) = writers.get_mut(&transfer_id) {
                        let pct = writer.write_chunk_b64(&data_b64).await?;
                        Some((writer.file_name.clone(), pct))
                    } else {
                        None
                    }
                };
                if let Some((file_name, percent)) = progress {
                    let _ = self.events.send(DaemonEvent::TransferProgress {
                        transfer_id,
                        file_name,
                        percent,
                        direction: "incoming".into(),
                    });
                }
            }
            WeaveMessage::FileComplete { transfer_id, .. } => {
                if let Some(writer) = self.active_writers.write().await.remove(&transfer_id) {
                    let file_name = writer.file_name.clone();
                    let saved = writer.finish().await?;
                    info!("received AirDrop file: {}", saved.display());
                    let _ = self.events.send(DaemonEvent::TransferCompleted {
                        transfer_id,
                        file_name,
                        saved_path: saved.to_string_lossy().to_string(),
                        direction: "incoming".into(),
                    });
                }
            }
            WeaveMessage::HandoffUpdate(item) => {
                if self.settings.read().await.handoff_sync {
                    let _ = self.events.send(DaemonEvent::HandoffUpdated {
                        from_device_id: peer_id.to_string(),
                        from_device_name: peer_name,
                        app_id: item.app_id,
                        title: item.title,
                        uri: item.uri,
                    });
                }
            }
            WeaveMessage::HandoffClear => {}
            WeaveMessage::FocusSync { dnd_enabled } => {
                if self.settings.read().await.focus_sync {
                    let _ = self.events.send(DaemonEvent::DndChanged {
                        from_device_name: peer_name,
                        enabled: dnd_enabled,
                    });
                }
            }
            WeaveMessage::RingRequest { reason } => {
                let _ = self.events.send(DaemonEvent::RingReceived {
                    from_device_name: peer_name,
                    reason,
                });
            }
            WeaveMessage::NotificationEvent {
                notification_id,
                app_name,
                title,
                body,
                can_reply,
            } => {
                if self.settings.read().await.notifications_sync {
                    // Also auto-extract 2FA OTP from incoming SMS notifications into clipboard!
                    if let Some(otp) = weave_protocol::detect_otp_code(&body) {
                        if self.settings.read().await.clipboard_sync {
                            self.record_clipboard_vault(otp.clone(), format!("{peer_name} · 2FA"), true)
                                .await;
                            let _ = self.events.send(DaemonEvent::ClipboardReceived {
                                from_device_id: peer_id.to_string(),
                                from_device_name: peer_name.clone(),
                                text: otp.clone(),
                                otp_code: otp,
                            });
                        }
                    }
                    let _ = self.events.send(DaemonEvent::NotificationReceived {
                        from_device_id: peer_id.to_string(),
                        from_device_name: peer_name,
                        notification_id,
                        app_name,
                        title,
                        body,
                        can_reply,
                    });
                }
            }
            WeaveMessage::NotificationDismiss { notification_id } => {
                let _ = self.events.send(DaemonEvent::NotificationDismissed { notification_id });
            }
            WeaveMessage::NotificationReply { .. } => {
                // Handled on the phone side (Android NotificationListenerService RemoteInput)
            }
            WeaveMessage::CallEvent {
                call_id,
                caller_name,
                caller_number,
                state,
            } => {
                if self.settings.read().await.calls_audio {
                    match state.as_str() {
                        "ringing" | "answered" => self.audio.on_call_started().await,
                        "ended" | "missed" => {
                            self.audio.set_mic_muted(false).await;
                            self.audio.on_call_ended().await;
                        }
                        _ => {}
                    }
                    let audio_device = CallAudioCoordinator::default_audio_device_name().await;
                    let _ = self.events.send(DaemonEvent::CallStateChanged {
                        from_device_id: peer_id.to_string(),
                        from_device_name: peer_name,
                        call_id,
                        caller_name,
                        caller_number,
                        state,
                        audio_device,
                    });
                }
            }
            WeaveMessage::CallAction { .. } => {
                // Handled on the phone side (Android TelecomManager)
            }
            WeaveMessage::CameraControl { action, .. } => {
                // Desktop <-> Laptop Webcam Sharing: stream this Linux PC's real hardware webcam!
                if action == "start" {
                    let tx_opt = self
                        .peers
                        .read()
                        .await
                        .get(peer_id)
                        .and_then(|p| p.tx.clone());
                    if let Some(tx) = tx_opt {
                        match self.webcam_sender.start(tx).await {
                            Ok(()) => {
                                *self.camera_peer.write().await = Some((
                                    peer_id.to_string(),
                                    peer_name.clone(),
                                    "sending".into(),
                                ));
                                let _ = self.events.send(DaemonEvent::CameraStatusChanged {
                                    from_device_id: peer_id.to_string(),
                                    from_device_name: peer_name.clone(),
                                    active: true,
                                    lens: "webcam".into(),
                                    torch: false,
                                });
                                let _ = self
                                    .send_to_peer(
                                        peer_id,
                                        WeaveMessage::CameraStatus {
                                            active: true,
                                            lens: "webcam".into(),
                                            torch: false,
                                            width: 1280,
                                            height: 720,
                                            fps: 30,
                                        },
                                    )
                                    .await;
                            }
                            Err(e) => warn!("failed to start Linux webcam sharing: {e}"),
                        }
                    }
                } else if action == "stop" {
                    self.webcam_sender.stop().await;
                    *self.camera_peer.write().await = None;
                    let _ = self.events.send(DaemonEvent::CameraStatusChanged {
                        from_device_id: peer_id.to_string(),
                        from_device_name: peer_name.clone(),
                        active: false,
                        lens: "webcam".into(),
                        torch: false,
                    });
                    let _ = self
                        .send_to_peer(
                            peer_id,
                            WeaveMessage::CameraStatus {
                                active: false,
                                lens: "webcam".into(),
                                torch: false,
                                width: 1280,
                                height: 720,
                                fps: 30,
                            },
                        )
                        .await;
                }
            }
            WeaveMessage::CameraStatus {
                active,
                lens,
                torch,
                ..
            } => {
                if !active {
                    let kind_str = self
                        .peers
                        .read()
                        .await
                        .get(peer_id)
                        .map(|p| format!("{:?}", p.info.kind))
                        .unwrap_or_else(|| "phone".into());
                    let slot = CameraSlot::from_device_kind(&kind_str);
                    // Stop live streaming on this peer's slot while keeping standby virtual device clean!
                    self.camera.set_slot_streaming(slot, peer_id, false).await;
                    if !self.camera.is_active().await && !self.webcam_sender.is_active().await {
                        *self.camera_peer.write().await = None;
                    }
                }
                let _ = self.events.send(DaemonEvent::CameraStatusChanged {
                    from_device_id: peer_id.to_string(),
                    from_device_name: peer_name,
                    active,
                    lens,
                    torch,
                });
            }
            WeaveMessage::CameraFrame { jpeg_b64, .. } => {
                if self.settings.read().await.continuity_camera {
                    let _ = self.camera.push_jpeg_frame_b64(peer_id, &jpeg_b64).await;
                }
            }
            WeaveMessage::CameraAudioFrame { pcm16_b64, .. } => {
                if self.settings.read().await.continuity_camera {
                    let _ = self.camera.push_pcm16_audio_b64(peer_id, &pcm16_b64).await;
                }
            }
            WeaveMessage::HotspotRequest { .. } => {
                // Handled on the phone side
            }
            WeaveMessage::HotspotStatus {
                active,
                ssid,
                passphrase,
                network_type,
                signal_bars,
            } => {
                if self.settings.read().await.instant_hotspot {
                    if active && !ssid.is_empty() {
                        *self.active_hotspot_ssid.write().await = Some(ssid.clone());
                        let s = ssid.clone();
                        let p = passphrase.clone();
                        tokio::spawn(async move {
                            let _ = hotspot::connect_wifi_hotspot(&s, &p).await;
                        });
                    } else if !active {
                        if let Some(prev) = self.active_hotspot_ssid.write().await.take() {
                            tokio::spawn(async move {
                                hotspot::disconnect_wifi_hotspot(&prev).await;
                            });
                        }
                    }
                    let _ = self.events.send(DaemonEvent::HotspotStatusChanged {
                        from_device_id: peer_id.to_string(),
                        from_device_name: peer_name,
                        active,
                        ssid,
                        network_type,
                        signal_bars,
                    });
                }
            }
            WeaveMessage::ProximityPing { nonce, rssi_dbm } => {
                let _ = self
                    .send_to_peer(
                        peer_id,
                        WeaveMessage::ProximityPong {
                            nonce,
                            unlocked_phone: true,
                            rssi_dbm,
                        },
                    )
                    .await;
            }
            WeaveMessage::ProximityPong {
                nonce,
                unlocked_phone,
                rssi_dbm,
            } => {
                let expected = self.pending_proximity_nonce.read().await.clone();
                let nonce_ok = expected.as_deref() == Some(nonce.as_str()) || expected.is_none();
                let rssi = rssi_dbm.unwrap_or(-55);
                if nonce_ok && unlocked_phone && rssi >= -75 && self.settings.read().await.proximity_unlock {
                    proximity::unlock_desktop_session(peer_id).await;
                    let _ = self.events.send(DaemonEvent::ProximityChanged {
                        device_id: peer_id.to_string(),
                        device_name: peer_name,
                        nearby: true,
                        rssi_dbm: rssi,
                    });
                }
            }
            WeaveMessage::ListRemoteFiles { request_id, path } => {
                let entries = list_local_shared_files(&path).await;
                let _ = self
                    .send_to_peer(
                        peer_id,
                        WeaveMessage::RemoteFilesList {
                            request_id,
                            path,
                            entries,
                        },
                    )
                    .await;
            }
            WeaveMessage::RemoteFilesList {
                request_id,
                path,
                entries,
            } => {
                if let Some(waiter) = self.remote_file_waiters.write().await.remove(&request_id) {
                    let _ = waiter.send(entries.clone());
                }
                let _ = self.events.send(DaemonEvent::RemoteFilesListed {
                    request_id,
                    from_device_id: peer_id.to_string(),
                    path,
                    entries,
                });
            }
            WeaveMessage::PullRemoteFile { remote_path } => {
                let p = PathBuf::from(&remote_path);
                if p.is_file() {
                    let core = Arc::clone(self);
                    let pid = peer_id.to_string();
                    tokio::spawn(async move {
                        let _ = core.send_file_connected(&pid, p).await;
                    });
                }
            }
            WeaveMessage::ReadRemoteFile {
                request_id,
                remote_path,
            } => {
                let p = PathBuf::from(&remote_path);
                let reply = match tokio::fs::read(&p).await {
                    Ok(bytes) => WeaveMessage::RemoteFileData {
                        request_id,
                        mime_type: "application/octet-stream".into(),
                        data_b64: B64.encode(bytes),
                        error: None,
                    },
                    Err(e) => WeaveMessage::RemoteFileData {
                        request_id,
                        mime_type: String::new(),
                        data_b64: String::new(),
                        error: Some(e.to_string()),
                    },
                };
                let _ = self.send_to_peer(peer_id, reply).await;
            }
            WeaveMessage::RemoteFileData {
                request_id,
                mime_type,
                data_b64,
                error,
            } => {
                if let Some(tx) = self.remote_blob_waiters.write().await.remove(&request_id) {
                    let res = if let Some(err) = error {
                        Err(anyhow!(err))
                    } else {
                        B64.decode(&data_b64)
                            .map(|b| (mime_type, b))
                            .map_err(|e| anyhow!(e))
                    };
                    let _ = tx.send(res);
                }
            }
            WeaveMessage::FileServerInfo { secure: false, .. } => {
                warn!("{peer_name} runs an older Weave without encrypted file browsing; update it to browse its files");
            }
            WeaveMessage::FileServerInfo { port, token, secure: true } => {
                let mut peers = self.peers.write().await;
                if let Some(p) = peers.get_mut(peer_id) {
                    if let Some(addr) = p.address.as_deref() {
                        let host_ip = addr.split(':').next().unwrap_or("").to_string();
                        if !host_ip.is_empty() {
                            info!("registered high-speed binary media server for {peer_name} at {host_ip}:{port}");
                            p.file_server = Some(PeerFileServerEndpoint {
                                host_ip,
                                port,
                                token,
                            });
                        }
                    }
                }
            }
            WeaveMessage::AudioRelayControl {
                action,
                direction,
                udp_port,
                sample_rate,
                channels,
                token,
                mode,
            } => {
                if action == "start" {
                    let peer_ip = self
                        .peers
                        .read()
                        .await
                        .get(peer_id)
                        .and_then(|p| p.address.as_deref())
                        .and_then(|a| a.split(':').next())
                        .unwrap_or("")
                        .to_string();

                    if direction == "send_to_peer" {
                        // Peer wants to send its audio to us -> we receive & play via PipeWire!
                        if let Err(e) = self.audio_relay.start_receiving(&token, &peer_name).await {
                            warn!("failed to start Audio Relay receiver: {e}");
                        } else {
                            *self.audio_relay_peer.write().await = Some((
                                peer_id.to_string(),
                                peer_name.clone(),
                                "receive_from_peer".into(),
                            ));
                            let _ = self.events.send(DaemonEvent::AudioRelayChanged {
                                active: true,
                                peer_name: peer_name.clone(),
                                direction: "receive_from_peer".into(),
                            });
                            let _ = self
                                .send_to_peer(
                                    peer_id,
                                    WeaveMessage::AudioRelayStatus {
                                        active: true,
                                        direction: "receive_from_peer".into(),
                                        sample_rate,
                                        channels,
                                        mode: String::new(),
                                        volume_percent: 100,
                                    },
                                )
                                .await;
                        }
                    } else if direction == "receive_from_peer" && !peer_ip.is_empty() {
                        // Peer wants to listen to our desktop audio -> we capture PipeWire & stream to peer!
                        let port = if udp_port == 0 {
                            AUDIO_RELAY_UDP_PORT
                        } else {
                            udp_port
                        };
                        let eff_mode_req = if mode.is_empty() {
                            self.settings.read().await.audio_relay_mode.clone()
                        } else {
                            mode
                        };
                        match self
                            .audio_relay
                            .start_sending(&peer_ip, port, &token, &peer_name, &eff_mode_req)
                            .await
                        {
                            Err(e) => warn!("failed to start Audio Relay sender: {e}"),
                            Ok(eff_mode) => {
                                *self.audio_relay_peer.write().await = Some((
                                    peer_id.to_string(),
                                    peer_name.clone(),
                                    "send_to_peer".into(),
                                ));
                                let _ = self.events.send(DaemonEvent::AudioRelayChanged {
                                    active: true,
                                    peer_name: peer_name.clone(),
                                    direction: "send_to_peer".into(),
                                });
                                let _ = self
                                    .send_to_peer(
                                        peer_id,
                                        WeaveMessage::AudioRelayStatus {
                                            active: true,
                                            direction: "send_to_peer".into(),
                                            sample_rate,
                                            channels,
                                            mode: eff_mode.as_str().into(),
                                            volume_percent: 100,
                                        },
                                    )
                                    .await;
                            }
                        }
                    }
                } else {
                    self.audio_relay.stop_all().await;
                    *self.audio_relay_peer.write().await = None;
                    let _ = self.events.send(DaemonEvent::AudioRelayChanged {
                        active: false,
                        peer_name: peer_name.clone(),
                        direction: String::new(),
                    });
                }
            }
            WeaveMessage::AudioRelayStatus {
                active, direction, ..
            } => {
                if !active {
                    self.audio_relay.stop_all().await;
                    *self.audio_relay_peer.write().await = None;
                }
                let _ = self.events.send(DaemonEvent::AudioRelayChanged {
                    active,
                    peer_name,
                    direction,
                });
            }
            WeaveMessage::UniversalControl {
                action,
                edge,
                pos_norm,
                ..
            } => match action.as_str() {
                "start" => {
                    let core = Arc::clone(self);
                    let pid = peer_id.to_string();
                    let peer_tx_opt = self
                        .peers
                        .read()
                        .await
                        .get(peer_id)
                        .and_then(|p| p.tx.clone());
                    if let Some(peer_tx) = peer_tx_opt {
                        tokio::spawn(async move {
                            match core
                                .universal_control
                                .start_client(pid.clone(), edge.clone(), peer_tx)
                                .await
                            {
                                Ok(()) => {
                                    let _ = core
                                        .send_to_peer(
                                            &pid,
                                            WeaveMessage::UniversalControl {
                                                action: "ready".into(),
                                                message: "RemoteDesktop active".into(),
                                                edge,
                                                pos_norm: 0.5,
                                            },
                                        )
                                        .await;
                                }
                                Err(e) => {
                                    warn!("Universal Control client start failed: {e}");
                                    let _ = core
                                        .send_to_peer(
                                            &pid,
                                            WeaveMessage::UniversalControl {
                                                action: "error".into(),
                                                message: e.to_string(),
                                                edge: String::new(),
                                                pos_norm: 0.5,
                                            },
                                        )
                                        .await;
                                }
                            }
                        });
                    }
                }
                "enter" => {
                    let ok = self
                        .universal_control
                        .handle_client_enter(&edge, pos_norm)
                        .await;
                    if !ok {
                        // Client RemoteDesktop not ready yet -> immediately bounce cursor back!
                        let _ = self
                            .send_to_peer(
                                peer_id,
                                WeaveMessage::UniversalControl {
                                    action: "leave".into(),
                                    message: "RemoteDesktop not ready".into(),
                                    edge,
                                    pos_norm,
                                },
                            )
                            .await;
                    }
                }
                "enter_ack" => {
                    self.universal_control.handle_enter_ack().await;
                }
                "release_keys" => {
                    self.universal_control.handle_release_keys().await;
                }
                "leave" => {
                    self.universal_control.handle_peer_leave(pos_norm).await;
                }
                "stop" => {
                    self.universal_control.stop_client().await;
                }
                _ => {}
            },
            WeaveMessage::InputEvent {
                kind,
                dx,
                dy,
                code,
                state,
            } => {
                // O(1) non-blocking enqueue onto dedicated cached-proxy worker (NEVER stalls TCP!)
                self.universal_control
                    .enqueue_event(kind, dx, dy, code, state)
                    .await;
            }
        }
        Ok(())
    }

    async fn trust_peer(&self, info: DeviceInfo) -> Result<()> {
        let addr = self
            .peers
            .read()
            .await
            .get(&info.device_id)
            .and_then(|p| p.address.clone());
        {
            let mut trusted = self.trusted.write().await;
            trusted.insert(
                info.device_id.clone(),
                TrustedPeer {
                    device_id: info.device_id.clone(),
                    device_name: info.device_name.clone(),
                    kind: info.kind,
                    os_name: info.os_name.clone(),
                    public_key_b64: info.public_key_b64.clone(),
                    last_address: addr,
                    alt_addresses: info.alt_addresses.clone(),
                },
            );
            self.config.save_trusted_peers(&trusted)?;
        }
        if let Some(p) = self.peers.write().await.get_mut(&info.device_id) {
            p.pairing_pending = false;
        }
        let _ = self.events.send(DaemonEvent::DevicesChanged);
        Ok(())
    }

    pub async fn request_pair(self: &Arc<Self>, device_id: &str) -> Result<String> {
        self.ensure_connected(device_id).await?;
        let local = self.local_device_info().await;
        let (tx, sas) = {
            let mut peers = self.peers.write().await;
            let p = peers
                .get_mut(device_id)
                .ok_or_else(|| anyhow!("unknown device {device_id}"))?;
            p.pair_requested_key = Some(p.info.public_key_b64.clone());
            (
                p.tx.clone().ok_or_else(|| anyhow!("device not connected"))?,
                p.sas_code.clone().unwrap_or_default(),
            )
        };
        tx.send(WeaveMessage::PairRequest { device: local }).await?;
        Ok(sas)
    }

    pub async fn accept_pair(&self, device_id: &str) -> Result<()> {
        let (info, tx) = {
            let peers = self.peers.read().await;
            let p = peers
                .get(device_id)
                .ok_or_else(|| anyhow!("unknown device {device_id}"))?;
            if !p.pairing_pending {
                return Err(anyhow!("no pending pairing request from {device_id}"));
            }
            (p.info.clone(), p.tx.clone())
        };
        self.trust_peer(info).await?;
        if let Some(tx) = tx {
            let local = self.local_device_info().await;
            tx.send(WeaveMessage::PairAccept { device: local }).await?;
        }
        self.announce_file_server_to(device_id).await;
        Ok(())
    }

    pub async fn reject_pair(&self, device_id: &str) -> Result<()> {
        let tx = {
            let mut peers = self.peers.write().await;
            if let Some(p) = peers.get_mut(device_id) {
                p.pairing_pending = false;
                p.tx.clone()
            } else {
                None
            }
        };
        if let Some(tx) = tx {
            let _ = tx
                .send(WeaveMessage::PairReject {
                    reason: "declined by user".into(),
                })
                .await;
        }
        let _ = self.events.send(DaemonEvent::DevicesChanged);
        Ok(())
    }

    pub async fn unpair(&self, device_id: &str) -> Result<()> {
        if let Some(tx) = self
            .peers
            .read()
            .await
            .get(device_id)
            .and_then(|p| p.tx.clone())
        {
            let _ = tx.send(WeaveMessage::Unpair).await;
        }
        self.trusted.write().await.remove(device_id);
        self.config
            .save_trusted_peers(&*self.trusted.read().await)?;
        let _ = self.events.send(DaemonEvent::DevicesChanged);
        Ok(())
    }

    async fn record_clipboard_vault(self: &Arc<Self>, text: String, from_device: String, is_otp: bool) {
        let trimmed = text.trim();
        if trimmed.is_empty() || trimmed.len() > 2000 {
            return;
        }
        let entry_id = Uuid::new_v4().to_string();
        {
            let mut vault = self.clipboard_vault.write().await;
            if vault.front().is_some_and(|e| e.text == trimmed) {
                return;
            }
            vault.push_front(ClipboardVaultEntry {
                id: entry_id.clone(),
                text: trimmed.to_string(),
                from_device,
                is_otp,
                created_at: Utc::now(),
            });
            while vault.len() > 15 {
                vault.pop_back();
            }
        }
        // Privacy guard: auto-evict 2FA OTP codes from vault after 90 seconds!
        if is_otp {
            let core = Arc::clone(self);
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(90)).await;
                let mut vault = core.clipboard_vault.write().await;
                vault.retain(|e| e.id != entry_id);
            });
        }
    }

    pub async fn push_clipboard(self: &Arc<Self>, text: String) -> Result<()> {
        if !self.settings.read().await.clipboard_sync {
            return Ok(());
        }
        let payload = ClipboardPayload::from_text(text.clone());
        {
            let mut last = self.last_clipboard_hash.write().await;
            if last.as_deref() == Some(payload.content_hash.as_str()) {
                return Ok(());
            }
            *last = Some(payload.content_hash.clone());
        }
        let local_name = self.identity.device_name.clone();
        self.record_clipboard_vault(text, local_name, payload.otp_code.is_some())
            .await;
        self.broadcast_to_trusted(WeaveMessage::ClipboardSync(payload))
            .await;
        Ok(())
    }

    pub async fn send_file(self: &Arc<Self>, device_id: &str, file_path: PathBuf) -> Result<String> {
        if !self.trusted.read().await.contains_key(device_id) {
            return Err(anyhow!("peer {device_id} must be paired before sending files"));
        }
        self.ensure_connected(device_id).await?;
        self.send_file_connected(device_id, file_path).await
    }

    async fn send_file_connected(&self, device_id: &str, file_path: PathBuf) -> Result<String> {
        let transfer_id = Uuid::new_v4().to_string();
        let offer = prepare_file_offer(&file_path, transfer_id.clone()).await?;

        self.outgoing_transfers.write().await.insert(
            transfer_id.clone(),
            OutgoingTransfer {
                peer_id: device_id.to_string(),
                file_path,
                offer: offer.clone(),
            },
        );

        self.send_to_peer(device_id, WeaveMessage::FileOffer(offer))
            .await?;
        Ok(transfer_id)
    }

    pub async fn accept_transfer(&self, transfer_id: &str) -> Result<()> {
        let pending = self
            .pending_offers
            .write()
            .await
            .remove(transfer_id)
            .ok_or_else(|| anyhow!("unknown transfer {transfer_id}"))?;
        let downloads = PathBuf::from(&self.settings.read().await.downloads_dir);
        let writer = IncomingFileWriter::create(&downloads, &pending.offer).await?;
        self.active_writers
            .write()
            .await
            .insert(transfer_id.to_string(), writer);
        self.send_to_peer(
            &pending.peer_id,
            WeaveMessage::FileAccept {
                transfer_id: transfer_id.to_string(),
            },
        )
        .await
    }

    pub async fn reject_transfer(&self, transfer_id: &str) -> Result<()> {
        if let Some(pending) = self.pending_offers.write().await.remove(transfer_id) {
            let _ = self
                .send_to_peer(
                    &pending.peer_id,
                    WeaveMessage::FileReject {
                        transfer_id: transfer_id.to_string(),
                        reason: "declined".into(),
                    },
                )
                .await;
        }
        Ok(())
    }

    async fn stream_outgoing_file(&self, out: OutgoingTransfer) -> Result<()> {
        let mut file = File::open(&out.file_path).await?;
        let mut buf = vec![0u8; CHUNK_SIZE];
        let mut offset = 0u64;
        let total = out.offer.size_bytes.max(1);

        loop {
            let n = file.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            self.send_to_peer(
                &out.peer_id,
                WeaveMessage::FileChunk {
                    transfer_id: out.offer.transfer_id.clone(),
                    offset,
                    data_b64: B64.encode(&buf[..n]),
                },
            )
            .await?;
            offset += n as u64;
            let percent = ((offset.saturating_mul(100)) / total).min(100) as u8;
            let _ = self.events.send(DaemonEvent::TransferProgress {
                transfer_id: out.offer.transfer_id.clone(),
                file_name: out.offer.file_name.clone(),
                percent,
                direction: "outgoing".into(),
            });
        }

        self.send_to_peer(
            &out.peer_id,
            WeaveMessage::FileComplete {
                transfer_id: out.offer.transfer_id.clone(),
                sha256_hex: out.offer.sha256_hex.clone(),
            },
        )
        .await?;

        let _ = self.events.send(DaemonEvent::TransferCompleted {
            transfer_id: out.offer.transfer_id,
            file_name: out.offer.file_name,
            saved_path: out.file_path.to_string_lossy().to_string(),
            direction: "outgoing".into(),
        });
        Ok(())
    }

    pub async fn publish_handoff(&self, app_id: String, title: String, uri: String) -> Result<()> {
        let item = HandoffItem {
            handoff_id: Uuid::new_v4().to_string(),
            app_id,
            title,
            uri,
            timestamp: Utc::now(),
        };
        self.broadcast_to_trusted(WeaveMessage::HandoffUpdate(item))
            .await;
        Ok(())
    }

    pub async fn set_dnd(&self, enabled: bool) -> Result<()> {
        if !self.settings.read().await.focus_sync {
            return Ok(());
        }
        self.broadcast_to_trusted(WeaveMessage::FocusSync {
            dnd_enabled: enabled,
        })
        .await;
        Ok(())
    }

    pub async fn ring_device(self: &Arc<Self>, device_id: &str) -> Result<()> {
        self.ensure_connected(device_id).await?;
        self.send_to_peer(
            device_id,
            WeaveMessage::RingRequest {
                reason: "Find My Device".into(),
            },
        )
        .await
    }

    pub async fn reply_notification(
        &self,
        device_id: &str,
        notification_id: String,
        reply_text: String,
    ) -> Result<()> {
        if device_id == "demo" {
            info!("demo notification reply [{notification_id}]: {reply_text}");
            return Ok(());
        }
        self.send_to_peer(
            device_id,
            WeaveMessage::NotificationReply {
                notification_id,
                reply_text,
            },
        )
        .await
    }

    pub async fn dismiss_notification(&self, device_id: &str, notification_id: String) -> Result<()> {
        if device_id == "demo" {
            return Ok(());
        }
        self.send_to_peer(
            device_id,
            WeaveMessage::NotificationDismiss { notification_id },
        )
        .await
    }

    pub async fn send_call_action(
        &self,
        device_id: &str,
        call_id: String,
        action: String,
        sms_text: Option<String>,
    ) -> Result<()> {
        match action.as_str() {
            "mute" => self.audio.set_mic_muted(true).await,
            "unmute" => self.audio.set_mic_muted(false).await,
            "hangup" | "decline" | "handoff_to_phone" | "quick_reply_sms" => {
                self.audio.set_mic_muted(false).await;
                self.audio.on_call_ended().await;
            }
            "answer" => self.audio.on_call_started().await,
            _ => {}
        }

        // Local demo mode lets users verify GNOME Shell call UI without a paired phone yet
        if device_id == "demo" {
            let next_state = match action.as_str() {
                "answer" => Some("answered"),
                "decline" | "hangup" | "handoff_to_phone" | "quick_reply_sms" => Some("ended"),
                _ => None,
            };
            if let Some(st) = next_state {
                let audio_device = CallAudioCoordinator::default_audio_device_name().await;
                let _ = self.events.send(DaemonEvent::CallStateChanged {
                    from_device_id: "demo".into(),
                    from_device_name: "Demo Phone".into(),
                    call_id,
                    caller_name: "Priya Menon".into(),
                    caller_number: "+1 555-0192".into(),
                    state: st.into(),
                    audio_device,
                });
            }
            return Ok(());
        }

        self.send_to_peer(
            device_id,
            WeaveMessage::CallAction {
                call_id,
                action,
                sms_text,
            },
        )
        .await
    }

    /// Broadcast a notification event from this node (used by phone peers or local testing)
    pub async fn broadcast_notification(
        &self,
        app_name: String,
        title: String,
        body: String,
        can_reply: bool,
    ) -> String {
        let notification_id = Uuid::new_v4().to_string();
        let msg = WeaveMessage::NotificationEvent {
            notification_id: notification_id.clone(),
            app_name: app_name.clone(),
            title: title.clone(),
            body: body.clone(),
            can_reply,
        };
        self.broadcast_to_trusted(msg).await;
        notification_id
    }

    /// Emit a local demo notification or call straight onto D-Bus for testing GNOME Shell UI
    pub async fn trigger_local_demo_notification(&self, app_name: String, title: String, body: String) {
        let _ = self.events.send(DaemonEvent::NotificationReceived {
            from_device_id: "demo".into(),
            from_device_name: "Demo Phone".into(),
            notification_id: Uuid::new_v4().to_string(),
            app_name,
            title,
            body,
            can_reply: true,
        });
    }

    pub async fn trigger_local_demo_call(&self, caller_name: String, caller_number: String) {
        self.audio.on_call_started().await;
        let audio_device = CallAudioCoordinator::default_audio_device_name().await;
        let _ = self.events.send(DaemonEvent::CallStateChanged {
            from_device_id: "demo".into(),
            from_device_name: "Demo Phone".into(),
            call_id: Uuid::new_v4().to_string(),
            caller_name,
            caller_number,
            state: "ringing".into(),
            audio_device,
        });
    }

    // === Audio Relay (AudioRelay-style Real-Time Low-Latency Audio Streaming) ===
    pub async fn start_audio_relay(
        self: &Arc<Self>,
        device_id: &str,
        direction: &str,
    ) -> Result<()> {
        let mode = self.settings.read().await.audio_relay_mode.clone();
        self.start_audio_relay_with_mode(device_id, direction, &mode)
            .await
    }

    pub async fn start_audio_relay_with_mode(
        self: &Arc<Self>,
        device_id: &str,
        direction: &str,
        mode: &str,
    ) -> Result<()> {
        self.ensure_connected(device_id).await?;
        let (peer_name, peer_ip) = {
            let peers = self.peers.read().await;
            let p = peers
                .get(device_id)
                .ok_or_else(|| anyhow!("unknown device {device_id}"))?;
            let ip = p
                .address
                .as_deref()
                .and_then(|a| a.split(':').next())
                .unwrap_or("")
                .to_string();
            (p.info.device_name.clone(), ip)
        };
        if peer_ip.is_empty() {
            return Err(anyhow!("peer {peer_name} has no reachable IP address"));
        }

        let norm_dir = if direction == "receive" || direction == "receive_from_peer" {
            "receive_from_peer"
        } else {
            "send_to_peer"
        };
        let eff_mode = if mode.is_empty() {
            self.settings.read().await.audio_relay_mode.clone()
        } else {
            mode.to_string()
        };
        let token = Uuid::new_v4().to_string();

        if norm_dir == "receive_from_peer" {
            self.audio_relay.start_receiving(&token, &peer_name).await?;
        }

        self.send_to_peer(
            device_id,
            WeaveMessage::AudioRelayControl {
                action: "start".into(),
                direction: norm_dir.into(),
                udp_port: AUDIO_RELAY_UDP_PORT,
                sample_rate: 48000,
                channels: 2,
                token: token.clone(),
                mode: eff_mode.clone(),
            },
        )
        .await?;

        if norm_dir == "send_to_peer" {
            // Brief 120ms grace window so Android/remote Linux binds UDP :42423 before first PCM frame
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            self.audio_relay
                .start_sending(&peer_ip, AUDIO_RELAY_UDP_PORT, &token, &peer_name, &eff_mode)
                .await?;
        }

        *self.audio_relay_peer.write().await = Some((
            device_id.to_string(),
            peer_name.clone(),
            norm_dir.to_string(),
        ));
        let _ = self.events.send(DaemonEvent::AudioRelayChanged {
            active: true,
            peer_name,
            direction: norm_dir.to_string(),
        });
        Ok(())
    }

    pub async fn set_audio_relay_volume(&self, percent: u8) -> Result<u8> {
        self.audio_relay.set_volume_percent(percent).await
    }

    pub async fn stop_audio_relay(&self) {
        self.audio_relay.stop_all().await;
        let prev = self.audio_relay_peer.write().await.take();
        if let Some((peer_id, peer_name, _)) = prev {
            let _ = self
                .send_to_peer(
                    &peer_id,
                    WeaveMessage::AudioRelayControl {
                        action: "stop".into(),
                        direction: String::new(),
                        udp_port: AUDIO_RELAY_UDP_PORT,
                        sample_rate: 48000,
                        channels: 2,
                        token: String::new(),
                        mode: String::new(),
                    },
                )
                .await;
            let _ = self.events.send(DaemonEvent::AudioRelayChanged {
                active: false,
                peer_name,
                direction: String::new(),
            });
        } else {
            self.broadcast_to_trusted(WeaveMessage::AudioRelayControl {
                action: "stop".into(),
                direction: String::new(),
                udp_port: AUDIO_RELAY_UDP_PORT,
                sample_rate: 48000,
                channels: 2,
                token: String::new(),
                mode: String::new(),
            })
            .await;
        }
    }

    pub async fn audio_relay_status_json(&self) -> String {
        let state = self.audio_relay_peer.read().await;
        let (mode, volume_percent) = self.audio_relay.current_mode_and_volume().await;
        match state.as_ref() {
            Some((peer_id, peer_name, direction)) => serde_json::json!({
                "active": true,
                "peer_id": peer_id,
                "peer_name": peer_name,
                "direction": direction,
                "mode": mode,
                "volume_percent": volume_percent,
            })
            .to_string(),
            None => serde_json::json!({
                "active": false,
                "peer_id": "",
                "peer_name": "",
                "direction": "",
                "mode": self.settings.read().await.audio_relay_mode,
                "volume_percent": 100,
            })
            .to_string(),
        }
    }

    // === Phase 6: Deskflow-Style Universal Control (Seamless Screen-Edge Mouse & Keyboard) ===
    pub async fn start_deskflow_server(
        self: &Arc<Self>,
        device_id: &str,
        edge: &str,
    ) -> Result<String> {
        let target_id = if !device_id.trim().is_empty() {
            device_id.to_string()
        } else {
            let peers = self.peers.read().await;
            let trusted = self.trusted.read().await;
            peers
                .values()
                .find(|p| {
                    p.tx.is_some()
                        && trusted.contains_key(&p.info.device_id)
                        && p.info.kind != DeviceKind::Phone
                })
                .map(|p| p.info.device_id.clone())
                .ok_or_else(|| anyhow!("no connected Linux PC found for Deskflow control"))?
        };

        self.ensure_connected(&target_id).await?;
        let (peer_name, peer_tx) = {
            let peers = self.peers.read().await;
            let p = peers
                .get(&target_id)
                .ok_or_else(|| anyhow!("unknown device {target_id}"))?;
            (
                p.info.device_name.clone(),
                p.tx.clone().ok_or_else(|| anyhow!("device not connected"))?,
            )
        };
        let eff_edge = if edge.trim().is_empty() {
            self.settings.read().await.uc_edge.clone()
        } else {
            edge.trim().to_ascii_lowercase()
        };

        self.universal_control
            .start_server(target_id, peer_name, eff_edge, peer_tx)
            .await
    }

    pub async fn stop_deskflow(&self) {
        self.universal_control.stop_all().await;
        self.broadcast_to_trusted(WeaveMessage::UniversalControl {
            action: "stop".into(),
            message: String::new(),
            edge: String::new(),
            pos_norm: 0.5,
        })
        .await;
    }

    pub async fn deskflow_status_json(&self) -> String {
        self.universal_control.status_json().await
    }

    /// Single-call combined snapshot for KDE Plasma 6, GNOME & Weave Desktop App.
    pub async fn status_snapshot_json(&self) -> String {
        let devices = self.list_devices().await;
        let audio: serde_json::Value =
            serde_json::from_str(&self.audio_relay_status_json().await).unwrap_or_default();
        let camera: serde_json::Value =
            serde_json::from_str(&self.camera_status_json().await).unwrap_or_default();
        let deskflow: serde_json::Value =
            serde_json::from_str(&self.deskflow_status_json().await).unwrap_or_default();
        let clipboard: Vec<ClipboardVaultEntry> =
            self.clipboard_vault.read().await.iter().cloned().collect();
        serde_json::json!({
            "devices": devices,
            "audio": audio,
            "camera": camera,
            "deskflow": deskflow,
            "clipboard": clipboard,
        })
        .to_string()
    }

    /// Cleanly releases all OS resources (InputCapture, RemoteDesktop, Audio Relay sink, Camera) on exit.
    pub async fn shutdown(&self) {
        self.stop_deskflow().await;
        self.stop_audio_relay().await;
        self.stop_all_camera().await;
    }

    pub async fn start_universal_control(self: &Arc<Self>, device_id: &str) -> Result<()> {
        let edge = self.settings.read().await.uc_edge.clone();
        self.start_deskflow_server(device_id, &edge).await?;
        Ok(())
    }

    pub async fn stop_universal_control(&self, _device_id: &str) -> Result<()> {
        self.stop_deskflow().await;
        Ok(())
    }

    pub async fn send_input_event(
        &self,
        device_id: &str,
        kind: String,
        dx: f64,
        dy: f64,
        code: u32,
        state: u32,
    ) -> Result<()> {
        self.send_to_peer(
            device_id,
            WeaveMessage::InputEvent {
                kind,
                dx,
                dy,
                code,
                state,
            },
        )
        .await
    }

    // === Built-in GitHub Releases Auto-Updater ===
    pub async fn check_for_updates(&self, repo_override: &str) -> Result<String> {
        let repo = if !repo_override.trim().is_empty() {
            repo_override.trim().to_string()
        } else {
            self.settings
                .read()
                .await
                .update_repo
                .clone()
                .unwrap_or_default()
        };
        let res = updater::check_github_update(&repo).await?;
        Ok(serde_json::to_string(&res)?)
    }

    pub async fn apply_update(&self, repo_override: &str) -> Result<String> {
        let repo = if !repo_override.trim().is_empty() {
            repo_override.trim().to_string()
        } else {
            self.settings
                .read()
                .await
                .update_repo
                .clone()
                .unwrap_or_default()
        };
        updater::apply_linux_update(&repo).await
    }

    // === Phase 3: Continuity Camera (Dual Named Virtual Cameras + On-Demand Auto-Start/Stop) ===
    pub async fn control_camera(
        self: &Arc<Self>,
        device_id: &str,
        action: String,
        lens: Option<String>,
        torch: Option<bool>,
        include_mic: bool,
    ) -> Result<()> {
        let (peer_name, kind_str) = self
            .peers
            .read()
            .await
            .get(device_id)
            .map(|p| (p.info.device_name.clone(), format!("{:?}", p.info.kind)))
            .unwrap_or_else(|| ("Phone".into(), "Phone".into()));
        let slot = CameraSlot::from_device_kind(&kind_str);

        self.ensure_connected(device_id).await?;

        if action == "start" {
            // Arm the peer's dedicated V4L2 slot (/dev/video10 for Phone, /dev/video11 for Desktop).
            // Only turn on the remote hardware camera IMMEDIATELY if Google Meet / Chrome / OBS
            // already has that virtual camera open — otherwise stay in silent 0% CPU standby!
            let (_path, consumer_open, replaced_peer) = self
                .camera
                .arm_slot(
                    slot,
                    device_id,
                    &peer_name,
                    include_mic,
                    self.camera_demand_tx.clone(),
                )
                .await?;
            if let Some(old_pid) = replaced_peer {
                let _ = self
                    .send_to_peer(
                        &old_pid,
                        WeaveMessage::CameraControl {
                            action: "stop".into(),
                            lens: None,
                            torch: Some(false),
                            include_mic: Some(false),
                        },
                    )
                    .await;
            }
            if consumer_open {
                self.camera.set_slot_streaming(slot, device_id, true).await;
                *self.camera_peer.write().await = Some((
                    device_id.to_string(),
                    peer_name.clone(),
                    "receiving".into(),
                ));
                return self
                    .send_to_peer(
                        device_id,
                        WeaveMessage::CameraControl {
                            action: "start".into(),
                            lens,
                            torch,
                            include_mic: Some(include_mic),
                        },
                    )
                    .await;
            }
            // Standby armed! Remote hardware camera LED stays OFF until Google Meet / OBS opens it.
            let _ = self.events.send(DaemonEvent::CameraStatusChanged {
                from_device_id: device_id.to_string(),
                from_device_name: peer_name,
                active: false,
                lens: slot.label().into(),
                torch: false,
            });
            return Ok(());
        } else if action == "stop" {
            self.camera.set_slot_streaming(slot, device_id, false).await;
            self.webcam_sender.stop().await;
            if !self.camera.is_active().await {
                *self.camera_peer.write().await = None;
            }
            return self
                .send_to_peer(
                    device_id,
                    WeaveMessage::CameraControl {
                        action: "stop".into(),
                        lens,
                        torch: Some(false),
                        include_mic: Some(false),
                    },
                )
                .await;
        }

        self.send_to_peer(
            device_id,
            WeaveMessage::CameraControl {
                action,
                lens,
                torch,
                include_mic: Some(include_mic),
            },
        )
        .await
    }

    pub async fn stop_all_camera(&self) {
        self.camera.stop().await;
        self.webcam_sender.stop().await;
        *self.camera_peer.write().await = None;
        self.broadcast_to_trusted(WeaveMessage::CameraControl {
            action: "stop".into(),
            lens: None,
            torch: Some(false),
            include_mic: Some(false),
        })
        .await;
        let _ = self.events.send(DaemonEvent::CameraStatusChanged {
            from_device_id: String::new(),
            from_device_name: String::new(),
            active: false,
            lens: String::new(),
            torch: false,
        });
    }

    pub async fn camera_status_json(&self) -> String {
        let active_rx = self.camera.active_streaming_info().await;
        let active_tx = self.webcam_sender.is_active().await;
        let slots: Vec<serde_json::Value> = self
            .camera
            .slots_summary()
            .await
            .into_iter()
            .map(|(label, peer_name, device, streaming)| {
                serde_json::json!({
                    "label": label,
                    "peer_name": peer_name,
                    "device": device,
                    "streaming": streaming,
                })
            })
            .collect();

        if let Some((peer_id, peer_name, device)) = active_rx {
            serde_json::json!({
                "active": true,
                "peer_id": peer_id,
                "peer_name": peer_name,
                "direction": "receiving",
                "device": device,
                "slots": slots,
            })
            .to_string()
        } else if active_tx {
            let (peer_id, peer_name, _) = self
                .camera_peer
                .read()
                .await
                .clone()
                .unwrap_or_else(|| (String::new(), "Peer".into(), "sending".into()));
            serde_json::json!({
                "active": true,
                "peer_id": peer_id,
                "peer_name": peer_name,
                "direction": "sending",
                "device": "/dev/video0",
                "slots": slots,
            })
            .to_string()
        } else {
            serde_json::json!({
                "active": false,
                "peer_id": "",
                "peer_name": "",
                "direction": "",
                "device": "",
                "slots": slots,
            })
            .to_string()
        }
    }

    // === Phase 4: Instant Hotspot & Proximity ===
    pub async fn request_hotspot(self: &Arc<Self>, device_id: &str, enable: bool) -> Result<()> {
        self.ensure_connected(device_id).await?;
        if !enable {
            if let Some(prev) = self.active_hotspot_ssid.write().await.take() {
                hotspot::disconnect_wifi_hotspot(&prev).await;
            }
        }
        self.send_to_peer(device_id, WeaveMessage::HotspotRequest { enable })
            .await
    }

    pub async fn check_proximity_or_lock(self: &Arc<Self>, device_id: &str, lock_now: bool) -> Result<()> {
        if lock_now {
            proximity::clear_pam_proximity_token();
            proximity::lock_desktop_session().await;
            return Ok(());
        }
        self.ensure_connected(device_id).await?;
        let nonce = Uuid::new_v4().to_string();
        *self.pending_proximity_nonce.write().await = Some(nonce.clone());
        self.send_to_peer(
            device_id,
            WeaveMessage::ProximityPing {
                nonce,
                rssi_dbm: None,
            },
        )
        .await
    }

    // === Phase 5: Rich Image Clipboard & Remote Photos / Files ===
    pub async fn push_clipboard_image_png(&self, png_b64: String) -> Result<()> {
        if !self.settings.read().await.clipboard_sync {
            return Ok(());
        }
        let payload = ClipboardPayload::from_image_png(png_b64);
        {
            let mut last = self.last_clipboard_hash.write().await;
            if last.as_deref() == Some(payload.content_hash.as_str()) {
                return Ok(());
            }
            *last = Some(payload.content_hash.clone());
        }
        self.broadcast_to_trusted(WeaveMessage::ClipboardSync(payload))
            .await;
        Ok(())
    }

    pub async fn list_remote_files(
        self: &Arc<Self>,
        device_id: &str,
        path: String,
    ) -> Result<Vec<RemoteFileEntry>> {
        self.ensure_connected(device_id).await?;
        let request_id = Uuid::new_v4().to_string();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.remote_file_waiters
            .write()
            .await
            .insert(request_id.clone(), tx);

        self.send_to_peer(
            device_id,
            WeaveMessage::ListRemoteFiles {
                request_id: request_id.clone(),
                path,
            },
        )
        .await?;

        match tokio::time::timeout(std::time::Duration::from_secs(6), rx).await {
            Ok(Ok(entries)) => Ok(entries),
            _ => {
                self.remote_file_waiters.write().await.remove(&request_id);
                Err(anyhow!("timed out listing remote files from {device_id}"))
            }
        }
    }

    pub async fn pull_remote_file(self: &Arc<Self>, device_id: &str, remote_path: String) -> Result<()> {
        self.ensure_connected(device_id).await?;
        self.send_to_peer(device_id, WeaveMessage::PullRemoteFile { remote_path })
            .await
    }

    pub async fn get_peer_file_server(&self, device_id: &str) -> Option<PeerFileServerEndpoint> {
        self.peers
            .read()
            .await
            .get(device_id)
            .and_then(|p| p.file_server.clone())
    }

    pub async fn read_remote_file(
        self: &Arc<Self>,
        device_id: &str,
        remote_path: String,
    ) -> Result<(String, Vec<u8>)> {
        self.ensure_connected(device_id).await?;
        let request_id = Uuid::new_v4().to_string();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.remote_blob_waiters
            .write()
            .await
            .insert(request_id.clone(), tx);

        self.send_to_peer(
            device_id,
            WeaveMessage::ReadRemoteFile {
                request_id: request_id.clone(),
                remote_path,
            },
        )
        .await?;

        match tokio::time::timeout(std::time::Duration::from_secs(15), rx).await {
            Ok(Ok(res)) => res,
            _ => {
                self.remote_blob_waiters.write().await.remove(&request_id);
                Err(anyhow!("timed out reading remote file from {device_id}"))
            }
        }
    }

    async fn ensure_connected(self: &Arc<Self>, device_id: &str) -> Result<()> {
        let maybe_addr = {
            let peers = self.peers.read().await;
            let p = peers
                .get(device_id)
                .ok_or_else(|| anyhow!("unknown device {device_id}"))?;
            if p.tx.is_some() {
                return Ok(());
            }
            p.address.clone()
        };
        let addr = maybe_addr.ok_or_else(|| anyhow!("no known address for device {device_id}"))?;
        self.connect_to_address(&addr).await?;
        Ok(())
    }

    async fn send_to_peer(&self, device_id: &str, msg: WeaveMessage) -> Result<()> {
        let tx = self
            .peers
            .read()
            .await
            .get(device_id)
            .and_then(|p| p.tx.clone())
            .ok_or_else(|| anyhow!("device {device_id} is not connected"))?;
        tx.send(msg).await?;
        Ok(())
    }

    async fn broadcast_to_trusted(&self, msg: WeaveMessage) {
        let trusted_ids: Vec<String> = self.trusted.read().await.keys().cloned().collect();
        let senders: Vec<mpsc::Sender<WeaveMessage>> = {
            let peers = self.peers.read().await;
            trusted_ids
                .iter()
                .filter_map(|id| peers.get(id).and_then(|p| p.tx.clone()))
                .collect()
        };
        for tx in senders {
            let _ = tx.send(msg.clone()).await;
        }
    }
}

async fn list_local_shared_files(logical_path: &str) -> Vec<RemoteFileEntry> {
    let base = match logical_path {
        "photos" | "pictures" => dirs::picture_dir().unwrap_or_else(|| PathBuf::from(".")),
        _ => dirs::download_dir().unwrap_or_else(|| PathBuf::from(".")),
    };
    let mut out = Vec::new();
    let Ok(mut rd) = tokio::fs::read_dir(&base).await else {
        return out;
    };
    while let Ok(Some(entry)) = rd.next_entry().await {
        let Ok(meta) = entry.metadata().await else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        out.push(RemoteFileEntry {
            name,
            path: entry.path().to_string_lossy().to_string(),
            size_bytes: meta.len(),
            mime_type: "application/octet-stream".into(),
            modified_epoch_secs: modified,
        });
        if out.len() >= 100 {
            break;
        }
    }
    out.sort_by(|a, b| b.modified_epoch_secs.cmp(&a.modified_epoch_secs));
    out
}
