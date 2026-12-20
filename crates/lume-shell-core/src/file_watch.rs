// SPDX-License-Identifier: GPL-3.0-or-later
//! Async `inotify` file watcher over `tokio::io::unix::AsyncFd`.
//!
//! Replaces dedicated OS threads + periodic `poll` timeouts (`watch_file_while`):
//! zero extra threads, zero idle wakeups at rest, and immediate teardown when
//! the future is dropped or the target channel closes.

use std::ffi::OsStr;
use std::io;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use rustix::fs::inotify;
use tokio::io::unix::AsyncFd;

/// Watches `path`'s parent directory for `CLOSE_WRITE | MOVED_TO | CREATE | DELETE`
/// events matching `path`'s filename (so atomic `tmp` + `rename` writes are seen).
///
/// Calls `on_change` for each matching burst; stops cleanly when `on_change`
/// returns `false` or when the future is dropped.
pub async fn watch_file(path: PathBuf, mut on_change: impl FnMut() -> bool) -> io::Result<()> {
    let dir = path.parent().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let name = path.file_name().map(OsStr::to_owned).unwrap_or_default();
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
    // SAFETY: `AsyncFd` owns `fd` for its entire lifetime.
    let fd = unsafe { AsyncFd::register(fd) }?;
    let mut buf = [MaybeUninit::<u8>::uninit(); 4096];
    loop {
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
        if hit && !on_change() {
            return Ok(());
        }
    }
}

/// Convenience helper: runs [`watch_file`] until `tx` is closed or an I/O error
/// occurs (logging a warning with `tag`).
pub async fn watch_to_channel<T>(tag: &'static str, path: PathBuf, tx: tokio::sync::mpsc::UnboundedSender<T>, mut make: impl FnMut() -> T) {
    let send_tx = tx.clone();
    let res = tokio::select! {
        _ = tx.closed() => Ok(()),
        r = watch_file(path.clone(), move || send_tx.send(make()).is_ok()) => r,
    };
    if let Err(e) = res {
        log::warn!("{tag}: watching {}: {e}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn atomic_rename_triggers_and_unrelated_files_are_ignored() {
        let dir = std::env::temp_dir().join(format!("lume-async-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("settings.json");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();

        let task = tokio::spawn(watch_to_channel("test", target.clone(), tx, || ()));
        tokio::time::sleep(Duration::from_millis(30)).await;

        // Unrelated file in the same directory must not trigger.
        std::fs::write(dir.join("other.json"), "{}").unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(80), rx.recv()).await.is_err());

        // Atomic write + rename to target triggers immediately.
        let tmp = dir.join("settings.json.tmp");
        std::fs::write(&tmp, "{\"ok\":true}").unwrap();
        std::fs::rename(&tmp, &target).unwrap();
        assert!(tokio::time::timeout(Duration::from_secs(1), rx.recv()).await.unwrap().is_some());

        // Dropping receiver terminates watcher immediately (no 60 s poll timeout).
        drop(rx);
        assert!(tokio::time::timeout(Duration::from_secs(1), task).await.is_ok());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
