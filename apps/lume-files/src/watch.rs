// SPDX-License-Identifier: GPL-3.0-only
//! Automatic folder refresh via `notify` (`inotify` on Linux, zero polling).
//!
//! Unlike `notify-debouncer-full` (which runs a periodic `thread::sleep` loop
//! even when nothing changes), debouncing here is strictly event-driven: when
//! idle, the inotify thread blocks in `epoll_wait` and the async task parks on
//! a `tokio::sync::Notify` with zero timers armed (0 wakeups/s at rest).

use std::any::TypeId;
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cosmic::iced::futures::{SinkExt, channel::mpsc as futures_mpsc};
use cosmic::iced::{Subscription, stream};
use notify::{RecommendedWatcher, Watcher as _};
use tokio::sync::Notify;

/// Coalescing window for directory change notifications.
const DIR_WATCH_DEBOUNCE: Duration = Duration::from_millis(250);

struct WatchSubscription;

/// Opaque handle carrying the freshly created watcher from the subscription
/// back to `App`, clone-safe so `Message` can derive `Clone`.
#[derive(Clone)]
pub struct Handle(Arc<Mutex<Option<RecommendedWatcher>>>);

impl fmt::Debug for Handle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WatchHandle").finish()
    }
}

#[derive(Clone, Debug)]
pub enum Event {
    Ready(Handle),
    Changed(Vec<PathBuf>),
    /// The OS watcher queue overflowed (`notify::Event::need_rescan`), so some
    /// individual paths may have been dropped and every watched folder should
    /// be rescanned.
    RescanAll,
}

pub struct Watcher {
    watcher: Option<RecommendedWatcher>,
    watched: BTreeSet<PathBuf>,
}

impl Watcher {
    pub fn new() -> Self {
        Self { watcher: None, watched: BTreeSet::new() }
    }

    /// Attaches the watcher and starts watching the initial set of directories
    /// (open tab folders and any expanded tree folders).
    pub fn attach<'a>(&mut self, handle: Handle, dirs: impl IntoIterator<Item = &'a Path>) {
        if let Ok(mut guard) = handle.0.lock()
            && let Some(watcher) = guard.take()
        {
            self.watcher = Some(watcher);
            self.watched.clear();
            self.sync(dirs);
        }
    }

    /// Reconciles the watched directories with the open tab folders and their
    /// currently expanded tree folders.
    pub fn sync<'a>(&mut self, dirs: impl IntoIterator<Item = &'a Path>) {
        let Some(watcher) = &mut self.watcher else {
            return;
        };
        let next: BTreeSet<PathBuf> = dirs.into_iter().map(Path::to_path_buf).collect();
        for old in self.watched.difference(&next) {
            if let Err(err) = watcher.unwatch(old) {
                log::debug!("failed to unwatch {}: {err}", old.display());
            }
        }
        for path in next.difference(&self.watched) {
            if let Err(err) = watcher.watch(path, notify::RecursiveMode::NonRecursive) {
                log::debug!("failed to watch {}: {err}", path.display());
            }
        }
        self.watched = next;
    }
}

fn is_relevant_dir_event(kind: &notify::EventKind) -> bool {
    match kind {
        notify::EventKind::Access(_) => false,
        notify::EventKind::Modify(notify::event::ModifyKind::Metadata(m))
            if *m != notify::event::MetadataKind::Any
                && *m != notify::event::MetadataKind::WriteTime =>
        {
            false
        }
        _ => true,
    }
}

#[derive(Default)]
struct DirPending {
    paths: BTreeSet<PathBuf>,
    rescan_all: bool,
}

impl DirPending {
    fn is_empty(&self) -> bool {
        !self.rescan_all && self.paths.is_empty()
    }

    /// Records a raw `notify::Event` and returns `true` if pending work
    /// transitioned from empty to non-empty (so the debounce task must wake).
    fn record(&mut self, ev: notify::Event) -> bool {
        let was_empty = self.is_empty();
        if ev.need_rescan() {
            self.rescan_all = true;
            self.paths.clear();
        } else if !self.rescan_all && is_relevant_dir_event(&ev.kind) && !ev.paths.is_empty() {
            self.paths.extend(ev.paths);
        }
        was_empty && !self.is_empty()
    }

    fn take(&mut self) -> Option<Event> {
        if self.rescan_all {
            self.rescan_all = false;
            self.paths.clear();
            Some(Event::RescanAll)
        } else if !self.paths.is_empty() {
            let paths = std::mem::take(&mut self.paths).into_iter().collect();
            Some(Event::Changed(paths))
        } else {
            None
        }
    }
}

async fn pump_dir_pending(
    pending: Arc<Mutex<DirPending>>,
    wake: Arc<Notify>,
    delay: Duration,
    mut out: futures_mpsc::Sender<Event>,
) {
    loop {
        wake.notified().await;
        let has_work = !pending.lock().unwrap_or_else(|e| e.into_inner()).is_empty();
        if !has_work {
            continue;
        }
        tokio::time::sleep(delay).await;
        let event = {
            let mut guard = pending.lock().unwrap_or_else(|e| e.into_inner());
            guard.take()
        };
        if let Some(event) = event
            && out.send(event).await.is_err()
        {
            break;
        }
    }
}

async fn run_dir_watcher(delay: Duration, mut out: futures_mpsc::Sender<Event>) {
    let pending = Arc::new(Mutex::new(DirPending::default()));
    let wake = Arc::new(Notify::new());
    let cb_pending = Arc::clone(&pending);
    let cb_wake = Arc::clone(&wake);
    let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| match res {
        Ok(ev) => {
            let mut guard = cb_pending.lock().unwrap_or_else(|e| e.into_inner());
            if guard.record(ev) {
                cb_wake.notify_one();
            }
        }
        Err(err) => {
            log::warn!("directory watch error: {err:?}");
        }
    });
    match watcher {
        Ok(watcher) => {
            let handle = Handle(Arc::new(Mutex::new(Some(watcher))));
            if let Err(err) = out.send(Event::Ready(handle)).await {
                log::warn!("failed to deliver directory watcher: {err:?}");
                return;
            }
        }
        Err(err) => {
            log::warn!("failed to create directory watcher: {err:?}");
            std::future::pending::<()>().await;
            return;
        }
    }

    pump_dir_pending(pending, wake, delay, out).await;
}

fn flag_event_matches(ev: &notify::Event, matches: &impl Fn(&notify::Event) -> bool) -> bool {
    ev.need_rescan() || matches(ev)
}

/// Watches `dir` non-recursively via inotify and emits `make_msg()` after a
/// `delay` coalescing window whenever `matches` accepts an event (or inotify
/// signals a queue overflow via `need_rescan()`). Parks with zero timers and
/// zero wakeups while idle.
pub(crate) async fn run_flag_watcher<F, M>(
    dir: PathBuf,
    delay: Duration,
    label: &'static str,
    matches: F,
    mut out: futures_mpsc::Sender<M>,
    make_msg: impl Fn() -> M,
) where
    F: Fn(&notify::Event) -> bool + Send + 'static,
{
    let dirty = Arc::new(AtomicBool::new(false));
    let wake = Arc::new(Notify::new());
    let cb_dirty = Arc::clone(&dirty);
    let cb_wake = Arc::clone(&wake);
    let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| match res {
        Ok(ev) => {
            if flag_event_matches(&ev, &matches) && !cb_dirty.swap(true, Ordering::AcqRel) {
                cb_wake.notify_one();
            }
        }
        Err(err) => {
            log::warn!("{label} watch error: {err:?}");
        }
    });
    let _guard = match watcher {
        Ok(mut w) => {
            if let Err(err) = w.watch(&dir, notify::RecursiveMode::NonRecursive) {
                log::debug!("failed to watch {label} dir {}: {err}", dir.display());
            }
            Some(w)
        }
        Err(err) => {
            log::warn!("failed to create {label} watcher: {err:?}");
            None
        }
    };
    if _guard.is_none() {
        std::future::pending::<()>().await;
        return;
    }

    loop {
        wake.notified().await;
        if !dirty.load(Ordering::Acquire) {
            continue;
        }
        tokio::time::sleep(delay).await;
        if dirty.swap(false, Ordering::AcqRel) && out.send(make_msg()).await.is_err() {
            break;
        }
    }
    drop(_guard);
}

/// Subscription that watches open tab directories; inactive when no tabs exist.
pub fn subscription(has_tabs: bool) -> Subscription<Event> {
    if !has_tabs {
        return Subscription::none();
    }
    Subscription::run_with(TypeId::of::<WatchSubscription>(), |_| {
        stream::channel(32, |out: futures_mpsc::Sender<Event>| async move {
            run_dir_watcher(DIR_WATCH_DEBOUNCE, out).await;
        })
    })
}

/// True if any notified path is `dir` itself or a direct child of `dir`.
pub fn affects_dir(changed: &[PathBuf], dir: &Path) -> bool {
    changed.iter().any(|p| {
        crate::ops::same_dir(p, dir)
            || p.parent()
                .is_some_and(|parent| crate::ops::same_dir(parent, dir))
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use cosmic::iced::futures::StreamExt;

    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("lume-files-watch-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Reads `(tid -> (comm, voluntary_ctxt_switches))` for all threads of this process.
    fn thread_wakeups() -> HashMap<String, (String, u64)> {
        let mut out = HashMap::new();
        let Ok(entries) = std::fs::read_dir("/proc/self/task") else {
            return out;
        };
        for entry in entries.flatten() {
            let tid = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let comm = std::fs::read_to_string(path.join("comm"))
                .unwrap_or_default()
                .trim()
                .to_string();
            let vol = std::fs::read_to_string(path.join("status"))
                .ok()
                .and_then(|s| {
                    s.lines()
                        .find(|l| l.starts_with("voluntary_ctxt_switches:"))
                        .and_then(|l| l.split_whitespace().nth(1))
                        .and_then(|v| v.parse::<u64>().ok())
                })
                .unwrap_or(0);
            out.insert(tid, (comm, vol));
        }
        out
    }

    #[test]
    fn dir_watcher_coalesces_burst_and_ignores_access() {
        let dir = temp_dir("burst");
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let (tx, mut rx) = futures_mpsc::channel(16);
            let task = tokio::spawn(run_dir_watcher(Duration::from_millis(120), tx));

            let handle = match tokio::time::timeout(Duration::from_secs(2), rx.next()).await {
                Ok(Some(Event::Ready(h))) => h,
                other => panic!("expected Ready handle, got {other:?}"),
            };
            let mut watcher = Watcher::new();
            watcher.attach(handle, [dir.as_path()]);

            // Burst of 5 creates should coalesce into a single Changed batch.
            for i in 0..5 {
                std::fs::write(dir.join(format!("file-{i}.txt")), b"hi").unwrap();
            }
            let paths = match tokio::time::timeout(Duration::from_secs(2), rx.next()).await {
                Ok(Some(Event::Changed(p))) => p,
                other => panic!("expected Changed event, got {other:?}"),
            };
            for i in 0..5 {
                let want = dir.join(format!("file-{i}.txt"));
                assert!(paths.contains(&want), "missing {want:?} in coalesced batch {paths:?}");
            }

            // Pure read access must not emit a notification.
            let _ = std::fs::read(dir.join("file-0.txt")).unwrap();
            let spurious = tokio::time::timeout(Duration::from_millis(300), rx.next()).await;
            assert!(spurious.is_err(), "read access produced spurious change: {spurious:?}");

            drop(watcher);
            task.abort();
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn flag_watcher_filters_by_name_and_coalesces() {
        let dir = temp_dir("flag");
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let (tx, mut rx) = futures_mpsc::channel(16);
            let watch_dir = dir.clone();
            let task = tokio::spawn(run_flag_watcher(
                watch_dir,
                Duration::from_millis(120),
                "test-flag",
                |ev| {
                    !matches!(ev.kind, notify::EventKind::Access(_))
                        && ev.paths.iter().any(|p| p.file_name().and_then(|n| n.to_str()) == Some("bookmarks"))
                },
                tx,
                || (),
            ));

            // Allow inotify watch setup before writing.
            tokio::time::sleep(Duration::from_millis(40)).await;

            // Unrelated file must be ignored.
            std::fs::write(dir.join("other"), b"x").unwrap();
            assert!(
                tokio::time::timeout(Duration::from_millis(250), rx.next()).await.is_err(),
                "unrelated file triggered flag watcher"
            );

            // Rapid writes to the watched file coalesce into one event.
            for i in 0..3 {
                std::fs::write(dir.join("bookmarks"), format!("entry {i}")).unwrap();
            }
            assert!(
                matches!(tokio::time::timeout(Duration::from_secs(2), rx.next()).await, Ok(Some(()))),
                "matching file write did not notify"
            );
            assert!(
                tokio::time::timeout(Duration::from_millis(250), rx.next()).await.is_err(),
                "burst emitted multiple notifications"
            );

            task.abort();
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// In a process of its own: the threads of every test are in this one,
    /// and those of the other watchers' do wake up.
    #[test]
    fn watchers_have_zero_wakeups_when_idle() {
        const ALONE: &str = "LUME_TEST_WATCHERS_ALONE";
        if std::env::var_os(ALONE).is_none() {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "watch::tests::watchers_have_zero_wakeups_when_idle", "--nocapture"])
                .env(ALONE, "1")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && said.contains("1 passed"), "{said}{}", String::from_utf8_lossy(&out.stderr));
            return;
        }
        let dir1 = temp_dir("idle-dir");
        let dir2 = temp_dir("idle-bm");
        let dir3 = temp_dir("idle-star");
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let (tx1, mut rx1) = futures_mpsc::channel(16);
            let (tx2, _rx2) = futures_mpsc::channel(16);
            let (tx3, _rx3) = futures_mpsc::channel(16);

            let t1 = tokio::spawn(run_dir_watcher(Duration::from_millis(250), tx1));
            let t2 = tokio::spawn(run_flag_watcher(
                dir2.clone(),
                Duration::from_millis(200),
                "bookmarks",
                |ev| !matches!(ev.kind, notify::EventKind::Access(_)),
                tx2,
                || (),
            ));
            let t3 = tokio::spawn(run_flag_watcher(
                dir3.clone(),
                Duration::from_millis(250),
                "starred",
                |ev| !matches!(ev.kind, notify::EventKind::Access(_)),
                tx3,
                || (),
            ));

            let handle = match tokio::time::timeout(Duration::from_secs(2), rx1.next()).await {
                Ok(Some(Event::Ready(h))) => h,
                other => panic!("expected Ready handle, got {other:?}"),
            };
            let mut watcher = Watcher::new();
            watcher.attach(handle, [dir1.as_path()]);

            // Once their folders are added all three inotify threads stay in
            // epoll_wait: a whole second with not one of them awake, which a
            // thread that polls never has. (With the processors taken, the
            // last of the start may come some seconds late.)
            let notify = || -> HashMap<String, (String, u64)> {
                let all = thread_wakeups();
                assert!(!all.values().any(|(comm, _)| comm.contains("debouncer")), "polling debouncer thread: {all:?}");
                all.into_iter().filter(|(_, (comm, _))| comm.contains("notify")).collect()
            };
            let mut woke = Vec::new();
            loop {
                let before = notify();
                tokio::time::sleep(Duration::from_millis(1100)).await;
                let after = notify();
                if after.len() == 3 && after == before {
                    break;
                }
                woke.push((before, after));
                assert!(woke.len() < 8, "never 1.1 s idle: {woke:?}");
            }

            drop(watcher);
            t1.abort();
            t2.abort();
            t3.abort();
        });
        let _ = std::fs::remove_dir_all(&dir1);
        let _ = std::fs::remove_dir_all(&dir2);
        let _ = std::fs::remove_dir_all(&dir3);
    }

    #[test]
    fn inotify_overflow_need_rescan_without_paths_triggers_rescan_all() {
        // Linux IN_Q_OVERFLOW produces an Event with Flag::Rescan and empty paths.
        let overflow = notify::Event::new(notify::EventKind::Other).set_flag(notify::event::Flag::Rescan);
        assert!(overflow.need_rescan());
        assert!(overflow.paths.is_empty());

        // Standalone overflow must wake and yield Event::RescanAll.
        let mut pending = DirPending::default();
        assert!(pending.record(overflow.clone()));
        assert!(matches!(pending.take(), Some(Event::RescanAll)));
        assert!(pending.is_empty());

        // Normal path events before and after overflow coalesce into one RescanAll.
        let create = notify::Event::new(notify::EventKind::Create(notify::event::CreateKind::File))
            .add_path(PathBuf::from("/tmp/a.txt"));
        assert!(pending.record(create.clone()));
        assert!(!pending.record(overflow.clone()), "already non-empty; no duplicate wake");
        assert!(!pending.record(create), "RescanAll supersedes later individual paths");
        assert!(matches!(pending.take(), Some(Event::RescanAll)));

        // Async debounce loop delivers Event::RescanAll and returns to idle.
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let shared = Arc::new(Mutex::new(DirPending::default()));
            let wake = Arc::new(Notify::new());
            let (tx, mut rx) = futures_mpsc::channel(4);
            let task = tokio::spawn(pump_dir_pending(
                Arc::clone(&shared),
                Arc::clone(&wake),
                Duration::from_millis(30),
                tx,
            ));
            tokio::task::yield_now().await;
            if shared.lock().unwrap().record(overflow.clone()) {
                wake.notify_one();
            }
            let got = tokio::time::timeout(Duration::from_secs(2), rx.next()).await;
            assert!(matches!(got, Ok(Some(Event::RescanAll))), "expected RescanAll, got {got:?}");
            let idle = tokio::time::timeout(Duration::from_millis(120), rx.next()).await;
            assert!(idle.is_err(), "spurious event after RescanAll: {idle:?}");
            task.abort();
        });

        // Flag watchers (bookmarks/starred) must also treat overflow as a change even with empty paths.
        assert!(flag_event_matches(&overflow, &|ev| !ev.paths.is_empty()));
    }
}
