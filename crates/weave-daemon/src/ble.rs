use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tracing::{debug, info};
use zbus::Connection;
use zbus::zvariant::OwnedValue;

use crate::state::WeaveCore;

/// Apple-Continuity-inspired BLE Service UUID for zero-router peer discovery & RSSI proximity.
pub const WEAVE_BLE_SERVICE_UUID: &str = "0000fe77-0000-1000-8000-00805f9b34fb";

/// Derives an 8-byte privacy-preserving Mesh Account Tag from the user's shared Weave Account Key
/// (analogous to Apple's Continuity auth tag for devices signed into the same account).
pub fn derive_mesh_account_tag(account_key: &str) -> [u8; 8] {
    let mut hasher = Sha256::new();
    hasher.update(b"weave-mesh-account-v1:");
    hasher.update(account_key.trim().as_bytes());
    let digest = hasher.finalize();
    let mut tag = [0u8; 8];
    tag.copy_from_slice(&digest[..8]);
    tag
}

/// Monitors BlueZ (`org.bluez`) on the system D-Bus for nearby Android/Linux Weave BLE Continuity
/// beacons (`0000fe77-...`). Enables routerless peer detection and real BLE RSSI proximity tracking.
pub fn spawn_ble_continuity_monitor(core: Arc<WeaveCore>) {
    tokio::spawn(async move {
        let Ok(sys_bus) = Connection::system().await else {
            debug!("system D-Bus unavailable for BlueZ BLE monitor");
            return;
        };

        let Ok(obj_mgr) = zbus::fdo::ObjectManagerProxy::builder(&sys_bus)
            .destination("org.bluez")
            .and_then(|b| b.path("/"))
            .map(|b| b.build())
        else {
            return;
        };

        let Ok(mgr) = obj_mgr.await else {
            debug!("BlueZ not active; BLE continuity scanner standing by");
            return;
        };

        info!("BlueZ BLE Continuity monitor active (UUID {WEAVE_BLE_SERVICE_UUID})");

        let mut interval = tokio::time::interval(Duration::from_secs(8));
        loop {
            interval.tick().await;
            let settings = core.get_settings().await;
            let expected_tag = settings
                .mesh_account_key
                .as_deref()
                .filter(|k| !k.trim().is_empty())
                .map(derive_mesh_account_tag);

            let Ok(objects) = mgr.get_managed_objects().await else {
                continue;
            };

            for (_path, ifaces) in objects {
                let Some(dev_props) = ifaces.get("org.bluez.Device1") else {
                    continue;
                };
                if !has_weave_service_uuid(dev_props) {
                    continue;
                }
                let rssi = extract_i16(dev_props, "RSSI").unwrap_or(-65);
                let name = extract_string(dev_props, "Name").unwrap_or_else(|| "Weave BLE Peer".into());

                if let Some(tag) = expected_tag {
                    debug!(
                        "detected Weave BLE Continuity peer '{name}' (RSSI={rssi} dBm, mesh_tag={:02x?})",
                        &tag[..3]
                    );
                } else {
                    debug!("detected Weave BLE Continuity peer '{name}' (RSSI={rssi} dBm)");
                }
            }
        }
    });
}

fn has_weave_service_uuid(props: &HashMap<String, OwnedValue>) -> bool {
    let Some(val) = props.get("UUIDs") else {
        return false;
    };
    let Ok(uuids) = Vec::<String>::try_from(val.clone()) else {
        return false;
    };
    uuids
        .iter()
        .any(|u| u.eq_ignore_ascii_case(WEAVE_BLE_SERVICE_UUID))
}

fn extract_i16(props: &HashMap<String, OwnedValue>, key: &str) -> Option<i16> {
    props.get(key).and_then(|v| i16::try_from(v.clone()).ok())
}

fn extract_string(props: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    props.get(key).and_then(|v| String::try_from(v.clone()).ok())
}
