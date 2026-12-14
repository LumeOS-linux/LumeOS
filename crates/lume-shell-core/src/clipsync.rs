//! Shared clipboard between devices (Clipsync.qml): the hub on this machine
//! writes two JSON files in `$XDG_RUNTIME_DIR` atomically (tmp + rename), and
//! this service only reads them. No polling and no background task at rest:
//! [`watch`] holds a non-blocking inotify descriptor on the runtime directory
//! only while the returned stream is alive.
//!
//! The only processes spawned are one-shots on user clicks: toggling a
//! device's sync ([`set_sync`]) and re-copying a history entry ([`recopy`]).

use std::collections::BTreeMap;
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use futures_util::Stream;
use rustix::fs::inotify;
use serde::Deserialize;
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

/// This machine's id in the hub.
pub const SELF_ID: &str = "lume";
/// Known devices, always listed in this order even when offline.
pub const KNOWN_IDS: &[&str] = &["lume"];

const HUB_FILE: &str = "clipsync-hub.json";
const HISTORY_FILE: &str = "clipsync-historico.json";

/// Per-device status reported inside `clipsync-hub.json` (`aparelhos[id]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Device {
    /// Whether this device's clipboard is currently synced.
    #[serde(default)]
    pub clip: bool,
    #[serde(default)]
    pub app: bool,
    /// Whether sync is paused for this device (neither sends nor receives).
    #[serde(default, rename = "pausado")]
    pub paused: bool,
}

/// Parsed `$XDG_RUNTIME_DIR/clipsync-hub.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Hub {
    /// True when the hub file exists and parsed cleanly.
    #[serde(skip)]
    pub present: bool,
    #[serde(default)]
    pub online: Vec<String>,
    #[serde(default, rename = "aparelhos")]
    pub devices: BTreeMap<String, Device>,
    #[serde(default)]
    pub ts: u64,
}

impl Hub {
    /// Whether `id`'s clipboard is synced right now.
    pub fn is_active(&self, id: &str) -> bool {
        self.present && self.devices.get(id).is_some_and(|d| d.clip)
    }

    /// Whether sync is paused for `id`.
    pub fn is_paused(&self, id: &str) -> bool {
        self.present && self.devices.get(id).is_some_and(|d| d.paused)
    }

    /// Whether this machine's clipboard is synced (the hub may die leaving a
    /// stale file, so the shell trusts this machine's own flag).
    pub fn active(&self) -> bool {
        self.present && self.is_active(SELF_ID)
    }

    /// Known devices first in fixed order, then any extra hub-reported id
    /// without a `~` suffix (app/cli auxiliary connections).
    pub fn device_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = KNOWN_IDS.iter().map(|s| (*s).to_string()).collect();
        for id in self.devices.keys() {
            if !id.contains('~') && !ids.iter().any(|known| known == id) {
                ids.push(id.clone());
            }
        }
        ids
    }

    /// Names of other devices whose clipboard is currently synced.
    pub fn active_peers(&self) -> Vec<String> {
        self.device_ids()
            .into_iter()
            .filter(|id| id != SELF_ID && self.is_active(id))
            .map(|id| name_of(&id).to_string())
            .collect()
    }
}

fn default_true() -> bool {
    true
}

/// One transfer entry from `$XDG_RUNTIME_DIR/clipsync-historico.json` (`itens[]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Item {
    #[serde(default)]
    pub id: i64,
    /// Epoch milliseconds.
    #[serde(default)]
    pub ts: i64,
    #[serde(default, rename = "de")]
    pub from: String,
    #[serde(default, rename = "para")]
    pub to: Vec<String>,
    /// `"text"` or `"image"`.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub mime: String,
    /// Character count for text, byte count for images.
    #[serde(default)]
    pub size: u64,
    #[serde(default, rename = "previa")]
    pub preview: String,
    #[serde(default, rename = "segredo")]
    pub secret: bool,
    #[serde(default = "default_true", rename = "disponivel")]
    pub available: bool,
    #[serde(default, rename = "miniaturaArquivo")]
    pub thumb_file: Option<String>,
}

impl Item {
    pub fn is_image(&self) -> bool {
        self.kind == "image"
    }

    /// Passwords and expired items stay listed but cannot be re-copied.
    pub fn clickable(&self) -> bool {
        self.available && !self.secret
    }

    /// Path to the cached JPEG thumbnail for image entries, if present.
    pub fn thumb_path(&self) -> Option<&Path> {
        if !self.is_image() {
            return None;
        }
        self.thumb_file.as_deref().filter(|p| !p.is_empty()).map(Path::new)
    }
}

#[derive(Debug, Default, Deserialize)]
struct HistoryFile {
    #[serde(default, rename = "itens")]
    items: Vec<Item>,
}

/// Human-readable name for a device id; unknown ids show raw.
pub fn name_of(id: &str) -> &str {
    match id {
        "lume" => "This PC",
        other => other,
    }
}

/// Formats a byte count like `"611 KB"` / `"1.2 MB"` (matches `Clipsync.qml`).
pub fn size_text(bytes: u64) -> String {
    if bytes >= 1_048_576 {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    } else if bytes >= 1024 {
        format!("{} KB", (bytes as f64 / 1024.0).round() as u64)
    } else {
        format!("{bytes} B")
    }
}

fn runtime_dir() -> PathBuf {
    PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into()))
}

fn script_path() -> PathBuf {
    if let Ok(path) = std::env::var("LUMEOS_CLIPSYNC_SCRIPT")
        && !path.is_empty()
    {
        return PathBuf::from(path);
    }
    if let Some(path) = crate::shell::settings()
        .and_then(|s| s.get("clipsync_script").and_then(|v| v.as_str()).map(str::to_string))
        .filter(|s| !s.is_empty())
    {
        return PathBuf::from(path);
    }
    crate::shell::script_path("clipsync.py")
}

fn read_hub(dir: &Path) -> Hub {
    let Ok(text) = std::fs::read_to_string(dir.join(HUB_FILE)) else {
        return Hub::default();
    };
    match serde_json::from_str::<Hub>(&text) {
        Ok(mut hub) => {
            hub.present = true;
            hub
        }
        Err(_) => Hub::default(),
    }
}

fn read_history(dir: &Path) -> Vec<Item> {
    let Ok(text) = std::fs::read_to_string(dir.join(HISTORY_FILE)) else {
        return Vec::new();
    };
    serde_json::from_str::<HistoryFile>(&text).map(|h| h.items).unwrap_or_default()
}

/// Watches `$XDG_RUNTIME_DIR` for atomic replacements or edits of the two
/// clipsync files. Non-blocking fd registered on tokio's reactor: zero threads,
/// zero polling, closed automatically when dropped.
fn init_watch(dir: &Path) -> Option<AsyncFd<OwnedFd>> {
    let fd = inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC).ok()?;
    let mask = inotify::WatchFlags::MOVED_TO
        | inotify::WatchFlags::CLOSE_WRITE
        | inotify::WatchFlags::CREATE
        | inotify::WatchFlags::DELETE;
    inotify::add_watch(&fd, dir, mask).ok()?;
    // SAFETY: AsyncFd owns this OwnedFd, so the descriptor stays open and
    // unchanged for as long as it is registered on the reactor.
    unsafe { AsyncFd::register_with_interest(fd, Interest::READABLE) }.ok()
}

/// Drains all queued inotify events, returning `(hub_changed, history_changed)`.
fn drain_matching(fd: &AsyncFd<OwnedFd>) -> (bool, bool) {
    let mut buf = [MaybeUninit::uninit(); 4096];
    let mut reader = inotify::Reader::new(fd.get_ref(), &mut buf);
    let (mut hub, mut hist) = (false, false);
    loop {
        match reader.next() {
            Ok(ev) => {
                if ev.events().contains(inotify::ReadFlags::QUEUE_OVERFLOW) {
                    hub = true;
                    hist = true;
                    continue;
                }
                if let Some(name) = ev.file_name() {
                    let bytes = name.to_bytes();
                    if bytes == HUB_FILE.as_bytes() {
                        hub = true;
                    } else if bytes == HISTORY_FILE.as_bytes() {
                        hist = true;
                    }
                }
            }
            Err(rustix::io::Errno::WOULDBLOCK) => break,
            Err(rustix::io::Errno::INTR) => continue,
            Err(_) => break,
        }
    }
    (hub, hist)
}

enum WatchState {
    Init,
    Running { dir: PathBuf, fd: Option<AsyncFd<OwnedFd>>, hub: Hub, items: Vec<Item> },
}

/// Streams `(Hub, Vec<Item>)` while consumed: reads both files once, then
/// wakes only on inotify events for `clipsync-hub.json` or
/// `clipsync-historico.json` in `$XDG_RUNTIME_DIR`. Dropping the stream closes
/// the inotify watch immediately.
pub fn watch() -> impl Stream<Item = (Hub, Vec<Item>)> {
    futures_util::stream::unfold(WatchState::Init, |state| async move {
        match state {
            WatchState::Init => {
                let dir = runtime_dir();
                // Arm inotify before the initial read so a concurrent write is never missed.
                let fd = init_watch(&dir);
                let hub = read_hub(&dir);
                let items = read_history(&dir);
                let snap = (hub.clone(), items.clone());
                Some((snap, WatchState::Running { dir, fd, hub, items }))
            }
            WatchState::Running { dir, fd, mut hub, mut items } => {
                let Some(ref afd) = fd else {
                    std::future::pending::<()>().await;
                    unreachable!()
                };
                loop {
                    let Ok(mut guard) = afd.readable().await else {
                        std::future::pending::<()>().await;
                        unreachable!()
                    };
                    // Clear readiness before draining to EWOULDBLOCK so an event
                    // arriving right after the drain triggers a new edge.
                    guard.clear_ready();
                    let (changed_hub, changed_hist) = drain_matching(afd);
                    if !changed_hub && !changed_hist {
                        continue;
                    }
                    let next_hub = if changed_hub { read_hub(&dir) } else { hub.clone() };
                    let next_items = if changed_hist { read_history(&dir) } else { items.clone() };
                    if next_hub == hub && next_items == items {
                        continue;
                    }
                    hub = next_hub;
                    items = next_items;
                    let snap = (hub.clone(), items.clone());
                    return Some((snap, WatchState::Running { dir, fd, hub, items }));
                }
            }
        }
    })
}

/// Turns clipboard sync on or off for `id` on the local hub.
pub async fn set_sync(id: &str, on: bool) -> Result<(), String> {
    if id.is_empty() {
        return Ok(());
    }
    let arg = if on { "on" } else { "off" };
    let out = tokio::process::Command::new("/usr/bin/python3")
        .arg(script_path())
        .args(["sync", id, arg])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .await;
    match out {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr);
            if let Some(first) = err.lines().find(|l| !l.trim().is_empty()) {
                log::warn!("clipsync sync {id} failed: {}", first.trim());
            }
            Err(format!("Could not turn sync {arg} for {}", name_of(id)))
        }
        Err(err) => {
            log::warn!("clipsync sync {id} failed to spawn: {err}");
            Err(format!("Could not turn sync {arg} for {}", name_of(id)))
        }
    }
}

/// Copies a history item back into this machine's clipboard (`clipsync.py recopiar`).
///
/// Stdout and stderr are sent to `/dev/null` instead of piped: `wl-copy` forks
/// to keep serving the Wayland clipboard and would hold an inherited pipe open
/// past the Python process's exit.
pub async fn recopy(id: i64) -> Result<(), String> {
    let status = tokio::process::Command::new("/usr/bin/python3")
        .arg(script_path())
        .args(["recopiar", &id.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
    match status {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => {
            let code = s.code().unwrap_or(-1);
            log::warn!("clipsync recopy {id} failed (exit {code})");
            if code == 1 {
                Err("This item is no longer available".into())
            } else {
                Err(format!("Could not copy the item (exit {code})"))
            }
        }
        Err(err) => {
            log::warn!("clipsync recopy {id} failed to spawn: {err}");
            Err("Could not copy the item".into())
        }
    }
}
