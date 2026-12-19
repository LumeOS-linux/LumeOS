// SPDX-License-Identifier: GPL-3.0-only

pub mod cache;
pub mod clipboard;
pub mod loader;
pub mod nav;

// Re-exports
pub use cache::{CachedImage, DEFAULT_MAX_FULL_BYTES, ImageCache};
pub use clipboard::{ClipboardImage, image_mime_type};
pub use loader::{
    LoadError, LoadedImage, is_animated_image, load_image, load_static_image, load_thumbnail,
    read_dpi,
};
pub use nav::{NavState, get_image_dir, is_supported_image, scan_dir};
