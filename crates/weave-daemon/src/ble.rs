use std::collections::HashMap;
use std::time::Duration;
use tracing::{debug, info};
use zbus::Connection;
use zbus::zvariant::OwnedValue;

/// Apple-Continuity-inspired BLE Service UUID for zero-router peer discovery & RSSI proximity.
pub const WEAVE_BLE_SERVICE_UUID: &str = "0000fe77-0000-1000-8000-00805f9b34fb";

/// Monitors BlueZ (`org.bluez`) on the system D-Bus for nearby Android/Linux Weave BLE Continuity
/// beacons (`0000fe77-...`). Enables routerless peer detection and real BLE RSSI proximity tracking.
pub fn spawn_ble_continuity_monitor() {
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

                debug!("detected Weave BLE Continuity peer '{name}' (RSSI={rssi} dBm)");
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
