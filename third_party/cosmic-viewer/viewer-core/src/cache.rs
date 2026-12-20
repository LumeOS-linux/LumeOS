// SPDX-License-Identifier: GPL-3.0-only

use cosmic::widget::image::Handle;
use image::DynamicImage;
use lru::LruCache;
use std::{
    collections::HashSet,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// Default byte budget for cached full-resolution images (256 MiB).
/// The most recently inserted entry is always retained even if a single image
/// exceeds the budget so it can still be displayed.
pub const DEFAULT_MAX_FULL_BYTES: usize = 256 * 1024 * 1024;

fn handle_bytes(handle: &Handle) -> usize {
    match handle {
        Handle::Rgba { pixels, .. } => pixels.len(),
        Handle::Bytes(_, bytes) => bytes.len(),
        Handle::Path(_, _) => 0,
    }
}

#[derive(Clone)]
pub struct CachedImage {
    pub frames: Vec<Handle>,
    pub image: Arc<DynamicImage>,
    pub frame_delays: Vec<u32>,
    pub width: u32,
    pub height: u32,
}

impl CachedImage {
    /// Approximate heap bytes held by this entry's frames and source image.
    #[must_use]
    pub fn estimated_bytes(&self) -> usize {
        let frames_bytes = self
            .frames
            .iter()
            .map(handle_bytes)
            .fold(0usize, usize::saturating_add);
        frames_bytes.saturating_add(self.image.as_bytes().len())
    }
}

impl std::fmt::Debug for CachedImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedImage")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

struct FullEntry {
    image: CachedImage,
    bytes: usize,
}

struct FullCache {
    lru: LruCache<PathBuf, FullEntry>,
    total_bytes: usize,
    max_bytes: usize,
}

impl FullCache {
    fn new(capacity: NonZeroUsize, max_bytes: usize) -> Self {
        Self {
            lru: LruCache::new(capacity),
            total_bytes: 0,
            max_bytes,
        }
    }

    fn evict_to_fit(&mut self, incoming_bytes: usize) {
        let cap = self.lru.cap().get();
        while !self.lru.is_empty()
            && (self.lru.len() >= cap
                || self.total_bytes.saturating_add(incoming_bytes) > self.max_bytes)
        {
            if let Some((_, evicted)) = self.lru.pop_lru() {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.bytes);
            } else {
                break;
            }
        }
    }

    fn trim_to_budget(&mut self) {
        while self.lru.len() > 1 && self.total_bytes > self.max_bytes {
            if let Some((_, evicted)) = self.lru.pop_lru() {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.bytes);
            } else {
                break;
            }
        }
    }
}

#[derive(Clone)]
pub struct ImageCache {
    full_images: Arc<Mutex<FullCache>>,
    thumbnails: Arc<Mutex<LruCache<PathBuf, Handle>>>,
    pending: Arc<Mutex<HashSet<PathBuf>>>,
    pending_thumbnails: Arc<Mutex<HashSet<PathBuf>>>,
}

impl ImageCache {
    #[must_use]
    pub fn new(full_capacity: usize, thumbnail_capacity: usize) -> Self {
        // `max(1)` guarantees a non-zero capacity; the `unwrap_or` branch is
        // therefore unreachable and avoids a panicking path entirely.
        let full = NonZeroUsize::new(full_capacity.max(1)).unwrap_or(NonZeroUsize::MIN);
        let thumbnail = NonZeroUsize::new(thumbnail_capacity.max(1)).unwrap_or(NonZeroUsize::MIN);
        Self {
            full_images: Arc::new(Mutex::new(FullCache::new(full, DEFAULT_MAX_FULL_BYTES))),
            thumbnails: Arc::new(Mutex::new(LruCache::new(thumbnail))),
            pending: Arc::new(Mutex::new(HashSet::new())),
            pending_thumbnails: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    #[must_use]
    pub fn with_max_bytes(self, max_bytes: usize) -> Self {
        if let Ok(mut cache) = self.full_images.lock() {
            cache.max_bytes = max_bytes;
            cache.trim_to_budget();
        }
        self
    }

    #[must_use]
    pub fn with_defaults() -> Self {
        Self::new(20, 1000)
    }

    #[must_use]
    pub fn full_bytes(&self) -> usize {
        self.full_images
            .lock()
            .map_or(0, |cache| cache.total_bytes)
    }

    pub fn resize(&self, new_capacity: usize) {
        // `max(1)` guarantees a non-zero capacity; the `unwrap_or` branch is
        // therefore unreachable and avoids a panicking path entirely.
        let capacity = NonZeroUsize::new(new_capacity.max(1)).unwrap_or(NonZeroUsize::MIN);
        if let Ok(mut cache) = self.full_images.lock() {
            while cache.lru.len() > capacity.get() {
                if let Some((_, evicted)) = cache.lru.pop_lru() {
                    cache.total_bytes = cache.total_bytes.saturating_sub(evicted.bytes);
                } else {
                    break;
                }
            }
            cache.lru.resize(capacity);
        }
    }

    #[must_use]
    pub fn contains_full(&self, path: &Path) -> bool {
        self.full_images
            .lock()
            .is_ok_and(|cache| cache.lru.contains(path))
    }

    #[must_use]
    pub fn get_full(&self, path: &PathBuf) -> Option<CachedImage> {
        self.full_images
            .lock()
            .ok()?
            .lru
            .get(path)
            .map(|entry| entry.image.clone())
    }

    pub fn insert_full(&self, path: PathBuf, image: CachedImage) {
        self.clear_pending(&path);
        let bytes = image.estimated_bytes();
        if let Ok(mut cache) = self.full_images.lock() {
            if let Some(old) = cache.lru.pop(&path) {
                cache.total_bytes = cache.total_bytes.saturating_sub(old.bytes);
            }
            cache.evict_to_fit(bytes);
            cache.lru.put(path, FullEntry { image, bytes });
            cache.total_bytes = cache.total_bytes.saturating_add(bytes);
        }
    }

    pub fn remove_full(&self, path: &PathBuf) {
        if let Ok(mut cache) = self.full_images.lock()
            && let Some(removed) = cache.lru.pop(path)
        {
            cache.total_bytes = cache.total_bytes.saturating_sub(removed.bytes);
        }
    }

    #[must_use]
    pub fn get_thumbnail(&self, path: &PathBuf) -> Option<Handle> {
        self.thumbnails.lock().ok()?.get(path).cloned()
    }

    pub fn insert_thumbnail(&self, path: PathBuf, handle: Handle) {
        self.clear_pending_thumbnail(&path);
        if let Ok(mut cache) = self.thumbnails.lock() {
            cache.put(path, handle);
        }
    }

    pub fn remove_thumbnail(&self, path: &PathBuf) {
        if let Ok(mut cache) = self.thumbnails.lock() {
            cache.pop(path);
        }
    }

    #[must_use]
    pub fn pending_thumbnail_count(&self) -> usize {
        self.pending_thumbnails.lock().map_or(0, |set| set.len())
    }

    #[must_use]
    pub fn is_thumbnail_pending(&self, path: &PathBuf) -> bool {
        self.pending_thumbnails
            .lock()
            .is_ok_and(|set| set.contains(path))
    }

    pub fn set_thumbnail_pending(&self, path: PathBuf) {
        if let Ok(mut set) = self.pending_thumbnails.lock() {
            set.insert(path);
        }
    }

    pub fn clear_pending_thumbnail(&self, path: &PathBuf) {
        if let Ok(mut set) = self.pending_thumbnails.lock() {
            set.remove(path);
        }
    }

    #[must_use]
    pub fn is_pending(&self, path: &PathBuf) -> bool {
        self.pending.lock().is_ok_and(|set| set.contains(path))
    }

    pub fn set_pending(&self, path: PathBuf) {
        if let Ok(mut set) = self.pending.lock() {
            set.insert(path);
        }
    }

    pub fn clear_pending(&self, path: &PathBuf) {
        if let Ok(mut set) = self.pending.lock() {
            set.remove(path);
        }
    }

    pub fn clear_thumbnails(&self) {
        if let Ok(mut cache) = self.thumbnails.lock() {
            cache.clear();
        }
        if let Ok(mut set) = self.pending_thumbnails.lock() {
            set.clear();
        }
    }

    pub fn clear(&self) {
        if let Ok(mut cache) = self.full_images.lock() {
            cache.lru.clear();
            cache.total_bytes = 0;
        }

        if let Ok(mut cache) = self.thumbnails.lock() {
            cache.clear();
        }

        if let Ok(mut set) = self.pending.lock() {
            set.clear();
        }

        if let Ok(mut set) = self.pending_thumbnails.lock() {
            set.clear();
        }
    }
}

impl Default for ImageCache {
    fn default() -> Self {
        Self::with_defaults()
    }
}
