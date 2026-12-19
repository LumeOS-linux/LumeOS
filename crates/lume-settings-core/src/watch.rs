//! Waiting for a file to change, without polling: inotify on its directory
//! (an atomic write replaces the file, so a watch on the file itself would
//! die with the first rename).

use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;

use inotify::{Inotify, WatchMask};

/// When a quiet [`watch_file_while`] asks whether anybody still listens (the
/// file is not read for that: inotify still wakes it on a change): soon after
/// a change, then half as often each time. All a late answer costs is a
/// sleeping thread kept a little longer.
const LIVE_CHECK_MS: libc::c_int = 1000;
const LIVE_CHECK_MAX_MS: libc::c_int = 60_000;

/// Blocks the calling thread and runs `changed` every time `path` is
/// written or replaced. Returns only on an inotify error.
pub fn watch_file(path: &Path, changed: impl FnMut()) -> io::Result<()> {
    watch(path, None, changed)
}

/// [`watch_file`] while `live` holds: asked at least every minute, so a
/// watch whose listener went (a subscription dropped) ends, and its thread
/// and inotify go with it. Returns Ok when `live` fails.
pub fn watch_file_while(path: &Path, live: impl Fn() -> bool, changed: impl FnMut()) -> io::Result<()> {
    watch(path, Some(&live), changed)
}

fn watch(path: &Path, live: Option<&dyn Fn() -> bool>, mut changed: impl FnMut()) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    std::fs::create_dir_all(dir)?;
    let mut inotify = Inotify::init()?;
    inotify.watches().add(dir, WatchMask::CLOSE_WRITE | WatchMask::MOVED_TO | WatchMask::CREATE | WatchMask::DELETE)?;
    let mut buffer = [0u8; 4096];
    let mut timeout = if live.is_some() { LIVE_CHECK_MS } else { -1 };
    loop {
        let mut pfd = libc::pollfd { fd: inotify.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one pollfd, on a descriptor this function owns.
        let ready = unsafe { libc::poll(&mut pfd, 1, timeout) };
        if ready < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        if live.is_some_and(|live| !live()) {
            return Ok(());
        }
        if ready == 0 {
            timeout = (timeout * 2).min(LIVE_CHECK_MAX_MS);
            continue;
        }
        if live.is_some() {
            timeout = LIVE_CHECK_MS;
        }
        // Inotify::init opens it non-blocking: a read with nothing is WouldBlock.
        let events = match inotify.read_events(&mut buffer) {
            Ok(events) => events,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        };
        if events.into_iter().any(|e| e.name.is_some_and(|n| n == name.as_os_str())) {
            changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    #[test]
    fn reports_changes_and_ends_when_nobody_listens() {
        let dir = std::env::temp_dir().join(format!("lume-watch-{}", std::process::id()));
        let path = dir.join("state.json");
        let hits = Arc::new(AtomicUsize::new(0));
        let live = Arc::new(AtomicBool::new(true));
        let (h, l, p) = (hits.clone(), live.clone(), path.clone());
        let thread = std::thread::spawn(move || {
            watch_file_while(&p, || l.load(Ordering::SeqCst), || {
                h.fetch_add(1, Ordering::SeqCst);
            })
        });
        std::thread::sleep(Duration::from_millis(200));
        std::fs::write(&path, "{}").unwrap();
        let start = Instant::now();
        while hits.load(Ordering::SeqCst) == 0 && start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(hits.load(Ordering::SeqCst) > 0, "the write was seen");
        live.store(false, Ordering::SeqCst);
        let start = Instant::now();
        while !thread.is_finished() && start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(thread.is_finished(), "the watch ended within a check");
        assert!(thread.join().unwrap().is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
