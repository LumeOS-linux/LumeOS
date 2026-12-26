// SPDX-License-Identifier: GPL-3.0-or-later
//! App icons, decoded off the UI thread at the very size they are shown in.
//!
//! Reads `lume-launcherd`'s icon files (256×256), masks them into the uniform
//! LumeOS Tahoe superellipse squircle and keeps the result in the size of a
//! tile on the display the Launchpad is on: a page that comes into sight then
//! has nothing to resample in the frame that shows it, and an icon lands
//! texel for pixel.

use std::collections::{HashMap, HashSet, VecDeque};

use cosmic::iced::widget::image::Handle;

/// The sides a tile's icon is decoded in, in pixels.
const SIDES: std::ops::RangeInclusive<u32> = 32..=256;

/// Maximum number of icons kept resident while warm.
const MAX_CACHED_ICONS: usize = 256;

/// The sizes an icon is kept in: one for each of two displays.
const MAX_SIDES: usize = 2;

/// Icons decoded for a tile `side` pixels wide.
#[derive(Debug, Clone)]
pub struct Decoded {
    pub side: u32,
    pub icons: Vec<(String, Handle)>,
}

/// Bounded LRU-ish icon cache with in-flight deduplication.
#[derive(Default)]
pub struct IconCache {
    /// An icon's copies, the one asked for last at the end.
    handles: HashMap<String, Vec<(u32, Handle)>>,
    order: VecDeque<String>,
    /// Being decoded, by side.
    pending: HashMap<u32, HashSet<String>>,
    side: u32,
}

impl IconCache {
    /// The icon at `path` in the size of a tile, or in another one until that
    /// is there.
    pub fn get(&self, path: &str) -> Option<&Handle> {
        let copies = self.handles.get(path)?;
        copies.iter().find(|(side, _)| *side == self.side).or(copies.last()).map(|(_, handle)| handle)
    }

    /// Tiles are `side` pixels wide from now on; `true` when that is new.
    pub fn fit(&mut self, side: f32) -> bool {
        let side = Self::side_for(side);
        if side == self.side {
            return false;
        }
        self.side = side;
        true
    }

    /// The side a tile `side` pixels wide has its icon decoded in.
    pub fn side_for(side: f32) -> u32 {
        (side.round() as u32).clamp(*SIDES.start(), *SIDES.end())
    }

    /// The size to decode in.
    pub fn side(&self) -> u32 {
        self.side
    }

    /// Marks paths not yet cached or pending and returns the batch to decode.
    /// Allocates zero strings for paths that are already warm or in-flight.
    #[cfg(test)]
    pub fn claim_missing<'a>(&mut self, paths: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        self.claim_missing_at(self.side, paths)
    }

    /// The same for tiles `side` pixels wide, those of another display.
    pub fn claim_missing_at<'a>(&mut self, side: u32, paths: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        let mut batch = Vec::new();
        let pending = self.pending.entry(side).or_default();
        for p in paths {
            let held = self.handles.get(p).is_some_and(|copies| copies.iter().any(|(held, _)| *held == side));
            if p.is_empty() || held || pending.contains(p) {
                continue;
            }
            let owned = p.to_string();
            pending.insert(owned.clone());
            batch.push(owned);
        }
        batch
    }

    /// Inserts freshly decoded handles, evicting the oldest entries if over budget.
    pub fn insert_batch(&mut self, Decoded { side, icons }: Decoded) {
        for (path, handle) in icons {
            if let Some(pending) = self.pending.get_mut(&side) {
                pending.remove(&path);
            }
            if !self.handles.contains_key(&path) {
                self.order.push_back(path.clone());
            }
            let copies = self.handles.entry(path).or_default();
            copies.retain(|(held, _)| *held != side);
            copies.push((side, handle));
            if copies.len() > MAX_SIDES {
                // Never the one that is shown now.
                let oldest = copies.iter().position(|(held, _)| *held != self.side).unwrap_or(0);
                copies.remove(oldest);
            }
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

/// Decodes PNG files off the UI thread, `side` pixels wide, in the canonical
/// LumeOS superellipse squircle.
pub async fn decode_batch(paths: Vec<String>, side: u32) -> Decoded {
    let icons = tokio::task::spawn_blocking(move || {
        paths
            .into_iter()
            .filter_map(|p| {
                let img = image::open(&p).ok()?.into_rgba8();
                // The mask takes the mean of four pixels: past twice the size
                // it would skip some.
                let most = side * 2;
                let img = if img.width() > most || img.height() > most {
                    image::imageops::resize(&img, most, most, image::imageops::FilterType::Triangle)
                } else {
                    img
                };
                let (w, h) = img.dimensions();
                let masked = lume_ui::lume_icons::squircle_mask_rgba(img.as_raw(), w, h, side);
                Some((p, Handle::from_rgba(side, side, masked)))
            })
            .collect()
    })
    .await
    .unwrap_or_default();
    Decoded { side, icons }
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

        let one = |side| Decoded { side, icons: vec![("/a.png".into(), Handle::from_rgba(1, 1, vec![0; 4]))] };
        cache.insert_batch(one(0));
        assert!(cache.get("/a.png").is_some());
        assert!(cache.claim_missing(["/a.png"]).is_empty());
    }

    #[test]
    fn an_icon_is_kept_for_both_displays() {
        let icon = |side: u32| {
            let handle = Handle::from_rgba(1, 1, vec![side as u8; 4]);
            (handle.clone(), Decoded { side, icons: vec![("/a.png".into(), handle)] })
        };
        let mut cache = IconCache::default();
        assert!(cache.fit(144.2) && !cache.fit(143.8));
        assert_eq!(cache.claim_missing(["/a.png"]).len(), 1);
        let (large, decoded) = icon(144);
        cache.insert_batch(decoded);

        // On the other display: the one there is, until its own is decoded.
        assert!(cache.fit(96.0));
        assert_eq!(cache.get("/a.png"), Some(&large));
        assert_eq!(cache.claim_missing(["/a.png"]).len(), 1);
        let (small, decoded) = icon(96);
        cache.insert_batch(decoded);
        assert_eq!(cache.get("/a.png"), Some(&small));

        // And back, with nothing to do.
        assert!(cache.fit(144.0));
        assert_eq!(cache.get("/a.png"), Some(&large));
        assert!(cache.claim_missing(["/a.png"]).is_empty());
    }

    #[test]
    fn the_other_display_s_icons_never_push_out_those_shown() {
        let of = |side: u32| Decoded { side, icons: vec![("/a.png".into(), Handle::from_rgba(1, 1, vec![side as u8; 4]))] };
        let mut cache = IconCache::default();
        assert!(cache.fit(96.0));
        cache.insert_batch(of(96));
        assert_eq!(cache.claim_missing_at(144, ["/a.png"]), ["/a.png"]);
        assert!(cache.claim_missing_at(144, ["/a.png"]).is_empty(), "asked for once");
        cache.insert_batch(of(144));
        let shown = cache.get("/a.png").cloned();
        cache.insert_batch(of(200));
        assert_eq!(cache.get("/a.png").cloned(), shown);
        assert!(cache.claim_missing(["/a.png"]).is_empty(), "still there in its own size");
        // On the other display there is nothing to wait for.
        cache.insert_batch(of(144));
        assert!(cache.fit(144.0) && cache.claim_missing(["/a.png"]).is_empty());
    }
}
