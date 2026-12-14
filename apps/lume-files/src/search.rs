// SPDX-License-Identifier: GPL-3.0-only
//! Incremental recursive search over `cosmic_files::scan::scan_search`.
//!
//! Each keystroke cancels any running search and schedules a single-shot
//! debounce task (no periodic timer). Once the debounce settles, a streaming
//! subscription runs `scan_search` on a blocking thread and delivers batches
//! of `(Item, modified)` as matches arrive; dropping the subscription flips a
//! cancellation flag so the directory walker stops immediately.

use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use cosmic::app::Task;
use cosmic::iced::futures::SinkExt;
use cosmic::iced::{Subscription, stream};
use cosmic_files::config::IconSizes;
use cosmic_files::format_time::{date_time_formatter, format_time, time_formatter};
use cosmic_files::item::{Item, SearchItem, item_from_search_item};
use cosmic_files::location::{Location, SearchLocation};
use cosmic_files::scan::scan_search;

use crate::Message;

/// Quiet pause after typing before launching the recursive walk.
const DEBOUNCE: Duration = Duration::from_millis(180);
/// Cap matches so broad queries in large trees stay responsive.
const MAX_RESULTS: usize = 500;
/// Maximum items flushed per UI batch.
const BATCH_MAX: usize = 24;

/// Per-tab search bar state (present while the search bar is open).
pub struct Search {
    /// Text currently in the header search field.
    pub query: String,
    /// Bumped on every edit to match the single-shot debounce task.
    pub debounce_gen: u64,
    /// Last `debounce_gen` for which a search was actually started.
    pub started_gen: u64,
    /// Running search subscription (`None` when empty, debouncing, or done).
    pub active: Option<Active>,
}

impl Search {
    pub fn new() -> Self {
        Self { query: String::new(), debounce_gen: 0, started_gen: 0, active: None }
    }
}

/// Parameters of one running search stream; hashed by `(tab, scan_gen)`.
#[derive(Clone, Debug)]
pub struct Active {
    pub tab: u64,
    pub scan_gen: u64,
    pub location: SearchLocation,
    pub query: String,
    pub show_hidden: bool,
    pub sizes: IconSizes,
}

impl Hash for Active {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.tab.hash(state);
        self.scan_gen.hash(state);
    }
}

/// Messages streamed from a running search subscription.
#[derive(Clone, Debug)]
pub enum Event {
    Batch { tab: u64, scan_gen: u64, items: Vec<(Item, String)> },
    Finished { tab: u64, scan_gen: u64 },
}

/// Maps a tab's current location to the backend's `SearchLocation`.
pub fn location_for(location: &Location) -> Option<SearchLocation> {
    if let Some(path) = location.path_opt() {
        Some(SearchLocation::Path(path.clone()))
    } else if location.is_recents() {
        Some(SearchLocation::Recents)
    } else if location.is_trash() {
        Some(SearchLocation::Trash)
    } else {
        None
    }
}

/// One-shot sleep task; ignored if another keystroke bumped `debounce_gen`.
pub fn debounce(tab: u64, debounce_gen: u64) -> Task<Message> {
    cosmic::task::future(async move {
        tokio::time::sleep(DEBOUNCE).await;
        Message::SearchDebounced(tab, debounce_gen)
    })
}

/// Flips the cancel flag when the iced stream is dropped (new key or Esc).
struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub fn subscription(active: &Active) -> Subscription<Event> {
    Subscription::run_with(active.clone(), |active| {
        let active = active.clone();
        stream::channel(16, move |mut output: cosmic::iced::futures::channel::mpsc::Sender<Event>| async move {
            let cancel = Arc::new(AtomicBool::new(false));
            let _guard = CancelOnDrop(Arc::clone(&cancel));
            let (raw_tx, mut raw_rx) = tokio::sync::mpsc::channel::<SearchItem>(128);
            let (tx, mut rx) = tokio::sync::mpsc::channel::<(Item, String)>(64);

            let Active { tab, scan_gen, location, query, show_hidden, sizes } = active;
            let cancel_walk = Arc::clone(&cancel);
            let cancel_conv = Arc::clone(&cancel);

            tokio::task::spawn_blocking(move || {
                let root = match &location {
                    SearchLocation::Path(path) => Some(path.as_path()),
                    _ => None,
                };
                let sent = AtomicUsize::new(0);
                scan_search(&location, &query, show_hidden, |search_item| {
                    if cancel_walk.load(Ordering::Relaxed) {
                        return false;
                    }
                    if let (Some(root), SearchItem::Path(path, ..)) = (root, &search_item)
                        && path == root
                    {
                        return true;
                    }
                    if sent.fetch_add(1, Ordering::Relaxed) >= MAX_RESULTS {
                        return false;
                    }
                    raw_tx.blocking_send(search_item).is_ok()
                });
            });

            // Formatters are !Sync (ICU uses Rc), so keep them on one converter thread.
            tokio::task::spawn_blocking(move || {
                let date_time = date_time_formatter(false);
                let time = time_formatter(false);
                while let Some(search_item) = raw_rx.blocking_recv() {
                    if cancel_conv.load(Ordering::Relaxed) {
                        break;
                    }
                    let item = item_from_search_item(search_item, sizes);
                    let modified = item
                        .metadata
                        .modified()
                        .map(|t| format_time(t, &date_time, &time).to_string())
                        .unwrap_or_default();
                    if tx.blocking_send((item, modified)).is_err() {
                        break;
                    }
                }
            });

            while let Some(first) = rx.recv().await {
                let mut batch = Vec::with_capacity(BATCH_MAX);
                batch.push(first);
                while batch.len() < BATCH_MAX {
                    match rx.try_recv() {
                        Ok(item) => batch.push(item),
                        Err(_) => break,
                    }
                }
                if output.send(Event::Batch { tab, scan_gen, items: batch }).await.is_err() {
                    return;
                }
            }

            let _ = output.send(Event::Finished { tab, scan_gen }).await;
            // Wait for update() to drop this subscription on Finished.
            std::future::pending::<()>().await;
        })
    })
}
