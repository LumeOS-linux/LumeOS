// SPDX-License-Identifier: GPL-3.0-only
//! Automatic folder refresh via `notify-debouncer-full` (inotify on Linux,
//! zero filesystem polling). The subscription runs only while at least one tab
//! is open and emits debounced change notifications for watched directories
//! (each tab's root folder and any expanded tree folders in list view).

use std::any::TypeId;
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cosmic::iced::futures::{SinkExt, channel::mpsc as futures_mpsc, executor};
use cosmic::iced::{Subscription, stream};
use notify_debouncer_full::notify::{self, RecommendedWatcher};
use notify_debouncer_full::{Debouncer, RecommendedCache, new_debouncer};

struct WatchSubscription;

/// Opaque handle carrying the freshly created debouncer from the subscription
/// back to `App`, clone-safe so `Message` can derive `Clone`.
#[derive(Clone)]
pub struct Handle(Arc<Mutex<Option<Debouncer<RecommendedWatcher, RecommendedCache>>>>);

impl fmt::Debug for Handle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WatchHandle").finish()
    }
}

#[derive(Clone, Debug)]
pub enum Event {
    Ready(Handle),
    Changed(Vec<PathBuf>),
}

pub struct Watcher {
    debouncer: Option<Debouncer<RecommendedWatcher, RecommendedCache>>,
    watched: BTreeSet<PathBuf>,
}

impl Watcher {
    pub fn new() -> Self {
        Self {
            debouncer: None,
            watched: BTreeSet::new(),
        }
    }

    /// Attaches the watcher debouncer and starts watching the initial set of
    /// directories (open tab folders and any expanded tree folders).
    pub fn attach<'a>(&mut self, handle: Handle, dirs: impl IntoIterator<Item = &'a Path>) {
        if let Ok(mut guard) = handle.0.lock()
            && let Some(debouncer) = guard.take()
        {
            self.debouncer = Some(debouncer);
            self.watched.clear();
            self.sync(dirs);
        }
    }

    /// Reconciles the watched directories with the open tab folders and their
    /// currently expanded tree folders.
    pub fn sync<'a>(&mut self, dirs: impl IntoIterator<Item = &'a Path>) {
        let Some(debouncer) = &mut self.debouncer else {
            return;
        };
        let next: BTreeSet<PathBuf> = dirs.into_iter().map(Path::to_path_buf).collect();
        for old in self.watched.difference(&next) {
            if let Err(err) = debouncer.unwatch(old) {
                log::debug!("failed to unwatch {}: {err}", old.display());
            }
        }
        for path in next.difference(&self.watched) {
            if let Err(err) = debouncer.watch(path, notify::RecursiveMode::NonRecursive) {
                log::debug!("failed to watch {}: {err}", path.display());
            }
        }
        self.watched = next;
    }
}

/// Subscription that watches open tab directories; inactive when no tabs exist.
pub fn subscription(has_tabs: bool) -> Subscription<Event> {
    if !has_tabs {
        return Subscription::none();
    }
    Subscription::run_with(TypeId::of::<WatchSubscription>(), |_| {
        stream::channel(32, |mut out: futures_mpsc::Sender<Event>| async move {
            let mut cb_out = out.clone();
            let debouncer = new_debouncer(
                Duration::from_millis(250),
                Some(Duration::from_millis(250)),
                move |res: notify_debouncer_full::DebounceEventResult| match res {
                    Ok(mut events) => {
                        events.retain(|ev| match &ev.kind {
                            notify::EventKind::Access(_) => false,
                            notify::EventKind::Modify(notify::event::ModifyKind::Metadata(m))
                                if *m != notify::event::MetadataKind::Any
                                    && *m != notify::event::MetadataKind::WriteTime =>
                            {
                                false
                            }
                            _ => true,
                        });
                        let paths: Vec<PathBuf> =
                            events.into_iter().flat_map(|ev| ev.event.paths).collect();
                        if !paths.is_empty() {
                            let _ = executor::block_on(cb_out.send(Event::Changed(paths)));
                        }
                    }
                    Err(errs) => {
                        log::warn!("directory watch error: {errs:?}");
                    }
                },
            );
            match debouncer {
                Ok(debouncer) => {
                    let handle = Handle(Arc::new(Mutex::new(Some(debouncer))));
                    if let Err(err) = out.send(Event::Ready(handle)).await {
                        log::warn!("failed to deliver directory watcher: {err:?}");
                    }
                }
                Err(err) => {
                    log::warn!("failed to create directory watcher: {err:?}");
                }
            }
            std::future::pending::<()>().await;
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
