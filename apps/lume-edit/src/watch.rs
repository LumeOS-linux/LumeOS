// SPDX-License-Identifier: GPL-3.0-only
//! External file-change watching via `notify` (inotify on Linux, zero polling).
//!
//! We watch each open file's parent directory non-recursively rather than the
//! file inode itself: atomic saves (write temp + rename, as vim/sed/git do)
//! replace the inode and would orphan a direct file watch. A shared set of open
//! paths filters out unrelated files on the notify thread before waking the UI.

use std::any::TypeId;
use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cosmic::iced::futures::{SinkExt, channel::mpsc as futures_mpsc, executor};
use cosmic::iced::{Subscription, stream};
use notify::{RecursiveMode, Watcher as _};

use crate::doc::{DiskStamp, Doc};

struct WatchSubscription;

struct ReadyPayload {
    watcher: notify::RecommendedWatcher,
    files: Arc<Mutex<HashSet<PathBuf>>>,
}

/// Clone-safe wrapper carrying the freshly created watcher and shared file
/// filter from the subscription back to `App`.
#[derive(Clone)]
pub struct WatcherHandle(Arc<Mutex<Option<ReadyPayload>>>);

impl fmt::Debug for WatcherHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WatcherHandle").finish()
    }
}

#[derive(Clone, Debug)]
pub enum Msg {
    Ready(WatcherHandle),
    Changed(Vec<PathBuf>),
    /// Time to look at a file that changed again.
    Settle(Wait),
    Reload,
    /// The text here is kept; saving it asks nothing more.
    Ignore,
    /// Not saved after all; the notice of the change stays.
    Later,
    /// Saved over what is on disk.
    SaveOver,
}

pub struct Watcher {
    watcher: Option<notify::RecommendedWatcher>,
    files: Option<Arc<Mutex<HashSet<PathBuf>>>>,
    watched_dirs: HashSet<PathBuf>,
}

impl Watcher {
    pub fn new() -> Self {
        Self { watcher: None, files: None, watched_dirs: HashSet::new() }
    }

    pub fn attach(&mut self, handle: WatcherHandle) {
        if let Ok(mut guard) = handle.0.lock()
            && let Some(payload) = guard.take()
        {
            self.watcher = Some(payload.watcher);
            self.files = Some(payload.files);
            self.watched_dirs.clear();
        }
    }

    /// Reconciles the watched directories and filename filter with the open tabs.
    pub fn sync(&mut self, docs: &[Doc]) {
        let Some(watcher) = &mut self.watcher else {
            return;
        };
        let open_files: HashSet<PathBuf> = docs.iter().filter_map(|d| d.path().map(Path::to_path_buf)).collect();
        let next_dirs: HashSet<PathBuf> =
            open_files.iter().filter_map(|p| p.parent().map(Path::to_path_buf)).collect();

        if let Some(files) = &self.files {
            *files.lock().unwrap() = open_files;
        }
        for old in self.watched_dirs.difference(&next_dirs) {
            if let Err(err) = watcher.unwatch(old) {
                log::debug!("failed to unwatch {}: {err}", old.display());
            }
        }
        for dir in next_dirs.difference(&self.watched_dirs) {
            if let Err(err) = watcher.watch(dir, RecursiveMode::NonRecursive) {
                log::debug!("failed to watch {}: {err}", dir.display());
            }
        }
        self.watched_dirs = next_dirs;
    }
}

/// Long-lived inotify subscription; suspends indefinitely with zero wakeups when idle.
pub fn subscription() -> Subscription<Msg> {
    Subscription::run_with(TypeId::of::<WatchSubscription>(), |_| {
        stream::channel(64, |mut out: futures_mpsc::Sender<Msg>| async move {
            let files: Arc<Mutex<HashSet<PathBuf>>> = Arc::new(Mutex::new(HashSet::new()));
            let files_cb = Arc::clone(&files);
            let mut cb_out = out.clone();

            let watcher_res = notify::recommended_watcher(move |event_res: Result<notify::Event, notify::Error>| {
                let event = match event_res {
                    Ok(ev) => ev,
                    Err(err) => {
                        log::warn!("file watch error: {err:?}");
                        return;
                    }
                };
                if !is_content_change(&event.kind) {
                    return;
                }
                let matched: Vec<PathBuf> = {
                    let guard = files_cb.lock().unwrap();
                    if guard.is_empty() {
                        return;
                    }
                    event.paths.into_iter().filter(|p| guard.contains(p)).collect()
                };
                if !matched.is_empty()
                    && let Err(err) = executor::block_on(cb_out.send(Msg::Changed(matched)))
                {
                    log::debug!("failed to deliver notify event: {err:?}");
                }
            });

            match watcher_res {
                Ok(watcher) => {
                    let handle = WatcherHandle(Arc::new(Mutex::new(Some(ReadyPayload { watcher, files }))));
                    if let Err(err) = out.send(Msg::Ready(handle)).await {
                        log::warn!("failed to deliver file watcher: {err:?}");
                    }
                }
                Err(err) => {
                    log::warn!("failed to create file watcher: {err:?}");
                }
            }

            std::future::pending::<()>().await;
        })
    })
}

fn is_content_change(kind: &notify::EventKind) -> bool {
    use notify::event::{AccessKind, AccessMode, ModifyKind, RenameMode};
    match kind {
        notify::EventKind::Create(_) => true,
        notify::EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Any | ModifyKind::Other) => true,
        notify::EventKind::Modify(ModifyKind::Name(
            RenameMode::To | RenameMode::Both | RenameMode::Any | RenameMode::Other,
        )) => true,
        // Catches the final close after in-place writes finish.
        notify::EventKind::Access(AccessKind::Close(AccessMode::Write)) => true,
        _ => false,
    }
}

/// How long a file may go on changing before its tab says so.
const LONGEST: Duration = Duration::from_secs(2);

/// A file that changed, and as it was then: read again when it is still so
/// after [`Wait::delay`].
#[derive(Clone, Debug)]
pub struct Wait {
    path: PathBuf,
    seen: DiskStamp,
    since: Instant,
}

impl Wait {
    /// Most programs empty a file and then write it: an empty one is given
    /// longer to turn out to be so.
    pub fn delay(&self) -> Duration {
        Duration::from_millis(if self.seen.is_empty() { 1000 } else { 150 })
    }
}

/// Applies disk-change notifications to matching open documents. Tabs with
/// something typed show the notice; the others are read again once the file
/// stops changing: what to wait for is returned, one for each at a time.
pub fn handle_changed(docs: &mut [Doc], paths: &[PathBuf], now: Instant) -> Vec<Wait> {
    docs.iter_mut()
        // What is being saved changes by our own hand.
        .filter(|doc| doc.saving.is_none() && doc.path().is_some_and(|path| paths.iter().any(|p| p == path)))
        .filter_map(|doc| {
            let Some((seen, since)) = doc.settling else { return look(doc, now) };
            // Waited for already; but no longer than that once it has something.
            let waited = !seen.is_empty() || doc.path().and_then(DiskStamp::read) == Some(seen);
            if waited { None } else { look(doc, since) }
        })
        .collect()
}

/// The wait is over. The text is given up only for a file that stopped
/// changing and was read whole; it waits again otherwise, up to [`LONGEST`]:
/// the notice shows then, and the next change is waited for anew.
pub fn settle(docs: &mut [Doc], wait: &Wait, now: Instant) -> Option<Wait> {
    let mut docs = docs.iter_mut();
    let doc = docs.find(|doc| {
        doc.settling == Some((wait.seen, wait.since)) && doc.path() == Some(wait.path.as_path())
    })?;
    let mut again = look(doc, wait.since)?;
    if again.seen == wait.seen {
        if let Some(done) = doc.reload_whole(wait.seen) {
            if let Err(e) = done {
                // The text stays, and the notice with it.
                log::info!("{} changed and is not read: {e}", wait.path.display());
            }
            doc.refresh();
            return None;
        }
        // Changed as it was read.
        again = look(doc, wait.since)?;
    }
    if now.duration_since(wait.since) < LONGEST {
        return Some(again);
    }
    doc.settling = None;
    doc.disk_stamp = Some(again.seen);
    doc.disk_changed = true;
    None
}

/// Whether the file of `doc` is another than the one opened, saved or told of
/// (our own saves, and events told twice, are not).
fn look(doc: &mut Doc, since: Instant) -> Option<Wait> {
    doc.settling = None;
    let path = doc.path()?;
    let seen = DiskStamp::read(path)?;
    if doc.disk_stamp == Some(seen) {
        return None;
    }
    let wait = Wait { path: path.to_path_buf(), seen, since };
    if doc.dirty {
        doc.disk_stamp = Some(seen);
        doc.disk_changed = true;
        return None;
    }
    doc.settling = Some((seen, since));
    Some(wait)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic_edit::Config;
    use cosmic_text::Edit;

    #[test]
    fn a_file_written_again_never_takes_the_text_away_half_way() {
        cosmic_edit::init();
        let dir = std::env::temp_dir().join(format!("lume-edit-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (path, other) = (dir.join("a.txt"), dir.join("a.tmp"));
        let paths = std::slice::from_ref(&path);
        std::fs::write(&path, "first\n").unwrap();
        let mut doc = Doc::open(&Config::default(), path.clone()).unwrap();
        let mut text = doc.text();
        let start = Instant::now();
        for round in 0..48 {
            let docs = std::slice::from_mut(&mut doc);
            let (utf8, renamed) = (round % 2 == 0, round % 4 > 1);
            let new = [format!("round {round}").as_bytes(), if utf8 { b" ol\xc3\xa1\n" } else { b" ol\xe1\n" }].concat();
            let wait = if renamed {
                std::fs::write(&other, &new).unwrap();
                std::fs::rename(&other, &path).unwrap();
                handle_changed(docs, paths, start).pop().unwrap()
            } else {
                std::fs::write(&path, "").unwrap();
                let empty = handle_changed(docs, paths, start).pop().unwrap();
                assert!(empty.delay() > Duration::from_millis(500));
                // The start of it can be read, and is not all of it.
                std::fs::write(&path, &new[..5]).unwrap();
                let part = handle_changed(docs, paths, start).pop().unwrap();
                assert!(part.delay() < empty.delay());
                assert!(settle(docs, &empty, start).is_none(), "one wait at a time");
                assert_eq!(docs[0].text(), text);
                std::fs::write(&path, &new).unwrap();
                assert!(handle_changed(docs, paths, start).is_empty(), "one wait at a time");
                let whole = settle(docs, &part, start).unwrap();
                assert_eq!(docs[0].text(), text);
                whole
            };
            assert_eq!(docs[0].text(), text);
            assert!(settle(docs, &wait, start).is_none());
            if utf8 {
                text = String::from_utf8(new.clone()).unwrap();
            }
            assert_eq!(docs[0].text(), text, "round {round}");
            assert_eq!((docs[0].disk_changed, docs[0].dirty), (!utf8, false));
            // Saved over only when told to.
            assert_eq!(docs[0].asks_to_save(), !utf8);
            assert_eq!(std::fs::read(&path).unwrap(), new);
            assert!(handle_changed(docs, paths, start).is_empty());
        }

        // Typed in while it waits: the notice, and the text stays.
        let docs = std::slice::from_mut(&mut doc);
        std::fs::write(&path, "").unwrap();
        let wait = handle_changed(docs, paths, start).pop().unwrap();
        docs[0].tab.editor.lock().unwrap().insert_string("x", None);
        docs[0].tab.editor.lock().unwrap().set_changed(true);
        docs[0].refresh();
        assert!(settle(docs, &wait, start).is_none());
        assert_eq!((docs[0].text(), docs[0].disk_changed), (format!("x{text}"), true));
        docs[0].reload().unwrap();
        docs[0].refresh();

        // Left empty, it is shown so, after the wait; taken away, nothing is.
        std::fs::write(&path, "again\n").unwrap();
        let wait = handle_changed(docs, paths, start).pop().unwrap();
        assert!(settle(docs, &wait, start).is_none());
        std::fs::write(&path, "").unwrap();
        let wait = handle_changed(docs, paths, start).pop().unwrap();
        assert_eq!(docs[0].text(), "again\n");
        assert!(settle(docs, &wait, start).is_none());
        assert_eq!((docs[0].text().as_str(), docs[0].disk_changed), ("", false));
        std::fs::write(&path, "last\n").unwrap();
        let wait = handle_changed(docs, paths, start).pop().unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(settle(docs, &wait, start).is_none() && docs[0].settling.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_wait_does_not_outlive_what_the_tab_was_told_meanwhile() {
        cosmic_edit::init();
        let dir = std::env::temp_dir().join(format!("lume-edit-told-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
        let now = Instant::now();
        type Told = fn(&mut Doc, &Path);
        let told: [Told; 5] = [
            |doc, b| doc.save_as(b.to_path_buf()).unwrap(),
            |doc, _| doc.save().unwrap(),
            |doc, _| doc.reload().unwrap(),
            |doc, _| doc.ignore_disk(),
            |doc, _| assert!(doc.asks_to_save()),
        ];
        for (i, tell) in told.into_iter().enumerate() {
            for typed in [false, true] {
                std::fs::write(&a, "one\n").unwrap();
                let mut doc = Doc::open(&Config::default(), a.clone()).unwrap();
                std::fs::write(&a, "other\n").unwrap();
                let docs = std::slice::from_mut(&mut doc);
                let wait = handle_changed(docs, std::slice::from_ref(&a), now).pop().unwrap();
                tell(&mut docs[0], &b);
                assert_eq!(docs[0].settling, None, "{i}");
                let text = docs[0].text();
                assert!(settle(docs, &wait, now).is_none());
                assert_eq!(docs[0].text(), text, "{i}");

                // The next change is not missed, in the file it has now.
                let path = docs[0].path().unwrap().to_path_buf();
                assert_eq!(path == b, i == 0);
                if typed {
                    docs[0].tab.editor.lock().unwrap().set_changed(true);
                    docs[0].refresh();
                }
                docs[0].disk_changed = false;
                std::fs::write(&path, "the next one\n").unwrap();
                let next = handle_changed(docs, std::slice::from_ref(&path), now).pop();
                assert_eq!((next.is_none(), docs[0].disk_changed), (typed, typed), "{i}");
                if let Some(next) = next {
                    assert!(settle(docs, &next, now).is_none());
                    assert_eq!(docs[0].text(), "the next one\n");
                }
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_that_does_not_stop_changing_is_told_of() {
        cosmic_edit::init();
        let path = std::env::temp_dir().join(format!("lume-edit-log-{}.txt", std::process::id()));
        let paths = std::slice::from_ref(&path);
        std::fs::write(&path, "0\n").unwrap();
        let mut doc = Doc::open(&Config::default(), path.clone()).unwrap();
        let docs = std::slice::from_mut(&mut doc);
        let (start, mut log) = (Instant::now(), "0\n".to_string());
        let mut more = |at: u64| {
            log.push_str(&format!("{at}\n"));
            std::fs::write(&path, &log).unwrap();
            start + Duration::from_millis(at)
        };
        for round in 0..2 {
            let from = round * 10_000;
            let mut wait = handle_changed(docs, paths, more(from)).pop();
            let mut at = from;
            while let Some(again) = wait {
                at += 150;
                assert_eq!(docs[0].disk_changed, round > 0);
                wait = settle(docs, &again, more(at));
            }
            assert_eq!(at - from, 2100, "round {round}");
            assert!(docs[0].disk_changed && docs[0].settling.is_none());
            assert_eq!(docs[0].text(), "0\n");
        }
        // It stops: what it has is shown, and the notice goes.
        let end = more(30_000);
        let wait = handle_changed(docs, paths, end).pop().unwrap();
        assert!(settle(docs, &wait, end + wait.delay()).is_none());
        assert_eq!((docs[0].text(), docs[0].disk_changed), (std::fs::read_to_string(&path).unwrap(), false));
        std::fs::remove_file(&path).unwrap();
    }
}
