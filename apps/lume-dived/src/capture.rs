// SPDX-License-Identifier: GPL-3.0-or-later
//! Pictures of the window in front, encoded directly as compact JPEG.
//!
//! Uses `grim -s <scale> -t jpeg -q <quality>` directly (skipping full-4K PNG decode/re-encode). No
//! picture shows more than that window, and there is none with something private in it, or a
//! terminal, Pyxis or a code editor. None is kept for later: it was right for the screen of then.

use std::io::Cursor;
use std::process::Stdio;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use lume_dive_core::config::DiveConfig;
use lume_wm::lume_comp::LumeCompBackend;
use lume_wm::{WmState, WmWindow};
use serde::Serialize;
use tokio::process::Command;

use crate::privacy::{NO_PICTURE, why_unseen};

/// Why there is no picture when the user does not want any.
pub(crate) const PICTURES_OFF: &str = "looking at the screen is turned off in the HUD (Picture)";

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
    /// The window it shows.
    #[serde(skip)]
    pub(crate) window: String,
}

/// The window in front, which is all a model ever sees. Refused when any part of another window that is
/// not to be seen is in its place, on top or below: the compositor tells neither what is on top
/// nor what one can see through.
fn window_to_show<'a>(wm: &'a WmState, config: &DiveConfig, asked: Option<&str>) -> Result<&'a WmWindow, String> {
    let shown_ws: Vec<i32> = wm.workspaces.iter().filter(|ws| ws.active).map(|ws| ws.id).collect();
    let shown = |w: &WmWindow| !w.minimized && (shown_ws.is_empty() || shown_ws.contains(&w.workspace_id));
    let named = wm.focused_window.as_deref().and_then(|id| wm.windows.iter().find(|w| w.id == id));
    let front = named.or_else(|| wm.windows.iter().find(|w| w.focused));
    let win = front
        .filter(|w| asked.is_none_or(|id| id == w.id) && w.width > 0 && w.height > 0 && shown(w))
        .ok_or(NO_PICTURE)?;
    let in_it = |w: &WmWindow| win.x < w.x + w.width && w.x < win.x + win.width && win.y < w.y + w.height && w.y < win.y + win.height;
    let hidden = why_unseen(win, config).is_some() || wm.windows.iter().any(|w| shown(w) && in_it(w) && why_unseen(w, config).is_some());
    if hidden { Err(NO_PICTURE.into()) } else { Ok(win) }
}

/// Whether every window is where it was, in the same order, and the same one in front.
fn is_same_screen(before: &WmState, after: &WmState) -> bool {
    let place = |w: &WmWindow| (w.id.clone(), w.workspace_id, [w.x, w.y, w.width, w.height], [w.focused, w.minimized, w.floating]);
    let active = |wm: &WmState| wm.workspaces.iter().filter(|ws| ws.active).map(|ws| ws.id).collect::<Vec<_>>();
    before.windows.iter().map(place).eq(after.windows.iter().map(place))
        && before.focused_window == after.focused_window
        && active(before) == active(after)
}

/// A picture of the window in front, as compact JPEG. The windows are read again after it, for it was
/// taken of a place and not of a window: when anything moved meanwhile it is thrown away.
pub async fn capture_screen(
    comp: &LumeCompBackend,
    wm_state: &WmState,
    config: &DiveConfig,
    window_id: Option<&str>,
    max_dim_override: Option<u32>,
) -> Result<CapturedFrame, String> {
    // Every picture for a model comes from here, so the user's switch is checked here.
    if !config.share_pictures {
        return Err(PICTURES_OFF.into());
    }
    let mut before = wm_state.clone();
    for _ in 0..3 {
        let win = window_to_show(&before, config, window_id)?;
        let frame = take_picture(win, config, max_dim_override).await?;
        let after = comp.snapshot().await.map_err(|_| NO_PICTURE)?;
        if is_same_screen(&before, &after) {
            // It may have got another title.
            return window_to_show(&after, config, window_id).map(|_| frame);
        }
        before = after;
    }
    Err(NO_PICTURE.into())
}

#[cfg(not(test))]
fn made_up(_: &WmWindow) -> Result<CapturedFrame, String> {
    Err("no pictures in tests".into())
}
#[cfg(test)]
use tests::made_up;

async fn take_picture(win: &WmWindow, config: &DiveConfig, max_dim_override: Option<u32>) -> Result<CapturedFrame, String> {
    // A test must never take a picture of the screen of whoever runs it: it gets one it made up.
    if cfg!(test) {
        return made_up(win);
    }
    let max_dim = max_dim_override
        .unwrap_or(config.max_capture_dim)
        .clamp(320, 2560);
    let quality = config.jpeg_quality.clamp(40, 95);
    let (logical_x, logical_y, logical_width, logical_height) = (win.x, win.y, win.width, win.height);
    let target = format!("window {} ({})", win.id, win.app_id);
    let region = format!("{logical_x},{logical_y} {logical_width}x{logical_height}");

    // Fast path: ask `grim` to downscale and emit JPEG directly in native libjpeg-turbo,
    // skipping the slow 4K PNG decode + Rust CPU resize + re-encode!
    let max_logical = logical_width.max(logical_height).max(1) as f64;
    let grim_scale = (f64::from(max_dim) / max_logical).clamp(0.25, 1.0);
    let args = [
        "-t".to_string(),
        "jpeg".to_string(),
        "-q".to_string(),
        quality.to_string(),
        "-s".to_string(),
        format!("{grim_scale:.3}"),
        "-g".to_string(),
        region.clone(),
        "-".to_string(),
    ];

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
            target,
            window: win.id.clone(),
        });
    }

    // Fallback: PNG capture + Rust resize/JPEG encode (if grim lacks libjpeg support).
    let png_args = ["-t", "png", "-g", &region, "-"];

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
        target,
        window: win.id.clone(),
    })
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
pub(crate) mod tests {
    use super::*;
    use lume_wm::WmWorkspace;

    fn win(id: &str, app: &str, ws: i32, rect: (i32, i32, i32, i32)) -> WmWindow {
        WmWindow {
            id: id.into(),
            app_id: app.into(),
            pid: std::process::id(),
            workspace_id: ws,
            x: rect.0,
            y: rect.1,
            width: rect.2,
            height: rect.3,
            ..WmWindow::default()
        }
    }

    thread_local! {
        /// Where pictures were taken in this test, from the moment it wants them.
        pub(crate) static TAKEN: std::cell::RefCell<Option<Vec<[i32; 4]>>> = const { std::cell::RefCell::new(None) };
    }
    /// What a made up picture has inside.
    pub(crate) const PICTURE: &str = "Zm90by1kYS1qYW5lbGE/+A==";

    pub(super) fn made_up(win: &WmWindow) -> Result<CapturedFrame, String> {
        let place = [win.x, win.y, win.width, win.height];
        let wanted = TAKEN.with_borrow_mut(|taken| taken.as_mut().map(|taken| taken.push(place)));
        wanted.ok_or("no pictures in tests".to_string()).map(|()| CapturedFrame {
            mime_type: "image/jpeg".into(),
            base64: PICTURE.into(),
            width: win.width as u32,
            height: win.height as u32,
            logical_x: win.x,
            logical_y: win.y,
            logical_width: win.width,
            logical_height: win.height,
            target: format!("window {} ({})", win.id, win.app_id),
            window: win.id.clone(),
        })
    }

    fn screen(windows: Vec<WmWindow>, front: &str) -> WmState {
        let ws = |id: i32| WmWorkspace { id, active: id == 1, ..WmWorkspace::default() };
        WmState { workspaces: vec![ws(1), ws(2)], windows, focused_window: Some(front.into()), ..WmState::default() }
    }

    #[test]
    fn only_the_window_in_front_is_ever_in_a_picture() {
        let config = DiveConfig::default();
        let wm = screen(vec![win("1", "firefox", 1, (0, 0, 800, 600)), win("2", "lume-files", 1, (800, 0, 800, 600)), win("3", "lume-files", 1, (0, 0, 0, 0))], "1");
        let shown = |wm: &WmState, asked: Option<&str>| window_to_show(wm, &config, asked).map(|w| w.id.clone());
        assert_eq!((shown(&wm, None), shown(&wm, Some("1"))), (Ok("1".into()), Ok("1".into())));
        // another one, one that is not there and one without a size get the same answer, and never the monitor
        for asked in ["2", "3", "99", ""] {
            assert_eq!(shown(&wm, Some(asked)), Err(NO_PICTURE.into()), "{asked}");
        }
        assert_eq!(shown(&WmState { focused_window: Some("3".into()), ..wm.clone() }, None), Err(NO_PICTURE.into()));
        assert_eq!(shown(&WmState { focused_window: None, ..wm }, None), Err(NO_PICTURE.into()), "nothing is in front");
        assert_eq!(shown(&WmState::default(), None), Err(NO_PICTURE.into()));
    }

    #[test]
    fn a_window_that_is_not_to_be_seen_is_found_wherever_it_is() {
        let config = DiveConfig::default();
        for app in ["org.keepassxc.KeePassXC", "foot", "com.gr08.Term", "asterly-pyxis", "code", "t3code", ""] {
            let shown = |other: WmWindow, front: &str| {
                window_to_show(&screen(vec![other, win("1", "firefox", 1, (0, 0, 800, 600))], front), &config, None).is_ok()
            };
            assert!(!shown(win("2", app, 1, (0, 0, 800, 600)), "2"), "{app} in front");
            assert!(!shown(WmWindow { floating: true, ..win("2", app, 1, (700, 500, 400, 300)) }, "1"), "{app} on top");
            assert!(!shown(win("2", app, 1, (100, 100, 200, 200)), "1"), "{app} covered: one may see through what is on it");
            assert!(shown(win("2", app, 1, (800, 0, 800, 600)), "1"), "{app} beside it is not in the picture");
            assert!(shown(win("2", app, 2, (0, 0, 800, 600)), "1"), "{app} on another workspace");
            assert!(shown(WmWindow { minimized: true, ..win("2", app, 1, (0, 0, 800, 600)) }, "1"), "{app} put away");
        }
    }

    #[test]
    fn a_screen_that_changed_is_noticed() {
        let wm = screen(vec![win("1", "firefox", 1, (0, 0, 800, 600)), win("2", "lume-files", 1, (800, 0, 800, 600))], "1");
        let after = |change: &dyn Fn(&mut WmState)| {
            let mut after = wm.clone();
            change(&mut after);
            is_same_screen(&wm, &after)
        };
        assert!(after(&|_| ()));
        assert!(after(&|wm| wm.windows[0].title = "outra".into()), "a page that loads moves nothing");
        assert!(!after(&|wm| wm.windows[1].x = 700));
        assert!(!after(&|wm| wm.windows[1].width = 700));
        assert!(!after(&|wm| wm.focused_window = Some("2".into())));
        assert!(!after(&|wm| wm.windows.swap(0, 1)), "the order says which one is on top");
        assert!(!after(&|wm| drop(wm.windows.pop())));
        assert!(!after(&|wm| wm.workspaces[1].active = true));
    }

    #[tokio::test]
    async fn a_test_takes_no_picture_of_the_session_that_runs_it() {
        let (wm, config) = (screen(vec![win("1", "firefox", 1, (0, 0, 800, 600))], "1"), DiveConfig::default());
        assert!(config.share_pictures, "allowed, so nothing else refuses it");
        let comp = crate::session::comp();
        assert_eq!(capture_screen(&comp, &wm, &config, None, None).await.unwrap_err(), "no pictures in tests");
        // and one of a screen that nobody could read again is thrown away
        TAKEN.set(Some(Vec::new()));
        assert_eq!(capture_screen(&comp, &wm, &config, None, None).await.unwrap_err(), NO_PICTURE);
        let off = DiveConfig { share_pictures: false, ..config };
        assert_eq!(capture_screen(&comp, &wm, &off, None, None).await.unwrap_err(), PICTURES_OFF);
        assert_eq!(TAKEN.take().unwrap().len(), 1);
    }
}
