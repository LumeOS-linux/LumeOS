// SPDX-License-Identifier: GPL-3.0-or-later
//! NetworkManager VPN and WireGuard connections (`Vpn.qml`): listed and
//! watched over D-Bus without polling or forking, activated/deactivated on
//! user demand via `nmcli`.

use std::collections::HashMap;
use std::process::Stdio;
use std::time::Duration;

use futures_util::Stream;
use tokio::process::Command;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use crate::dbus::{self, Changes};

const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const SETTINGS_IFACE: &str = "org.freedesktop.NetworkManager.Settings";
const CONN_IFACE: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const ACTIVE_IFACE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const DEVICE_IFACE: &str = "org.freedesktop.NetworkManager.Device";

const DEBOUNCE: Duration = Duration::from_millis(150);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Conn {
    pub name: String,
    pub uuid: String,
    /// `"vpn"` or `"wireguard"`.
    pub kind: String,
    /// Active tunnel interface (e.g. `wg0`, `tun0`, `ppp0`), empty when down.
    pub device: String,
    pub active: bool,
    pub activating: bool,
}

#[derive(Default)]
struct ActiveState {
    active: bool,
    activating: bool,
    device: String,
}

async fn list_on(conn: &zbus::Connection) -> Vec<Conn> {
    let nm = dbus::props(conn, NM, NM_PATH, NM).await;
    let mut active_map: HashMap<String, ActiveState> = HashMap::new();
    for ac in dbus::paths(&nm, "ActiveConnections") {
        let a = dbus::props(conn, NM, &ac, ACTIVE_IFACE).await;
        let kind = dbus::s(&a, "Type");
        if kind != "vpn" && kind != "wireguard" {
            continue;
        }
        let uuid = dbus::s(&a, "Uuid");
        if uuid.is_empty() {
            continue;
        }
        // NMActiveConnectionState: 1 = Activating, 2 = Activated.
        let st = dbus::u(&a, "State");
        let active = st == 2;
        let activating = st == 1;
        let device = match dbus::paths(&a, "Devices").into_iter().next() {
            Some(dev_path) if dev_path.len() > 1 => {
                let d = dbus::props(conn, NM, &dev_path, DEVICE_IFACE).await;
                dbus::s(&d, "Interface")
            }
            _ => String::new(),
        };
        let replace = match active_map.get(&uuid) {
            None => true,
            Some(prev) => (active && !prev.active) || (activating && !prev.active && !prev.activating),
        };
        if replace {
            active_map.insert(uuid, ActiveState { active, activating, device });
        }
    }

    let paths: Vec<OwnedObjectPath> = match conn.call_method(Some(NM), SETTINGS_PATH, Some(SETTINGS_IFACE), "ListConnections", &()).await {
        Ok(reply) => reply.body().deserialize().unwrap_or_default(),
        Err(err) => {
            log::warn!("vpn: ListConnections failed: {err}");
            return Vec::new();
        }
    };

    let mut out = Vec::new();
    for path in paths {
        let reply = match conn.call_method(Some(NM), path.as_str(), Some(CONN_IFACE), "GetSettings", &()).await {
            Ok(r) => r,
            Err(_) => continue,
        };
        let Ok(settings) = reply.body().deserialize::<HashMap<String, HashMap<String, OwnedValue>>>() else {
            continue;
        };
        let Some(sec) = settings.get("connection") else { continue };
        let kind = dbus::s(sec, "type");
        if kind != "vpn" && kind != "wireguard" {
            continue;
        }
        let name = dbus::s(sec, "id");
        let uuid = dbus::s(sec, "uuid");
        let st = active_map.remove(&uuid).unwrap_or_default();
        out.push(Conn { name, uuid, kind, device: st.device, active: st.active, activating: st.activating });
    }

    // Stable alphabetical order so rows do not jump when a toggle changes state.
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.name.cmp(&b.name)).then_with(|| a.uuid.cmp(&b.uuid)));
    out
}

/// Lists all NetworkManager `vpn` and `wireguard` connections over D-Bus.
pub async fn list() -> Vec<Conn> {
    let Ok(conn) = zbus::Connection::system().await else { return Vec::new() };
    list_on(&conn).await
}

enum WatchState {
    Connect,
    Ready { conn: zbus::Connection, changes: Changes },
}

/// Streams VPN connection snapshots while consumed, re-reading on debounced
/// NetworkManager D-Bus signals. Dropping the stream releases the bus rule.
pub fn watch() -> impl Stream<Item = Vec<Conn>> + Send + 'static {
    futures_util::stream::unfold(WatchState::Connect, |mut state| async move {
        loop {
            match state {
                WatchState::Connect => {
                    let Ok(conn) = zbus::Connection::system().await else {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        state = WatchState::Connect;
                        continue;
                    };
                    // Subscribe before the first read so no transition slips in between.
                    let Some(changes) = Changes::new(&conn, NM, DEBOUNCE).await else {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        state = WatchState::Connect;
                        continue;
                    };
                    let snapshot = list_on(&conn).await;
                    return Some((snapshot, WatchState::Ready { conn, changes }));
                }
                WatchState::Ready { conn, mut changes } => {
                    if changes.next().await.is_some() {
                        let snapshot = list_on(&conn).await;
                        return Some((snapshot, WatchState::Ready { conn, changes }));
                    }
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    state = WatchState::Connect;
                }
            }
        }
    })
}

async fn run_nmcli(verb: &str, uuid: &str) -> Result<(), String> {
    let out = Command::new("nmcli")
        .args(["connection", verb, "uuid", uuid])
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let first = stderr
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_string)
        .or_else(|| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| format!("exit {}", out.status.code().unwrap_or(-1)));
    Err(first)
}

/// Activates the connection identified by `uuid`.
pub async fn up(uuid: &str) -> Result<(), String> {
    run_nmcli("up", uuid).await
}

/// Deactivates the connection identified by `uuid`.
pub async fn down(uuid: &str) -> Result<(), String> {
    run_nmcli("down", uuid).await
}
