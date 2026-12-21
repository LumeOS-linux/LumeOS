// SPDX-License-Identifier: GPL-3.0-or-later
//! Active window / screen capture encoded as compact JPEG (max 1280px, quality 80).
//!
//! The focused window and output come from the compositor of the session: `lume-comp` over
//! `lume-comp.sock` (`lume_wm`), or `hyprctl` on Hyprland.

use std::io::Cursor;
use std::process::Stdio;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, RgbaImage};
use lume_shell_core::capture::Capturer;
use lume_wm::CompositorKind;
use serde_json::Value;
use tokio::process::Command;

const MAX_DIMENSION: u32 = 1280;
const JPEG_QUALITY: u8 = 80;

/// Captures the active window (preferred via `lume_shell_core::capture::Capturer`) or falls back
/// to `grim` for the focused monitor / full desktop.
///
/// Returns `(mime_type, base64_jpeg)` where `mime_type` is always `"image/jpeg"`.
pub async fn capture_active_screen(capturer: Option<&Capturer>) -> Result<(String, String), String> {
    let compositor = lume_wm::detect_compositor();
    // One snapshot of lume-comp for both the window and, without one, the output.
    let snapshot = match compositor {
        CompositorKind::LumeComp => lume_comp_snapshot().await,
        _ => None,
    };
    if let Some(win) = query_active_window(compositor, snapshot.as_ref()).await
        && let Some(cap) = capturer
        && let Some(frame) = cap.grab_window(&win.id, &win.app_id, &win.title, MAX_DIMENSION).await
    {
        match encode_rgba_to_jpeg_base64(frame.width, frame.height, &frame.rgba) {
            Ok(b64) => {
                log::info!(
                    "vision: captured window {} ({}x{})",
                    win.app_id,
                    frame.width,
                    frame.height
                );
                return Ok(("image/jpeg".to_string(), b64));
            }
            Err(err) => {
                log::warn!("vision: RGBA JPEG encode failed ({err}); falling back to grim");
            }
        }
    }

    capture_via_grim(compositor, snapshot.as_ref()).await
}

async fn lume_comp_snapshot() -> Option<lume_wm::WmState> {
    tokio::time::timeout(Duration::from_secs(1), lume_wm::lume_comp::snapshot())
        .await
        .ok()?
        .ok()
}

/// The focused window, as the capturer finds it: an id (`lume-comp` window id or Hyprland's
/// address), and its app id and title.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveWindow {
    id: String,
    app_id: String,
    title: String,
}

async fn query_active_window(
    compositor: CompositorKind,
    snapshot: Option<&lume_wm::WmState>,
) -> Option<ActiveWindow> {
    match compositor {
        CompositorKind::LumeComp => active_window_of(snapshot?),
        CompositorKind::Hyprland => query_hyprland_active_window_address().await.map(|id| ActiveWindow {
            id,
            app_id: String::new(),
            title: String::new(),
        }),
        CompositorKind::Unknown => None,
    }
}

fn active_window_of(state: &lume_wm::WmState) -> Option<ActiveWindow> {
    let win = state
        .windows
        .iter()
        .find(|w| state.focused_window.as_deref() == Some(w.id.as_str()))
        .or_else(|| state.windows.iter().find(|w| w.focused))?;
    if win.minimized || win.id.trim().is_empty() {
        return None;
    }
    Some(ActiveWindow {
        id: win.id.clone(),
        app_id: win.app_id.clone(),
        title: win.title.clone(),
    })
}

async fn query_focused_monitor(
    compositor: CompositorKind,
    snapshot: Option<&lume_wm::WmState>,
) -> Option<String> {
    match compositor {
        CompositorKind::LumeComp => {
            snapshot?
                .focused_output_ref()
                .map(|o| o.name.clone())
                .filter(|name| !name.is_empty())
        }
        CompositorKind::Hyprland => query_hyprland_focused_monitor().await,
        CompositorKind::Unknown => None,
    }
}

async fn run_cmd_output(
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> Option<std::process::Output> {
    tokio::time::timeout(
        timeout,
        Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()
}

async fn query_hyprland_active_window_address() -> Option<String> {
    let out = run_cmd_output("hyprctl", &["activewindow", "-j"], Duration::from_secs(1)).await?;
    if !out.status.success() {
        return None;
    }
    let val: Value = serde_json::from_slice(&out.stdout).ok()?;
    let addr = val.get("address")?.as_str()?.trim();
    if addr.is_empty() || addr == "0x0" {
        return None;
    }
    Some(addr.to_string())
}

async fn query_hyprland_focused_monitor() -> Option<String> {
    let out = run_cmd_output("hyprctl", &["monitors", "-j"], Duration::from_secs(1)).await?;
    if !out.status.success() {
        return None;
    }
    let arr = serde_json::from_slice::<Value>(&out.stdout).ok()?;
    for mon in arr.as_array()? {
        if mon.get("focused").and_then(Value::as_bool) == Some(true)
            && let Some(name) = mon.get("name").and_then(Value::as_str)
            && !name.is_empty()
        {
            return Some(name.to_string());
        }
    }
    None
}

async fn run_grim(args: &[&str]) -> Option<Vec<u8>> {
    let out = run_cmd_output("grim", args, Duration::from_secs(3)).await?;
    (out.status.success() && !out.stdout.is_empty()).then_some(out.stdout)
}

async fn capture_via_grim(
    compositor: CompositorKind,
    snapshot: Option<&lume_wm::WmState>,
) -> Result<(String, String), String> {
    let focused = query_focused_monitor(compositor, snapshot).await;
    log::info!("vision: grim on output {}", focused.as_deref().unwrap_or("(all)"));

    let raw_bytes = if let Some(ref mon) = focused {
        match run_grim(&["-o", mon, "-t", "jpeg", "-q", "80", "-"]).await {
            Some(bytes) => Some(bytes),
            None => run_grim(&["-o", mon, "-t", "png", "-"]).await,
        }
    } else {
        None
    };

    let bytes = match raw_bytes {
        Some(b) => b,
        None => match run_grim(&["-t", "jpeg", "-q", "80", "-"]).await {
            Some(b) => b,
            None => run_grim(&["-t", "png", "-"])
                .await
                .ok_or_else(|| "Failed to capture screen via window capture or grim".to_string())?,
        },
    };

    let b64 = downscale_encoded_image_to_jpeg_base64(&bytes, MAX_DIMENSION)?;
    Ok(("image/jpeg".to_string(), b64))
}

/// Encodes tightly packed RGBA8 pixels into a quality-80 JPEG and returns base64.
pub fn encode_rgba_to_jpeg_base64(width: u32, height: u32, rgba: &[u8]) -> Result<String, String> {
    let img = RgbaImage::from_raw(width, height, rgba.to_vec())
        .ok_or_else(|| "Invalid RGBA buffer dimensions".to_string())?;
    let dyn_img = DynamicImage::ImageRgba8(img);
    encode_dynamic_to_jpeg_base64(dyn_img, MAX_DIMENSION)
}

/// Decodes PNG/JPEG bytes, downscales to at most `max_dim` px on either edge, and re-encodes as JPEG.
pub fn downscale_encoded_image_to_jpeg_base64(bytes: &[u8], max_dim: u32) -> Result<String, String> {
    let img = image::load_from_memory(bytes)
        .map_err(|e| format!("Failed to decode captured image: {e}"))?;
    encode_dynamic_to_jpeg_base64(img, max_dim)
}

fn encode_dynamic_to_jpeg_base64(img: DynamicImage, max_dim: u32) -> Result<String, String> {
    let resized = if img.width() > max_dim || img.height() > max_dim {
        img.resize(max_dim, max_dim, FilterType::Triangle)
    } else {
        img
    };
    let rgb = resized.to_rgb8();
    let mut out = Cursor::new(Vec::new());
    let mut encoder = JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY);
    encoder
        .encode_image(&rgb)
        .map_err(|e| format!("Failed to encode JPEG: {e}"))?;
    Ok(BASE64.encode(out.into_inner()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_active_window_is_the_focused_one_of_lume_comp() {
        let win = |id: &str, focused: bool, minimized: bool| lume_wm::WmWindow {
            id: id.into(),
            app_id: format!("app.{id}"),
            title: format!("title {id}"),
            focused,
            minimized,
            ..Default::default()
        };
        let mut state = lume_wm::WmState {
            windows: vec![win("a", false, false), win("b", true, false)],
            focused_window: Some("a".into()),
            ..Default::default()
        };
        let got = active_window_of(&state).unwrap();
        assert_eq!((got.id.as_str(), got.app_id.as_str(), got.title.as_str()), ("a", "app.a", "title a"));
        state.focused_window = None;
        assert_eq!(active_window_of(&state).unwrap().id, "b");
        state.windows[1].minimized = true;
        assert_eq!(active_window_of(&state), None);
        state.windows.clear();
        assert_eq!(active_window_of(&state), None);
    }

    #[test]
    fn encodes_rgba_frame_to_valid_jpeg_base64() {
        let rgba = vec![128u8; 32 * 24 * 4];
        let b64 = encode_rgba_to_jpeg_base64(32, 24, &rgba).expect("jpeg encode");
        let bytes = BASE64.decode(&b64).expect("valid base64");
        assert!(bytes.starts_with(&[0xFF, 0xD8]), "expected JPEG SOI magic");
    }

    fn pid_alive(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .is_ok_and(|s| s.rsplit(") ").next().is_some_and(|rest| !rest.starts_with('Z')))
    }

    #[tokio::test]
    async fn run_cmd_output_kills_child_on_timeout() {
        let pid_file =
            std::env::temp_dir().join(format!("plumed-vision-timeout-{}.pid", std::process::id()));
        let _ = std::fs::remove_file(&pid_file);
        let pid_arg = pid_file.to_string_lossy().into_owned();

        let res = run_cmd_output(
            "/bin/sh",
            &["-c", "echo $$ >\"$1\"; exec /bin/sleep 30", "_", &pid_arg],
            Duration::from_millis(300),
        )
        .await;
        assert!(res.is_none(), "timed-out command should return None");

        let pid: u32 = std::fs::read_to_string(&pid_file)
            .expect("child should have written its pid before timing out")
            .trim()
            .parse()
            .expect("valid pid");
        let _ = std::fs::remove_file(&pid_file);

        let start = std::time::Instant::now();
        while pid_alive(pid) && start.elapsed() < Duration::from_secs(2) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let still_alive = pid_alive(pid);
        if still_alive {
            let _ = std::process::Command::new("/bin/kill")
                .args(["-9", &pid.to_string()])
                .status();
        }
        assert!(!still_alive, "timed-out child {pid} survived timeout");
    }
}
