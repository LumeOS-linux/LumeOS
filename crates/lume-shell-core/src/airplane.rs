// SPDX-License-Identifier: GPL-3.0-or-later
//! Airplane Mode via Linux `/dev/rfkill`, without polling or process forks.
//!
//! Opening `/dev/rfkill` with `O_RDONLY | O_NONBLOCK | O_CLOEXEC` yields one
//! `struct rfkill_event` (`RFKILL_OP_ADD`) per existing radio switch and then
//! streams live `ADD`, `DEL`, and `CHANGE` events over epoll (`AsyncFd`).
//! Airplane mode is `enabled` iff at least one rfkill device exists and every
//! device is soft-blocked (matching `Airplane.qml`).
//!
//! Toggling writes one `RFKILL_OP_CHANGE_ALL` event directly to `/dev/rfkill`;
//! only if that fails (e.g. missing write permissions) does it fall back to
//! `rfkill block all` / `rfkill unblock all`.

use std::collections::BTreeMap;
use std::ffi::CStr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::process::Command;
use tokio::sync::watch;

use crate::hypr::publish;

const RFKILL_PATH: &CStr = c"/dev/rfkill";
const RFKILL_EVENT_MIN_SIZE: usize = 8;

const RFKILL_TYPE_ALL: u8 = 0;

const RFKILL_OP_ADD: u8 = 0;
const RFKILL_OP_DEL: u8 = 1;
const RFKILL_OP_CHANGE: u8 = 2;
const RFKILL_OP_CHANGE_ALL: u8 = 3;

static WARNED_WRITE: AtomicBool = AtomicBool::new(false);
static WARNED_CMD: AtomicBool = AtomicBool::new(false);

/// Airplane Mode state reported by `/dev/rfkill`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// True when `/dev/rfkill` is readable and at least one radio switch exists.
    pub available: bool,
    /// True when at least one radio switch exists and every switch is soft-blocked.
    pub enabled: bool,
}

/// First 8 bytes of Linux's `struct rfkill_event` (`<linux/rfkill.h>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RfkillEvent {
    idx: u32,
    #[cfg_attr(not(test), allow(dead_code))]
    kind: u8,
    op: u8,
    soft: bool,
    #[cfg_attr(not(test), allow(dead_code))]
    hard: bool,
}

impl RfkillEvent {
    /// Decodes one event from a raw read buffer.
    ///
    /// Newer kernels may append extra fields beyond the v1 8-byte struct; any
    /// trailing bytes are ignored, while buffers shorter than 8 bytes return
    /// `None`.
    fn decode(buf: &[u8]) -> Option<Self> {
        if buf.len() < RFKILL_EVENT_MIN_SIZE {
            return None;
        }
        let idx = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]);
        Some(Self {
            idx,
            kind: buf[4],
            op: buf[5],
            soft: buf[6] != 0,
            hard: buf[7] != 0,
        })
    }

    /// Encodes a v1 `RFKILL_OP_CHANGE_ALL` event for `RFKILL_TYPE_ALL`.
    fn encode_change_all(blocked: bool) -> [u8; RFKILL_EVENT_MIN_SIZE] {
        let mut out = [0u8; RFKILL_EVENT_MIN_SIZE];
        out[4] = RFKILL_TYPE_ALL;
        out[5] = RFKILL_OP_CHANGE_ALL;
        out[6] = u8::from(blocked);
        out[7] = 0;
        out
    }
}

/// Tracks soft-block state per rfkill device index.
#[derive(Debug, Default)]
struct Tracker {
    devices: BTreeMap<u32, bool>,
}

impl Tracker {
    fn apply(&mut self, ev: RfkillEvent) {
        match ev.op {
            RFKILL_OP_ADD | RFKILL_OP_CHANGE => {
                self.devices.insert(ev.idx, ev.soft);
            }
            RFKILL_OP_DEL => {
                self.devices.remove(&ev.idx);
            }
            _ => {}
        }
    }

    fn state(&self) -> State {
        if self.devices.is_empty() {
            State { available: false, enabled: false }
        } else {
            State {
                available: true,
                enabled: self.devices.values().all(|&soft| soft),
            }
        }
    }
}

fn open_rfkill_read() -> std::io::Result<OwnedFd> {
    // SAFETY: `RFKILL_PATH` is a valid static NUL-terminated C string.
    let fd = unsafe {
        libc::open(
            RFKILL_PATH.as_ptr(),
            libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `open` returned a fresh file descriptor owned by this function.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn write_rfkill_all(enabled: bool) -> std::io::Result<()> {
    // SAFETY: `RFKILL_PATH` is a valid static NUL-terminated C string.
    let fd = unsafe { libc::open(RFKILL_PATH.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `open` returned a fresh file descriptor owned by this function.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let payload = RfkillEvent::encode_change_all(enabled);
    loop {
        // SAFETY: `payload` is a valid 8-byte buffer.
        let n = unsafe {
            libc::write(
                fd.as_raw_fd(),
                payload.as_ptr().cast::<libc::c_void>(),
                payload.len(),
            )
        };
        if n >= 0 {
            return if n as usize >= RFKILL_EVENT_MIN_SIZE {
                Ok(())
            } else {
                Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    format!("short write to /dev/rfkill ({n} bytes)"),
                ))
            };
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        return Err(err);
    }
}

/// Starts the `/dev/rfkill` event watcher and publishes state on every change.
///
/// If `/dev/rfkill` cannot be opened, publishes `available = false` and exits.
pub fn spawn() -> watch::Receiver<State> {
    let (tx, rx) = watch::channel(State::default());
    tokio::spawn(async move {
        let fd = match open_rfkill_read() {
            Ok(fd) => fd,
            Err(err) => {
                log::warn!("airplane: cannot open /dev/rfkill: {err}");
                publish(&tx, State { available: false, enabled: false });
                return;
            }
        };
        // SAFETY: `AsyncFd` owns this `OwnedFd`, so the descriptor remains open
        // and unchanged for as long as it is registered.
        let async_fd = match unsafe { AsyncFd::register_with_interest(fd, Interest::READABLE) } {
            Ok(fd) => fd,
            Err(err) => {
                log::warn!("airplane: cannot watch /dev/rfkill: {err}");
                publish(&tx, State { available: false, enabled: false });
                return;
            }
        };

        let mut tracker = Tracker::default();
        let mut buf = [0u8; 64];
        loop {
            let Ok(mut guard) = async_fd.readable().await else {
                break;
            };
            if tx.is_closed() {
                break;
            }
            let mut changed = false;
            let mut done = false;
            loop {
                // SAFETY: `buf` is a valid 64-byte writable buffer.
                let n = unsafe {
                    libc::read(
                        async_fd.get_ref().as_raw_fd(),
                        buf.as_mut_ptr().cast::<libc::c_void>(),
                        buf.len(),
                    )
                };
                if n > 0 {
                    if let Some(ev) = RfkillEvent::decode(&buf[..n as usize]) {
                        tracker.apply(ev);
                        changed = true;
                    }
                    continue;
                }
                if n == 0 {
                    done = true;
                    break;
                }
                let err = std::io::Error::last_os_error();
                match err.kind() {
                    std::io::ErrorKind::WouldBlock => {
                        guard.clear_ready();
                        break;
                    }
                    std::io::ErrorKind::Interrupted => continue,
                    _ => {
                        log::warn!("airplane: read /dev/rfkill failed: {err}");
                        done = true;
                        break;
                    }
                }
            }
            if changed {
                publish(&tx, tracker.state());
            }
            if done {
                break;
            }
        }
    });
    rx
}

/// Blocks (`enabled = true`) or unblocks (`enabled = false`) all rfkill radios.
///
/// Writes directly to `/dev/rfkill` first; if that fails (for instance due to
/// device permissions), logs a warning once and falls back to `rfkill block all`
/// / `rfkill unblock all`.
pub async fn set(enabled: bool) {
    let write_res = tokio::task::spawn_blocking(move || write_rfkill_all(enabled)).await;
    let err = match write_res {
        Ok(Ok(())) => return,
        Ok(Err(e)) => e.to_string(),
        Err(e) => e.to_string(),
    };
    if !WARNED_WRITE.swap(true, Ordering::Relaxed) {
        log::warn!("airplane: direct /dev/rfkill write failed ({err}); falling back to `rfkill`");
    }

    let verb = if enabled { "block" } else { "unblock" };
    match Command::new("rfkill")
        .args([verb, "all"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .await
    {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            if !WARNED_CMD.swap(true, Ordering::Relaxed) {
                let stderr = String::from_utf8_lossy(&out.stderr);
                log::warn!("airplane: `rfkill {verb} all` failed ({}): {}", out.status, stderr.trim());
            }
        }
        Err(e) => {
            if !WARNED_CMD.swap(true, Ordering::Relaxed) {
                log::warn!("airplane: failed to run `rfkill {verb} all`: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_event(idx: u32, kind: u8, op: u8, soft: u8, hard: u8) -> [u8; 8] {
        let mut buf = [0u8; 8];
        buf[0..4].copy_from_slice(&idx.to_ne_bytes());
        buf[4] = kind;
        buf[5] = op;
        buf[6] = soft;
        buf[7] = hard;
        buf
    }

    #[test]
    fn decodes_v1_and_extended_events_and_rejects_short() {
        assert_eq!(RfkillEvent::decode(&[0u8; 7]), None);

        let raw = raw_event(3, 1, RFKILL_OP_ADD, 1, 0);
        let ev = RfkillEvent::decode(&raw).unwrap();
        assert_eq!(
            ev,
            RfkillEvent { idx: 3, kind: 1, op: RFKILL_OP_ADD, soft: true, hard: false }
        );

        // Extended kernel struct (>8 bytes) still decodes the first 8 bytes.
        let mut ext = [0xAAu8; 64];
        ext[..8].copy_from_slice(&raw_event(7, 2, RFKILL_OP_CHANGE, 0, 1));
        let ev_ext = RfkillEvent::decode(&ext[..9]).unwrap();
        assert_eq!(
            ev_ext,
            RfkillEvent { idx: 7, kind: 2, op: RFKILL_OP_CHANGE, soft: false, hard: true }
        );
    }

    #[test]
    fn encodes_change_all_payload() {
        let block = RfkillEvent::encode_change_all(true);
        assert_eq!(
            RfkillEvent::decode(&block).unwrap(),
            RfkillEvent {
                idx: 0,
                kind: RFKILL_TYPE_ALL,
                op: RFKILL_OP_CHANGE_ALL,
                soft: true,
                hard: false,
            }
        );

        let unblock = RfkillEvent::encode_change_all(false);
        assert_eq!(
            RfkillEvent::decode(&unblock).unwrap(),
            RfkillEvent {
                idx: 0,
                kind: RFKILL_TYPE_ALL,
                op: RFKILL_OP_CHANGE_ALL,
                soft: false,
                hard: false,
            }
        );
    }

    #[test]
    fn all_blocked_rule_across_add_change_del() {
        let mut tracker = Tracker::default();
        assert_eq!(tracker.state(), State { available: false, enabled: false });

        // Wi-Fi (0) unblocked, Bluetooth (1) blocked -> not airplane mode.
        tracker.apply(RfkillEvent::decode(&raw_event(0, 1, RFKILL_OP_ADD, 0, 0)).unwrap());
        assert_eq!(tracker.state(), State { available: true, enabled: false });

        tracker.apply(RfkillEvent::decode(&raw_event(1, 2, RFKILL_OP_ADD, 1, 0)).unwrap());
        assert_eq!(tracker.state(), State { available: true, enabled: false });

        // Soft-blocking Wi-Fi puts all radios in blocked state -> airplane mode ON.
        tracker.apply(RfkillEvent::decode(&raw_event(0, 1, RFKILL_OP_CHANGE, 1, 0)).unwrap());
        assert_eq!(tracker.state(), State { available: true, enabled: true });

        // Unblocking Bluetooth alone drops airplane mode.
        tracker.apply(RfkillEvent::decode(&raw_event(1, 2, RFKILL_OP_CHANGE, 0, 0)).unwrap());
        assert_eq!(tracker.state(), State { available: true, enabled: false });

        // Removing the only unblocked device leaves only blocked devices -> airplane mode ON.
        tracker.apply(RfkillEvent::decode(&raw_event(1, 2, RFKILL_OP_DEL, 0, 0)).unwrap());
        assert_eq!(tracker.state(), State { available: true, enabled: true });

        // Removing the last device makes airplane mode unavailable and disabled.
        tracker.apply(RfkillEvent::decode(&raw_event(0, 1, RFKILL_OP_DEL, 1, 0)).unwrap());
        assert_eq!(tracker.state(), State { available: false, enabled: false });
    }
}
