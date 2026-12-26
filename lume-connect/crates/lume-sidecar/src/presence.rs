// SPDX-License-Identifier: GPL-3.0-or-later
//! Which devices are in a Sidecar session right now, for Universal Control
//! (`lume-universal` in `lumed`): a device in a session (Extend or Mirror)
//! must not also take the pointer at its edge.
//!
//! `$XDG_RUNTIME_DIR/lume-sidecar/sessions.json`, rewritten whole (temporary
//! file and rename) when a session starts or ends, emptied when this process
//! starts; then a datagram on `$XDG_RUNTIME_DIR/lume-universal/poke.sock`
//! tells the daemon to read it again (nothing listens: nothing happens). The
//! daemon also checks that `pid` is alive, so a crash pauses nothing for long.
//!
//! The device is told by who it is, not by its address: `device_id` (the
//! pairing id) and `device_name` from the hello, and `origin` (`usb` when it
//! came through `adb reverse`, `wifi` otherwise).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use lume_protocol::SidecarMode;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    /// Unique within this process.
    pub id: u64,
    pub device_id: String,
    pub device_name: String,
    /// `extend` or `mirror`.
    pub mode: String,
    /// `usb` (through `adb reverse`, from the loopback) or `wifi`.
    pub origin: String,
    pub addr: String,
    /// Unix seconds.
    pub since: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Sessions {
    #[serde(default)]
    pub v: u32,
    #[serde(default)]
    pub pid: u32,
    /// The port a device's `adb reverse` points at (how the daemon tells
    /// which device on the cable came through it).
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub sessions: Vec<Session>,
}

static LIVE: Mutex<Vec<Session>> = Mutex::new(Vec::new());
static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
static PORT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);

fn runtime_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub fn sessions_path() -> Option<PathBuf> {
    runtime_dir().map(|d| d.join("lume-sidecar/sessions.json"))
}

pub fn poke_path() -> Option<PathBuf> {
    runtime_dir().map(|d| d.join("lume-universal/poke.sock"))
}

/// `usb` for a client that came through `adb reverse` (the loopback).
pub fn origin_of(peer: &SocketAddr) -> &'static str {
    let ip = peer.ip();
    let loopback = ip.is_loopback()
        || matches!(ip, std::net::IpAddr::V6(v6) if v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()));
    if loopback { "usb" } else { "wifi" }
}

/// `dir` for this user alone, made or already there: lume-comp puts `sidecar.sock` in it and
/// refuses one that others may look into, whoever of us made it first.
fn private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    if std::fs::metadata(dir)?.permissions().mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn write(list: &[Session]) {
    let Some(path) = sessions_path() else {
        return;
    };
    let doc = Sessions {
        v: 1,
        pid: std::process::id(),
        port: PORT.load(std::sync::atomic::Ordering::Relaxed),
        sessions: list.to_vec(),
    };
    let result = (|| -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            private_dir(dir)?;
        }
        // Per process: a second `lume-sidecar` never renames this one's half.
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        let raw = serde_json::to_vec(&doc).map_err(std::io::Error::other)?;
        std::fs::write(&tmp, raw)?;
        std::fs::rename(tmp, &path)
    })();
    if let Err(e) = result {
        tracing::warn!(error = %e, "could not write the Sidecar sessions for Universal Control");
    }
    poke();
}

/// Tells `lume-universal` to read the sessions again.
fn poke() {
    let Some(path) = poke_path() else {
        return;
    };
    if let Ok(s) = std::os::unix::net::UnixDatagram::unbound() {
        let _ = s.set_nonblocking(true);
        let _ = s.send_to(b"sidecar", path);
    }
}

/// No session yet (a previous process may have left some behind); devices
/// come through `adb reverse` to `port`.
pub fn reset(port: u16) {
    PORT.store(port, std::sync::atomic::Ordering::Relaxed);
    let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    live.clear();
    write(&live);
}

/// A session that pauses Universal Control for its device while it lives.
#[must_use]
pub struct Mark {
    id: u64,
}

impl Mark {
    /// `peer`: none for a session over the relay, which is told as one without the cable.
    pub fn new(device_id: &str, device_name: &str, mode: SidecarMode, peer: Option<&SocketAddr>) -> Self {
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let session = Session {
            id,
            device_id: device_id.chars().take(128).collect(),
            device_name: device_name.chars().take(128).collect(),
            mode: match mode {
                SidecarMode::Extend => "extend",
                SidecarMode::Mirror => "mirror",
            }
            .into(),
            origin: peer.map_or("wifi", origin_of).into(),
            addr: peer.map_or_else(String::new, |p| p.ip().to_string()),
            since: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
        };
        let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
        live.push(session);
        write(&live);
        Self { id }
    }
}

impl Drop for Mark {
    fn drop(&mut self) {
        let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
        live.retain(|s| s.id != self.id);
        write(&live);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_written_while_it_lives_and_the_daemon_is_poked() {
        let dir = std::env::temp_dir().join(format!("lume-sidecar-presence-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("lume-universal")).unwrap();
        // SAFETY: this test alone touches the variable in this process.
        unsafe { std::env::set_var("XDG_RUNTIME_DIR", &dir) };
        let poke = std::os::unix::net::UnixDatagram::bind(poke_path().unwrap()).unwrap();
        poke.set_nonblocking(true).unwrap();
        let read = || -> Sessions { serde_json::from_slice(&std::fs::read(sessions_path().unwrap()).unwrap()).unwrap() };

        reset(4785);
        assert_eq!(read().sessions, vec![]);
        let mode = || {
            use std::os::unix::fs::PermissionsExt;
            std::fs::metadata(dir.join("lume-sidecar")).unwrap().permissions().mode() & 0o777
        };
        assert_eq!(mode(), 0o700, "lume-comp takes no other");
        // Made open by another program before.
        std::fs::set_permissions(dir.join("lume-sidecar"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        reset(4785);
        assert_eq!(mode(), 0o700);
        assert_eq!(read().port, 4785);
        assert_eq!(read().pid, std::process::id());
        let usb: SocketAddr = "127.0.0.1:50000".parse().unwrap();
        let wifi: SocketAddr = "192.168.0.20:50000".parse().unwrap();
        let a = Mark::new("tab", "Tab-S7-Lite", SidecarMode::Extend, Some(&usb));
        let b = Mark::new("s22", "Galaxy S22", SidecarMode::Mirror, Some(&wifi));
        let now = read();
        assert_eq!(now.v, 1);
        let got: Vec<_> = now.sessions.iter().map(|s| (s.device_id.as_str(), s.mode.as_str(), s.origin.as_str())).collect();
        assert_eq!(got, [("tab", "extend", "usb"), ("s22", "mirror", "wifi")]);
        drop(a);
        assert_eq!(read().sessions.len(), 1);
        assert_eq!(read().sessions[0].device_id, "s22");
        drop(b);
        assert!(read().sessions.is_empty());
        let mut buf = [0u8; 16];
        assert_eq!(poke.recv(&mut buf).unwrap(), 7);
        assert_eq!(&buf[..7], b"sidecar");
        assert_eq!(origin_of(&"[::ffff:127.0.0.1]:1".parse().unwrap()), "usb");
        assert_eq!(origin_of(&"[::1]:1".parse().unwrap()), "usb");
        let _ = std::fs::remove_dir_all(dir);
    }
}
