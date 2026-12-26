// SPDX-License-Identifier: GPL-3.0-or-later
//! Fast on-demand & speculative screen capture encoded directly as compact JPEG.
//!
//! Uses `grim -s <scale> -t jpeg -q <quality>` directly (skipping full-4K PNG decode/re-encode)
//! plus a short-lived in-memory `ScreenCache` warmed speculatively while the user is speaking so
//! both Claude inline vision and `dive_see` hit RAM in <2 ms.

use std::io::Cursor;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::collections::HashMap;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use lume_dive_core::config::DiveConfig;
use lume_wm::lume_comp::LumeCompBackend;
use lume_wm::{WmState, WmWindow};
use serde::Serialize;
use serde_json::json;
use tokio::process::Command;
use tokio::sync::Mutex;

use crate::trace;

/// Resolution of the capture shared by the voice model and the fast vision worker.
pub const SHARED_CAPTURE_DIM: u32 = 1536;

#[derive(Debug, Clone, Default, Serialize)]
pub struct CapturedFrame {
    pub mime_type: String,
    pub base64: String,
    pub width: u32,
    pub height: u32,
    pub logical_x: i32,
    pub logical_y: i32,
    pub logical_width: i32,
    pub logical_height: i32,
    pub target: String,
    /// What was there as it was taken. `None` when that is not known: such a picture is good to look at, and no
    /// point of it is good to click on.
    #[serde(skip)]
    pub sight: Option<Arc<Sight>>,
    /// Why there is no `sight`.
    #[serde(skip)]
    pub moved: Moved,
}

/// What moved while a picture was taken.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Moved {
    /// Nothing, or lume-comp did not say.
    #[default]
    Unknown,
    /// Only windows that the user is not in.
    Others,
    /// The one in front, or another one came in front.
    Front,
}

impl CapturedFrame {
    /// Whether every window is still where the picture shows it, and none that it did not know of came since.
    pub fn shows(&self, wm: &WmState, arrivals: &Arrivals) -> bool {
        self.sight.as_ref().is_some_and(|sight| same_windows(&sight.windows, wm) && !sight.missed_one(arrivals))
    }
}

/// The windows that came up, by what lume-comp told or answered. Every copy is of the same list.
#[derive(Debug, Clone, Default)]
pub struct Arrivals(Arc<std::sync::Mutex<Arrived>>);

#[derive(Debug, Default)]
struct Arrived {
    /// Goes up with each, and never down.
    news: u64,
    /// When each window came up the last time.
    last: HashMap<String, u64>,
    /// When something of what lume-comp said was missed: any window may have been in it.
    lost: u64,
    /// Whether a private window was in sight the last time.
    is_private: bool,
    /// When the last one of them went away.
    went: Option<Instant>,
}

/// How long a private window that went away may still be drawn. lume-comp takes it off its list at once, and shrinks or fades it after
/// that: for a third of a second, and never for more than 4 s, however slow its settings make it.
pub(crate) const FADES_FOR: Duration = Duration::from_millis(if cfg!(test) { 600 } else { 4250 });

impl Arrivals {
    /// More of them than this are not told apart.
    const MOST: usize = 512;

    fn inner(&self) -> std::sync::MutexGuard<'_, Arrived> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn now(&self) -> u64 {
        self.inner().news
    }

    /// `now` follows `then`.
    pub fn note(&self, then: &WmState, now: &WmState) {
        for w in now.windows.iter().filter(|w| !then.windows.iter().any(|old| old.id == w.id)) {
            let mut all = self.inner();
            all.news += 1;
            let at = all.news;
            all.last.insert(w.id.clone(), at);
            if all.last.len() > Self::MOST {
                all.last.clear();
                all.lost = at;
            }
        }
    }

    /// A private window may have been in what was missed too, and gone away just now.
    pub fn lost(&self) {
        let mut all = self.inner();
        all.news += 1;
        all.lost = all.news;
        all.went = Some(Instant::now());
    }

    /// Whether lume-comp says that a private window is in sight now.
    pub(crate) fn private(&self, is_in_sight: bool) {
        let mut all = self.inner();
        if all.is_private && !is_in_sight {
            all.went = Some(Instant::now());
        }
        all.is_private = is_in_sight;
    }

    /// How long the private window that went away last may still be drawn.
    pub(crate) fn fades(&self) -> Option<Duration> {
        self.inner().went.and_then(|went| FADES_FOR.checked_sub(went.elapsed())).filter(|left| !left.is_zero())
    }

    /// Ends when it is not drawn any more.
    pub(crate) async fn is_gone(&self) {
        while let Some(left) = self.fades() {
            trace::emit("picture.waits", json!({ "ms": left.as_millis() as u64 }));
            tokio::time::sleep(left).await;
        }
    }
}

/// What was on the screen as a picture was taken. It goes with every point that comes from the picture, and nothing
/// makes an old one good again: another picture has another one.
///
/// lume-comp 25 and 26 do not list a window that is being dragged, so a picture of a drag shows one that is not in
/// `windows`, and its point seems to be on the one behind.
#[derive(Debug, Default)]
pub struct Sight {
    pub windows: WmState,
    /// How far [`Arrivals`] was right before.
    at: u64,
    /// Input went out by it, so nobody was dragging a window as it was sent. One that comes up from here on was not
    /// in the picture because it is new.
    confirmed: AtomicBool,
}

impl PartialEq for Sight {
    fn eq(&self, other: &Self) -> bool {
        (self.at, &self.windows) == (other.at, &other.windows)
    }
}

impl Sight {
    fn knows(&self, id: &str) -> bool {
        self.windows.windows.iter().any(|w| w.id == id)
    }

    /// Whether a window that it does not know of was there since, even if it is gone by now.
    fn missed_one(&self, arrivals: &Arrivals) -> bool {
        let all = arrivals.inner();
        all.lost > self.at || all.last.iter().any(|(id, at)| *at > self.at && !self.knows(id))
    }

    /// Whether a point of the picture may be of a window that was dragged as it was taken: it is back since, with
    /// the same id or another, wherever it was let go.
    ///
    /// Or of a menu that is gone: while one of GTK is open no window has the keyboard, and then one has.
    pub fn outdated(&self, wm: &WmState, arrivals: &Arrivals) -> bool {
        let front = |wm: &WmState| wm.focused_window.is_some() || wm.windows.iter().any(|w| w.focused);
        !self.confirmed()
            && (wm.windows.iter().any(|w| !self.knows(&w.id)) || self.missed_one(arrivals) || !front(&self.windows) && front(wm))
    }

    /// Whether input went out by it.
    pub fn confirmed(&self) -> bool {
        self.confirmed.load(Ordering::Acquire)
    }

    pub fn confirm(&self) {
        self.confirmed.store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn of(windows: WmState) -> Arc<Self> {
        Arc::new(Self { windows, ..Self::default() })
    }
}

/// Whether the same windows are at the same places in the same order. A title says nothing of that.
fn same_windows(a: &WmState, b: &WmState) -> bool {
    fn places(wm: &WmState) -> impl Iterator<Item = impl PartialEq> {
        wm.windows.iter().map(|w| {
            let place = [w.x, w.y, w.width, w.height];
            (&w.id, w.workspace_id, &w.output, place, w.focused, w.floating, w.fullscreen, w.minimized)
        })
    }
    let shown = |wm: &WmState| -> Vec<i32> { wm.workspaces.iter().filter(|ws| ws.active).map(|ws| ws.id).collect() };
    a.focused_window == b.focused_window && shown(a) == shown(b) && places(a).eq(places(b))
}

/// Whether the window in front is still the same, at the same place.
fn same_front(a: &WmState, b: &WmState) -> bool {
    fn front(wm: &WmState) -> Option<(&str, i32, [i32; 4])> {
        let id = wm.focused_window.as_deref()?;
        wm.windows.iter().find(|w| w.id == id).map(|w| (id, w.workspace_id, [w.x, w.y, w.width, w.height]))
    }
    front(a) == front(b)
}

/// How often a picture is taken while the windows move, before it is one that no click can go by.
const TRIES: usize = 2;

/// [`capture_screen`], with the windows that were there as it was taken: they are read right before and after it, and
/// a picture from between two states is taken once more. Whoever asks may have read them a while ago, so `wm` only
/// serves when lume-comp does not answer.
pub async fn picture_of_now(
    comp: &LumeCompBackend,
    arrivals: &Arrivals,
    wm: &WmState,
    config: &DiveConfig,
    window_id: Option<&str>,
    max_dim_override: Option<u32>,
) -> Result<CapturedFrame, String> {
    let mut tries = 1;
    loop {
        arrivals.is_gone().await;
        // This first: what comes up from here on is news, whether the reading has it or not.
        let at = arrivals.now();
        let asked = Instant::now();
        let before = comp.snapshot().await.ok();
        let mut us = asked.elapsed();
        if before.is_none() && !crate::onde::is_for_tests() {
            return Err(crate::onde::NOBODY_TOLD.into());
        }
        if let Some(before) = &before {
            arrivals.private(crate::onde::private_in_sight(before, config).is_some());
            if arrivals.fades().is_some() {
                // It went away since the daemon last heard of the windows.
                continue;
            }
        }
        let mut frame = capture_screen(before.as_ref().unwrap_or(wm), config, window_id, max_dim_override).await?;
        let asked = Instant::now();
        let after = comp.snapshot().await.ok();
        us += asked.elapsed();
        if let Some(after) = &after {
            // It may have come to the front meanwhile.
            still_shareable(after, config)?;
        }
        let (Some(before), Some(after)) = (before, after) else {
            // In a machine of tests the window in front was looked at before the picture.
            return if crate::onde::is_for_tests() { Ok(frame) } else { Err(crate::onde::NOBODY_TOLD.into()) };
        };
        let same = same_windows(&before, &after);
        let count = after.windows.len();
        trace::emit("picture.windows", json!({ "us": us.as_micros() as u64, "windows": count, "same": same, "try": tries }));
        if same {
            frame.sight = Some(Arc::new(Sight { windows: before, at, confirmed: AtomicBool::new(false) }));
            return Ok(frame);
        }
        frame.moved = if same_front(&before, &after) { Moved::Others } else { Moved::Front };
        if tries >= TRIES || window_id.is_some_and(|id| !after.windows.iter().any(|w| w.id == id)) {
            return Ok(frame);
        }
        tries += 1;
    }
}

#[derive(Clone)]
pub struct ScreenCache {
    latest: Arc<Mutex<Option<(CapturedFrame, Instant)>>>,
    in_flight: Arc<AtomicBool>,
}

impl ScreenCache {
    pub fn new() -> Self {
        Self {
            latest: Arc::new(Mutex::new(None)),
            in_flight: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Returns a fresh cached fullscreen capture if captured within `max_age`.
    pub async fn get_fresh(&self, max_age: Duration) -> Option<CapturedFrame> {
        // Outside of a machine of tests each picture is taken and looked at anew.
        if !crate::onde::is_for_tests() {
            return None;
        }
        let guard = self.latest.lock().await;
        guard
            .as_ref()
            .filter(|(_, ts)| ts.elapsed() <= max_age)
            .map(|(f, _)| f.clone())
    }

    pub async fn store(&self, frame: CapturedFrame) {
        let mut guard = self.latest.lock().await;
        *guard = Some((frame, Instant::now()));
    }

    /// Nobody else gets to the picture until this is dropped.
    #[cfg(test)]
    pub(crate) async fn held(&self) -> tokio::sync::OwnedMutexGuard<Option<(CapturedFrame, Instant)>> {
        Arc::clone(&self.latest).lock_owned().await
    }

    pub async fn invalidate(&self) {
        let mut guard = self.latest.lock().await;
        *guard = None;
    }

    /// Fires a non-blocking speculative background capture (deduplicated) while the user speaks.
    pub fn trigger_speculative(&self, comp: LumeCompBackend, arrivals: Arrivals, wm_state: WmState, config: DiveConfig) {
        if !crate::onde::is_for_tests() {
            // Nobody would get it, see `get_fresh`.
            return;
        }
        let cache = self.clone();
        tokio::spawn(async move {
            // Skip if we already have a sub-700ms frame or another capture is already running.
            if cache.get_fresh(Duration::from_millis(700)).await.is_some() {
                return;
            }
            if cache.in_flight.swap(true, Ordering::AcqRel) {
                return;
            }
            if let Ok(frame) = picture_of_now(&comp, &arrivals, &wm_state, &config, None, Some(SHARED_CAPTURE_DIM)).await {
                cache.store(frame).await;
            }
            cache.in_flight.store(false, Ordering::Release);
        });
    }
}

/// The window in use, when it is one the user keeps private. One behind it, beside it or on another screen stops
/// nothing: what it shows is in the picture, and the user chose that over a Dive that does not look.
fn private_in_front<'a>(wm: &'a WmState, config: &DiveConfig) -> Option<&'a WmWindow> {
    crate::daemon::in_front(wm).filter(|win| crate::onde::is_private_window(win, config))
}

/// Whether a frame taken earlier (the cache keeps them up to 1.8 s) may still go to a model now:
/// looking may have been turned off, or a private window come to the front, since.
pub fn still_shareable(wm: &WmState, config: &DiveConfig) -> Result<(), String> {
    crate::onde::may_show(wm, config)?;
    if !config.share_pictures {
        return Err("looking at the screen is turned off in the HUD (Picture)".into());
    }
    match private_in_front(wm, config) {
        Some(w) => Err(format!("capture blocked: the private window '{}' is in front", w.app_id)),
        None => Ok(()),
    }
}

#[cfg(test)]
thread_local! {
    /// What a test gets for a picture, when it has one to give.
    pub(crate) static PICTURE: std::cell::RefCell<Option<CapturedFrame>> = const { std::cell::RefCell::new(None) };
    /// Why no picture can be taken, also where a test without one would get a blank one.
    pub(crate) static CAMERA_FAILS: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
    /// What a test gets for each look at one place of the screen, in this order. After the last one all of them are the same.
    pub(crate) static PATCHES: std::cell::RefCell<Vec<Option<Vec<u8>>>> = const { std::cell::RefCell::new(Vec::new()) };
    /// What happens right after the next one is taken.
    pub(crate) static AFTER_SHOT: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

/// What is drawn around `point` of the screen, to tell whether it moved a moment later. It is compared and forgotten: no model gets
/// it, and it is written nowhere. `None` when it cannot be seen, or may not.
pub(crate) async fn patch_at(wm_state: &WmState, config: &DiveConfig, (x, y): (f64, f64)) -> Option<Vec<u8>> {
    still_shareable(wm_state, config).ok()?;
    #[cfg(test)]
    if true {
        return PATCHES.with_borrow_mut(|all| if all.is_empty() { Some(Vec::new()) } else { all.remove(0) });
    }
    crate::session::reach("picture of the screen").ok()?;
    // About a word, and less than two lines.
    let area = format!("{},{} 120x24", x.round() as i64 - 60, y.round() as i64 - 12);
    let grim = Command::new("grim").args(["-t", "ppm", "-g", &area, "-"]).stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true).output();
    let output = tokio::time::timeout(Duration::from_secs(1), grim).await.ok()?.ok()?;
    (output.status.success() && !output.stdout.is_empty()).then_some(output.stdout)
}

/// Captures either a specific window (by `WmWindow::id`) or the focused output as compact JPEG.
/// Refuses to capture blocklisted sensitive windows (password managers, lockscreens, polkit).
pub async fn capture_screen(
    wm_state: &WmState,
    config: &DiveConfig,
    window_id: Option<&str>,
    max_dim_override: Option<u32>,
) -> Result<CapturedFrame, String> {
    // Every picture for a model comes from here, so the user's switch is checked here.
    still_shareable(wm_state, config)?;
    // The one that was asked for, in front or not.
    let target_window = match window_id {
        Some(id) => wm_state.windows.iter().find(|w| w.id == id),
        None => crate::daemon::in_front(wm_state),
    };
    if let Some(win) = target_window
        && crate::onde::is_private_window(win, config)
    {
        return Err(format!(
            "capture blocked: sensitive window '{}' ({}) is on the privacy blocklist",
            win.title, win.app_id
        ));
    }
    // A test must never take a picture of the screen of whoever runs it.
    #[cfg(test)]
    if true {
        if let Some(why) = CAMERA_FAILS.get() {
            return Err(why.into());
        }
        let shot = PICTURE.with_borrow(|given| given.clone().ok_or_else(|| "no pictures in tests".into()));
        if let Some(then) = AFTER_SHOT.take() {
            then();
        }
        return shot;
    }
    crate::session::reach("picture of the screen")?;
    let comp = crate::session::comp();
    crate::onde::is_open(comp.socket_path()).await?;
    let max_dim = max_dim_override
        .unwrap_or(config.max_capture_dim)
        .clamp(320, 2560);
    let quality = config.jpeg_quality.clamp(40, 95);

    let (logical_x, logical_y, logical_width, logical_height, target_desc, geom_or_out) =
        if let (Some(_req_id), Some(win)) = (window_id, target_window)
            && win.width > 0
            && win.height > 0
        {
            (
                win.x,
                win.y,
                win.width,
                win.height,
                format!("window:{} ({})", win.id, win.app_id),
                CaptureTarget::Geometry(format!("{},{} {}x{}", win.x, win.y, win.width, win.height)),
            )
        } else if let Some(out) = wm_state.focused_output_ref() {
            let (lw, lh) = out.logical_size();
            (
                out.x,
                out.y,
                lw.round() as i32,
                lh.round() as i32,
                format!("output:{}", out.name),
                if out.name.is_empty() {
                    CaptureTarget::Desktop
                } else {
                    CaptureTarget::Output(out.name.clone())
                },
            )
        } else {
            (0, 0, 1920, 1080, "desktop".to_string(), CaptureTarget::Desktop)
        };

    // Fast path: ask `grim` to downscale and emit JPEG directly in native libjpeg-turbo,
    // skipping the slow 4K PNG decode + Rust CPU resize + re-encode!
    let max_logical = logical_width.max(logical_height).max(1) as f64;
    let grim_scale = (f64::from(max_dim) / max_logical).clamp(0.25, 1.0);
    let mut args = vec![
        "-t".to_string(),
        "jpeg".to_string(),
        "-q".to_string(),
        quality.to_string(),
        "-s".to_string(),
        format!("{grim_scale:.3}"),
    ];
    match &geom_or_out {
        CaptureTarget::Geometry(g) => {
            args.push("-g".into());
            args.push(g.clone());
        }
        CaptureTarget::Output(o) => {
            args.push("-o".into());
            args.push(o.clone());
        }
        CaptureTarget::Desktop => {}
    }
    args.push("-".into());

    let output = tokio::time::timeout(
        Duration::from_secs(4),
        Command::new("grim")
            .args(&args)
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| "screen capture timed out (grim)".to_string())?
    .map_err(|e| format!("failed to spawn grim: {e}"))?;

    // It may have been locked meanwhile.
    crate::onde::is_open(comp.socket_path()).await?;
    if output.status.success() && !output.stdout.is_empty() {
        // Sent exactly as `grim` encoded it: re-encoding costs CPU and blurs small text, and a
        // drawn coordinate grid did not help any model aim (see `bench/README.md`).
        let (width, height) = image::ImageReader::with_format(
            Cursor::new(&output.stdout),
            image::ImageFormat::Jpeg,
        )
        .into_dimensions()
        .map_err(|e| format!("grim returned an unreadable JPEG: {e}"))?;
        return Ok(CapturedFrame {
            mime_type: "image/jpeg".to_string(),
            base64: BASE64.encode(&output.stdout),
            width,
            height,
            logical_x,
            logical_y,
            logical_width,
            logical_height,
            target: target_desc,
            sight: None,
            moved: Moved::Unknown,
        });
    }

    // Fallback: PNG capture + Rust resize/JPEG encode (if grim lacks libjpeg support).
    let mut png_args = vec!["-t".to_string(), "png".to_string()];
    match &geom_or_out {
        CaptureTarget::Geometry(g) => {
            png_args.push("-g".into());
            png_args.push(g.clone());
        }
        CaptureTarget::Output(o) => {
            png_args.push("-o".into());
            png_args.push(o.clone());
        }
        CaptureTarget::Desktop => {}
    }
    png_args.push("-".into());

    let png_out = tokio::time::timeout(
        Duration::from_secs(4),
        Command::new("grim")
            .args(&png_args)
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| "screen capture timed out (grim)".to_string())?
    .map_err(|e| format!("failed to spawn grim: {e}"))?;

    crate::onde::is_open(comp.socket_path()).await?;
    if !png_out.status.success() {
        let stderr = String::from_utf8_lossy(&png_out.stderr);
        return Err(format!("grim failed: {}", stderr.trim()));
    }

    let png_bytes = png_out.stdout;
    let encoded = tokio::task::spawn_blocking(move || encode_png_to_jpeg(png_bytes, max_dim, quality))
        .await
        .map_err(|e| format!("capture encode task failed: {e}"))??;

    Ok(CapturedFrame {
        mime_type: "image/jpeg".to_string(),
        base64: encoded.0,
        width: encoded.1,
        height: encoded.2,
        logical_x,
        logical_y,
        logical_width,
        logical_height,
        target: target_desc,
        sight: None,
        moved: Moved::Unknown,
    })
}

enum CaptureTarget {
    Geometry(String),
    Output(String),
    Desktop,
}

fn encode_png_to_jpeg(
    png_bytes: Vec<u8>,
    max_dim: u32,
    quality: u8,
) -> Result<(String, u32, u32), String> {
    let mut img = image::load_from_memory(&png_bytes)
        .map_err(|e| format!("failed to decode captured image: {e}"))?;

    let (w, h) = (img.width(), img.height());
    if w > max_dim || h > max_dim {
        img = img.resize(max_dim, max_dim, FilterType::Triangle);
    }
    let rgb = img.to_rgb8();
    encode_rgb_to_base64_jpeg(&rgb, quality)
}

fn encode_rgb_to_base64_jpeg(
    rgb: &image::RgbImage,
    quality: u8,
) -> Result<(String, u32, u32), String> {
    let (out_w, out_h) = (rgb.width(), rgb.height());
    let mut buf = Cursor::new(Vec::with_capacity(64 * 1024));
    let mut encoder = JpegEncoder::new_with_quality(&mut buf, quality);
    encoder
        .encode(rgb.as_raw(), out_w, out_h, image::ExtendedColorType::Rgb8)
        .map_err(|e| format!("JPEG encode failed: {e}"))?;
    Ok((BASE64.encode(buf.into_inner()), out_w, out_h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lume_wm::WmWorkspace;

    fn win(id: &str, app: &str, ws: i32, rect: (i32, i32, i32, i32)) -> WmWindow {
        WmWindow {
            id: id.into(),
            app_id: app.into(),
            workspace_id: ws,
            x: rect.0,
            y: rect.1,
            width: rect.2,
            height: rect.3,
            ..WmWindow::default()
        }
    }

    #[test]
    fn only_a_private_window_in_front_keeps_the_picture_from_being_taken() {
        crate::daemon::tests::stack::stays_within("capture::only_a_private_window_in_front_keeps_the_picture_from_being_taken", only_a_private_window_in_front_keeps_the_picture_from_being_taken_now);
    }

    async fn only_a_private_window_in_front_keeps_the_picture_from_being_taken_now() {
        let config = DiveConfig::default();
        let shot = |front: &str, asked: Option<&'static str>, vault: (i32, i32, i32, i32), workspace: i32| {
            let wm = WmState {
                focused_window: Some(front.into()),
                workspaces: [1, 2].map(|id| WmWorkspace { id, active: true, ..WmWorkspace::default() }).into(),
                windows: vec![
                    win("page", "firefox", 1, (0, 0, 1920, 1080)),
                    win("vault", "org.keepassxc.KeePassXC", workspace, vault),
                ],
                ..WmState::default()
            };
            PICTURE.set(Some(CapturedFrame::default()));
            let config = config.clone();
            async move { capture_screen(&wm, &config, asked, None).await.map(|_| ()) }
        };
        for (at, place, workspace) in [
            ("behind", (100, 100, 400, 300), 1),
            ("beside", (1920, 0, 600, 1080), 1),
            ("half over the edge", (1500, 800, 800, 600), 1),
            ("on another screen", (3000, 0, 1920, 1080), 2),
        ] {
            assert_eq!(shot("page", None, place, workspace).await, Ok(()), "{at}");
            assert_eq!(shot("page", Some("page"), place, workspace).await, Ok(()), "{at}, asked for the page");
            assert!(shot("vault", None, place, workspace).await.unwrap_err().contains("is in front"), "{at}");
            assert!(shot("vault", Some("page"), place, workspace).await.unwrap_err().contains("is in front"), "{at}");
            assert!(shot("page", Some("vault"), place, workspace).await.unwrap_err().contains("blocklist"), "{at}");
        }
        assert_eq!(shot("none", None, (0, 0, 800, 600), 1).await, Ok(()), "nothing is in use");
        PICTURE.set(None);
    }

    #[test]
    fn looking_turned_off_takes_no_picture() {
        crate::daemon::tests::stack::stays_within("capture::looking_turned_off_takes_no_picture", looking_turned_off_takes_no_picture_now);
    }

    async fn looking_turned_off_takes_no_picture_now() {
        let off = DiveConfig { share_pictures: false, ..DiveConfig::default() };
        let refused = capture_screen(&WmState::default(), &off, None, None).await;
        assert!(refused.unwrap_err().contains("turned off"));
    }

    #[test]
    fn a_test_takes_no_picture_of_the_session_that_runs_it() {
        crate::daemon::tests::stack::stays_within("capture::a_test_takes_no_picture_of_the_session_that_runs_it", a_test_takes_no_picture_of_the_session_that_runs_it_now);
    }

    async fn a_test_takes_no_picture_of_the_session_that_runs_it_now() {
        let (wm, config) = (WmState::default(), DiveConfig::default());
        assert!(config.share_pictures, "allowed, so nothing else refuses it");
        assert_eq!(capture_screen(&wm, &config, None, None).await.unwrap_err(), "no pictures in tests");
        // What a prompt starts ahead of time goes through the same door.
        let cache = ScreenCache::new();
        cache.trigger_speculative(crate::session::comp(), Arrivals::default(), wm, config);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(cache.get_fresh(Duration::from_secs(5)).await.is_none());
    }

    #[test]
    fn a_cached_frame_is_checked_again() {
        // R2-B6b: a frame from the cache, after looking was turned off or a private window came to the front
        let config = DiveConfig::default();
        let mut wm = WmState::default();
        assert!(still_shareable(&wm, &config).is_ok());
        wm.windows.push(win("2", "org.keepassxc.KeePassXC", 0, (100, 100, 400, 300)));
        assert!(still_shareable(&wm, &config).is_ok(), "behind");
        wm.focused_window = Some("2".into());
        assert!(still_shareable(&wm, &config).is_err());
        let off = DiveConfig { share_pictures: false, ..DiveConfig::default() };
        assert!(still_shareable(&WmState::default(), &off).unwrap_err().contains("turned off"));
    }
}
