// SPDX-License-Identifier: GPL-3.0-or-later
//! Active window / screen capture encoded as compact JPEG (max 1280px, quality 80).

use std::io::Cursor;
use std::process::Stdio;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, RgbaImage};
use lume_shell_core::capture::Capturer;
use serde_json::Value;
use tokio::process::Command;

const MAX_DIMENSION: u32 = 1280;
const JPEG_QUALITY: u8 = 80;

/// Captures the active window (preferred via `lume_shell_core::capture::Capturer`) or falls back
/// to `grim` for the focused monitor / full desktop.
///
/// Returns `(mime_type, base64_jpeg)` where `mime_type` is always `"image/jpeg"`.
pub async fn capture_active_screen(capturer: Option<&Capturer>) -> Result<(String, String), String> {
    if let Some(addr) = query_active_window_address().await
        && let Some(cap) = capturer
        && let Some(frame) = cap.grab(&addr, MAX_DIMENSION).await
    {
        match encode_rgba_to_jpeg_base64(frame.width, frame.height, &frame.rgba) {
            Ok(b64) => return Ok(("image/jpeg".to_string(), b64)),
            Err(err) => {
                log::warn!("vision: RGBA JPEG encode failed ({err}); falling back to grim");
            }
        }
    }

    capture_via_grim().await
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

async fn query_active_window_address() -> Option<String> {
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

async fn query_focused_monitor() -> Option<String> {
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

async fn capture_via_grim() -> Result<(String, String), String> {
    let focused = query_focused_monitor().await;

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
                .ok_or_else(|| "Failed to capture screen via Hyprland capture or grim".to_string())?,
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
