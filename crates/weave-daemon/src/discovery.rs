use anyhow::Result;
use socket2::{Domain, Protocol, Socket, Type};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::process::Command;
use tracing::{debug, info, warn};
use weave_protocol::{DiscoveryBeacon, MULTICAST_ADDR_V4};

use crate::state::WeaveCore;

pub async fn run_discovery(core: Arc<WeaveCore>, discovery_port: u16) -> Result<()> {
    let multicast_ip: Ipv4Addr = MULTICAST_ADDR_V4.parse()?;

    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    let _ = socket.set_broadcast(true);
    socket.set_nonblocking(true)?;
    socket.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, discovery_port).into())?;
    let _ = socket.join_multicast_v4(&multicast_ip, &Ipv4Addr::UNSPECIFIED);

    let udp = Arc::new(UdpSocket::from_std(socket.into())?);

    // Spawn cross-network Tailscale automatic discovery & failover task!
    // Enables Morgoth <-> Minas-Tirith <-> Android Phone across ANY network (5G, office, home)
    // with zero manual IP typing!
    spawn_tailscale_mesh_discovery(Arc::clone(&core));

    // Periodic LAN beacon advertiser (multicast + broadcast)
    let tx_udp = Arc::clone(&udp);
    let tx_core = Arc::clone(&core);
    let mcast_target = SocketAddr::V4(SocketAddrV4::new(multicast_ip, discovery_port));
    let bcast_target = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, discovery_port));

    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(6));
        loop {
            interval.tick().await;
            let info = tx_core.local_device_info().await;
            let beacon = DiscoveryBeacon {
                magic: DiscoveryBeacon::MAGIC.to_string(),
                protocol_version: info.protocol_version,
                device_id: info.device_id,
                device_name: info.device_name,
                kind: info.kind,
                os_name: info.os_name,
                public_key_b64: info.public_key_b64,
                tcp_port: tx_core.tcp_port,
                battery_percent: info.battery_percent,
            };
            if let Ok(payload) = serde_json::to_vec(&beacon) {
                let _ = tx_udp.send_to(&payload, mcast_target).await;
                let _ = tx_udp.send_to(&payload, bcast_target).await;
            }
        }
    });

    // LAN Beacon listener loop
    let mut buf = vec![0u8; 4096];
    loop {
        match udp.recv_from(&mut buf).await {
            Ok((len, src)) => {
                if let Ok(beacon) = serde_json::from_slice::<DiscoveryBeacon>(&buf[..len]) {
                    if beacon.magic == DiscoveryBeacon::MAGIC {
                        debug!("discovered beacon from {} at {}", beacon.device_name, src);
                        core.handle_discovery_beacon(beacon, src).await;
                    }
                }
            }
            Err(e) => {
                warn!("discovery recv error: {e}");
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
    }
}

/// Automatically discovers online Tailscale peers (`tailscale status --json`) every 18 seconds
/// and transparently connects Weave across different Wi-Fi / 5G / remote networks!
fn spawn_tailscale_mesh_discovery(core: Arc<WeaveCore>) {
    tokio::spawn(async move {
        // Initial brief delay so LAN connects first when on the same Wi-Fi (<1ms LAN preferred)
        tokio::time::sleep(Duration::from_secs(3)).await;
        let mut logged_ts = false;
        let mut interval = tokio::time::interval(Duration::from_secs(18));

        loop {
            interval.tick().await;
            let Ok(out) = Command::new("tailscale")
                .args(["status", "--json"])
                .output()
                .await
            else {
                // Tailscale not installed; quietly check again much later
                tokio::time::sleep(Duration::from_secs(120)).await;
                continue;
            };
            if !out.status.success() {
                continue;
            }
            let Ok(json) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
                continue;
            };

            // 1. Cache our own Tailscale IPv4 (`100.x.y.z:42421`) so we share it with Android/Linux peers!
            let self_ip = json
                .pointer("/Self/TailscaleIPs")
                .and_then(|v| v.as_array())
                .and_then(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str())
                        .find(|ip| ip.contains('.'))
                })
                .map(|ip| format!("{ip}:{}", core.tcp_port));

            if let Some(ref addr) = self_ip {
                if !logged_ts {
                    info!("Tailscale cross-network mesh active on {addr}");
                    logged_ts = true;
                }
                core.set_local_tailscale_addr(Some(addr.clone())).await;
            }

            // 2. Collect online Tailnet peers' IPv4 addresses
            let mut online_addrs: Vec<String> = Vec::new();
            if let Some(peers_obj) = json.get("Peer").and_then(|p| p.as_object()) {
                for (_key, peer) in peers_obj {
                    let online = peer.get("Online").and_then(|v| v.as_bool()).unwrap_or(false);
                    if !online {
                        continue;
                    }
                    if let Some(ip) = peer
                        .get("TailscaleIPs")
                        .and_then(|v| v.as_array())
                        .and_then(|arr| {
                            arr.iter()
                                .filter_map(|x| x.as_str())
                                .find(|s| s.contains('.'))
                        })
                    {
                        online_addrs.push(format!("{ip}:{}", core.tcp_port));
                    }
                }
            }

            // 3. Reconnect any disconnected trusted peers via Tailscale / probe online Tailnet peers
            core.try_cross_network_sync(online_addrs).await;
        }
    });
}
