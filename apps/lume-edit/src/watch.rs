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

use cosmic::Element;
use cosmic::iced::futures::{SinkExt, channel::mpsc as futures_mpsc, executor};
use cosmic::iced::{self, Alignment, Background, Color, Length, Subscription, stream};
use cosmic::widget;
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
    Reload,
    Ignore,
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

/// Applies disk-change notifications to matching open documents.
/// Clean tabs reload silently; dirty tabs show the top warning bar.
/// Returns true if the active tab's dirty state changed (window title refresh).
pub fn handle_changed(docs: &mut [Doc], active: usize, paths: &[PathBuf]) -> bool {
    let mut title_changed = false;
    for (i, doc) in docs.iter_mut().enumerate() {
        let Some(path) = doc.path() else {
            continue;
        };
        if !paths.iter().any(|p| p == path) {
            continue;
        }
        // Ignore events whose metadata still matches what we opened, saved, or
        // already noticed (suppresses our own saves and duplicate events).
        let Some(stamp) = DiskStamp::read(path) else {
            continue;
        };
        if doc.disk_stamp == Some(stamp) {
            continue;
        }
        if doc.dirty {
            doc.disk_stamp = Some(stamp);
            doc.disk_changed = true;
        } else {
            let was = doc.dirty;
            doc.reload();
            doc.refresh();
            if i == active && doc.dirty != was {
                title_changed = true;
            }
        }
    }
    title_changed
}

/// Warning bar shown at the top of a tab's text pane when a dirty file changed on disk.
pub fn banner<'a, M: Clone + 'static>(on_reload: M, on_ignore: M) -> Element<'a, M> {
    let icon = widget::container(widget::icon::from_name("dialog-warning-symbolic").size(16)).class(
        cosmic::style::Container::Custom(Box::new(|theme: &cosmic::Theme| iced::widget::container::Style {
            icon_color: Some(theme.cosmic().warning_color().into()),
            ..Default::default()
        })),
    );
    let row = widget::row::with_children(vec![
        icon.into(),
        widget::text::body("The file has changed on disk.").width(Length::Fill).into(),
        widget::button::standard("Reload").on_press(on_reload).into(),
        widget::button::standard("Ignore").on_press(on_ignore).into(),
    ])
    .spacing(8)
    .align_y(Alignment::Center);
    let body = widget::container(row).padding([6, 12]).width(Length::Fill).class(cosmic::style::Container::Custom(
        Box::new(|theme: &cosmic::Theme| {
            let c = theme.cosmic();
            iced::widget::container::Style {
                // Opaque: transparency comes from the compositor, never the app.
                background: Some(Background::Color(Color { a: 1.0, ..c.primary(theme.transparent).base.into() })),
                text_color: Some(c.on_bg_color().into()),
                icon_color: Some(c.on_bg_color().into()),
                ..Default::default()
            }
        }),
    ));
    widget::column::with_children(vec![body.into(), widget::divider::horizontal::light().into()])
        .width(Length::Fill)
        .into()
}
