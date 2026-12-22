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
use std::time::Duration;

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

/// A file that changed, and as it was then: read again when it is still so
/// after [`Wait::delay`].
#[derive(Clone, Debug)]
pub struct Wait {
    path: PathBuf,
    seen: DiskStamp,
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
pub fn handle_changed(docs: &mut [Doc], paths: &[PathBuf]) -> Vec<Wait> {
    docs.iter_mut()
        .filter(|doc| doc.path().is_some_and(|path| paths.iter().any(|p| p == path)))
        .filter_map(|doc| {
            // Waited for already; but no longer than that once it has something.
            let waited = doc.settling.filter(|seen| !seen.is_empty() || doc.path().and_then(DiskStamp::read) == Some(*seen));
            if waited.is_some() { None } else { look(doc) }
        })
        .collect()
}

/// The wait is over. The text is given up only for a file that stopped
/// changing and was read whole; it waits again otherwise.
pub fn settle(docs: &mut [Doc], wait: &Wait) -> Option<Wait> {
    let mut docs = docs.iter_mut();
    let doc = docs.find(|doc| doc.settling == Some(wait.seen) && doc.path() == Some(wait.path.as_path()))?;
    let again = look(doc)?;
    if again.seen == wait.seen {
        if let Some(done) = doc.reload_whole(wait.seen) {
            if let Err(e) = done {
                // The text stays, and the notice with it.
                log::info!("{} changed and is not read: {e}", wait.path.display());
            }
            doc.settling = None;
            doc.refresh();
            return None;
        }
        // Changed as it was read.
        return look(doc);
    }
    Some(again)
}

/// Whether the file of `doc` is another than the one opened, saved or told of
/// (our own saves, and events told twice, are not).
fn look(doc: &mut Doc) -> Option<Wait> {
    doc.settling = None;
    let path = doc.path()?;
    let seen = DiskStamp::read(path)?;
    if doc.disk_stamp == Some(seen) {
        return None;
    }
    let wait = Wait { path: path.to_path_buf(), seen };
    if doc.dirty {
        doc.disk_stamp = Some(seen);
        doc.disk_changed = true;
        return None;
    }
    doc.settling = Some(seen);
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
        for round in 0..48 {
            let docs = std::slice::from_mut(&mut doc);
            let (utf8, renamed) = (round % 2 == 0, round % 4 > 1);
            let new = [format!("round {round}").as_bytes(), if utf8 { b" ol\xc3\xa1\n" } else { b" ol\xe1\n" }].concat();
            let wait = if renamed {
                std::fs::write(&other, &new).unwrap();
                std::fs::rename(&other, &path).unwrap();
                handle_changed(docs, paths).pop().unwrap()
            } else {
                std::fs::write(&path, "").unwrap();
                let empty = handle_changed(docs, paths).pop().unwrap();
                assert!(empty.delay() > Duration::from_millis(500));
                // The start of it can be read, and is not all of it.
                std::fs::write(&path, &new[..5]).unwrap();
                let part = handle_changed(docs, paths).pop().unwrap();
                assert!(part.delay() < empty.delay());
                assert!(settle(docs, &empty).is_none(), "one wait at a time");
                assert_eq!(docs[0].text(), text);
                std::fs::write(&path, &new).unwrap();
                assert!(handle_changed(docs, paths).is_empty(), "one wait at a time");
                let whole = settle(docs, &part).unwrap();
                assert_eq!(docs[0].text(), text);
                whole
            };
            assert_eq!(docs[0].text(), text);
            assert!(settle(docs, &wait).is_none());
            if utf8 {
                text = String::from_utf8(new.clone()).unwrap();
            }
            assert_eq!(docs[0].text(), text, "round {round}");
            assert_eq!((docs[0].disk_changed, docs[0].dirty), (!utf8, false));
            // Saved over only when told to.
            assert_eq!(docs[0].asks_to_save(), !utf8);
            assert_eq!(std::fs::read(&path).unwrap(), new);
            assert!(handle_changed(docs, paths).is_empty());
        }

        // Typed in while it waits: the notice, and the text stays.
        let docs = std::slice::from_mut(&mut doc);
        std::fs::write(&path, "").unwrap();
        let wait = handle_changed(docs, paths).pop().unwrap();
        docs[0].tab.editor.lock().unwrap().insert_string("x", None);
        docs[0].tab.editor.lock().unwrap().set_changed(true);
        docs[0].refresh();
        assert!(settle(docs, &wait).is_none());
        assert_eq!((docs[0].text(), docs[0].disk_changed), (format!("x{text}"), true));
        docs[0].reload().unwrap();
        docs[0].refresh();

        // Left empty, it is shown so, after the wait; taken away, nothing is.
        std::fs::write(&path, "again\n").unwrap();
        let wait = handle_changed(docs, paths).pop().unwrap();
        assert!(settle(docs, &wait).is_none());
        std::fs::write(&path, "").unwrap();
        let wait = handle_changed(docs, paths).pop().unwrap();
        assert_eq!(docs[0].text(), "again\n");
        assert!(settle(docs, &wait).is_none());
        assert_eq!((docs[0].text().as_str(), docs[0].disk_changed), ("", false));
        std::fs::write(&path, "last\n").unwrap();
        let wait = handle_changed(docs, paths).pop().unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(settle(docs, &wait).is_none() && docs[0].settling.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
