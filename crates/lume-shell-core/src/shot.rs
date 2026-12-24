// SPDX-License-Identifier: GPL-3.0-or-later
//! Native screenshot capture, cropping, encoding, OCR and reporting.
//!
//! Port of `lumeos/common/Shot.qml`, `scripts/screenshot.sh`, and
//! `flashshot/shot/src/main.rs`:
//! - [`freeze`] queries live Hyprland monitors and clients over the socket,
//!   freezes every awake output in parallel with `grim -t ppm`, decodes each
//!   frame to RGBA for the selector overlay, and builds top-most-first window
//!   hover targets per output in logical pixels.
//! - [`take_copy`] crops the frozen PPM at physical pixels (so HiDPI / scale-2
//!   outputs keep full sharpness), encodes a fast PNG (`png::Compression::Fast`),
//!   copies it with `wl-copy --type image/png` in its own process group, saves
//!   it into the screenshot folder, cleans up the session directory, and posts
//!   the notification matching `Shot.qml`'s `report()`.
//! - [`take_ocr`] crops, converts to grayscale, upscales 200% when `k < 1.5`,
//!   runs `tesseract`, copies the recognized text, and reports it.
//! - [`take_annotate`] (stage E2a bridge until the native markup editor) writes
//!   the cropped PNG in the session directory, runs `flashshot -i <png>`, and
//!   reports its saved path.
//!
//! Zero cost at rest: no background tasks, no timers, no files kept outside an
//! active session.

use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Read};
use std::os::unix::fs::{DirBuilderExt, FileExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use serde::Deserialize;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use crate::{detached, hypr, monitors, notifications};

/// Timestamps of a capture's steps, for measuring it: one line per step,
/// `<CLOCK_MONOTONIC ms> <tag> <detail>`, appended to `$LUME_SHOT_TRACE`.
/// Without the variable nothing is opened or formatted.
pub mod trace {
    use std::fmt::Display;
    use std::io::Write;
    use std::sync::{Mutex, OnceLock};

    static FILE: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();

    fn file() -> Option<&'static Mutex<std::fs::File>> {
        FILE.get_or_init(|| {
            let path = std::env::var_os("LUME_SHOT_TRACE")?;
            std::fs::OpenOptions::new().create(true).append(true).open(path).ok().map(Mutex::new)
        })
        .as_ref()
    }

    pub fn on() -> bool {
        file().is_some()
    }

    /// Milliseconds on the monotonic clock (what `Instant` and Python's
    /// `time.monotonic()` read).
    pub fn now_ms() -> f64 {
        let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
        t.tv_sec as f64 * 1000.0 + t.tv_nsec as f64 / 1e6
    }

    pub fn mark(tag: &str, detail: impl Display) {
        let Some(file) = file() else { return };
        let line = format!("{:.3} {tag} {detail}\n", now_ms());
        if let Ok(mut f) = file.lock() {
            let _ = f.write_all(line.as_bytes());
        }
    }
}

/// Monotonic session counter for unique runtime session directories.
static SESSION_SERIAL: AtomicU64 = AtomicU64::new(0);
/// Monotonic clipboard claim counter: the newest take owns the clipboard.
static CLIP_SERIAL: AtomicU64 = AtomicU64::new(0);

/// Timeout for one output's `grim` freeze (matches `screenshot.sh`).
const GRIM_TIMEOUT: Duration = Duration::from_secs(3);
/// Timeout for `wl-copy` to register the selection and fork.
const WL_COPY_TIMEOUT: Duration = Duration::from_secs(5);
/// Timeout for `tesseract` OCR.
const OCR_TIMEOUT: Duration = Duration::from_secs(30);
/// Age after which stale `s-*` / `c-*.png` entries in the runtime dir are reaped.
const STALE_AGE: Duration = Duration::from_secs(120);

/// What a screenshot session does when a region or target is taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Crop, copy PNG to clipboard, and save to `save_dir`.
    Copy,
    /// Crop to a PNG and open it in the annotation editor (`flashshot` bridge in E2a).
    Annotate,
    /// Crop, run OCR with `tesseract`, and copy the recognized text.
    Ocr,
}

/// Screenshot configuration matching `Config.qml`'s `screenshot` object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Folder where screenshots are saved (`~/Pictures/Screenshots`).
    pub save_dir: PathBuf,
    /// Whether every copy shot is saved to `save_dir`.
    pub save: bool,
    /// When true, every drag/click stops in the adjust phase before taking.
    pub confirm: bool,
    /// Show a notification on plain successes (failures always show as critical).
    pub preview: bool,
    /// Toast timeout in milliseconds.
    pub preview_timeout_ms: u32,
    /// Extra logical pixels around clicked windows (`0` = window box only).
    pub window_padding: i32,
    /// Draw crosshair aim lines while hovering in select phase.
    pub aim_lines: bool,
    /// Tesseract language list (e.g. `"por+eng"`).
    pub ocr_langs: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            save_dir: home_dir().join("Pictures/Screenshots"),
            save: true,
            confirm: false,
            preview: false,
            preview_timeout_ms: 4000,
            window_padding: 0,
            aim_lines: true,
            ocr_langs: "por+eng".to_string(),
        }
    }
}

/// Logical-pixel rectangle relative to its output's top-left corner.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    /// Creates a new logical rectangle.
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// Right edge (`x + w`).
    pub fn right(self) -> f32 {
        self.x + self.w
    }

    /// Bottom edge (`y + h`).
    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    /// Half-open hit test `[x, x + w) × [y, y + h)` matching `Shot.qml`'s `targetAt`.
    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }

    /// Closed hit test `[x, x + w] × [y, y + h]` matching `SelectorWindow.qml`'s `inside`.
    pub fn contains_inclusive(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

/// Physical capture-pixel rectangle inside a frozen PPM frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PhysRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// A hoverable window target on an output, in output-relative logical pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub rect: Rect,
    pub title: String,
    pub app_id: String,
    pub rank: u8,
    pub focus: i32,
}

/// Live output metadata gathered from Hyprland for a screenshot session.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputInfo {
    /// Wayland connector name (e.g. `"HDMI-A-1"`, `"DP-2"`, `"eDP-1"`).
    pub name: String,
    /// Human monitor label for `"Screen · <label>"` (matches `Hypr.monitorName`).
    pub label: String,
    /// Logical width in compositor coordinates (after scale and rotation).
    pub logical_w: f32,
    /// Logical height in compositor coordinates (after scale and rotation).
    pub logical_h: f32,
    /// Output scale factor.
    pub scale: f32,
    /// True when Hyprland reports this monitor as focused.
    pub focused: bool,
}

/// One output's frozen capture: its RGBA pixels and hover targets.
#[derive(Clone)]
pub struct FrozenFrame {
    pub output: OutputInfo,
    /// Physical capture width.
    pub width: u32,
    /// Physical capture height.
    pub height: u32,
    /// Capture pixels per logical pixel (`width / output.logical_w`).
    pub k: f32,
    /// Opaque RGBA8888 pixels (`width * height * 4` bytes): the image the
    /// selector shows, and what a take crops, without a copy.
    pub rgba: Bytes,
    /// Visible window targets on this output, top-most first.
    pub targets: Vec<Target>,
}

impl fmt::Debug for FrozenFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrozenFrame")
            .field("output", &self.output)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("k", &self.k)
            .field("rgba_len", &self.rgba.len())
            .field("targets", &self.targets.len())
            .finish()
    }
}

/// Result of freezing every live output for a screenshot session.
#[derive(Debug, Clone)]
pub struct Session {
    /// Temporary session directory (the annotate crop; `grim`'s PPMs when the
    /// compositor cannot copy outputs in process, gone once decoded).
    pub dir: PathBuf,
    /// Successfully captured and decoded outputs.
    pub frames: Vec<FrozenFrame>,
    /// Connector name of the focused output (takes exclusive keyboard focus).
    pub focused_output: String,
    /// True when `tesseract` was found on `PATH`.
    pub ocr_available: bool,
}

/// Parameters for cropping and exporting a captured region.
#[derive(Debug, Clone)]
pub struct TakeRequest {
    /// Session directory to delete once the crop is out.
    pub session_dir: PathBuf,
    /// The frozen output's RGBA pixels ([`FrozenFrame::rgba`]).
    pub pixels: Bytes,
    pub frame_w: u32,
    pub frame_h: u32,
    /// Crop rectangle in physical capture pixels.
    pub phys: PhysRect,
    /// Capture pixels per logical pixel of the source output.
    pub k: f32,
    /// File-name tag (`"region"`, window `app_id`, or output name).
    pub tag: String,
}

/// Notification payload matching `Shot.qml`'s `report()`.
#[derive(Debug, Clone, PartialEq)]
pub enum Report {
    Image {
        path: PathBuf,
        w: u32,
        h: u32,
        lw: f32,
        lh: f32,
        saved: bool,
        copied: bool,
    },
    Text {
        text: String,
        copied: bool,
    },
    Error(String),
}

// ===== Paths and environment =====

fn home_dir() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// Runtime directory holding transient screenshot sessions (`$XDG_RUNTIME_DIR/lume-shot`).
pub fn run_dir() -> PathBuf {
    let base = std::env::var("XDG_RUNTIME_DIR")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/tmp".to_string());
    PathBuf::from(base).join("lume-shot")
}

/// True when `path` is a runtime-directory copy rather than a saved screenshot.
pub fn is_runtime_file(path: &Path) -> bool {
    path.starts_with(run_dir())
}

/// Checks whether `tesseract` is executable on `PATH` without spawning a process.
pub fn has_tesseract() -> bool {
    let Some(paths) = std::env::var_os("PATH") else { return false };
    std::env::split_paths(&paths).any(|dir| {
        let p = dir.join("tesseract");
        fs::metadata(&p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
    })
}

fn wayland_display_tag() -> String {
    let wd = std::env::var("WAYLAND_DISPLAY")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "wayland-0".to_string());
    wd.replace('/', "_")
}

fn flashshot_path() -> PathBuf {
    home_dir().join(".local/bin/flashshot")
}

/// Removes a screenshot session directory, ignoring errors.
pub fn cleanup_dir(dir: &Path) {
    if !dir.as_os_str().is_empty() {
        let _ = fs::remove_dir_all(dir);
    }
}

/// Removes `.ppm` frame captures in `dir` once `crop.png` has been written.
fn remove_ppms(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("ppm") {
            let _ = fs::remove_file(&path);
        }
    }
}

fn ensure_private_dir(path: &Path) -> std::io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// Reaps stale `s-*` directories and `c-*.png` temporary files older than 2 minutes.
fn prune_stale_runtime(base: &Path) {
    let Ok(entries) = fs::read_dir(base) else { return };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let is_temp = name.starts_with("s-") || (name.starts_with("c-") && name.ends_with(".png"));
        if !is_temp {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let Ok(modified) = meta.modified() else { continue };
        if now.duration_since(modified).is_ok_and(|age| age > STALE_AGE) {
            let p = entry.path();
            if meta.is_dir() {
                let _ = fs::remove_dir_all(p);
            } else {
                let _ = fs::remove_file(p);
            }
        }
    }
}

// ===== Pure geometry, PPM, PNG, naming and target helpers =====

/// Snaps a logical coordinate onto the capture pixel grid (`1 / k`).
pub fn snap(v: f32, k: f32) -> f32 {
    if k > 0.0 && k.is_finite() { (v * k).round() / k } else { v.round() }
}

/// Converts a logical selection rectangle to physical capture pixels by rounding
/// its edges (not its width/height), clamped to `[0, frame_w] × [0, frame_h]`.
///
/// Returns `None` if the resulting crop is empty.
pub fn crop_geometry(rect: Rect, k: f32, frame_w: u32, frame_h: u32) -> Option<PhysRect> {
    if !k.is_finite() || k <= 0.0 || frame_w == 0 || frame_h == 0 {
        return None;
    }
    let px0 = (rect.x * k).round().max(0.0) as u32;
    let py0 = (rect.y * k).round().max(0.0) as u32;
    let px1 = ((rect.x + rect.w) * k).round().max(0.0) as u32;
    let py1 = ((rect.y + rect.h) * k).round().max(0.0) as u32;
    let x = px0.min(frame_w);
    let y = py0.min(frame_h);
    let w = px1.min(frame_w).saturating_sub(x);
    let h = py1.min(frame_h).saturating_sub(y);
    if w == 0 || h == 0 { None } else { Some(PhysRect { x, y, w, h }) }
}

/// Parses a binary 8-bit `P6` PPM header, returning `(width, height, pixel_data_offset)`.
pub fn ppm_header(bytes: &[u8]) -> Result<(u32, u32, usize), String> {
    let mut i = 0usize;
    let mut tokens: [&[u8]; 4] = [&[]; 4];
    for slot in &mut tokens {
        // Skip ASCII whitespace and `# ... \n` comments before each header token.
        loop {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'#' {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            } else {
                break;
            }
        }
        let start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'#' {
            i += 1;
        }
        if start == i {
            return Err("truncated PPM header".to_string());
        }
        *slot = &bytes[start..i];
    }
    if tokens[0] != b"P6" {
        return Err("not a P6 PPM".to_string());
    }
    let parse_u32 = |b: &[u8], what: &str| -> Result<u32, String> {
        std::str::from_utf8(b)
            .map_err(|_| format!("invalid PPM {what}"))?
            .parse::<u32>()
            .map_err(|_| format!("invalid PPM {what}"))
    };
    let w = parse_u32(tokens[1], "width")?;
    let h = parse_u32(tokens[2], "height")?;
    let maxval = parse_u32(tokens[3], "maxval")?;
    if w == 0 || h == 0 {
        return Err("empty PPM dimensions".to_string());
    }
    if maxval != 255 {
        return Err(format!("not an 8-bit PPM (maxval {maxval})"));
    }
    // Exactly one ASCII whitespace byte separates maxval from raw RGB pixels.
    if i >= bytes.len() || !bytes[i].is_ascii_whitespace() {
        return Err("missing whitespace after PPM maxval".to_string());
    }
    Ok((w, h, i + 1))
}

/// Decodes a binary `P6` PPM buffer into `(width, height, rgba8888)`.
pub fn decode_ppm_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let (w, h, offset) = ppm_header(bytes)?;
    let pixels = (w as usize)
        .checked_mul(h as usize)
        .ok_or_else(|| "PPM dimensions overflow".to_string())?;
    let rgb_len = pixels.checked_mul(3).ok_or_else(|| "PPM byte length overflow".to_string())?;
    let end = offset.checked_add(rgb_len).ok_or_else(|| "PPM offset overflow".to_string())?;
    if bytes.len() < end {
        return Err(format!("truncated PPM payload: expected {end} bytes, got {}", bytes.len()));
    }
    let rgba_len = pixels.checked_mul(4).ok_or_else(|| "RGBA byte length overflow".to_string())?;
    let mut rgba = vec![255u8; rgba_len];
    for (src, dst) in bytes[offset..end].chunks_exact(3).zip(rgba.chunks_exact_mut(4)) {
        dst[0] = src[0];
        dst[1] = src[1];
        dst[2] = src[2];
    }
    Ok((w, h, rgba))
}

/// Reads only the rows covered by `rect` from a `P6` PPM file on disk, returning
/// contiguous `rect.w × rect.h` RGB888 bytes (ported from `flashshot-shot`).
pub fn crop_ppm_rgb(ppm: &Path, rect: PhysRect) -> Result<Vec<u8>, String> {
    let file = File::open(ppm).map_err(|e| format!("opening {}: {e}", ppm.display()))?;
    let mut head = [0u8; 256];
    let n = file.read_at(&mut head, 0).map_err(|e| format!("reading PPM header: {e}"))?;
    let (fw, fh, data_at) = ppm_header(&head[..n])?;
    let data_at = data_at as u64;
    if rect.w == 0
        || rect.h == 0
        || rect.x.checked_add(rect.w).is_none_or(|e| e > fw)
        || rect.y.checked_add(rect.h).is_none_or(|e| e > fh)
    {
        return Err(format!(
            "{}x{}+{}+{} is outside the {fw}x{fh} frame",
            rect.w, rect.h, rect.x, rect.y
        ));
    }

    let row = rect.w as usize * 3;
    let total = row
        .checked_mul(rect.h as usize)
        .ok_or_else(|| "crop buffer size overflow".to_string())?;
    let mut pixels = vec![0u8; total];
    let stride = fw as u64 * 3;
    if rect.w == fw {
        file.read_exact_at(&mut pixels, data_at + rect.y as u64 * stride)
            .map_err(|e| format!("reading PPM rows: {e}"))?;
    } else {
        for (i, line) in pixels.chunks_exact_mut(row).enumerate() {
            let at = data_at + (rect.y as u64 + i as u64) * stride + rect.x as u64 * 3;
            file.read_exact_at(line, at).map_err(|e| format!("reading PPM row {i}: {e}"))?;
        }
    }
    Ok(pixels)
}

/// Copies `rect` out of a frozen output's RGBA pixels as contiguous RGB888.
pub fn crop_rgba_rgb(pixels: &[u8], fw: u32, fh: u32, rect: PhysRect) -> Result<Vec<u8>, String> {
    if rect.w == 0
        || rect.h == 0
        || rect.x.checked_add(rect.w).is_none_or(|e| e > fw)
        || rect.y.checked_add(rect.h).is_none_or(|e| e > fh)
        || (fw as usize).checked_mul(fh as usize).and_then(|n| n.checked_mul(4)).is_none_or(|n| pixels.len() < n)
    {
        return Err(format!("{}x{}+{}+{} is outside the {fw}x{fh} frame", rect.w, rect.h, rect.x, rect.y));
    }
    let stride = fw as usize * 4;
    let mut out = Vec::with_capacity(rect.w as usize * rect.h as usize * 3);
    for y in rect.y..rect.y + rect.h {
        let at = y as usize * stride + rect.x as usize * 4;
        for p in pixels[at..at + rect.w as usize * 4].chunks_exact(4) {
            out.extend_from_slice(&p[..3]);
        }
    }
    Ok(out)
}

/// Encodes contiguous RGB888 pixels to a PNG file using `png::Compression::Fast`.
pub fn encode_png_rgb(pixels: &[u8], w: u32, h: u32, out: &Path) -> Result<(), String> {
    let file = File::create(out).map_err(|e| format!("creating {}: {e}", out.display()))?;
    let writer = BufWriter::with_capacity(1 << 20, file);
    let mut enc = png::Encoder::new(writer, w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    let mut png_writer = enc.write_header().map_err(|e| format!("writing PNG header: {e}"))?;
    png_writer
        .write_image_data(pixels)
        .map_err(|e| format!("writing PNG data: {e}"))?;
    png_writer.finish().map_err(|e| format!("finishing PNG: {e}"))
}

/// Crops `rect` from `ppm` and writes it as a fast-compressed PNG at `png_path`.
pub fn crop_ppm_to_png(ppm: &Path, rect: PhysRect, png_path: &Path) -> Result<(), String> {
    let pixels = crop_ppm_rgb(ppm, rect)?;
    encode_png_rgb(&pixels, rect.w, rect.h, png_path)
}

/// Converts RGB888 to 8-bit grayscale (Rec.709 luminance) and optionally scales
/// 200% with bilinear interpolation for `tesseract` on `k < 1.5` outputs.
pub fn rgb_to_gray_resized(rgb: &[u8], w: u32, h: u32, scale_2x: bool) -> (u32, u32, Vec<u8>) {
    let wu = w as usize;
    let hu = h as usize;
    let mut gray = Vec::with_capacity(wu * hu);
    for px in rgb.chunks_exact(3) {
        let luma = (54 * px[0] as u32 + 183 * px[1] as u32 + 19 * px[2] as u32 + 128) >> 8;
        gray.push(luma as u8);
    }
    if !scale_2x || w == 0 || h == 0 {
        return (w, h, gray);
    }
    let dw = wu * 2;
    let dh = hu * 2;
    let mut out = vec![0u8; dw * dh];
    let max_x = wu - 1;
    let max_y = hu - 1;
    for dy in 0..dh {
        // Pixel-center mapping: (dy + 0.5) / 2 - 0.5 = (2*dy - 1) / 4.
        let sy4 = dy as isize * 2 - 1;
        let y0 = (sy4.div_euclid(4)).clamp(0, max_y as isize) as usize;
        let y1 = (y0 + 1).min(max_y);
        let wy = if sy4 < 0 || y0 == y1 { 0u32 } else { sy4.rem_euclid(4) as u32 };
        let wy0 = 4 - wy;
        let row0 = &gray[y0 * wu..(y0 + 1) * wu];
        let row1 = &gray[y1 * wu..(y1 + 1) * wu];
        let dst = &mut out[dy * dw..(dy + 1) * dw];
        for dx in 0..dw {
            let sx4 = dx as isize * 2 - 1;
            let x0 = (sx4.div_euclid(4)).clamp(0, max_x as isize) as usize;
            let x1 = (x0 + 1).min(max_x);
            let wx = if sx4 < 0 || x0 == x1 { 0u32 } else { sx4.rem_euclid(4) as u32 };
            let wx0 = 4 - wx;
            let top = row0[x0] as u32 * wx0 + row0[x1] as u32 * wx;
            let bot = row1[x0] as u32 * wx0 + row1[x1] as u32 * wx;
            dst[dx] = ((top * wy0 + bot * wy + 8) >> 4) as u8;
        }
    }
    (dw as u32, dh as u32, out)
}

fn encode_png_gray_bytes(gray: &[u8], w: u32, h: u32) -> Result<Vec<u8>, String> {
    let mut buf = Vec::with_capacity((w as usize * h as usize) / 2 + 1024);
    {
        let mut enc = png::Encoder::new(&mut buf, w, h);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut writer = enc.write_header().map_err(|e| format!("writing gray PNG header: {e}"))?;
        writer
            .write_image_data(gray)
            .map_err(|e| format!("writing gray PNG data: {e}"))?;
        writer.finish().map_err(|e| format!("finishing gray PNG: {e}"))?;
    }
    Ok(buf)
}

/// Sanitizes a screenshot file-name tag identically to `Shot.qml`'s `safeTag()`.
pub fn safe_tag(tag: &str) -> String {
    // Strip `chrome-<site>__-<profile>` down to `<site>` (matching `/^chrome-(.+?)__.*$/`).
    let stripped = match tag.strip_prefix("chrome-") {
        Some(rest) => match rest.find("__") {
            Some(idx) if idx > 0 => &rest[..idx],
            _ => tag,
        },
        None => tag,
    };
    let mut collapsed = String::with_capacity(stripped.len());
    let mut in_dash = false;
    for ch in stripped.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            collapsed.push(ch);
            in_dash = false;
        } else if !in_dash {
            collapsed.push('-');
            in_dash = true;
        }
    }
    let trimmed = collapsed.trim_start_matches(['-', '.']).trim_end_matches('-');
    let truncated = &trimmed[..trimmed.len().min(32)];
    if truncated.is_empty() { "region".to_string() } else { truncated.to_string() }
}

/// Builds a screenshot filename stem (`YYYY-MM-DD-HHmmss_<safeTag>`).
pub fn make_stem(timestamp: &str, tag: &str) -> String {
    format!("{timestamp}_{}", safe_tag(tag))
}

/// Local wall-clock timestamp formatted as `YYYY-MM-DD-HHmmss` (`Shot.qml`).
pub fn now_timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as libc::time_t)
        .unwrap_or(0);
    // SAFETY: `tm` is POD and `localtime_r` is thread-safe.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::localtime_r(&secs, &mut tm);
    }
    format!(
        "{:04}-{:02}-{:02}-{:02}{:02}{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec,
    )
}

/// Atomically reserves the first free `<dir>/<stem>[-N].png` file (`O_CREAT | O_EXCL`).
pub fn reserve_png_path(dir: &Path, stem: &str) -> std::io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    for i in 0..1000u32 {
        let name = if i == 0 { format!("{stem}.png") } else { format!("{stem}-{i}.png") };
        let path = dir.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "too many screenshots with the same stem"))
}

// ===== Hyprland monitor & client target parsing (Shot.qml buildTargets / targetAt) =====

fn null_as_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

#[derive(Debug, Default, Deserialize)]
struct RawWsRef {
    #[serde(default, deserialize_with = "null_as_default")]
    name: String,
}

#[derive(Debug, Deserialize)]
struct RawMonitor {
    #[serde(default, deserialize_with = "null_as_default")]
    id: i64,
    #[serde(default, deserialize_with = "null_as_default")]
    name: String,
    #[serde(default, deserialize_with = "null_as_default")]
    description: String,
    #[serde(default, deserialize_with = "null_as_default")]
    x: i32,
    #[serde(default, deserialize_with = "null_as_default")]
    y: i32,
    #[serde(default, deserialize_with = "null_as_default")]
    width: u32,
    #[serde(default, deserialize_with = "null_as_default")]
    height: u32,
    #[serde(default, deserialize_with = "null_as_default")]
    scale: f64,
    #[serde(default, deserialize_with = "null_as_default")]
    transform: u8,
    #[serde(default, deserialize_with = "null_as_default")]
    focused: bool,
    #[serde(rename = "dpmsStatus", default)]
    dpms_status: Option<bool>,
    #[serde(default, deserialize_with = "null_as_default")]
    disabled: bool,
    #[serde(rename = "activeWorkspace", default, deserialize_with = "null_as_default")]
    active_workspace: RawWsRef,
    #[serde(rename = "specialWorkspace", default, deserialize_with = "null_as_default")]
    special_workspace: RawWsRef,
}

#[derive(Debug, Deserialize)]
struct RawClient {
    #[serde(default)]
    at: Option<[i32; 2]>,
    #[serde(default)]
    size: Option<[i32; 2]>,
    #[serde(default)]
    mapped: Option<bool>,
    #[serde(default, deserialize_with = "null_as_default")]
    hidden: bool,
    #[serde(default, deserialize_with = "null_as_default")]
    floating: bool,
    #[serde(default, deserialize_with = "null_as_default")]
    pinned: bool,
    #[serde(default)]
    monitor: Option<i64>,
    #[serde(default)]
    fullscreen: Value,
    #[serde(rename = "allowedOverFullscreen", default, deserialize_with = "null_as_default")]
    allowed_over_fullscreen: bool,
    #[serde(default, deserialize_with = "null_as_default")]
    class: String,
    #[serde(default, deserialize_with = "null_as_default")]
    title: String,
    #[serde(default, deserialize_with = "null_as_default")]
    workspace: RawWsRef,
    #[serde(rename = "focusHistoryID", default)]
    focus_history_id: Option<i32>,
}

impl RawClient {
    fn is_fullscreen(&self) -> bool {
        match &self.fullscreen {
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_i64().is_some_and(|v| v > 0),
            _ => false,
        }
    }
}

/// Built-in panel connector names (`Hypr.qml` `isBuiltIn`).
fn is_built_in(name: &str) -> bool {
    name.split('-').any(|seg| {
        seg.eq_ignore_ascii_case("edp")
            || seg.eq_ignore_ascii_case("lvds")
            || seg.eq_ignore_ascii_case("dsi")
    })
}

/// A short name of an output: the first word of what the monitor says it is.
fn monitor_display_name(name: &str, description: &str) -> String {
    if is_built_in(name) {
        return "laptop".to_string();
    }
    let first = description.split_whitespace().next().unwrap_or("");
    let src = if first.is_empty() { name } else { first };
    src.chars().take(8).collect()
}

/// Two outputs that would be called the same say their connector too.
fn tell_apart(outputs: &mut [OutputInfo]) {
    let said: Vec<String> = outputs.iter().map(|o| o.label.clone()).collect();
    for o in outputs {
        if said.iter().filter(|label| **label == o.label).count() > 1 {
            o.label = format!("{} {}", o.label, o.name);
        }
    }
}

/// Chrome `--app` windows inherit another launcher's `--class` on normal browser
/// windows; detect normal Chrome windows by their title (`Hypr.qml` `appId`).
fn resolve_app_id(title: &str, class: &str) -> String {
    let is_chrome = title.ends_with(" - Google Chrome")
        || title
            .rsplit_once(" - Google Chrome (")
            .is_some_and(|(_, tail)| tail.ends_with(')') && tail.len() > 1);
    if is_chrome { "google-chrome".to_string() } else { class.to_string() }
}

fn parse_entries<T: serde::de::DeserializeOwned>(json: &str) -> Result<Vec<T>, String> {
    let list: Vec<Value> = serde_json::from_str(json).map_err(|e| format!("invalid Hyprland JSON: {e}"))?;
    Ok(list.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect())
}

/// Parses Hyprland `j/monitors` and `j/clients` JSON into awake outputs and
/// top-most-first logical hover targets per output (`Shot.qml`'s `buildTargets`).
pub fn parse_targets(
    monitors_json: &str,
    clients_json: &str,
    window_padding: i32,
) -> Result<(Vec<OutputInfo>, HashMap<String, Vec<Target>>), String> {
    let raw_monitors: Vec<RawMonitor> = parse_entries(monitors_json)?;
    let raw_clients: Vec<RawClient> = parse_entries(clients_json)?;

    let mut outputs = Vec::new();
    let mut targets_map: HashMap<String, Vec<Target>> = HashMap::new();
    let pad = window_padding as f32;

    for m in &raw_monitors {
        if m.disabled || m.dpms_status == Some(false) || m.name.is_empty() || m.name == "FALLBACK" {
            continue;
        }
        let scale = monitors::snap_scale(if m.scale.is_finite() && m.scale > 0.0 { m.scale } else { 1.0 });
        let (lw_i, lh_i) = if m.width > 0 && m.height > 0 {
            monitors::logical_size(m.width, m.height, scale, m.transform)
        } else {
            (1920, 1080)
        };
        let lw = lw_i.max(1) as f32;
        let lh = lh_i.max(1) as f32;

        outputs.push(OutputInfo {
            name: m.name.clone(),
            label: monitor_display_name(&m.name, &m.description),
            logical_w: lw,
            logical_h: lh,
            scale: scale as f32,
            focused: m.focused,
        });

        let special = m.special_workspace.name.as_str();
        let active_ws = m.active_workspace.name.as_str();

        struct Seen<'a> {
            c: &'a RawClient,
            on_special: bool,
            pinned: bool,
            rect: Rect,
        }

        let mut seen = Vec::new();
        for c in &raw_clients {
            let (Some(at), Some(size)) = (c.at, c.size) else { continue };
            if c.mapped == Some(false) || c.hidden {
                continue;
            }
            let ws = c.workspace.name.as_str();
            let on_special = !special.is_empty() && ws == special;
            let pinned = c.pinned && c.monitor == Some(m.id);
            if !on_special && ws != active_ws && !pinned {
                continue;
            }
            let x0 = ((at[0] - m.x) as f32 - pad).max(0.0);
            let y0 = ((at[1] - m.y) as f32 - pad).max(0.0);
            let x1 = ((at[0] + size[0] - m.x) as f32 + pad).min(lw);
            let y1 = ((at[1] + size[1] - m.y) as f32 + pad).min(lh);
            if x1 - x0 < 2.0 || y1 - y0 < 2.0 {
                continue;
            }
            seen.push(Seen {
                c,
                on_special,
                pinned,
                rect: Rect::new(x0, y0, x1 - x0, y1 - y0),
            });
        }

        let covered = seen.iter().any(|w| !w.on_special && !w.pinned && w.c.is_fullscreen());
        let mut list = Vec::new();
        for w in seen {
            let rank = if w.on_special {
                if w.c.floating { 0 } else { 1 }
            } else if w.pinned {
                2
            } else if covered {
                if w.c.is_fullscreen() {
                    4
                } else if w.c.floating && w.c.allowed_over_fullscreen {
                    3
                } else {
                    continue;
                }
            } else if w.c.floating {
                4
            } else {
                5
            };
            list.push(Target {
                rect: w.rect,
                title: w.c.title.clone(),
                app_id: resolve_app_id(&w.c.title, &w.c.class),
                rank,
                focus: w.c.focus_history_id.unwrap_or(99),
            });
        }
        list.sort_by_key(|t| (t.rank, t.focus));
        targets_map.insert(m.name.clone(), list);
    }

    tell_apart(&mut outputs);
    Ok((outputs, targets_map))
}

/// Top-most hover target containing `(x, y)` in output-relative logical pixels.
pub fn target_at(targets: &[Target], x: f32, y: f32) -> Option<&Target> {
    targets.iter().find(|t| t.rect.contains(x, y))
}

// ===== Reporting (`Shot.qml`'s `report()`) =====

fn escape_notify_body(s: &str) -> String {
    let truncated: String = s.chars().take(2000).collect();
    truncated
        .replace('\\', "\\\\")
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn dir_basename(dir: &Path) -> String {
    dir.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| dir.to_string_lossy().into_owned())
}

/// Builds the `notify-send` argument vector matching `Shot.qml`'s `report()`,
/// or `None` when the notification is suppressed (`!failed && !config.preview`).
pub fn report_args(report: &Report, config: &Config, superseded: bool) -> Option<Vec<String>> {
    let failed = match report {
        Report::Error(_) => true,
        Report::Image { saved, copied, .. } => !saved || !copied,
        Report::Text { copied, .. } => !copied,
    };
    if !failed && !config.preview {
        return None;
    }

    let kind = match report {
        Report::Image { .. } => "image",
        Report::Text { .. } => "text",
        Report::Error(_) => "error",
    };

    let mut args = vec![
        "-a".to_string(),
        "Screenshot".to_string(),
        "-u".to_string(),
        if failed { "critical" } else { "normal" }.to_string(),
        "-t".to_string(),
        config.preview_timeout_ms.to_string(),
        "-h".to_string(),
        format!("string:x-lume-shot:{kind}"),
    ];

    let (summary, body) = match report {
        Report::Error(msg) => ("Screenshot".to_string(), msg.clone()),
        Report::Text { text, copied } => {
            let lines = text.split('\n').count();
            let head = if *copied { "Text copied" } else { "Text not copied" };
            let count = if lines == 1 { "1 line".to_string() } else { format!("{lines} lines") };
            (format!("{head} · {count}"), text.clone())
        }
        Report::Image { path, w, h, lw, lh, saved, copied } => {
            let summary = if superseded {
                "Saved"
            } else if !saved {
                "Copied, not saved"
            } else if !copied {
                "Saved, not copied"
            } else {
                "Copied"
            };
            let body = if !saved {
                format!("Can't write to {}", dir_basename(&config.save_dir))
            } else {
                format!("{w} × {h}")
            };
            args.push("-h".to_string());
            args.push(format!("string:image-path:{}", path.display()));
            args.push("-h".to_string());
            args.push(format!("int:x-lume-shot-w:{}", (lw.round() as i32).max(1)));
            args.push("-h".to_string());
            args.push(format!("int:x-lume-shot-h:{}", (lh.round() as i32).max(1)));
            if *saved && !is_runtime_file(path) {
                args.push("-h".to_string());
                args.push("boolean:x-lume-shot-saved:true".to_string());
            }
            (summary.to_string(), body)
        }
    };

    let safe = escape_notify_body(&body);
    args.push("--".to_string());
    args.push(summary);
    if !safe.is_empty() {
        args.push(safe);
    }
    Some(args)
}

/// Posts a screenshot result notification through `notify-send` as `Shot.qml`'s `report()`.
pub async fn report(report: &Report, config: &Config, superseded: bool) {
    if let Report::Image { path, .. } = report
        && is_runtime_file(path)
    {
        notifications::send(notifications::Command::DismissShotsOf(
            path.to_string_lossy().into_owned(),
        ));
    }
    let Some(args) = report_args(report, config, superseded) else { return };
    match Command::new("notify-send")
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .status()
        .await
    {
        Ok(_) => {}
        Err(err) => log::warn!("shot: notify-send failed: {err}"),
    }
}

// ===== Async freeze and take pipelines =====

/// Freezes every awake Hyprland output in parallel with `grim -t ppm`, decodes
/// every frame to RGBA, and returns the session ready to map. The `pointer` is
/// in the pictures as it is now, or in none of them.
pub async fn freeze(window_padding: i32, pointer: bool) -> Result<Session, String> {
    trace::mark("freeze", "start");
    let ocr_available = has_tesseract();
    let (monitors_json, clients_json) = tokio::try_join!(hypr::request("j/monitors"), hypr::request("j/clients"))
        .map_err(|e| format!("Could not query Hyprland: {e}"))?;
    let (outputs, mut targets_map) = parse_targets(&monitors_json, &clients_json, window_padding)?;
    trace::mark("freeze", "queried");
    if outputs.is_empty() {
        return Err("Could not capture the screens".to_string());
    }

    let base = run_dir();
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let serial = SESSION_SERIAL.fetch_add(1, Ordering::Relaxed) + 1;
    let session_dir = base.join(format!("s-{ms}-{serial}"));
    ensure_private_dir(&base).map_err(|e| format!("Could not create runtime dir: {e}"))?;
    ensure_private_dir(&session_dir).map_err(|e| format!("Could not create session dir: {e}"))?;

    // Reap stale sessions from a crashed/reloaded bar in the background.
    let prune_base = base.clone();
    tokio::task::spawn_blocking(move || prune_stale_runtime(&prune_base));

    // The compositor copies every output into our memory in one go; `grim`
    // (one process and one PPM each) only where it cannot.
    let names: Vec<String> = outputs.iter().map(|o| o.name.clone()).collect();
    let inproc = tokio::task::spawn_blocking(move || crate::outcap::capture_outputs(&names, pointer, GRIM_TIMEOUT))
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r);
    match inproc {
        Ok(shots) => {
            let mut frames = Vec::with_capacity(shots.len());
            for (output, shot) in outputs.into_iter().zip(shots) {
                trace::mark("captured", &output.name);
                let k = if output.logical_w > 0.0 { shot.width as f32 / output.logical_w } else { 1.0 };
                let targets = targets_map.remove(&output.name).unwrap_or_default();
                frames.push(FrozenFrame { output, width: shot.width, height: shot.height, k, rgba: shot.rgba, targets });
            }
            let focused_output =
                frames.iter().find(|f| f.output.focused).unwrap_or(&frames[0]).output.name.clone();
            trace::mark("freeze", "done");
            return Ok(Session { dir: session_dir, frames, focused_output, ocr_available });
        }
        Err(err) => log::info!("shot: in-process capture unavailable ({err}), using grim"),
    }

    // Capture and decode every output in parallel.
    let mut tasks = Vec::with_capacity(outputs.len());
    for output in outputs {
        let dir = session_dir.clone();
        let targets = targets_map.remove(&output.name).unwrap_or_default();
        tasks.push(tokio::spawn(async move { capture_one(output, dir, targets, pointer).await }));
    }

    let mut frames = Vec::new();
    for handle in tasks {
        match handle.await {
            Ok(Ok(frame)) => frames.push(frame),
            Ok(Err(err)) => log::warn!("shot: {err}"),
            Err(err) => log::warn!("shot: capture task failed: {err}"),
        }
    }

    if frames.is_empty() {
        cleanup_dir(&session_dir);
        return Err("Could not capture the screens".to_string());
    }

    let focused_output = frames
        .iter()
        .find(|f| f.output.focused)
        .unwrap_or(&frames[0])
        .output
        .name
        .clone();

    trace::mark("freeze", "done");
    Ok(Session { dir: session_dir, frames, focused_output, ocr_available })
}

async fn capture_one(output: OutputInfo, dir: PathBuf, targets: Vec<Target>, pointer: bool) -> Result<FrozenFrame, String> {
    let ppm_path = dir.join(format!("{}.ppm", output.name));
    let mut cmd = Command::new("grim");
    cmd.args(pointer.then_some("-c")).args(["-t", "ppm", "-o", &output.name])
        .arg(&ppm_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let status = tokio::time::timeout(GRIM_TIMEOUT, cmd.status())
        .await
        .map_err(|_| format!("grim timed out on {}", output.name))?
        .map_err(|e| format!("grim failed to start on {}: {e}", output.name))?;
    if !status.success() {
        return Err(format!("grim failed on {} ({status})", output.name));
    }
    trace::mark("captured", &output.name);

    let read_path = ppm_path.clone();
    let (width, height, rgba) = tokio::task::spawn_blocking(move || -> Result<(u32, u32, Vec<u8>), String> {
        let bytes = fs::read(&read_path).map_err(|e| format!("reading {}: {e}", read_path.display()))?;
        // Decoded, the PPM is of no more use: takes crop from memory.
        let _ = fs::remove_file(&read_path);
        decode_ppm_rgba(&bytes)
    })
    .await
    .map_err(|e| format!("decode task panicked on {}: {e}", output.name))??;

    trace::mark("decoded", format_args!("{} {width}x{height}", output.name));
    let k = if output.logical_w > 0.0 { width as f32 / output.logical_w } else { 1.0 };
    Ok(FrozenFrame { output, width, height, k, rgba: Bytes::from(rgba), targets })
}

/// Crops the frozen PPM at physical pixels, encodes PNG fast, copies to the
/// Wayland clipboard (in its own process group), saves to `config.save_dir`,
/// removes the session dir, and posts the report notification.
pub async fn take_copy(mut req: TakeRequest, config: Config) {
    let my_claim = CLIP_SERIAL.fetch_add(1, Ordering::SeqCst) + 1;
    let stem = make_stem(&now_timestamp(), &req.tag);
    let base = run_dir();
    let tmp_png = base.join(format!("c-{}-{my_claim}.png", std::process::id()));

    // Moved out, not cloned: `req` lives until the end, and the frame has to go right after the crop.
    let (pixels, fw, fh) = (std::mem::take(&mut req.pixels), req.frame_w, req.frame_h);
    let phys = req.phys;
    let out_tmp = tmp_png.clone();
    let encoded = tokio::task::spawn_blocking(move || {
        let _ = ensure_private_dir(&base);
        let rgb = crop_rgba_rgb(&pixels, fw, fh, phys)?;
        drop(pixels);
        encode_png_rgb(&rgb, phys.w, phys.h, &out_tmp)
    })
    .await;

    trace::mark("take", "encoded");
    let ok = matches!(encoded, Ok(Ok(()))) && fs::metadata(&tmp_png).is_ok_and(|m| m.len() > 0);
    if !ok {
        if let Ok(Err(err)) = encoded {
            log::warn!("shot: copy encode failed: {err}");
        }
        let _ = fs::remove_file(&tmp_png);
        cleanup_dir(&req.session_dir);
        if CLIP_SERIAL.load(Ordering::SeqCst) == my_claim {
            report(&Report::Error("Screenshot failed".to_string()), &config, false).await;
        }
        return;
    }

    // Clipboard first, before saving, so an unwritable save dir never costs the copy.
    let mut superseded = CLIP_SERIAL.load(Ordering::SeqCst) != my_claim;
    let copied = if superseded {
        true
    } else {
        let res = copy_png_file(&tmp_png).await;
        if CLIP_SERIAL.load(Ordering::SeqCst) != my_claim {
            superseded = true;
        }
        res
    };

    trace::mark("take", format_args!("copied {copied}"));
    // Free the ~40 MB session dir as soon as the crop is encoded and copied.
    let rm_dir = req.session_dir.clone();
    let _ = tokio::task::spawn_blocking(move || cleanup_dir(&rm_dir)).await;

    let mut saved_path: Option<PathBuf> = None;
    let want_save = config.save && !config.save_dir.as_os_str().is_empty();
    if want_save {
        let save_dir = config.save_dir.clone();
        let tmp_src = tmp_png.clone();
        let stem_save = stem.clone();
        saved_path = tokio::task::spawn_blocking(move || -> Option<PathBuf> {
            let reserved = reserve_png_path(&save_dir, &stem_save).ok()?;
            if fs::copy(&tmp_src, &reserved).is_ok() {
                Some(reserved)
            } else {
                let _ = fs::remove_file(&reserved);
                None
            }
        })
        .await
        .ok()
        .flatten();
    }

    trace::mark("take", format_args!("saved {}", saved_path.is_some()));
    let lw = req.phys.w as f32 / req.k.max(0.01);
    let lh = req.phys.h as f32 / req.k.max(0.01);

    let (result, should_report) = if let Some(path) = saved_path {
        let _ = fs::remove_file(&tmp_png);
        if !copied {
            log::warn!("shot: wl-copy failed for copy result");
        }
        (
            Report::Image { path, w: req.phys.w, h: req.phys.h, lw, lh, saved: true, copied },
            true,
        )
    } else if copied && !superseded {
        // Saving was disabled or failed: keep the display's newest copy in runtime dir.
        let last_path = run_dir().join(format!("last-{}.png", wayland_display_tag()));
        if fs::rename(&tmp_png, &last_path).is_err() {
            let _ = fs::copy(&tmp_png, &last_path);
            let _ = fs::remove_file(&tmp_png);
        }
        if want_save {
            log::warn!(
                "shot: copied, but could not save into {} (kept as {})",
                config.save_dir.display(),
                last_path.display()
            );
        }
        (
            Report::Image {
                path: last_path,
                w: req.phys.w,
                h: req.phys.h,
                lw,
                lh,
                saved: !want_save,
                copied: true,
            },
            true,
        )
    } else {
        let _ = fs::remove_file(&tmp_png);
        (Report::Error("Screenshot failed".to_string()), !superseded)
    };

    if should_report {
        if superseded {
            if let Report::Image { ref path, saved: true, .. } = result
                && !is_runtime_file(path)
            {
                report(&result, &config, true).await;
            }
        } else {
            report(&result, &config, false).await;
        }
    }
}

/// Crops the frozen PPM, converts to grayscale, scales 200% if `k < 1.5` else
/// 100%, runs `tesseract -l <ocr_langs>`, copies the text, removes the session
/// directory, and reports the result (`x-lume-shot:text` or error).
pub async fn take_ocr(mut req: TakeRequest, config: Config) {
    let my_claim = CLIP_SERIAL.fetch_add(1, Ordering::SeqCst) + 1;
    // Moved out, not cloned: `req` lives until the end, and the frame has to go right after the crop.
    let (pixels, fw, fh) = (std::mem::take(&mut req.pixels), req.frame_w, req.frame_h);
    let phys = req.phys;
    let scale_2x = req.k < 1.5;
    let rm_dir = req.session_dir.clone();

    let png_bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
        let rgb = crop_rgba_rgb(&pixels, fw, fh, phys)?;
        drop(pixels);
        cleanup_dir(&rm_dir);
        let (gw, gh, gray) = rgb_to_gray_resized(&rgb, phys.w, phys.h, scale_2x);
        encode_png_gray_bytes(&gray, gw, gh)
    })
    .await;

    let png_bytes = match png_bytes {
        Ok(Ok(b)) => b,
        Ok(Err(err)) => {
            log::warn!("shot: ocr crop failed: {err}");
            cleanup_dir(&req.session_dir);
            if CLIP_SERIAL.load(Ordering::SeqCst) == my_claim {
                report(&Report::Error("Screenshot failed".to_string()), &config, false).await;
            }
            return;
        }
        Err(err) => {
            log::warn!("shot: ocr task failed: {err}");
            cleanup_dir(&req.session_dir);
            return;
        }
    };

    let raw_text = run_tesseract(&png_bytes, &config.ocr_langs).await;
    let text = raw_text.map(|s| s.trim().to_string()).unwrap_or_default();

    if text.is_empty() {
        if CLIP_SERIAL.load(Ordering::SeqCst) == my_claim {
            report(&Report::Error("No text found".to_string()), &config, false).await;
        }
        return;
    }

    let superseded = CLIP_SERIAL.load(Ordering::SeqCst) != my_claim;
    if superseded {
        return;
    }

    let copied = copy_text(&text).await;
    if !copied {
        log::warn!("shot: wl-copy failed for ocr result");
    }
    if CLIP_SERIAL.load(Ordering::SeqCst) == my_claim {
        report(&Report::Text { text, copied }, &config, false).await;
    }
}

/// Stage-E2a annotate bridge: crops the PPM to a PNG in the session dir, drops
/// the `.ppm` captures immediately, runs
/// `$HOME/.local/bin/flashshot -i <png> --silent -o <save_dir>` via
/// `detached::run` (so an inherited `wl-copy` cannot hold completion), removes
/// the session dir when done, and reports the printed PNG path as an image.
pub async fn take_annotate(req: TakeRequest, config: Config) {
    take_annotate_with(req, config, &flashshot_path()).await;
}

async fn take_annotate_with(mut req: TakeRequest, config: Config, flashshot: &Path) {
    let crop_png = req.session_dir.join("crop.png");
    // Moved out, not cloned: `req` lives until the end, and the frame has to go right after the crop.
    let (pixels, fw, fh) = (std::mem::take(&mut req.pixels), req.frame_w, req.frame_h);
    let phys = req.phys;
    let out_crop = crop_png.clone();
    let ppm_dir = req.session_dir.clone();

    let encoded = tokio::task::spawn_blocking(move || {
        let rgb = crop_rgba_rgb(&pixels, fw, fh, phys)?;
        drop(pixels);
        encode_png_rgb(&rgb, phys.w, phys.h, &out_crop)?;
        remove_ppms(&ppm_dir);
        Ok::<(), String>(())
    })
    .await;
    if !matches!(encoded, Ok(Ok(()))) {
        if let Ok(Err(err)) = encoded {
            log::warn!("shot: annotate crop failed: {err}");
        }
        cleanup_dir(&req.session_dir);
        report(&Report::Error("Screenshot failed".to_string()), &config, false).await;
        return;
    }

    let _ = fs::create_dir_all(&config.save_dir);
    let program_str = flashshot.to_string_lossy();
    let crop_str = crop_png.to_string_lossy();
    let save_dir_str = config.save_dir.to_string_lossy();
    let out = detached::run(
        &program_str,
        &["-i", &crop_str, "--silent", "-o", &save_dir_str],
        b"",
    )
    .await;

    let rm_dir = req.session_dir.clone();
    let _ = tokio::task::spawn_blocking(move || cleanup_dir(&rm_dir)).await;

    let stdout = match out {
        Ok(o) if o.status.success() => o.stdout,
        Ok(_) => return,
        Err(err) => {
            log::warn!("shot: failed to run flashshot: {err}");
            report(&Report::Error("Could not open annotation editor".to_string()), &config, false).await;
            return;
        }
    };

    let Some(path_str) = stdout.lines().map(str::trim).find(|l| l.ends_with(".png")) else {
        return;
    };
    let path = PathBuf::from(path_str);
    let (w, h) = png_ihdr_size(&path).unwrap_or((req.phys.w, req.phys.h));
    let lw = w as f32 / req.k.max(0.01);
    let lh = h as f32 / req.k.max(0.01);
    report(
        &Report::Image { path, w, h, lw, lh, saved: true, copied: true },
        &config,
        false,
    )
    .await;
}

/// Reads `(width, height)` from a PNG file's 24-byte IHDR prefix.
fn png_ihdr_size(path: &Path) -> Option<(u32, u32)> {
    let mut head = [0u8; 24];
    File::open(path).ok()?.read_exact(&mut head).ok()?;
    if &head[1..4] != b"PNG" {
        return None;
    }
    let w = u32::from_be_bytes(head[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(head[20..24].try_into().ok()?);
    Some((w, h))
}

/// Copies a PNG file to the Wayland clipboard in `app.slice` passing the open fd straight to `wl-copy`.
async fn copy_png_file(png_path: &Path) -> bool {
    let Ok(file) = File::open(png_path) else { return false };
    tokio::time::timeout(WL_COPY_TIMEOUT, detached::run_with_file("wl-copy", &["--type", "image/png"], Some(file)))
        .await.ok().and_then(Result::ok).is_some_and(|f| f.status.success())
}

/// Copies UTF-8 text to the Wayland clipboard in `app.slice` via `memfd_create` stdin.
async fn copy_text(text: &str) -> bool {
    tokio::time::timeout(WL_COPY_TIMEOUT, detached::run("wl-copy", &["--type", "text/plain;charset=utf-8"], text.as_bytes()))
        .await.ok().and_then(Result::ok).is_some_and(|f| f.status.success())
}

/// Pipes a PNG into `tesseract stdin stdout -l <langs>` and reads stdout.
async fn run_tesseract(png_bytes: &[u8], langs: &str) -> Option<String> {
    let mut child = Command::new("tesseract")
        .args(["stdin", "stdout", "-l", langs])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let mut stdout = child.stdout.take()?;

    let io_future = async {
        let write_fut = async {
            let res = stdin.write_all(png_bytes).await;
            drop(stdin);
            res
        };
        let read_fut = async {
            let mut out = Vec::new();
            let res = stdout.read_to_end(&mut out).await;
            (res, out)
        };
        let (w_res, (r_res, out)) = tokio::join!(write_fut, read_fut);
        let status = child.wait().await;
        (w_res, r_res, status, out)
    };

    let (w_res, r_res, status, out) = tokio::time::timeout(OCR_TIMEOUT, io_future).await.ok()?;
    if w_res.is_ok() && r_res.is_ok() && status.is_ok_and(|s| s.success()) {
        Some(String::from_utf8_lossy(&out).into_owned())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_ppm(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
        let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
        out.extend_from_slice(rgb);
        out
    }

    #[test]
    fn ppm_header_and_decode_rgba() {
        let ppm = sample_ppm(2, 1, &[10, 20, 30, 40, 50, 60]);
        let (w, h, off) = ppm_header(&ppm).unwrap();
        assert_eq!((w, h), (2, 1));
        assert_eq!(&ppm[off..], &[10, 20, 30, 40, 50, 60]);

        let (dw, dh, rgba) = decode_ppm_rgba(&ppm).unwrap();
        assert_eq!((dw, dh), (2, 1));
        assert_eq!(rgba, vec![10, 20, 30, 255, 40, 50, 60, 255]);

        // Comments in header, plus binary payload starting with '#'.
        let mut commented = b"P6\n# grim capture\n1 1\n255\n".to_vec();
        commented.extend_from_slice(&[b'#', 0x01, 0x02]);
        let (cw, ch, crgba) = decode_ppm_rgba(&commented).unwrap();
        assert_eq!((cw, ch), (1, 1));
        assert_eq!(crgba, vec![b'#', 0x01, 0x02, 255]);

        assert!(ppm_header(b"P5\n1 1\n255\n\x00").is_err());
        assert!(ppm_header(b"P6\n1 1\n65535\n\x00\x00\x00").is_err());
        assert!(decode_ppm_rgba(&ppm[..ppm.len() - 1]).is_err());
    }

    #[test]
    fn crop_geometry_scale1_scale2_and_clamping() {
        // Scale 1
        assert_eq!(
            crop_geometry(Rect::new(10.0, 20.0, 100.0, 50.0), 1.0, 1920, 1080),
            Some(PhysRect { x: 10, y: 20, w: 100, h: 50 })
        );
        // Scale 2: edges rounded independently (not width/height), matching Shot.qml.
        assert_eq!(
            crop_geometry(Rect::new(100.5, 50.0, 200.0, 150.5), 2.0, 3840, 2160),
            Some(PhysRect { x: 201, y: 100, w: 400, h: 301 })
        );
        // Clamped to frame edges.
        assert_eq!(
            crop_geometry(Rect::new(-5.0, 1000.0, 2000.0, 200.0), 1.0, 1920, 1080),
            Some(PhysRect { x: 0, y: 1000, w: 1920, h: 80 })
        );
        // Empty after clamping -> None.
        assert_eq!(crop_geometry(Rect::new(1920.0, 0.0, 10.0, 10.0), 1.0, 1920, 1080), None);
        assert_eq!(crop_geometry(Rect::new(10.0, 10.0, 0.0, 50.0), 1.0, 1920, 1080), None);
    }

    #[test]
    fn crop_ppm_file_and_encode_png_roundtrip() {
        let dir = std::env::temp_dir().join(format!("lume-shot-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let ppm_path = dir.join("frame.ppm");
        let png_path = dir.join("crop.png");

        // 4x3 frame where pixel (x, y) = (x*10, y*20, 99).
        let mut rgb = Vec::new();
        for y in 0..3u8 {
            for x in 0..4u8 {
                rgb.extend_from_slice(&[x * 10, y * 20, 99]);
            }
        }
        fs::write(&ppm_path, sample_ppm(4, 3, &rgb)).unwrap();

        let cropped = crop_ppm_rgb(&ppm_path, PhysRect { x: 1, y: 1, w: 2, h: 2 }).unwrap();
        assert_eq!(
            cropped,
            vec![
                10, 20, 99, 20, 20, 99, // row 1: x=1, x=2
                10, 40, 99, 20, 40, 99, // row 2: x=1, x=2
            ]
        );

        crop_ppm_to_png(&ppm_path, PhysRect { x: 1, y: 1, w: 2, h: 2 }, &png_path).unwrap();
        assert_eq!(png_ihdr_size(&png_path), Some((2, 2)));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_crop_from_memory_is_the_crop_from_the_ppm() {
        let (_, _, rgba) = {
            let mut rgb = Vec::new();
            for y in 0..3u8 {
                for x in 0..4u8 {
                    rgb.extend_from_slice(&[x * 10, y * 20, 99]);
                }
            }
            decode_ppm_rgba(&sample_ppm(4, 3, &rgb)).unwrap()
        };
        let rect = PhysRect { x: 1, y: 1, w: 2, h: 2 };
        assert_eq!(crop_rgba_rgb(&rgba, 4, 3, rect).unwrap(), vec![10, 20, 99, 20, 20, 99, 10, 40, 99, 20, 40, 99]);
        assert!(crop_rgba_rgb(&rgba, 4, 3, PhysRect { x: 3, y: 0, w: 2, h: 1 }).is_err());
        assert!(crop_rgba_rgb(&rgba[..10], 4, 3, rect).is_err());
        // A frame whose size does not fit in memory is refused, not wrapped around.
        assert!(crop_rgba_rgb(&rgba, u32::MAX, u32::MAX, rect).is_err());
    }

    #[test]
    fn safe_tag_and_stem_match_qml() {
        assert_eq!(safe_tag("region"), "region");
        assert_eq!(safe_tag(""), "region");
        assert_eq!(safe_tag("...---"), "region");
        assert_eq!(safe_tag("chrome-web.whatsapp.com__-default"), "web.whatsapp.com");
        assert_eq!(safe_tag("chrome-outlook.cloud.microsoft__mail_-default"), "outlook.cloud.microsoft");
        assert_eq!(safe_tag("com.mitchellh.ghostty"), "com.mitchellh.ghostty");
        assert_eq!(safe_tag("Jira - Sprint Board / Foo"), "Jira---Sprint-Board-Foo");
        assert_eq!(safe_tag("foo / bar   baz"), "foo-bar-baz");
        assert_eq!(safe_tag("a".repeat(50).as_str()).len(), 32);
        assert_eq!(make_stem("2026-12-11-150405", "HDMI-A-1"), "2026-12-11-150405_HDMI-A-1");
        assert_eq!(
            make_stem("2026-12-11-150405", "chrome-open.spotify.com__-default"),
            "2026-12-11-150405_open.spotify.com"
        );
    }

    #[test]
    fn reserve_png_path_numbers_collisions() {
        let dir = std::env::temp_dir().join(format!("lume-shot-res-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let p0 = reserve_png_path(&dir, "2026-12-11-120000_region").unwrap();
        let p1 = reserve_png_path(&dir, "2026-12-11-120000_region").unwrap();
        let p2 = reserve_png_path(&dir, "2026-12-11-120000_region").unwrap();
        assert_eq!(p0.file_name().unwrap(), "2026-12-11-120000_region.png");
        assert_eq!(p1.file_name().unwrap(), "2026-12-11-120000_region-1.png");
        assert_eq!(p2.file_name().unwrap(), "2026-12-11-120000_region-2.png");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_monitors_of_one_maker_are_told_apart() {
        let monitor = |name: &str, says: &str| format!(r#"{{"name": "{name}", "description": "{says}", "width": 2560, "height": 1440, "scale": 1.0}}"#);
        let labels = |monitors: &[String]| -> Vec<String> {
            let (outputs, _) = parse_targets(&format!("[{}]", monitors.join(",")), "[]", 0).unwrap();
            outputs.into_iter().map(|o| o.label).collect()
        };
        let (dell, other, lg) = (monitor("DP-1", "Dell U2723QE"), monitor("DP-2", "Dell P2419H"), monitor("HDMI-A-1", "LG HDR 4K"));
        assert_eq!(labels(&[dell.clone(), other, lg.clone()]), ["Dell DP-1", "Dell DP-2", "LG"]);
        assert_eq!(labels(&[dell, lg]), ["Dell", "LG"]);
    }

    #[test]
    fn targets_ranking_and_target_at() {
        let monitors_json = r#"[
            {
                "id": 0, "name": "HDMI-A-1", "description": "Samsung Monitor",
                "x": 0, "y": 0, "width": 1920, "height": 1080, "scale": 1.0,
                "transform": 0, "focused": true, "dpmsStatus": true, "disabled": false,
                "activeWorkspace": {"id": 1, "name": "1"},
                "specialWorkspace": {"id": 0, "name": ""}
            },
            {
                "id": 1, "name": "DP-2", "description": "Dell Monitor",
                "x": 1920, "y": 0, "width": 3840, "height": 2160, "scale": 2.0,
                "transform": 0, "focused": false, "dpmsStatus": true, "disabled": false,
                "activeWorkspace": {"id": 7, "name": "7"},
                "specialWorkspace": {"id": 0, "name": ""}
            },
            {
                "id": 2, "name": "eDP-1", "description": "Built-in",
                "x": 0, "y": 1080, "width": 1920, "height": 1200, "scale": 1.0,
                "transform": 0, "focused": false, "dpmsStatus": false, "disabled": false,
                "activeWorkspace": {"id": 13, "name": "13"},
                "specialWorkspace": {"id": 0, "name": ""}
            }
        ]"#;
        let clients_json = r#"[
            {
                "at": [100, 100], "size": [600, 400], "mapped": true, "hidden": false,
                "floating": false, "pinned": false, "monitor": 0, "fullscreen": 0,
                "class": "kitty", "title": "shell", "workspace": {"id": 1, "name": "1"},
                "focusHistoryID": 2
            },
            {
                "at": [200, 150], "size": [300, 200], "mapped": true, "hidden": false,
                "floating": true, "pinned": false, "monitor": 0, "fullscreen": 0,
                "class": "Jira - Board", "title": "Docs - Google Chrome",
                "workspace": {"id": 1, "name": "1"}, "focusHistoryID": 1
            },
            {
                "at": [200, 150], "size": [300, 200], "mapped": true, "hidden": true,
                "floating": true, "pinned": false, "monitor": 0, "fullscreen": 0,
                "class": "hidden-tab", "title": "Hidden", "workspace": {"id": 1, "name": "1"},
                "focusHistoryID": 0
            },
            {
                "at": [2020, 40], "size": [800, 500], "mapped": true, "hidden": false,
                "floating": false, "pinned": false, "monitor": 1, "fullscreen": 0,
                "class": "firefox", "title": "Firefox", "workspace": {"id": 7, "name": "7"},
                "focusHistoryID": 0
            }
        ]"#;

        let (outputs, map) = parse_targets(monitors_json, clients_json, 0).unwrap();
        // DPMS-off eDP-1 is skipped.
        assert_eq!(outputs.len(), 2);
        assert_eq!(outputs[0].label, "Samsung");
        assert_eq!(outputs[1].label, "Dell", "whatever its connector");
        assert_eq!((outputs[1].logical_w, outputs[1].logical_h), (1920.0, 1080.0));

        let hdmi = &map["HDMI-A-1"];
        assert_eq!(hdmi.len(), 2);
        // Floating window comes before tiled window; Chrome title fixes app_id.
        assert_eq!(hdmi[0].app_id, "google-chrome");
        assert_eq!(hdmi[1].app_id, "kitty");

        // Hit inside overlap picks top-most (floating Chrome).
        assert_eq!(target_at(hdmi, 250.0, 200.0).unwrap().app_id, "google-chrome");
        // Hit outside floating but inside tiled picks kitty.
        assert_eq!(target_at(hdmi, 120.0, 120.0).unwrap().app_id, "kitty");
        // Hit on empty desktop returns None.
        assert!(target_at(hdmi, 10.0, 10.0).is_none());

        // DP-2 window rect is relative to DP-2's x=1920 origin.
        let dp2 = &map["DP-2"];
        assert_eq!(dp2.len(), 1);
        assert_eq!(dp2[0].rect, Rect::new(100.0, 40.0, 800.0, 500.0));
    }

    #[test]
    fn report_args_respects_preview_and_formats_hints() {
        let mut cfg = Config {
            save_dir: PathBuf::from("/home/u/Pictures/Screenshots"),
            preview: false,
            preview_timeout_ms: 4000,
            ..Config::default()
        };
        let img = Report::Image {
            path: PathBuf::from("/home/u/Pictures/Screenshots/2026-12-11-120000_region.png"),
            w: 800,
            h: 600,
            lw: 400.0,
            lh: 300.0,
            saved: true,
            copied: true,
        };
        // Plain success suppressed when preview is false.
        assert!(report_args(&img, &cfg, false).is_none());

        // Enabled preview emits all Shot.qml hints.
        cfg.preview = true;
        let args = report_args(&img, &cfg, false).unwrap();
        assert!(args.contains(&"string:x-lume-shot:image".to_string()));
        assert!(args.contains(&"string:image-path:/home/u/Pictures/Screenshots/2026-12-11-120000_region.png".to_string()));
        assert!(args.contains(&"int:x-lume-shot-w:400".to_string()));
        assert!(args.contains(&"int:x-lume-shot-h:300".to_string()));
        assert!(args.contains(&"boolean:x-lume-shot-saved:true".to_string()));
        assert!(args.contains(&"Copied".to_string()));
        assert!(args.contains(&"800 × 600".to_string()));

        // Failure always notifies as critical even when preview is false.
        cfg.preview = false;
        let err = Report::Error("No text found".to_string());
        let err_args = report_args(&err, &cfg, false).unwrap();
        assert!(err_args.contains(&"critical".to_string()));
        assert!(err_args.contains(&"string:x-lume-shot:error".to_string()));
        assert!(err_args.contains(&"No text found".to_string()));

        // OCR text escapes markup and backslashes.
        cfg.preview = true;
        let txt = Report::Text { text: "-a <b&c>\\d\nline2".to_string(), copied: true };
        let txt_args = report_args(&txt, &cfg, false).unwrap();
        assert!(txt_args.contains(&"string:x-lume-shot:text".to_string()));
        assert!(txt_args.contains(&"Text copied · 2 lines".to_string()));
        assert!(txt_args.contains(&"-a &lt;b&amp;c&gt;\\\\d\nline2".to_string()));
    }

    #[test]
    fn gray_and_2x_resize_dimensions() {
        let rgb = vec![
            0, 0, 0, 255, 255, 255,
            255, 255, 255, 0, 0, 0,
        ];
        let (w1, h1, g1) = rgb_to_gray_resized(&rgb, 2, 2, false);
        assert_eq!((w1, h1), (2, 2));
        assert_eq!(g1, vec![0, 255, 255, 0]);

        let (w2, h2, g2) = rgb_to_gray_resized(&rgb, 2, 2, true);
        assert_eq!((w2, h2), (4, 4));
        assert_eq!(g2.len(), 16);
        assert_eq!(g2[0], 0);
        assert_eq!(g2[3], 255);
    }

    #[tokio::test]
    async fn take_annotate_drops_ppms_before_editor_and_does_not_wait_for_wl_copy_child() {
        struct Cleanup {
            root: PathBuf,
            bg_pid_file: PathBuf,
        }
        impl Drop for Cleanup {
            fn drop(&mut self) {
                if let Ok(text) = fs::read_to_string(&self.bg_pid_file)
                    && let Ok(pid) = text.trim().parse::<libc::pid_t>()
                {
                    unsafe {
                        libc::kill(pid, libc::SIGKILL);
                    }
                }
                let _ = fs::remove_dir_all(&self.root);
            }
        }

        let root = std::env::temp_dir().join(format!("lume-shot-annotate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let session_dir = root.join("s-1");
        let save_dir = root.join("save");
        fs::create_dir_all(&session_dir).unwrap();
        fs::create_dir_all(&save_dir).unwrap();

        let bg_pid_file = root.join("bg.pid");
        let state_file = root.join("editor-saw.txt");
        let _cleanup = Cleanup { root: root.clone(), bg_pid_file: bg_pid_file.clone() };

        // Two monitor PPMs as produced by freeze(): both must vanish once crop.png exists.
        let ppm_a = session_dir.join("eDP-1.ppm");
        let ppm_b = session_dir.join("HDMI-A-1.ppm");
        let rgb = vec![42u8; 4 * 4 * 3];
        fs::write(&ppm_a, sample_ppm(4, 4, &rgb)).unwrap();
        fs::write(&ppm_b, sample_ppm(4, 4, &rgb)).unwrap();

        let saved_png = save_dir.join("annotated.png");
        let mock_flashshot = root.join("flashshot");
        let script = format!(
            "#!/bin/sh\n\
             if [ -f '{crop}' ] && [ ! -e '{ppm_a}' ] && [ ! -e '{ppm_b}' ]; then\n\
                 echo ok > '{state}'\n\
             else\n\
                 echo bad > '{state}'\n\
             fi\n\
             cp '{crop}' '{saved}'\n\
             sleep 20 </dev/null &\n\
             echo $! > '{pid}'\n\
             echo '{saved}'\n\
             exit 0\n",
            crop = session_dir.join("crop.png").display(),
            ppm_a = ppm_a.display(),
            ppm_b = ppm_b.display(),
            state = state_file.display(),
            saved = saved_png.display(),
            pid = bg_pid_file.display(),
        );
        fs::write(&mock_flashshot, script).unwrap();
        fs::set_permissions(&mock_flashshot, fs::Permissions::from_mode(0o755)).unwrap();

        let req = TakeRequest {
            session_dir: session_dir.clone(),
            pixels: Bytes::from(vec![42u8; 4 * 4 * 4]),
            frame_w: 4,
            frame_h: 4,
            phys: PhysRect { x: 0, y: 0, w: 2, h: 2 },
            k: 1.0,
            tag: "region".to_string(),
        };
        let cfg = Config { save_dir, preview: false, ..Config::default() };

        tokio::time::timeout(Duration::from_secs(5), take_annotate_with(req, cfg, &mock_flashshot))
            .await
            .expect("take_annotate must not block on child left behind by flashshot");

        assert_eq!(
            fs::read_to_string(&state_file).unwrap().trim(),
            "ok",
            "crop.png must exist and all .ppm files must be deleted before flashshot opens"
        );
        assert!(!session_dir.exists(), "session_dir must be removed as soon as flashshot exits");
        let bg_pid = fs::read_to_string(&bg_pid_file).unwrap().trim().to_string();
        assert!(
            Path::new(&format!("/proc/{bg_pid}")).exists(),
            "background wl-copy child ({bg_pid}) must remain alive"
        );
    }
}
