// SPDX-License-Identifier: GPL-3.0-or-later
//! High-resolution app icon decoding off the UI thread.
//!
//! Reads `lume-launcherd`'s pre-rasterized 256×256 PNG icon cache, downscales
//! cleanly to 176×176 (crisp up to 2× HiDPI), masks into the uniform LumeOS
//! Tahoe superellipse squircle, and stores handles in a bounded cache cleared
//! when the daemon goes idle.

use std::collections::{HashMap, HashSet, VecDeque};

use cosmic::iced::widget::image::Handle;

/// Raster decode resolution (logical 88 px at 2× HiDPI; sits inside 160–192 px).
pub const ICON_DECODE_PX: u32 = 176;

/// Maximum number of decoded RGBA handles kept resident while warm.
const MAX_CACHED_ICONS: usize = 256;

/// Bounded LRU-ish icon cache with in-flight deduplication.
#[derive(Default)]
pub struct IconCache {
    handles: HashMap<String, Handle>,
    order: VecDeque<String>,
    pending: HashSet<String>,
}

impl IconCache {
    pub fn get(&self, path: &str) -> Option<&Handle> {
        self.handles.get(path)
    }

    /// Marks paths not yet cached or pending and returns the batch to decode.
    pub fn claim_missing(&mut self, paths: impl IntoIterator<Item = String>) -> Vec<String> {
        let mut batch = Vec::new();
        for p in paths {
            if p.is_empty() || self.handles.contains_key(&p) || self.pending.contains(&p) {
                continue;
            }
            self.pending.insert(p.clone());
            batch.push(p);
        }
        batch
    }

    /// Inserts freshly decoded handles, evicting the oldest entries if over budget.
    pub fn insert_batch(&mut self, decoded: Vec<(String, Handle)>) {
        for (path, handle) in decoded {
            self.pending.remove(&path);
            if !self.handles.contains_key(&path) {
                self.order.push_back(path.clone());
            }
            self.handles.insert(path, handle);
            while self.handles.len() > MAX_CACHED_ICONS {
                if let Some(evict) = self.order.pop_front() {
                    self.handles.remove(&evict);
                } else {
                    break;
                }
            }
        }
    }

    /// Releases all resident RGBA buffers (called on idle / explicit clear).
    pub fn clear(&mut self) {
        self.handles.clear();
        self.order.clear();
        self.pending.clear();
    }
}

/// Resolves a cached bespoke LumeOS Tahoe squircle SVG handle when available for an app.
pub fn bespoke_svg(id: &str, wm_class: &str, name: &str) -> Option<cosmic::widget::svg::Handle> {
    if !id.is_empty()
        && let Some(handle) = lume_ui::lume_icons::svg_handle_for_class(id)
    {
        return Some(handle);
    }
    if !wm_class.is_empty()
        && let Some(handle) = lume_ui::lume_icons::svg_handle_for_class(wm_class)
    {
        return Some(handle);
    }
    if !name.is_empty() {
        return lume_ui::lume_icons::svg_handle_for_class(name);
    }
    None
}

/// Decodes PNG files off the UI thread, downscales to [`ICON_DECODE_PX`], and
/// applies the canonical LumeOS superellipse squircle mask.
pub async fn decode_batch(paths: Vec<String>) -> Vec<(String, Handle)> {
    tokio::task::spawn_blocking(move || {
        paths
            .into_iter()
            .filter_map(|p| {
                let img = image::open(&p).ok()?.into_rgba8();
                let img = if img.width() > ICON_DECODE_PX || img.height() > ICON_DECODE_PX {
                    image::imageops::resize(
                        &img,
                        ICON_DECODE_PX,
                        ICON_DECODE_PX,
                        image::imageops::FilterType::Triangle,
                    )
                } else {
                    img
                };
                let (w, h) = img.dimensions();
                let masked = lume_ui::lume_icons::squircle_mask_rgba(img.as_raw(), w, h, ICON_DECODE_PX);
                Some((p, Handle::from_rgba(ICON_DECODE_PX, ICON_DECODE_PX, masked)))
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}
