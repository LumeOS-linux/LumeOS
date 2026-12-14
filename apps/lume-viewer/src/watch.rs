// SPDX-License-Identifier: GPL-3.0-only
//! Event-driven folder watcher (inotify via `notify` 8, zero polling) and
//! modification-time tracking so external edits invalidate the image cache.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use cosmic::iced::{Subscription, futures::SinkExt, stream};
use notify::event::{AccessKind, AccessMode};
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc;
use viewer_config::{SortMode, SortOrder};
use viewer_core::{is_supported_image, scan_dir};

/// Quiet pause after the last inotify event before emitting `FolderChanged`.
const DEBOUNCE: Duration = Duration::from_millis(300);

/// Subscription key hashed by the watched directory path.
#[derive(Clone, Hash)]
struct WatchKey(PathBuf);

/// Watches `dir` (non-recursively) via inotify and emits `()` after
/// `DEBOUNCE` with no new create/remove/rename/modify events for supported
/// image files. Completely idle when nothing changes on disk.
pub fn subscription(dir: &Path) -> Subscription<()> {
    Subscription::run_with(WatchKey(dir.to_path_buf()), |WatchKey(dir)| {
        let dir = dir.clone();
        stream::channel(4, move |mut output: cosmic::iced::futures::channel::mpsc::Sender<()>| async move {
            let (tx, mut rx) = mpsc::channel::<()>(4);
            let watch_dir = dir.clone();
            let watcher = tokio::task::spawn_blocking(move || -> notify::Result<RecommendedWatcher> {
                let mut watcher = RecommendedWatcher::new(
                    move |res: notify::Result<Event>| {
                        if let Ok(event) = res
                            && is_relevant(&event)
                        {
                            let _ = tx.try_send(());
                        }
                    },
                    Config::default(),
                )?;
                watcher.watch(&watch_dir, RecursiveMode::NonRecursive)?;
                Ok(watcher)
            })
            .await;

            // Keep `_watcher` alive for the lifetime of this subscription;
            // dropping the stream drops the watcher and closes the inotify fd.
            let _watcher = match watcher {
                Ok(Ok(w)) => w,
                Ok(Err(err)) => {
                    log::warn!("failed to watch {}: {err}", dir.display());
                    std::future::pending::<()>().await;
                    return;
                }
                Err(err) => {
                    log::warn!("watcher setup task failed for {}: {err}", dir.display());
                    std::future::pending::<()>().await;
                    return;
                }
            };

            // Park with zero timers while idle; start a single-shot debounce
            // only when a relevant inotify event arrives.
            while rx.recv().await.is_some() {
                let sleep = tokio::time::sleep_until(tokio::time::Instant::now() + DEBOUNCE);
                tokio::pin!(sleep);
                loop {
                    tokio::select! {
                        biased;
                        ev = rx.recv() => match ev {
                            Some(()) => sleep.as_mut().reset(tokio::time::Instant::now() + DEBOUNCE),
                            None => return,
                        },
                        () = &mut sleep => break,
                    }
                }
                if output.send(()).await.is_err() {
                    return;
                }
            }
        })
    })
}

/// Recorded modification times of decoded images in the current folder so
/// `rescan` can detect in-place edits and evict stale cache entries.
#[derive(Clone, Default)]
pub struct Mtimes(Arc<Mutex<HashMap<PathBuf, SystemTime>>>);

impl Mtimes {
    /// Reads and stores `path`'s current mtime (call from a blocking thread).
    pub fn record(&self, path: &Path) {
        let Some(mtime) = file_mtime(path) else {
            return;
        };
        let Ok(mut map) = self.0.lock() else {
            return;
        };
        // Only one folder is active at a time; drop entries from a previous folder.
        if let Some(dir) = path.parent()
            && map.keys().next().and_then(|p| p.parent()).is_some_and(|prev| prev != dir)
        {
            map.clear();
        }
        map.insert(path.to_path_buf(), mtime);
    }

    pub fn remove(&self, path: &Path) {
        if let Ok(mut map) = self.0.lock() {
            map.remove(path);
        }
    }

    pub fn clear(&self) {
        if let Ok(mut map) = self.0.lock() {
            map.clear();
        }
    }

    fn snapshot_in(&self, dir: &Path) -> Vec<(PathBuf, SystemTime)> {
        let Ok(map) = self.0.lock() else {
            return Vec::new();
        };
        map.iter().filter(|(p, _)| p.parent() == Some(dir)).map(|(p, t)| (p.clone(), *t)).collect()
    }
}

/// Rescans `dir` and returns `(images, changed)` where `changed` lists tracked
/// paths whose modification time on disk differs from when they were loaded.
pub async fn rescan(dir: &Path, mtimes: Mtimes) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let images = scan_dir(dir, false, SortMode::Name, SortOrder::Ascending).await;
    let tracked = mtimes.snapshot_in(dir);
    let changed = if tracked.is_empty() {
        Vec::new()
    } else {
        tokio::task::spawn_blocking(move || {
            tracked
                .into_iter()
                .filter_map(|(path, recorded)| (file_mtime(&path) != Some(recorded)).then_some(path))
                .collect()
        })
        .await
        .unwrap_or_default()
    };
    (images, changed)
}

fn file_mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

fn is_relevant(event: &Event) -> bool {
    let kind_ok = matches!(
        event.kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(_)
            | EventKind::Access(AccessKind::Close(AccessMode::Write))
    );
    kind_ok && event.paths.iter().any(|p| is_supported_image(p))
}
