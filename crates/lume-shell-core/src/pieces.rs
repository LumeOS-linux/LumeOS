// SPDX-License-Identifier: GPL-3.0-or-later
//! Which pieces of the shell Rust runs: settings.json `rust_owns`, a list of
//! piece names (`["osd-volume", "notifications"]`). The QML shell reads the
//! same key (Settings.rustOwns) and neither shows, registers nor serves a
//! listed piece; the bar runs only the listed ones (and the pieces that are
//! always its own: the topbar and its pill cards). The names and the hand-
//! over rules are in docs/pieces.md.
//!
//! The QML shell is off (2026-12-11): every piece is Rust's, whatever the
//! list says, so a new piece runs without a settings.json edit. The gate
//! goes with the rest of the QML path.
//!
//! Live: inotify on the settings folder (an atomic write replaces the file),
//! asleep at rest.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use rustix::fs::inotify;
use tokio::io::unix::AsyncFd;
use tokio::sync::watch;

/// The settings.json key.
pub const KEY: &str = "rust_owns";

/// The pieces Rust runs now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    owned: BTreeSet<String>,
    /// Every piece (`lume-bar --preview`).
    all: bool,
}

impl Default for State {
    fn default() -> State {
        State::everything()
    }
}

impl State {
    /// Whether Rust runs `piece`.
    pub fn owns(&self, piece: &str) -> bool {
        self.all || self.owned.contains(piece)
    }

    /// Every piece Rust's: what a preview shows, whoever runs it live.
    pub fn everything() -> State {
        State { owned: BTreeSet::new(), all: true }
    }

    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.owned.iter().map(String::as_str)
    }

    /// From settings.json's value: the list, kept for the log; every piece
    /// runs whatever it says.
    pub fn from_settings(settings: &serde_json::Value) -> State {
        let owned = settings
            .get(KEY)
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        State { owned, all: true }
    }

    /// Read now. An unreadable or unparsable file keeps `last` (a write in
    /// progress, a hand edit): a piece never flips on a bad read.
    fn read(last: &State) -> State {
        match std::fs::read_to_string(path()).map(|raw| serde_json::from_str::<serde_json::Value>(&raw)) {
            Ok(Ok(v)) => State::from_settings(&v),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => State::default(),
            _ => last.clone(),
        }
    }
}

fn path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home).join(".config/lumeos/settings.json")
}

/// The pieces now and on every change. On the caller's tokio runtime.
pub fn spawn() -> watch::Receiver<State> {
    let first = State::read(&State::default());
    let (tx, rx) = watch::channel(first);
    tokio::spawn(async move {
        if let Err(e) = watch_loop(&tx).await {
            log::warn!("pieces: settings.json is not watched ({e}); `{KEY}` is read once");
        }
    });
    rx
}

async fn watch_loop(tx: &watch::Sender<State>) -> std::io::Result<()> {
    let file = path();
    let dir = file.parent().map(PathBuf::from).unwrap_or_default();
    let name = file.file_name().map(OsStr::to_owned).unwrap_or_default();
    std::fs::create_dir_all(&dir)?;
    let fd = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
    inotify::add_watch(
        &fd,
        &dir,
        inotify::WatchFlags::CLOSE_WRITE
            | inotify::WatchFlags::MOVED_TO
            | inotify::WatchFlags::CREATE
            | inotify::WatchFlags::DELETE,
    )?;
    // The file may have changed between the first read and the watch.
    reread(tx);
    // SAFETY: the AsyncFd owns this OwnedFd, so the descriptor stays open
    // and registered for as long as it is polled (as in tray.rs).
    let fd = unsafe { AsyncFd::register(fd) }?;
    let mut buf = [MaybeUninit::<u8>::uninit(); 4096];
    loop {
        if tx.is_closed() {
            return Ok(());
        }
        let mut ready = fd.readable().await?;
        let mut hit = false;
        let mut reader = inotify::Reader::new(fd.get_ref(), &mut buf);
        loop {
            match reader.next() {
                Ok(event) => {
                    if event.file_name().is_some_and(|n| n.to_bytes() == name.as_bytes()) {
                        hit = true;
                    }
                }
                Err(rustix::io::Errno::AGAIN) => break,
                Err(e) => return Err(e.into()),
            }
        }
        ready.clear_ready();
        if hit {
            reread(tx);
        }
    }
}

fn reread(tx: &watch::Sender<State>) {
    tx.send_if_modified(|state| {
        let new = State::read(state);
        if new == *state {
            return false;
        }
        log::info!("pieces: Rust runs [{}]", new.iter().collect::<Vec<_>>().join(", "));
        *state = new;
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_piece_runs() {
        let v = serde_json::json!({ "rust_owns": ["osd-volume", 3, "notifications"] });
        let s = State::from_settings(&v);
        assert!(s.owns("osd-volume") && s.owns("notifications") && s.owns("copilot"));
        assert!(State::from_settings(&serde_json::json!({})).owns("alerts"));
        assert!(State::default().owns("procs"));
    }
}
