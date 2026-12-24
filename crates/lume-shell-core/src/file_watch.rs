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
use std::path::{Path, PathBuf};

use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use tokio::io::unix::AsyncFd;

fn dir_watch_flags() -> WatchFlags {
    WatchFlags::CLOSE_WRITE
        | WatchFlags::MOVED_TO
        | WatchFlags::CREATE
        | WatchFlags::DELETE
        | WatchFlags::DELETE_SELF
        | WatchFlags::MOVE_SELF
        | WatchFlags::ONLYDIR
}

fn ancestor_watch_flags() -> WatchFlags {
    WatchFlags::CREATE
        | WatchFlags::MOVED_TO
        | WatchFlags::DELETE_SELF
        | WatchFlags::MOVE_SELF
        | WatchFlags::ONLYDIR
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EventAction {
    hit: bool,
    rearm: bool,
}

fn classify_event(events: ReadFlags, file_name: Option<&[u8]>, target_name: &[u8]) -> EventAction {
    let rearm = events.intersects(
        ReadFlags::IGNORED | ReadFlags::DELETE_SELF | ReadFlags::MOVE_SELF | ReadFlags::UNMOUNT,
    );
    let overflow = events.contains(ReadFlags::QUEUE_OVERFLOW);
    // No name of its own: any file there.
    let matched = target_name.is_empty() || file_name.is_some_and(|n| n == target_name);
    EventAction {
        hit: overflow || rearm || matched,
        rearm,
    }
}

/// Returns the deepest existing directory ancestor of `target` together with
/// the immediate child component below that ancestor leading toward `target`.
fn nearest_existing_ancestor(target: &Path) -> Option<(PathBuf, Option<std::ffi::OsString>)> {
    let mut cur = target;
    let mut child: Option<std::ffi::OsString> = None;
    while let Some(parent) = cur.parent() {
        let candidate = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        if candidate.is_dir() {
            return Some((
                candidate.to_path_buf(),
                cur.file_name().map(OsStr::to_owned).or(child),
            ));
        }
        child = cur.file_name().map(OsStr::to_owned);
        if parent == cur {
            break;
        }
        cur = parent;
    }
    None
}

/// Waits without any timer until `dir` exists again (or an intermediate child
/// along its path appears so the caller can step closer).
async fn wait_for_dir(dir: &Path) -> io::Result<()> {
    let Some((ancestor, next_child)) = nearest_existing_ancestor(dir) else {
        return Err(io::Error::new(io::ErrorKind::NotFound, "no existing ancestor directory"));
    };
    let raw = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
    match inotify::add_watch(&raw, &ancestor, ancestor_watch_flags()) {
        Ok(_) => {}
        Err(rustix::io::Errno::NOENT) => return Ok(()),
        Err(e) => return Err(e.into()),
    }
    // SAFETY: `AsyncFd` owns `raw` for its entire lifetime.
    let fd = unsafe { AsyncFd::register(raw) }?;
    let next_path = next_child.as_ref().map(|c| ancestor.join(c));
    // Re-check immediately after arming so we never miss a creation race.
    if dir.is_dir() || next_path.as_ref().is_some_and(|p| p.is_dir()) {
        return Ok(());
    }
    let mut buf = [MaybeUninit::<u8>::uninit(); 4096];
    loop {
        let mut ready = fd.readable().await?;
        let mut recheck = false;
        let mut reader = inotify::Reader::new(fd.get_ref(), &mut buf);
        loop {
            match reader.next() {
                Ok(event) => {
                    let ev = event.events();
                    if ev.intersects(
                        ReadFlags::QUEUE_OVERFLOW
                            | ReadFlags::IGNORED
                            | ReadFlags::DELETE_SELF
                            | ReadFlags::MOVE_SELF
                            | ReadFlags::UNMOUNT,
                    ) {
                        recheck = true;
                    } else if let Some(ref child) = next_child
                        && event.file_name().is_some_and(|n| n.to_bytes() == child.as_bytes())
                    {
                        recheck = true;
                    }
                }
                Err(rustix::io::Errno::AGAIN) => break,
                Err(e) => return Err(e.into()),
            }
        }
        ready.clear_ready();
        if recheck {
            return Ok(());
        }
    }
}

/// Watches `path`'s parent directory for `CLOSE_WRITE | MOVED_TO | CREATE | DELETE`
/// events matching `path`'s filename (so atomic `tmp` + `rename` writes are seen).
///
/// Immediately invokes `on_change` once after arming so writes made between the
/// caller's initial read and arming are never missed. Treats `IN_Q_OVERFLOW` as
/// a change, and re-arms (notifying again) without any timer if the watched
/// directory is removed, recreated, or swapped.
///
/// Stops cleanly when `on_change` returns `false` or when the future is dropped.
pub async fn watch_file(path: PathBuf, on_change: impl FnMut() -> bool) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let name = path.file_name().map(OsStr::to_owned).unwrap_or_default();
    watch_named(dir, &name, on_change).await
}

/// [`watch_file`] for every file right in `dir`.
pub async fn watch_dir(dir: PathBuf, on_change: impl FnMut() -> bool) -> io::Result<()> {
    watch_named(dir, OsStr::new(""), on_change).await
}

async fn watch_named(dir: PathBuf, name: &OsStr, mut on_change: impl FnMut() -> bool) -> io::Result<()> {
    std::fs::create_dir_all(&dir)?;

    let mut buf = [MaybeUninit::<u8>::uninit(); 4096];
    loop {
        let raw = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
        match inotify::add_watch(&raw, &dir, dir_watch_flags()) {
            Ok(_) => {}
            Err(rustix::io::Errno::NOENT) => {
                drop(raw);
                wait_for_dir(&dir).await?;
                continue;
            }
            Err(e) => return Err(e.into()),
        }
        // SAFETY: `AsyncFd` owns `raw` for its entire lifetime.
        let fd = unsafe { AsyncFd::register(raw) }?;
        // Notify once immediately after arming so no write before arming is lost.
        if !on_change() {
            return Ok(());
        }
        loop {
            let mut ready = fd.readable().await?;
            let mut hit = false;
            let mut rearm = false;
            let mut reader = inotify::Reader::new(fd.get_ref(), &mut buf);
            loop {
                match reader.next() {
                    Ok(event) => {
                        let act = classify_event(
                            event.events(),
                            event.file_name().map(|n| n.to_bytes()),
                            name.as_bytes(),
                        );
                        hit |= act.hit;
                        rearm |= act.rearm;
                    }
                    Err(rustix::io::Errno::AGAIN) => break,
                    Err(e) => return Err(e.into()),
                }
            }
            ready.clear_ready();
            if rearm {
                // If the directory is already back (e.g. atomic replacement), the
                // next outer iteration immediately re-arms on it and calls
                // `on_change()`. If it is gone for now, notify right away before
                // waiting on its ancestor.
                if !dir.is_dir() && !on_change() {
                    return Ok(());
                }
                break;
            }
            if hit && !on_change() {
                return Ok(());
            }
        }
    }
}

/// Convenience helper: runs [`watch_file`] until `tx` is closed. If arming or
/// watching fails (e.g. inotify limits), logs a warning and keeps the channel
/// open until the receiver drops so caller streams do not terminate.
pub async fn watch_to_channel<T>(
    tag: &'static str,
    path: PathBuf,
    tx: tokio::sync::mpsc::UnboundedSender<T>,
    mut make: impl FnMut() -> T,
) {
    let send_tx = tx.clone();
    let res = tokio::select! {
        _ = tx.closed() => return,
        r = watch_file(path.clone(), move || send_tx.send(make()).is_ok()) => r,
    };
    if let Err(e) = res {
        log::warn!("{tag}: watching {}: {e}", path.display());
        tx.closed().await;
    }
}

/// [`watch_to_channel`] for every file right in `dir`.
pub async fn watch_dir_to_channel<T>(
    tag: &'static str,
    dir: PathBuf,
    tx: tokio::sync::mpsc::UnboundedSender<T>,
    mut make: impl FnMut() -> T,
) {
    let send_tx = tx.clone();
    let res = tokio::select! {
        _ = tx.closed() => return,
        r = watch_dir(dir.clone(), move || send_tx.send(make()).is_ok()) => r,
    };
    if let Err(e) = res {
        log::warn!("{tag}: watching {}: {e}", dir.display());
        tx.closed().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    fn unique_dir(label: &str) -> PathBuf {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("lume-async-watch-{label}-{}-{n}", std::process::id()))
    }

    #[test]
    fn classify_event_handles_overflow_rearm_and_name_match() {
        let target = b"settings.json";
        assert_eq!(
            classify_event(ReadFlags::QUEUE_OVERFLOW, None, target),
            EventAction { hit: true, rearm: false }
        );
        for flag in [ReadFlags::IGNORED, ReadFlags::DELETE_SELF, ReadFlags::MOVE_SELF, ReadFlags::UNMOUNT] {
            assert_eq!(
                classify_event(flag, None, target),
                EventAction { hit: true, rearm: true },
                "flag {flag:?} must trigger rearm and hit"
            );
        }
        assert_eq!(
            classify_event(ReadFlags::MOVED_TO, Some(target), target),
            EventAction { hit: true, rearm: false }
        );
        assert_eq!(
            classify_event(ReadFlags::CLOSE_WRITE, Some(b"other.json"), target),
            EventAction { hit: false, rearm: false }
        );
    }

    #[tokio::test]
    async fn atomic_rename_triggers_and_unrelated_files_are_ignored() {
        let dir = unique_dir("rename");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("settings.json");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();

        let task = tokio::spawn(watch_to_channel("test", target.clone(), tx, || ()));
        // Initial notification immediately after arming.
        assert!(tokio::time::timeout(Duration::from_secs(1), rx.recv()).await.unwrap().is_some());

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

    #[tokio::test]
    async fn inotify_queue_overflow_triggers_change_even_for_unrelated_files() {
        let dir = unique_dir("overflow");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("settings.json");
        let noise_a = dir.join("noise-a");
        let noise_b = dir.join("noise-b");

        let max_q: usize = std::fs::read_to_string("/proc/sys/fs/inotify/max_queued_events")
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(16384);
        assert!(max_q <= 65536, "unexpectedly huge inotify max_queued_events={max_q}");

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<usize>();
        let mut calls = 0usize;
        let overflow_dir_a = noise_a.clone();
        let overflow_dir_b = noise_b.clone();

        let task = tokio::spawn(async move {
            let send_tx = tx.clone();
            tokio::select! {
                _ = tx.closed() => {}
                _ = watch_file(target, move || {
                    calls += 1;
                    if calls == 1 {
                        // Watcher is armed right now, before its first read().
                        // Alternate two unrelated files past `max_queued_events`
                        // so the kernel cannot coalesce them and enqueues IN_Q_OVERFLOW.
                        for i in 0..(max_q + 64) {
                            let p = if i % 2 == 0 { &overflow_dir_a } else { &overflow_dir_b };
                            let _ = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(p);
                        }
                    }
                    send_tx.send(calls).is_ok()
                }) => {}
            }
        });

        // 1st call: initial post-arm notification.
        assert_eq!(tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.unwrap(), Some(1));
        // 2nd call: must arrive from IN_Q_OVERFLOW even though settings.json was never touched.
        assert_eq!(tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.unwrap(), Some(2));

        drop(rx);
        assert!(tokio::time::timeout(Duration::from_secs(2), task).await.is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn directory_removed_and_recreated_rearms_and_notifies() {
        let root = unique_dir("recreate");
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("lumeos");
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("settings.json");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();

        let task = tokio::spawn(watch_to_channel("test-recreate", target.clone(), tx, || ()));
        // Drain initial post-arm notification.
        assert!(tokio::time::timeout(Duration::from_secs(1), rx.recv()).await.unwrap().is_some());

        // Remove the watched directory completely.
        std::fs::remove_dir_all(&dir).unwrap();
        // Removal itself notifies promptly.
        assert!(tokio::time::timeout(Duration::from_secs(1), rx.recv()).await.unwrap().is_some());

        // Recreate the directory later and write the target file.
        tokio::time::sleep(Duration::from_millis(40)).await;
        std::fs::create_dir_all(&dir).unwrap();
        // Re-arming on the recreated directory notifies.
        assert!(tokio::time::timeout(Duration::from_secs(1), rx.recv()).await.unwrap().is_some());
        while rx.try_recv().is_ok() {}

        // Subsequent writes in the recreated directory continue to trigger.
        std::fs::write(&target, "{\"recreated\":true}").unwrap();
        assert!(tokio::time::timeout(Duration::from_secs(1), rx.recv()).await.unwrap().is_some());

        drop(rx);
        assert!(tokio::time::timeout(Duration::from_secs(1), task).await.is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn directory_replaced_by_rename_rearms_and_notifies() {
        let root = unique_dir("swapdir");
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("lumeos");
        let old = root.join("lumeos.old");
        let fresh = root.join("lumeos.new");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&fresh).unwrap();
        let target = dir.join("settings.json");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();

        let task = tokio::spawn(watch_to_channel("test-swap", target.clone(), tx, || ()));
        assert!(tokio::time::timeout(Duration::from_secs(1), rx.recv()).await.unwrap().is_some());

        // Swap the directory out and replace it with a new directory inode.
        std::fs::rename(&dir, &old).unwrap();
        std::fs::rename(&fresh, &dir).unwrap();
        assert!(tokio::time::timeout(Duration::from_secs(1), rx.recv()).await.unwrap().is_some());
        // Give the watcher a brief moment to settle onto the new directory if it notified twice.
        tokio::time::sleep(Duration::from_millis(30)).await;
        while rx.try_recv().is_ok() {}

        // Writes in the new directory must trigger; writes in the old directory must not.
        std::fs::write(old.join("settings.json"), "{\"stale\":true}").unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(80), rx.recv()).await.is_err());

        std::fs::write(&target, "{\"fresh\":true}").unwrap();
        assert!(tokio::time::timeout(Duration::from_secs(1), rx.recv()).await.unwrap().is_some());

        drop(rx);
        assert!(tokio::time::timeout(Duration::from_secs(1), task).await.is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn arm_error_does_not_close_channel() {
        let root = unique_dir("armerr");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // A regular file where a directory is expected forces `create_dir_all` / `add_watch` to fail.
        let blocker = root.join("not-a-dir");
        std::fs::write(&blocker, "x").unwrap();
        let impossible = blocker.join("settings.json");

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let task = tokio::spawn(watch_to_channel("test-armerr", impossible, tx, || ()));

        // The receiver must NOT observe channel closure (None) on arm failure.
        let waited = tokio::time::timeout(Duration::from_millis(120), rx.recv()).await;
        assert!(waited.is_err(), "channel must stay open after arm failure, got {waited:?}");

        // Dropping the receiver still terminates the watcher task immediately.
        drop(rx);
        assert!(tokio::time::timeout(Duration::from_secs(1), task).await.is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }
}
