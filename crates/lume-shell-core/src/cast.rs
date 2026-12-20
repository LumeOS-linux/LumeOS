//! Screen mirroring state (port of `Cast.qml`), without process forks.
//!
//! Tracks `gnome-network-displays`:
//! - `supported`: the binary is present in `PATH` (checked once at startup).
//! - `running`: a `gnome-network-displays` process is alive (scanned in `/proc/*/comm`).
//! - `casting`: an active Miracast session (NetworkManager Wi-Fi P2P device with
//!   `DeviceType == 30` and `State == 100` over D-Bus) or Chromecast control
//!   channel (TCP `ESTABLISHED` socket to remote port 8009 in `/proc/net/tcp{,6}`).
//!
//! Event-driven while idle (wakes on `toggle()` or `org.gnome.NetworkDisplays`
//! appearing on the session bus); adaptive polling only while running: 1 s
//! while the picker is open, 3 s while casting.

use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::watch;

use crate::dbus;
use crate::hypr::publish;

const PROCESS_NAME: &str = "gnome-network-displays";
/// Linux truncates `/proc/<pid>/comm` to `TASK_COMM_LEN - 1` (15 bytes).
const PROCESS_COMM: &str = "gnome-network-d";
const GND_BUS_NAME: &str = "org.gnome.NetworkDisplays";
const NM: &str = "org.freedesktop.NetworkManager";
const NM_DEVICE_TYPE_WIFI_P2P: u32 = 30;
const NM_DEVICE_STATE_ACTIVATED: u32 = 100;
const CHROMECAST_PORT: u16 = 8009;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct State {
    /// `gnome-network-displays` binary was found in `PATH`.
    pub supported: bool,
    /// `gnome-network-displays` process is running (picker open or casting).
    pub running: bool,
    /// Active Miracast (Wi-Fi P2P) or Chromecast (TCP :8009) session.
    pub casting: bool,
}

fn has_binary(name: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&paths).any(|dir| {
        let p = dir.join(name);
        p.metadata().is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
    })
}

fn is_gnd_running() -> bool {
    !gnd_pids().is_empty()
}

/// The `gnome-network-displays` processes (`/proc/*/comm`, no fork).
fn gnd_pids() -> Vec<i32> {
    let mut pids = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return pids;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str() else { continue };
        if !pid.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let pid_path = entry.path();
        let Ok(comm) = std::fs::read_to_string(pid_path.join("comm")) else {
            continue;
        };
        let comm = comm.trim_end_matches('\n');
        let ours = comm == PROCESS_NAME
            || (comm == PROCESS_COMM
                && match std::fs::read(pid_path.join("cmdline")) {
                    Ok(raw) if !raw.is_empty() => String::from_utf8_lossy(&raw).contains(PROCESS_NAME),
                    _ => true,
                });
        if ours && let Ok(pid) = pid.parse() {
            pids.push(pid);
        }
    }
    pids
}

/// Wakes the state loop at once after a start or a stop (Cast.qml's
/// `refresh()` right after `toggle()`).
static WAKE: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Cast.qml `toggle()`: the picker of gnome-network-displays opens (detached,
/// it outlives the bar), or the running one is ended, which is how gnd
/// disconnects.
pub async fn toggle() {
    let pids = gnd_pids();
    if pids.is_empty() {
        crate::detached::launch(PROCESS_NAME, std::iter::empty::<&str>());
    } else {
        for pid in pids {
            // SAFETY: kill(2) on a pid read from /proc; a pid gone since is ESRCH.
            unsafe {
                libc::kill(pid, libc::SIGTERM);
            }
        }
    }
    WAKE.notify_one();
}

/// Checks `/proc/net/tcp` or `/proc/net/tcp6` for an `ESTABLISHED` (`01`)
/// socket whose remote port equals `port`.
fn has_established_tcp_port(path: &str, port: u16) -> bool {
    let Ok(content) = std::fs::read_to_string(path) else {
        return false;
    };
    for line in content.lines().skip(1) {
        let mut cols = line.split_whitespace();
        let Some(rem) = cols.nth(2) else { continue };
        let Some(st) = cols.next() else { continue };
        if st != "01" {
            continue;
        }
        if let Some((_, port_hex)) = rem.rsplit_once(':')
            && u16::from_str_radix(port_hex, 16) == Ok(port)
        {
            return true;
        }
    }
    false
}

fn has_chromecast_socket() -> bool {
    has_established_tcp_port("/proc/net/tcp", CHROMECAST_PORT)
        || has_established_tcp_port("/proc/net/tcp6", CHROMECAST_PORT)
}

async fn has_wifi_p2p_cast(conn: &mut Option<zbus::Connection>) -> bool {
    if conn.is_none() {
        *conn = zbus::Connection::system().await.ok();
    }
    let Some(c) = conn.as_ref() else {
        return false;
    };
    let nm = dbus::props(c, NM, "/org/freedesktop/NetworkManager", NM).await;
    if nm.is_empty() {
        // Drop a potentially stale connection so the next tick reconnects.
        *conn = None;
        return false;
    }
    for dev_path in dbus::paths(&nm, "Devices") {
        let d = dbus::props(c, NM, &dev_path, "org.freedesktop.NetworkManager.Device").await;
        if dbus::u(&d, "DeviceType") == NM_DEVICE_TYPE_WIFI_P2P
            && dbus::u(&d, "State") == NM_DEVICE_STATE_ACTIVATED
        {
            return true;
        }
    }
    false
}

async fn read(conn: &mut Option<zbus::Connection>) -> State {
    if !is_gnd_running() {
        return State { supported: true, running: false, casting: false };
    }
    let casting = has_wifi_p2p_cast(conn).await || has_chromecast_socket();
    State { supported: true, running: true, casting }
}

/// Polling cadence for the cast loop: `None` while idle so the loop sleeps on
/// `WAKE` / session D-Bus `NameOwnerChanged` without touching `/proc`.
fn poll_interval(state: &State) -> Option<Duration> {
    if state.casting {
        Some(Duration::from_secs(3))
    } else if state.running {
        Some(Duration::from_secs(1))
    } else {
        None
    }
}

pub fn spawn() -> watch::Receiver<State> {
    let (tx, rx) = watch::channel(State::default());
    tokio::spawn(async move {
        if !has_binary(PROCESS_NAME) {
            log::warn!("cast: {PROCESS_NAME} not installed — feature disabled");
            tx.closed().await;
            return;
        }
        let mut sys_conn: Option<zbus::Connection> = None;
        let session_conn = zbus::Connection::session().await.ok();
        let gnd_proxy = match session_conn.as_ref() {
            Some(c) => zbus::Proxy::new(c, GND_BUS_NAME, "/", GND_BUS_NAME).await.ok(),
            None => None,
        };
        let mut owners = match gnd_proxy.as_ref() {
            Some(p) => p.receive_owner_changed().await.ok(),
            None => None,
        };
        loop {
            let state = read(&mut sys_conn).await;
            let wait = poll_interval(&state);
            publish(&tx, state);
            tokio::select! {
                () = tx.closed() => return,
                () = async {
                    match wait {
                        Some(d) => tokio::time::sleep(d).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {}
                owner = async {
                    match owners.as_mut() {
                        Some(s) => s.next().await,
                        None => std::future::pending().await,
                    }
                } => {
                    if owner.is_none() {
                        owners = None;
                    } else {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                }
                () = WAKE.notified() => tokio::time::sleep(Duration::from_millis(300)).await,
            }
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_state_has_no_periodic_poll_interval() {
        let idle = State { supported: true, running: false, casting: false };
        let picker = State { supported: true, running: true, casting: false };
        let casting = State { supported: true, running: true, casting: true };
        assert_eq!(poll_interval(&idle), None);
        assert_eq!(poll_interval(&picker), Some(Duration::from_secs(1)));
        assert_eq!(poll_interval(&casting), Some(Duration::from_secs(3)));
    }
}
