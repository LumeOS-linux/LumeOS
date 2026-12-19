// SPDX-License-Identifier: GPL-3.0-or-later
//! High-resolution app icon decoding off the UI thread.
//!
//! Reads `lume-launcherd`'s pre-rasterized icon cache, downscales cleanly to
//! `128×128` (crisp up to 2× HiDPI while fitting up to 256 icons inside a
//! single 2048×2048 `iced_wgpu` texture atlas), masks into the uniform LumeOS
//! Tahoe superellipse squircle, and stores handles in a bounded cache kept
//! warm across opens and cleared when the daemon goes idle.

use std::collections::{HashMap, HashSet, VecDeque};

use cosmic::iced::widget::image::Handle;

/// Raster decode resolution (128×128 RGBA = 64 KB/icon; fits 256 icons in a
/// single 2048×2048 GPU texture atlas with crisp bilinear sampling up to 2×).
pub const ICON_DECODE_PX: u32 = 128;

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
    /// Allocates zero strings for paths that are already warm or in-flight.
    pub fn claim_missing<'a>(&mut self, paths: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        let mut batch = Vec::new();
        for p in paths {
            if p.is_empty() || self.handles.contains_key(p) || self.pending.contains(p) {
                continue;
            }
            let owned = p.to_string();
            self.pending.insert(owned.clone());
            batch.push(owned);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claim_missing_deduplicates_cached_and_pending() {
        let mut cache = IconCache::default();
        let batch = cache.claim_missing(["", "/a.png", "/b.png", "/a.png"]);
        assert_eq!(batch, vec!["/a.png", "/b.png"]);
        assert!(cache.claim_missing(["/a.png", "/b.png"]).is_empty());

        cache.insert_batch(vec![("/a.png".into(), Handle::from_rgba(1, 1, vec![0; 4]))]);
        assert!(cache.get("/a.png").is_some());
        assert!(cache.claim_missing(["/a.png"]).is_empty());
    }
}
