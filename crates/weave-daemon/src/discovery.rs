use anyhow::Result;
use socket2::{Domain, Protocol, Socket, Type};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;
use tracing::{debug, warn};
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

    // Periodic beacon advertiser (multicast + broadcast for maximum LAN compatibility)
    let tx_udp = Arc::clone(&udp);
    let tx_core = Arc::clone(&core);
    let mcast_target = SocketAddr::V4(SocketAddrV4::new(multicast_ip, discovery_port));
    let bcast_target = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, discovery_port));

    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(3));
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

    // Beacon listener loop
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
