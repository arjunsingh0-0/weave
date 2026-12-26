use anyhow::{Context, Result, anyhow};
use futures_util::StreamExt;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Mutex;
use tracing::{debug, info, warn};
use uuid::Uuid;
use zbus::Connection;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

const PORTAL_BUS: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_RD_IFACE: &str = "org.freedesktop.portal.RemoteDesktop";
const PORTAL_REQ_IFACE: &str = "org.freedesktop.portal.Request";
const PORTAL_SESSION_IFACE: &str = "org.freedesktop.portal.Session";

struct ActivePortalSession {
    conn: Connection,
    session_path: OwnedObjectPath,
}

/// Native Wayland Universal Control receiver powered by `org.freedesktop.portal.RemoteDesktop`.
///
/// Works identically on BOTH **KDE Plasma 6 Wayland** (`xdg-desktop-portal-kde`) and
/// **GNOME Wayland** (`xdg-desktop-portal-gnome`) with zero root permissions and zero C deps!
pub struct UniversalControlReceiver {
    session: Mutex<Option<ActivePortalSession>>,
}

impl UniversalControlReceiver {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            session: Mutex::new(None),
        })
    }

    pub async fn start(&self) -> Result<()> {
        if self.session.lock().await.is_some() {
            return Ok(());
        }

        let conn = Connection::session()
            .await
            .context("failed to connect to session D-Bus for RemoteDesktop portal")?;
        let proxy = zbus::Proxy::new(&conn, PORTAL_BUS, PORTAL_PATH, PORTAL_RD_IFACE).await?;

        // 1. CreateSession
        let req_tok = format!("weave_cs_{}", Uuid::new_v4().simple());
        let sess_tok = format!("weave_sess_{}", Uuid::new_v4().simple());
        let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
        opts.insert("handle_token", Value::from(req_tok.as_str()));
        opts.insert("session_handle_token", Value::from(sess_tok.as_str()));

        let req_path: OwnedObjectPath = proxy.call("CreateSession", &(opts,)).await?;
        let (code, results) = wait_portal_response(&conn, &req_path).await?;
        if code != 0 {
            return Err(anyhow!("RemoteDesktop CreateSession cancelled/failed (code {code})"));
        }
        let session_handle_str: String = results
            .get("session_handle")
            .and_then(|v| v.downcast_ref::<String>().ok())
            .ok_or_else(|| anyhow!("portal did not return session_handle"))?;
        let session_path = OwnedObjectPath::try_from(session_handle_str)?;

        // 2. SelectDevices (types = 3 -> Keyboard(1) | Pointer(2); persist_mode = 2 -> persist until revoked)
        let req_tok2 = format!("weave_sd_{}", Uuid::new_v4().simple());
        let mut opts2: HashMap<&str, Value<'_>> = HashMap::new();
        opts2.insert("handle_token", Value::from(req_tok2.as_str()));
        opts2.insert("types", Value::from(3u32));
        opts2.insert("persist_mode", Value::from(2u32));

        let req_path2: OwnedObjectPath = proxy
            .call("SelectDevices", &(ObjectPath::from(session_path.clone()), opts2))
            .await?;
        let (code2, _) = wait_portal_response(&conn, &req_path2).await?;
        if code2 != 0 {
            return Err(anyhow!("RemoteDesktop SelectDevices failed (code {code2})"));
        }

        // 3. Start (triggers native KDE/GNOME permission prompt once)
        let req_tok3 = format!("weave_st_{}", Uuid::new_v4().simple());
        let mut opts3: HashMap<&str, Value<'_>> = HashMap::new();
        opts3.insert("handle_token", Value::from(req_tok3.as_str()));

        let req_path3: OwnedObjectPath = proxy
            .call("Start", &(ObjectPath::from(session_path.clone()), "", opts3))
            .await?;
        let (code3, _) = wait_portal_response(&conn, &req_path3).await?;
        if code3 != 0 {
            return Err(anyhow!("RemoteDesktop permission declined by user (code {code3})"));
        }

        info!("Universal Control RemoteDesktop session active ({session_path})");
        *self.session.lock().await = Some(ActivePortalSession { conn, session_path });
        Ok(())
    }

    pub async fn inject_event(&self, kind: &str, dx: f64, dy: f64, code: u32, state: u32) {
        let guard = self.session.lock().await;
        let Some(active) = guard.as_ref() else {
            return;
        };
        let Ok(proxy) =
            zbus::Proxy::new(&active.conn, PORTAL_BUS, PORTAL_PATH, PORTAL_RD_IFACE).await
        else {
            return;
        };
        let sp = ObjectPath::from(active.session_path.clone());
        let empty: HashMap<&str, Value<'_>> = HashMap::new();

        let res = match kind {
            "motion" => proxy.call_method("NotifyPointerMotion", &(sp, empty, dx, dy)).await,
            "button" => {
                proxy
                    .call_method("NotifyPointerButton", &(sp, empty, code as i32, state))
                    .await
            }
            "scroll" => proxy.call_method("NotifyPointerAxis", &(sp, empty, dx, dy)).await,
            "key" => {
                proxy
                    .call_method("NotifyKeyboardKeycode", &(sp, empty, code as i32, state))
                    .await
            }
            _ => return,
        };
        if let Err(e) = res {
            debug!("RemoteDesktop inject '{kind}' failed: {e}");
        }
    }

    pub async fn stop(&self) {
        if let Some(active) = self.session.lock().await.take() {
            if let Ok(sess) = zbus::Proxy::new(
                &active.conn,
                PORTAL_BUS,
                active.session_path.as_str(),
                PORTAL_SESSION_IFACE,
            )
            .await
            {
                let _ = sess.call_method("Close", &()).await;
            }
            info!("Universal Control RemoteDesktop session closed");
        }
    }

    pub async fn is_active(&self) -> bool {
        self.session.lock().await.is_some()
    }
}

async fn wait_portal_response(
    conn: &Connection,
    req_path: &OwnedObjectPath,
) -> Result<(u32, HashMap<String, OwnedValue>)> {
    let req_proxy =
        zbus::Proxy::new(conn, PORTAL_BUS, req_path.as_str(), PORTAL_REQ_IFACE).await?;
    let mut stream = req_proxy.receive_signal("Response").await?;
    let msg = tokio::time::timeout(std::time::Duration::from_secs(45), stream.next())
        .await
        .context("timed out waiting for Wayland RemoteDesktop portal approval")?
        .ok_or_else(|| anyhow!("portal response stream ended"))?;
    let (code, map): (u32, HashMap<String, OwnedValue>) = msg.body().deserialize()?;
    if code != 0 {
        warn!("portal request {req_path} returned status {code}");
    }
    Ok((code, map))
}
