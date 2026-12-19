// SPDX-License-Identifier: GPL-3.0-or-later
//! macOS-authentic pre-blurred opaque wallpaper backdrop for Launchpad.
//!
//! Instead of asking the Wayland compositor to Kawase-blur all 8.3M pixels of
//! a 4K fullscreen surface on every hover/keystroke frame, Launchpad decodes
//! the active wallpaper once off the UI thread, downscales it to a compact
//! buffer (`<= 480 px` max side, `< 0.5 MB` RGBA), applies a 3-pass separable
//! box blur (converging to a true Gaussian), and bakes the macOS Tahoe frosted
//! vibrancy veil + soft edge vignette + anti-banding Bayer dither directly into
//! an opaque (`alpha = 255`) texture.
//!
//! Cached by `(PathBuf, SystemTime, dark)`: subsequent opens reuse the GPU
//! texture instantly with zero CPU/disk work unless the wallpaper or theme
//! actually changed.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use cosmic::iced::widget::image::Handle;

/// Maximum pixel dimension along the longer axis of the blurred backdrop.
/// At 16:9 this yields `480×270` (~506 KB RGBA), which bilinear-upscales
/// silkily to 4K with zero visible aliasing once blurred.
pub const MAX_BACKDROP_SIDE: u32 = 480;

/// Number of separable box-blur passes (3 passes closely approximate Gaussian).
const BLUR_PASSES: usize = 3;

/// Base blur radius at [`MAX_BACKDROP_SIDE`] (~116 px equivalent sigma at 4K).
const BLUR_RADIUS_BASE: f32 = 14.0;

/// 4×4 Bayer ordered-dither matrix (values in `[0, 15]`) to eliminate 8-bit
/// banding across smooth blurred gradients on 4K displays.
const BAYER_4X4: [[f32; 4]; 4] = [
    [0.0, 8.0, 2.0, 10.0],
    [12.0, 4.0, 14.0, 6.0],
    [3.0, 11.0, 1.0, 9.0],
    [15.0, 7.0, 13.0, 5.0],
];

/// Cache key identifying a specific wallpaper file revision and color scheme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackdropKey {
    pub path: PathBuf,
    pub mtime: SystemTime,
    pub dark: bool,
}

/// Completed off-thread backdrop decode/blur result.
#[derive(Debug, Clone)]
pub struct BackdropResult {
    pub key: BackdropKey,
    pub handle: Option<Handle>,
}

/// Process-resident cache for the pre-blurred wallpaper backdrop.
#[derive(Default)]
pub struct BackdropCache {
    key: Option<BackdropKey>,
    handle: Option<Handle>,
    in_flight: Option<BackdropKey>,
}

impl BackdropCache {
    /// Returns the currently cached blurred backdrop handle, if available.
    pub fn handle(&self) -> Option<&Handle> {
        self.handle.as_ref()
    }

    /// Checks whether the backdrop needs to be recomputed for the current
    /// wallpaper and color scheme. Returns `Some(key)` when a background task
    /// should be spawned, or `None` if already cached, in-flight, or disabled.
    pub fn prepare(&mut self, dark: bool, blur_active: bool) -> Option<BackdropKey> {
        if !blur_active {
            self.in_flight = None;
            return None;
        }
        let Some(next) = resolve_wallpaper_key(dark) else {
            self.key = None;
            self.handle = None;
            self.in_flight = None;
            return None;
        };
        if self.key.as_ref() == Some(&next) || self.in_flight.as_ref() == Some(&next) {
            return None;
        }
        self.in_flight = Some(next.clone());
        Some(next)
    }

    /// Stores the completed backdrop if it still matches the latest request.
    pub fn finish(&mut self, result: BackdropResult) {
        if self.in_flight.as_ref() != Some(&result.key) {
            return;
        }
        self.in_flight = None;
        self.key = Some(result.key);
        self.handle = result.handle;
    }

    /// Releases the resident backdrop handle (called on idle exit / reload).
    pub fn clear(&mut self) {
        self.key = None;
        self.handle = None;
        self.in_flight = None;
    }
}

/// Resolves the active wallpaper path and modification time for `dark`.
///
/// Checks `lume_settings_core::wallpapers::read_status()` (which reads
/// `~/.config/hypr/wallpaper.conf` and `~/.config/lumeos/wallpaper`), then
/// falls back to the `"wallpaper"` field of `~/.config/lumeos/settings.json`.
pub fn resolve_wallpaper_key(dark: bool) -> Option<BackdropKey> {
    let path = resolve_wallpaper_path(dark)?;
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    Some(BackdropKey { path, mtime, dark })
}

fn resolve_wallpaper_path(dark: bool) -> Option<PathBuf> {
    let status = lume_settings_core::wallpapers::read_status();

    // 1. Per-scheme light/dark wallpaper when enabled.
    if status.per_scheme {
        let scheme_candidate = if dark { &status.dark } else { &status.light };
        if let Some(p) = existing_file(scheme_candidate) {
            return Some(p);
        }
    }

    // 2. Primary wallpaper path from wallpaper.conf / ~/.config/lumeos/wallpaper.
    if let Some(p) = existing_file(&status.current) {
        return Some(p);
    }

    // 3. Fallback: optional `"wallpaper"` key in ~/.config/lumeos/settings.json.
    if let Some(p) = read_settings_wallpaper() {
        return Some(p);
    }

    None
}

fn existing_file(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let p = expand_tilde(trimmed);
    p.is_file().then_some(p)
}

fn expand_tilde(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(raw)
}

fn read_settings_wallpaper() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    let config_dir = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(&home).join(".config"));
    let raw = std::fs::read_to_string(config_dir.join("lumeos/settings.json")).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let wp = val.get("wallpaper")?.as_str()?;
    existing_file(wp)
}

/// Decodes, downscales, blurs, and tints the wallpaper off the UI thread.
pub async fn load_blurred(key: BackdropKey) -> BackdropResult {
    let key_for_work = key.clone();
    let handle = tokio::task::spawn_blocking(move || build_backdrop_handle(&key_for_work.path, key_for_work.dark))
        .await
        .ok()
        .flatten();
    BackdropResult { key, handle }
}

fn build_backdrop_handle(path: &Path, dark: bool) -> Option<Handle> {
    let img = image::open(path).ok()?.into_rgba8();
    let (src_w, src_h) = img.dimensions();
    if src_w == 0 || src_h == 0 {
        return None;
    }
    let (dst_w, dst_h, rgba) = blur_and_tint_rgba(img.as_raw(), src_w, src_h, dark);
    Some(Handle::from_rgba(dst_w, dst_h, rgba))
}

/// Computes aspect-preserving target dimensions with longer side `<= max_side`.
pub fn target_dimensions(src_w: u32, src_h: u32, max_side: u32) -> (u32, u32) {
    let w = src_w.max(1);
    let h = src_h.max(1);
    let max_dim = w.max(h);
    if max_dim <= max_side {
        return (w, h);
    }
    let scale = max_side as f32 / max_dim as f32;
    let dst_w = ((w as f32 * scale).round() as u32).clamp(1, max_side);
    let dst_h = ((h as f32 * scale).round() as u32).clamp(1, max_side);
    (dst_w, dst_h)
}

/// Pure CPU pipeline: area-box downsample -> 3-pass separable box blur ->
/// macOS Tahoe vibrancy + frosted veil + soft vignette + ordered dither ->
/// 100% opaque RGBA8 buffer.
pub fn blur_and_tint_rgba(src_rgba: &[u8], src_w: u32, src_h: u32, dark: bool) -> (u32, u32, Vec<u8>) {
    let (dst_w, dst_h) = target_dimensions(src_w, src_h, MAX_BACKDROP_SIDE);
    let mut rgb = downsample_box_rgb_f32(src_rgba, src_w, src_h, dst_w, dst_h);

    let max_dim = dst_w.max(dst_h) as f32;
    let radius = ((max_dim / MAX_BACKDROP_SIDE as f32) * BLUR_RADIUS_BASE)
        .round()
        .clamp(2.0, 18.0) as usize;
    separable_box_blur_rgb(&mut rgb, dst_w as usize, dst_h as usize, radius, BLUR_PASSES);

    let out = apply_tahoe_frost(&rgb, dst_w as usize, dst_h as usize, dark);
    (dst_w, dst_h, out)
}

/// Fast single-pass area-averaging downsample directly from RGBA8 into planar
/// `[r, g, b]` `f32` triplets in `0.0..=255.0`.
fn downsample_box_rgb_f32(src_rgba: &[u8], src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Vec<[f32; 3]> {
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut out = vec![[0.0f32; 3]; dw * dh];

    if sw == dw && sh == dh {
        for (i, px) in out.iter_mut().enumerate() {
            let off = i * 4;
            if off + 2 < src_rgba.len() {
                *px = [src_rgba[off] as f32, src_rgba[off + 1] as f32, src_rgba[off + 2] as f32];
            }
        }
        return out;
    }

    for dy in 0..dh {
        let y0 = (dy * sh) / dh;
        let y1 = (((dy + 1) * sh) / dh).max(y0 + 1).min(sh);
        for dx in 0..dw {
            let x0 = (dx * sw) / dw;
            let x1 = (((dx + 1) * sw) / dw).max(x0 + 1).min(sw);
            let mut sr = 0u64;
            let mut sg = 0u64;
            let mut sb = 0u64;
            let mut count = 0u64;
            for sy in y0..y1 {
                let row_off = sy * sw * 4;
                for sx in x0..x1 {
                    let off = row_off + sx * 4;
                    if off + 2 < src_rgba.len() {
                        sr += src_rgba[off] as u64;
                        sg += src_rgba[off + 1] as u64;
                        sb += src_rgba[off + 2] as u64;
                        count += 1;
                    }
                }
            }
            if count > 0 {
                let inv = 1.0 / count as f32;
                out[dy * dw + dx] = [sr as f32 * inv, sg as f32 * inv, sb as f32 * inv];
            }
        }
    }
    out
}

/// O(1)-per-pixel sliding-window separable box blur in floating point (zero
/// integer drift across passes, edge-clamped so borders never darken).
fn separable_box_blur_rgb(buf: &mut [[f32; 3]], w: usize, h: usize, radius: usize, passes: usize) {
    if w <= 1 || h <= 1 || radius == 0 || passes == 0 {
        return;
    }
    let mut tmp = vec![[0.0f32; 3]; w * h];
    let win = (2 * radius + 1) as f32;
    let inv = 1.0 / win;

    for _ in 0..passes {
        // Horizontal pass: buf -> tmp
        for y in 0..h {
            let row = &buf[y * w..(y + 1) * w];
            let dst = &mut tmp[y * w..(y + 1) * w];
            let mut acc = [
                row[0][0] * (radius + 1) as f32,
                row[0][1] * (radius + 1) as f32,
                row[0][2] * (radius + 1) as f32,
            ];
            for k in 1..=radius {
                let p = row[k.min(w - 1)];
                acc[0] += p[0];
                acc[1] += p[1];
                acc[2] += p[2];
            }
            for x in 0..w {
                dst[x] = [acc[0] * inv, acc[1] * inv, acc[2] * inv];
                let add = row[(x + radius + 1).min(w - 1)];
                let sub = row[x.saturating_sub(radius)];
                acc[0] += add[0] - sub[0];
                acc[1] += add[1] - sub[1];
                acc[2] += add[2] - sub[2];
            }
        }

        // Vertical pass: tmp -> buf
        for x in 0..w {
            let first = tmp[x];
            let mut acc = [
                first[0] * (radius + 1) as f32,
                first[1] * (radius + 1) as f32,
                first[2] * (radius + 1) as f32,
            ];
            for k in 1..=radius {
                let p = tmp[k.min(h - 1) * w + x];
                acc[0] += p[0];
                acc[1] += p[1];
                acc[2] += p[2];
            }
            for y in 0..h {
                buf[y * w + x] = [acc[0] * inv, acc[1] * inv, acc[2] * inv];
                let add = tmp[(y + radius + 1).min(h - 1) * w + x];
                let sub = tmp[y.saturating_sub(radius) * w + x];
                acc[0] += add[0] - sub[0];
                acc[1] += add[1] - sub[1];
                acc[2] += add[2] - sub[2];
            }
        }
    }
}

/// Applies macOS Tahoe vibrancy boost, frosted dark/light scrim veil, gentle
/// radial vignette, and 4×4 Bayer dither, outputting an opaque RGBA8 buffer.
fn apply_tahoe_frost(rgb: &[[f32; 3]], w: usize, h: usize, dark: bool) -> Vec<u8> {
    let mut out = vec![255u8; w * h * 4];
    let inv_w = if w > 1 { 1.0 / (w - 1) as f32 } else { 0.0 };
    let inv_h = if h > 1 { 1.0 / (h - 1) as f32 } else { 0.0 };

    // Tahoe vibrancy parameters matching authentic macOS Launchpad material.
    let sat: f32 = if dark { 1.18 } else { 1.12 };
    let (veil_r, veil_g, veil_b, base_a, vig_a): (f32, f32, f32, f32, f32) = if dark {
        (14.0, 17.0, 24.0, 0.42, 0.14)
    } else {
        (235.0, 239.0, 247.0, 0.46, 0.10)
    };

    for y in 0..h {
        let ny = y as f32 * inv_h * 2.0 - 1.0;
        let ny2 = ny * ny;
        let bayer_row = BAYER_4X4[y & 3];
        for x in 0..w {
            let nx = x as f32 * inv_w * 2.0 - 1.0;
            let vig = ((nx * nx + ny2) * 0.5).clamp(0.0, 1.0);
            let a = base_a + vig_a * vig;
            let inv_a = 1.0 - a;

            let p = rgb[y * w + x];
            let luma = 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2];
            let vr = (luma + (p[0] - luma) * sat).clamp(0.0, 255.0);
            let vg = (luma + (p[1] - luma) * sat).clamp(0.0, 255.0);
            let vb = (luma + (p[2] - luma) * sat).clamp(0.0, 255.0);

            // Ordered dither in [-0.47, +0.47] to suppress 8-bit gradient banding.
            let dither = (bayer_row[x & 3] / 16.0 - 0.46875) * 0.95;

            let r = (vr * inv_a + veil_r * a + dither).clamp(0.0, 255.0).round() as u8;
            let g = (vg * inv_a + veil_g * a + dither).clamp(0.0, 255.0).round() as u8;
            let b = (vb * inv_a + veil_b * a + dither).clamp(0.0, 255.0).round() as u8;

            let off = (y * w + x) * 4;
            out[off] = r;
            out[off + 1] = g;
            out[off + 2] = b;
            out[off + 3] = 255;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_dimensions_preserves_aspect_and_caps_max_side() {
        assert_eq!(target_dimensions(3840, 2160, 480), (480, 270));
        assert_eq!(target_dimensions(2160, 3840, 480), (270, 480));
        assert_eq!(target_dimensions(3440, 1440, 480), (480, 201));
        assert_eq!(target_dimensions(320, 180, 480), (320, 180));
    }

    #[test]
    fn blur_and_tint_produces_opaque_smooth_frosted_output() {
        let (w, h) = (96u32, 54u32);
        let mut src = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let off = ((y * w + x) * 4) as usize;
                let v = if x < w / 2 { 20u8 } else { 235u8 };
                src[off] = v;
                src[off + 1] = v;
                src[off + 2] = v;
                src[off + 3] = 255;
            }
        }

        let (dw, dh, dark_out) = blur_and_tint_rgba(&src, w, h, true);
        assert_eq!((dw, dh), (w, h));
        assert_eq!(dark_out.len(), (dw * dh * 4) as usize);
        // Every pixel must be 100% opaque so the compositor can occlusion-cull.
        assert!(dark_out.chunks_exact(4).all(|px| px[3] == 255));

        // Midpoint along the former hard step edge must be smoothly blended.
        let mid_off = (((h / 2) * w + (w / 2)) * 4) as usize;
        let mid_r = dark_out[mid_off];
        assert!(mid_r > 35 && mid_r < 120, "expected smoothed dark midpoint, got {mid_r}");

        // Light mode frosted veil must be brighter than dark mode on identical source.
        let (_, _, light_out) = blur_and_tint_rgba(&src, w, h, false);
        assert!(light_out[mid_off] > dark_out[mid_off] + 60);
    }

    #[test]
    fn cache_deduplicates_and_discards_stale_results() {
        let mut cache = BackdropCache::default();
        let k1 = BackdropKey {
            path: PathBuf::from("/tmp/wp1.png"),
            mtime: SystemTime::UNIX_EPOCH,
            dark: true,
        };
        let k2 = BackdropKey {
            path: PathBuf::from("/tmp/wp2.png"),
            mtime: SystemTime::UNIX_EPOCH,
            dark: false,
        };
        cache.in_flight = Some(k2.clone());

        // Stale k1 completion must be ignored while k2 is in-flight.
        cache.finish(BackdropResult {
            key: k1,
            handle: Some(Handle::from_rgba(1, 1, vec![10, 20, 30, 255])),
        });
        assert!(cache.handle().is_none());
        assert_eq!(cache.in_flight.as_ref(), Some(&k2));

        // Matching k2 completion is accepted.
        cache.finish(BackdropResult {
            key: k2.clone(),
            handle: Some(Handle::from_rgba(1, 1, vec![200, 210, 220, 255])),
        });
        assert!(cache.handle().is_some());
        assert_eq!(cache.key.as_ref(), Some(&k2));
        assert!(cache.in_flight.is_none());
    }
}
