// SPDX-License-Identifier: GPL-3.0-only
//! On-demand thumbnails for visible items only.
//!
//! Generating thumbnails for an entire folder blocks I/O and eats memory on
//! large photo directories, so we only request items intersecting the current
//! scroll viewport (`scroll_y`..`scroll_y + viewport_h`). A process-wide
//! semaphore bounds parallel workers (like upstream COSMIC Files), actual
//! decoding and external thumbnailers run on `spawn_blocking`, and results
//! reuse the freedesktop disk cache (`~/.cache/thumbnails/{normal,large,x-large}`)
//! shared with Nautilus via `cosmic_files::item::ItemThumbnail::new`.
//!
//! The requested freedesktop tier tracks the physical icon size (`ceil(px * scale)`):
//! `Normal` (128) up to 128 px, `Large` (256) up to 256 px, `XLarge` (512) above.
//! If the window moves to a higher-DPI output or switches from list to grid,
//! visible items whose existing thumbnail is smaller than the new tier are
//! re-requested without clearing the current preview while upgrading.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock, Mutex};

use cosmic::app::Task;
use cosmic::widget;
use cosmic_files::config::ThumbCfg;
use cosmic_files::item::{Item, ItemMetadata, ItemThumbnail};
use cosmic_files::large_image::should_use_dedicated_worker;
use cosmic_files::thumbnail_cacher::ThumbnailSize;
use cosmic_files::thumbnailer::thumbnailer;
use cosmic_files::trash::TrashItemSize;
use tokio::sync::Semaphore;

use crate::Message;
use crate::layout::{Layout, View};
use crate::tab::Tab;
use crate::view;

fn max_workers() -> usize {
    std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(4)
        .clamp(1, 4)
}

static SEMAPHORE: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::const_new(max_workers()));

struct TabRequests {
    scan_gen: u64,
    sizes: HashMap<PathBuf, u32>,
    /// The items around the viewport: only these are worth a turn.
    near: std::collections::HashSet<PathBuf>,
}

/// Per-tab highest thumbnail pixel size already requested for each path in the
/// tab's current `scan_gen`.
static REQUESTED: LazyLock<Mutex<HashMap<u64, TabRequests>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// A finished thumbnail matched back to its tab, scan generation and item path.
#[derive(Clone, Debug)]
pub struct Ready {
    pub tab: u64,
    pub scan_gen: u64,
    pub path: PathBuf,
    pub thumbnail: ItemThumbnail,
}

/// Freedesktop thumbnail tier for logical icon size `px` at display `scale`:
/// `Normal` (128) up to 128 physical px, `Large` (256) up to 256, `XLarge` (512) above.
pub fn thumbnail_size_for(px: u16, scale: f32) -> ThumbnailSize {
    let phys = (f32::from(px) * scale.max(1.0)).ceil() as u32;
    if phys <= ThumbnailSize::Normal.pixel_size() {
        ThumbnailSize::Normal
    } else if phys <= ThumbnailSize::Large.pixel_size() {
        ThumbnailSize::Large
    } else {
        ThumbnailSize::XLarge
    }
}

fn existing_thumbnail_size(thumb: &ItemThumbnail) -> Option<u32> {
    match thumb {
        // Vector, text, or known non-image: never needs a larger raster request.
        ItemThumbnail::Svg(_) | ItemThumbnail::NotImage | ItemThumbnail::Text(_) => Some(u32::MAX),
        ItemThumbnail::Image(handle, _) => match handle {
            widget::image::Handle::Path(_, path) => {
                match path.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()) {
                    Some("normal") => Some(ThumbnailSize::Normal.pixel_size()),
                    Some("large") => Some(ThumbnailSize::Large.pixel_size()),
                    Some("x-large") => Some(ThumbnailSize::XLarge.pixel_size()),
                    Some("xx-large") => Some(ThumbnailSize::XXLarge.pixel_size()),
                    _ => Some(u32::MAX),
                }
            }
            widget::image::Handle::Rgba { width, height, .. } => Some((*width).max(*height)),
            widget::image::Handle::Bytes(_, _) => None,
        },
    }
}

/// Whether `item` needs viewport scroll updates for loading or framing its
/// thumbnail.
pub(crate) fn watches_scroll(item: &Item) -> bool {
    matches!(item.thumbnail_opt, Some(ItemThumbnail::Image(..))) || is_thumbnail_capable(item)
}

fn is_thumbnail_capable(item: &Item) -> bool {
    if item.metadata.is_dir() || item.path_opt().is_none() {
        return false;
    }
    let supported_meta = match &item.metadata {
        ItemMetadata::Path { .. } => true,
        ItemMetadata::Trash { size: TrashItemSize::Bytes(_), .. } => true,
        ItemMetadata::GvfsPath { .. } => true,
        _ => false,
    };
    if !supported_meta {
        return false;
    }
    let ty = item.mime.type_().as_str();
    ty == "image"
        || ty == "video"
        || item.mime == "application/pdf"
        || !thumbnailer(&item.mime).is_empty()
}

/// Whether `item` can produce a visual thumbnail and still needs one at
/// `target_px` (none yet, or its current raster thumbnail is from a smaller tier).
pub fn needs_thumbnail(item: &Item, target_px: u32) -> bool {
    if !is_thumbnail_capable(item) {
        return false;
    }
    match &item.thumbnail_opt {
        None => true,
        Some(thumb) => existing_thumbnail_size(thumb).is_none_or(|px| px < target_px),
    }
}

/// Drops thumbnail request tracking for a closed tab and bumps `live_gen` so
/// any queued thumbnail tasks for that tab bail out before decoding.
pub fn forget(tab: &Tab) {
    tab.live_gen.fetch_add(1, Ordering::Relaxed);
    REQUESTED.lock().unwrap_or_else(|e| e.into_inner()).remove(&tab.id);
}

/// Whether `path` was scrolled away before its turn came: it is asked for
/// again if it comes back.
fn left_behind(tab_id: u64, scan_gen: u64, path: &std::path::Path) -> bool {
    let mut requested = REQUESTED.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = requested.get_mut(&tab_id).filter(|entry| entry.scan_gen == scan_gen) else { return false };
    let left = !entry.near.contains(path);
    if left {
        entry.sizes.remove(path);
    }
    left
}

#[cfg(test)]
pub fn is_near(tab_id: u64, path: &std::path::Path) -> bool {
    let requested = REQUESTED.lock().unwrap_or_else(|e| e.into_inner());
    requested.get(&tab_id).is_some_and(|entry| entry.near.contains(path) && entry.sizes.contains_key(path))
}

/// Requests thumbnails for every visible, thumbnail-capable item in `tab` that
/// has not been requested yet at `thumbnail_size_for(icon_px, scale)` or larger
/// in the current scan generation.
pub fn request_visible(
    tab: &mut Tab,
    layout: &Layout,
    content_w: f32,
    fallback_vh: f32,
    scale: f32,
) -> Task<Message> {
    let vh = if tab.viewport_h > 0.0 { tab.viewport_h } else { fallback_vh };
    let (columns, icon_px) = match tab.view {
        View::List => (1, layout.list_icon),
        View::Grid => (view::grid_columns(layout, content_w), layout.grid_icon),
    };
    // Prefetch one scroll-throttle band above and below the viewport so
    // thumbnails entering the screen between band updates are already queued.
    let pad = crate::marquee::ScrollFilter::band(vh);
    let rows = view::rows(tab, layout, content_w).visible((tab.scroll_y - pad).max(0.0), vh + 2.0 * pad);
    let len = tab.visible.len();
    // A group starts a row of its own: the rows before it may not be full.
    let range = match tab.view {
        View::List => rows.start.min(len)..rows.end.min(len),
        View::Grid => {
            let starts = tab.grid_row_starts(columns);
            let at = |row: usize| starts.get(row).copied().unwrap_or(len);
            at(rows.start)..at(rows.end)
        }
    };
    if range.is_empty() {
        return Task::none();
    }

    let target_px = thumbnail_size_for(icon_px, scale).pixel_size();
    let cfg = ThumbCfg::default();
    let max_mb = u64::from(cfg.max_mem_mb.get());
    let max_size_mb = u64::from(cfg.max_size_mb.get());
    let max_jobs = max_workers();
    let tab_id = tab.id;
    let scan_gen = tab.scan_gen;
    let live_gen = Arc::clone(&tab.live_gen);

    let mut queued = Vec::new();
    {
        let mut requested = REQUESTED.lock().unwrap_or_else(|e| e.into_inner());
        let entry = requested
            .entry(tab_id)
            .or_insert_with(|| TabRequests { scan_gen, sizes: HashMap::new(), near: Default::default() });
        if entry.scan_gen != scan_gen {
            entry.scan_gen = scan_gen;
            entry.sizes.clear();
        }
        entry.near.clear();
        for pos in range {
            let Some(&idx) = tab.visible.get(pos) else { continue };
            let Some(item) = tab.items.get(idx) else { continue };
            if !needs_thumbnail(item, target_px) {
                continue;
            }
            let Some(path) = item.path_opt().cloned() else { continue };
            entry.near.insert(path.clone());
            if entry.sizes.get(&path).copied().unwrap_or(0) >= target_px {
                continue;
            }
            entry.sizes.insert(path.clone(), target_px);
            tab.thumbs_requested.insert(path.clone());

            let metadata = item.metadata.clone();
            let mime = item.mime.clone();
            let (effective_max_mb, effective_jobs) = if mime.type_() == "image" {
                match item.image_dimensions {
                    Some((w, h)) => {
                        let (_, eff_mb, eff_jobs) = should_use_dedicated_worker(w, h, max_mb, max_jobs);
                        (eff_mb, eff_jobs)
                    }
                    None => (max_mb, max_jobs),
                }
            } else {
                (max_mb, max_jobs)
            };
            queued.push((path, metadata, mime, effective_max_mb, effective_jobs));
        }
    }

    if queued.is_empty() {
        return Task::none();
    }

    let tasks = queued
        .into_iter()
        .map(|(path, metadata, mime, effective_max_mb, effective_jobs)| {
            let live_gen = Arc::clone(&live_gen);
            cosmic::task::future(async move {
                if live_gen.load(Ordering::Relaxed) != scan_gen {
                    return Message::None;
                }
                let Ok(_permit) = SEMAPHORE.acquire().await else {
                    return Message::None;
                };
                if live_gen.load(Ordering::Relaxed) != scan_gen || left_behind(tab_id, scan_gen, &path) {
                    return Message::None;
                }
                let p = path.clone();
                let thumbnail = tokio::task::spawn_blocking(move || {
                    ItemThumbnail::new(
                        &p,
                        metadata,
                        mime,
                        target_px,
                        effective_max_mb,
                        effective_jobs,
                        max_size_mb,
                    )
                })
                .await
                .unwrap_or(ItemThumbnail::NotImage);

                // Drop stale smaller results if a higher-DPI request superseded this one.
                let superseded = {
                    let requested = REQUESTED.lock().unwrap_or_else(|e| e.into_inner());
                    requested
                        .get(&tab_id)
                        .filter(|entry| entry.scan_gen == scan_gen)
                        .and_then(|entry| entry.sizes.get(&path))
                        .is_some_and(|&latest| latest > target_px)
                };
                if superseded {
                    return Message::None;
                }
                Message::Thumbnail(Ready { tab: tab_id, scan_gen, path, thumbnail })
            })
        })
        .collect::<Vec<_>>();

    Task::batch(tasks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnail_size_tiers() {
        assert_eq!(thumbnail_size_for(24, 1.0), ThumbnailSize::Normal);
        assert_eq!(thumbnail_size_for(24, 2.0), ThumbnailSize::Normal);
        assert_eq!(thumbnail_size_for(96, 1.0), ThumbnailSize::Normal);
        assert_eq!(thumbnail_size_for(64, 2.0), ThumbnailSize::Normal);

        assert_eq!(thumbnail_size_for(96, 1.5), ThumbnailSize::Large);
        assert_eq!(thumbnail_size_for(96, 2.0), ThumbnailSize::Large);
        assert_eq!(thumbnail_size_for(128, 2.0), ThumbnailSize::Large);

        assert_eq!(thumbnail_size_for(96, 3.0), ThumbnailSize::XLarge);
        assert_eq!(thumbnail_size_for(129, 2.0), ThumbnailSize::XLarge);

        // Zoomed list/grid icon sizes.
        assert_eq!(thumbnail_size_for(48, 1.0), ThumbnailSize::Normal);
        assert_eq!(thumbnail_size_for(192, 1.0), ThumbnailSize::Large);
        assert_eq!(thumbnail_size_for(256, 1.0), ThumbnailSize::Large);
        assert_eq!(thumbnail_size_for(192, 2.0), ThumbnailSize::XLarge);
        assert_eq!(thumbnail_size_for(256, 2.0), ThumbnailSize::XLarge);
    }

    #[test]
    fn forget_clears_requested_map_and_cancels_live_gen_when_tabs_close() {
        use cosmic_files::item::{DirSize, ItemState};
        use cosmic_files::location::Location;

        use crate::tab::Scan;
        use crate::viewprefs::Columns;

        let dir = std::env::temp_dir().join(format!("lume-files-thumbs-forget-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("photo.png");
        std::fs::write(&file, b"not-a-real-png").unwrap();

        let base_id = 900_000u64;
        let count = 50u64;
        let mut tabs = Vec::with_capacity(count as usize);
        let mut tracked = Vec::with_capacity(count as usize);

        for offset in 0..count {
            let id = base_id + offset;
            let mut tab = Tab::new(id, Location::Path(dir.clone()), View::Grid);
            let scan_gen = tab.scan_gen;
            let icon = widget::icon::from_name("image-x-generic").handle();
            let item = Item {
                name: "photo.png".into(),
                is_mount_point: false,
                display_name: "photo.png".into(),
                metadata: ItemMetadata::Path {
                    metadata: std::fs::metadata(&file).unwrap(),
                    children_opt: None,
                },
                hidden: false,
                location_opt: Some(Location::Path(file.clone())),
                mime: "image/png".parse().unwrap(),
                image_dimensions: None,
                icon_handle_grid: icon.clone(),
                icon_handle_list: icon.clone(),
                icon_handle_list_condensed: icon,
                thumbnail_opt: None,
                dir_size: DirSize::NotDirectory,
                state: ItemState::default(),
            };
            tab.scanned(
                Scan {
                    tab: id,
                    scan_gen,
                    items: vec![item],
                    modified: vec![String::new()],
                    modified_full: vec![String::new()],
                    free: None,
                },
                Columns::default(),
            );
            let _task = request_visible(&mut tab, &Layout::NAUTILUS, 800.0, 600.0, 1.0);
            tracked.push((id, Arc::clone(&tab.live_gen), tab.scan_gen));
            tabs.push(tab);
        }

        {
            let requested = REQUESTED.lock().unwrap_or_else(|e| e.into_inner());
            for &(id, _, _) in &tracked {
                assert!(requested.contains_key(&id), "expected tab {id} in REQUESTED");
            }
        }

        while !tabs.is_empty() {
            crate::remove_tab(&mut tabs, 0);
        }

        {
            let requested = REQUESTED.lock().unwrap_or_else(|e| e.into_inner());
            for (id, live_gen, scan_gen) in &tracked {
                assert!(!requested.contains_key(id), "closed tab {id} leaked in REQUESTED");
                assert_ne!(
                    live_gen.load(Ordering::Relaxed),
                    *scan_gen,
                    "closed tab {id} did not bump live_gen to cancel queued work"
                );
            }
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
