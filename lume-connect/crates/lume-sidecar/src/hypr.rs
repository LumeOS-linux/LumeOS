//! Hyprland virtual display orchestration (`HEADLESS-sidecar`) and
//! per-device touch/stylus output binding.
//!
//! Respects LumeOS's Lua-based Hyprland 0.57+ configuration (`hyprctl eval`
//! with `hl.monitor(...)`) and falls back gracefully to legacy `hyprctl keyword`
//! on non-Lua Hyprland setups.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use lume_protocol::{SidecarMode, SidecarPlacement};
use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tracing::{debug, info, warn};

use crate::lumecomp::{CompEvent, CompMode, CompSession, StartRequest};
use crate::uinput::{STYLUS_DEVICE_NAME, TOUCH_DEVICE_NAME};

pub const DEFAULT_VIRTUAL_NAME: &str = "HEADLESS-sidecar";

#[derive(Debug, Clone, Deserialize)]
pub struct HyprMonitor {
    pub name: String,
    pub width: i32,
    pub height: i32,
    pub x: i32,
    pub y: i32,
    pub scale: f32,
    #[serde(default)]
    pub transform: u8,
    #[serde(rename = "refreshRate", default)]
    pub refresh_rate: f32,
    #[serde(default)]
    pub disabled: bool,
}

impl HyprMonitor {
    fn oriented_dims(&self) -> (i32, i32) {
        if self.transform % 2 == 1 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }

    pub fn logical_width(&self) -> i32 {
        let s = if self.scale > 0.05 { self.scale } else { 1.0 };
        let (w, _) = self.oriented_dims();
        (w as f32 / s).round() as i32
    }

    pub fn logical_height(&self) -> i32 {
        let s = if self.scale > 0.05 { self.scale } else { 1.0 };
        let (_, h) = self.oriented_dims();
        (h as f32 / s).round() as i32
    }
}

/// Computes a non-overlapping, gap-free logical `(x, y)` placement for a new
/// virtual display relative to the currently enabled physical monitors.
pub fn compute_placement(
    existing: &[HyprMonitor],
    placement: SidecarPlacement,
    virt_width: u32,
    virt_height: u32,
    virt_scale: f32,
) -> (i32, i32) {
    let lit: Vec<&HyprMonitor> = existing.iter().filter(|m| !m.disabled).collect();
    if lit.is_empty() {
        return (0, 0);
    }

    let s = if virt_scale > 0.05 { virt_scale } else { 1.0 };
    let vw = (virt_width as f32 / s).round() as i32;
    let vh = (virt_height as f32 / s).round() as i32;

    let min_x = lit.iter().map(|m| m.x).min().unwrap_or(0);
    let min_y = lit.iter().map(|m| m.y).min().unwrap_or(0);
    let max_x = lit
        .iter()
        .map(|m| m.x + m.logical_width())
        .max()
        .unwrap_or(0);
    let max_y = lit
        .iter()
        .map(|m| m.y + m.logical_height())
        .max()
        .unwrap_or(0);

    match placement {
        SidecarPlacement::Right => {
            // Align vertically with the right-most monitor so cursor crossing is smooth.
            let rightmost_y = lit
                .iter()
                .max_by_key(|m| m.x + m.logical_width())
                .map(|m| m.y)
                .unwrap_or(min_y);
            (max_x, rightmost_y)
        }
        SidecarPlacement::Left => {
            let leftmost_y = lit
                .iter()
                .min_by_key(|m| m.x)
                .map(|m| m.y)
                .unwrap_or(min_y);
            (min_x - vw, leftmost_y)
        }
        SidecarPlacement::Above => (min_x, min_y - vh),
        SidecarPlacement::Below => {
            let bottom_x = lit
                .iter()
                .max_by_key(|m| m.y + m.logical_height())
                .map(|m| m.x)
                .unwrap_or(min_x);
            (bottom_x, max_y)
        }
    }
}

/// Snaps a scale factor to Hyprland's exact `1/120` fractional-scale grid
/// so logical dimensions stay exact and never introduce multi-monitor seams.
pub fn quantize_scale(scale: f32) -> f32 {
    let clamped = scale.clamp(0.5, 3.0);
    (clamped * 120.0).round() / 120.0
}

/// Computes a sensible Hyprland logical scale from the streamed virtual resolution
/// so desktop text and UI stay readable without over-zooming downscaled streams.
pub fn recommended_scale(width: u32, height: u32, _dpi: u32) -> f32 {
    let short_side = width.min(height);
    let raw = if short_side >= 1500 {
        1.5
    } else if short_side >= 1100 {
        1.25
    } else if short_side >= 850 {
        1.25
    } else {
        1.0
    };
    quantize_scale(raw)
}

/// Resolves `$XDG_RUNTIME_DIR/lume-comp.sock` when running under LumeOS's native
/// COSMIC-based compositor (`lume-comp`).
pub fn lume_comp_socket_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("LUME_COMP_SOCK")
        && !p.is_empty()
    {
        let pb = PathBuf::from(p);
        if pb.exists() {
            return Some(pb);
        }
    }
    let rt = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/run/user/1000".into());
    let pb = PathBuf::from(rt).join("lume-comp.sock");
    if pb.exists() && UnixStream::connect(&pb).is_ok() {
        Some(pb)
    } else {
        None
    }
}

pub fn is_lume_comp() -> bool {
    lume_comp_socket_path().is_some()
}

fn lume_comp_request(req_json: &str) -> Result<serde_json::Value, String> {
    let sock_path = lume_comp_socket_path()
        .ok_or_else(|| "lume-comp.sock not available".to_string())?;
    let mut stream = UnixStream::connect(&sock_path)
        .map_err(|e| format!("failed connecting to lume-comp.sock: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    stream
        .write_all(req_json.as_bytes())
        .and_then(|_| stream.write_all(b"\n"))
        .map_err(|e| format!("failed writing to lume-comp.sock: {e}"))?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| format!("failed reading reply from lume-comp.sock: {e}"))?;
    let val: serde_json::Value = serde_json::from_str(&line)
        .map_err(|e| format!("invalid lume-comp JSON reply: {e}"))?;
    if !val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
        let err = val
            .get("error")
            .and_then(|e| e.as_str())
            .unwrap_or("unknown error");
        return Err(format!("lume-comp IPC error: {err}"));
    }
    Ok(val)
}

#[derive(Debug, Clone, Serialize)]
struct LumeCompOutputSpec {
    name: String,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    refresh_mhz: u32,
    scale: f64,
    transform: i32,
    disabled: bool,
}

fn lume_comp_list_monitors() -> Result<Vec<HyprMonitor>, String> {
    let val = lume_comp_request(r#"{"op":"snapshot"}"#)?;
    let outputs = val
        .get("state")
        .and_then(|s| s.get("outputs"))
        .or_else(|| val.get("outputs"))
        .and_then(|o| o.as_array())
        .ok_or_else(|| "lume-comp snapshot missing outputs array".to_string())?;
    let mut out = Vec::with_capacity(outputs.len());
    for o in outputs {
        let name = o
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if name.is_empty() {
            continue;
        }
        let width = o.get("width").and_then(|v| v.as_i64()).unwrap_or(1920) as i32;
        let height = o.get("height").and_then(|v| v.as_i64()).unwrap_or(1080) as i32;
        let x = o.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
        let y = o.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
        let scale = o.get("scale").and_then(|v| v.as_f64()).unwrap_or(1.0) as f32;
        let transform = o.get("transform").and_then(|v| v.as_i64()).unwrap_or(0) as u8;
        let disabled = o.get("disabled").and_then(|v| v.as_bool()).unwrap_or(false);
        let refresh_mhz = o
            .get("refresh_mhz")
            .and_then(|v| v.as_u64())
            .unwrap_or(60_000);
        out.push(HyprMonitor {
            name,
            width,
            height,
            x,
            y,
            scale,
            transform,
            refresh_rate: (refresh_mhz as f32) / 1000.0,
            disabled,
        });
    }
    Ok(out)
}

fn lume_comp_set_output(
    existing: &[HyprMonitor],
    target_name: &str,
    width: u32,
    height: u32,
    fps: u32,
    x: i32,
    y: i32,
    scale: f32,
    disabled: bool,
) -> Result<(), String> {
    let mut specs: Vec<LumeCompOutputSpec> = existing
        .iter()
        .map(|m| {
            if m.name == target_name {
                LumeCompOutputSpec {
                    name: m.name.clone(),
                    x,
                    y,
                    width: width as i32,
                    height: height as i32,
                    refresh_mhz: fps.max(30) * 1000,
                    scale: f64::from(scale),
                    transform: 0,
                    disabled,
                }
            } else {
                LumeCompOutputSpec {
                    name: m.name.clone(),
                    x: m.x,
                    y: m.y,
                    width: m.width,
                    height: m.height,
                    refresh_mhz: (m.refresh_rate.max(30.0) * 1000.0).round() as u32,
                    scale: f64::from(m.scale),
                    transform: i32::from(m.transform),
                    disabled: m.disabled,
                }
            }
        })
        .collect();
    if !specs.iter().any(|s| s.name == target_name) {
        specs.push(LumeCompOutputSpec {
            name: target_name.to_string(),
            x,
            y,
            width: width as i32,
            height: height as i32,
            refresh_mhz: fps.max(30) * 1000,
            scale: f64::from(scale),
            transform: 0,
            disabled,
        });
    }
    let req = serde_json::json!({
        "op": "action",
        "action": {
            "type": "set_outputs",
            "outputs": specs,
        }
    });
    lume_comp_request(&req.to_string()).map(|_| ())
}

/// The output to mirror when the tablet names none: an enabled monitor that is not a Sidecar output,
/// preferring a real connector. A VM's only screen is `Virtual-1` (virtio-gpu), so a name that looks
/// virtual is still a target when nothing else is there.
fn mirror_target(monitors: &[HyprMonitor]) -> Option<String> {
    let usable = |m: &&HyprMonitor| !m.disabled && !m.name.starts_with("SIDECAR-");
    monitors
        .iter()
        .filter(usable)
        .find(|m| !is_virtual_output_name(&m.name))
        .or_else(|| monitors.iter().find(usable))
        .map(|m| m.name.clone())
}

fn is_virtual_output_name(name: &str) -> bool {
    name.starts_with("Virtual-")
        || name.starts_with("HEADLESS")
        || name.starts_with("WL-")
        || name.starts_with("Unknown-")
}

/// Resolves `HYPRLAND_INSTANCE_SIGNATURE` even when launched from a systemd unit
/// or non-interactive shell where the variable wasn't exported.
pub fn hypr_signature() -> Option<String> {
    if let Ok(sig) = std::env::var("HYPRLAND_INSTANCE_SIGNATURE")
        && !sig.is_empty()
    {
        return Some(sig);
    }
    let rt = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/run/user/1000".into());
    let dir = std::path::Path::new(&rt).join("hypr");
    let entries = std::fs::read_dir(dir).ok()?;
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() && p.join(".socket.sock").exists() {
            return e.file_name().into_string().ok();
        }
    }
    None
}

async fn run_hyprctl(args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("hyprctl");
    if let Some(sig) = hypr_signature() {
        cmd.env("HYPRLAND_INSTANCE_SIGNATURE", sig);
    }
    let out = cmd
        .args(args)
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| format!("failed to spawn hyprctl: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    if out.status.success() {
        Ok(stdout)
    } else {
        Err(format!("hyprctl {:?} failed: {} {}", args, stdout.trim(), stderr.trim()))
    }
}

pub async fn list_monitors() -> Result<Vec<HyprMonitor>, String> {
    if is_lume_comp() {
        return tokio::task::spawn_blocking(lume_comp_list_monitors)
            .await
            .map_err(|e| format!("lume-comp snapshot task failed: {e}"))?;
    }
    let raw = run_hyprctl(&["monitors", "all", "-j"]).await?;
    serde_json::from_str(&raw).map_err(|e| format!("invalid hyprctl monitors json: {e}"))
}

/// Configures a monitor via Lua `hyprctl eval` first (LumeOS / Hyprland 0.57+),
/// falling back to legacy `hyprctl keyword monitor`.
async fn configure_monitor(
    output: &str,
    width: u32,
    height: u32,
    fps: u32,
    x: i32,
    y: i32,
    scale: f32,
) -> Result<(), String> {
    let lua = format!(
        "hl.monitor({{ output = \"{output}\", mode = \"{width}x{height}@{fps}.00Hz\", position = \"{x}x{y}\", scale = {scale:.4}, transform = 0, disabled = false, mirror = \"\" }})"
    );
    match run_hyprctl(&["eval", &lua]).await {
        Ok(out) if !out.to_ascii_lowercase().contains("error") => {
            debug!(%output, %lua, "configured Hyprland monitor via Lua eval");
            return Ok(());
        }
        Ok(out) => debug!(%output, %out, "hyprctl eval returned notice, trying keyword fallback"),
        Err(e) => debug!(%output, %e, "hyprctl eval unavailable, trying keyword fallback"),
    }

    let spec = format!("{output},{width}x{height}@{fps},{x}x{y},{scale:.4}");
    run_hyprctl(&["keyword", "monitor", &spec]).await.map(|_| ())
}

/// Binds Lume Sidecar's virtual touch & stylus `uinput` devices exclusively to
/// `output_name` so touch and pen input map 1:1 to the Sidecar screen without
/// drifting across physical monitors.
pub async fn bind_touch_and_stylus_to_output(output_name: &str) {
    if is_lume_comp() {
        debug!(%output_name, "running on lume-comp; skipping Hyprland touch/stylus binding");
        return;
    }
    let touch_slug = TOUCH_DEVICE_NAME.to_ascii_lowercase().replace(' ', "-");
    let stylus_slug = STYLUS_DEVICE_NAME.to_ascii_lowercase().replace(' ', "-");

    // Lua Hyprland 0.57+ API + legacy keyword fallback.
    let lua = format!(
        "hl.config({{ input = {{ touchdevice = {{ output = \"{output_name}\", enabled = true }}, tablet = {{ output = \"{output_name}\" }} }} }})\n\
         pcall(function() hl.device(\"{touch_slug}\", {{ output = \"{output_name}\" }}) end)\n\
         pcall(function() hl.device(\"{stylus_slug}\", {{ output = \"{output_name}\" }}) end)"
    );
    if run_hyprctl(&["eval", &lua]).await.is_err() {
        let _ = run_hyprctl(&["keyword", "input:touchdevice:output", output_name]).await;
        let _ = run_hyprctl(&["keyword", "input:tablet:output", output_name]).await;
        let _ = run_hyprctl(&[
            "keyword",
            &format!("device[{touch_slug}]:output"),
            output_name,
        ])
        .await;
        let _ = run_hyprctl(&[
            "keyword",
            &format!("device[{stylus_slug}]:output"),
            output_name,
        ])
        .await;
    }
    info!(%output_name, "bound Sidecar touch & stylus uinput devices to output");
}

/// Dispatches a compositor-native gesture triggered from the tablet (e.g. 3-finger swipe).
pub async fn dispatch_gesture(output_name: &str, action: &str) {
    if is_lume_comp() {
        let req = match action {
            "fullscreen" => Some(r#"{"op":"action","action":{"type":"toggle_maximize_focused"}}"#),
            _ => None,
        };
        if let Some(body) = req {
            let body = body.to_string();
            let _ = tokio::task::spawn_blocking(move || lume_comp_request(&body)).await;
        }
        return;
    }
    let res = match action {
        "workspace_next" => {
            let _ = run_hyprctl(&["dispatch", "focusmonitor", output_name]).await;
            run_hyprctl(&["dispatch", "workspace", "m+1"]).await
        }
        "workspace_prev" => {
            let _ = run_hyprctl(&["dispatch", "focusmonitor", output_name]).await;
            run_hyprctl(&["dispatch", "workspace", "m-1"]).await
        }
        "workspace_empty" => {
            let _ = run_hyprctl(&["dispatch", "focusmonitor", output_name]).await;
            run_hyprctl(&["dispatch", "workspace", "empty"]).await
        }
        "close_window" => run_hyprctl(&["dispatch", "killactive"]).await,
        "fullscreen" => run_hyprctl(&["dispatch", "fullscreen", "1"]).await,
        _ => {
            debug!(%action, "ignoring unknown gesture action");
            return;
        }
    };
    if let Err(e) = res {
        warn!(%action, error = %e, "gesture dispatch failed");
    }
}

/// Active display lease for a Sidecar session. Automatically destroys any
/// virtual `HEADLESS-*` monitor it created when dropped.
pub struct SidecarDisplay {
    pub output_name: String,
    pub is_virtual: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub scale: f32,
    pub x: i32,
    pub y: i32,
    /// The `lume-comp` session behind this display, when the compositor has Sidecar sessions.
    pub comp: Option<CompSession>,
    /// Events of that session, for whoever runs it.
    pub comp_events: Option<tokio::sync::mpsc::UnboundedReceiver<CompEvent>>,
    torn_down: bool,
}

impl SidecarDisplay {
    pub async fn create(
        mode: SidecarMode,
        placement: SidecarPlacement,
        mirror_output: Option<&str>,
        width: u32,
        height: u32,
        fps: u32,
        scale: f32,
    ) -> Result<Self, String> {
        if let Some(sock) = lume_comp_socket_path() {
            let probe = sock.clone();
            let native = tokio::task::spawn_blocking(move || crate::lumecomp::supports_sidecar(&probe))
                .await
                .unwrap_or(false);
            if native {
                return Self::create_comp(sock, mode, placement, mirror_output, width, height, fps, scale)
                    .await;
            }
        }

        let before = list_monitors().await?;

        if mode == SidecarMode::Mirror {
            let target = mirror_output
                .and_then(|n| before.iter().find(|m| m.name == n && !m.disabled))
                .or_else(|| before.iter().find(|m| !m.disabled))
                .ok_or_else(|| "no enabled monitor found to mirror".to_string())?;
            info!(output = %target.name, "Sidecar mirror mode attached to physical monitor");
            return Ok(Self {
                output_name: target.name.clone(),
                is_virtual: false,
                width: target.width.max(1) as u32,
                height: target.height.max(1) as u32,
                fps: target.refresh_rate.round().max(30.0) as u32,
                scale: target.scale,
                x: target.x,
                y: target.y,
                comp: None,
                comp_events: None,
                torn_down: false,
            });
        }

        // LumeOS native compositor (`lume-comp` / COSMIC fork): attach to a virtual/vkms output
        // (`Virtual-*` / `HEADLESS-*`) and position it cleanly via `SetOutputs`.
        if is_lume_comp() {
            let virt = before
                .iter()
                .find(|m| is_virtual_output_name(&m.name))
                .cloned()
                .ok_or_else(|| {
                    "lume-comp has no virtual output yet; run `sudo modprobe vkms` (creates Virtual-1) or start Sidecar in Mirror mode".to_string()
                })?;
            let physical: Vec<HyprMonitor> = before
                .iter()
                .filter(|m| m.name != virt.name && !is_virtual_output_name(&m.name))
                .cloned()
                .collect();
            let (x, y) = compute_placement(&physical, placement, width, height, scale);
            let before_clone = before.clone();
            let out_name = virt.name.clone();
            let _ = tokio::task::spawn_blocking(move || {
                lume_comp_set_output(&before_clone, &out_name, width, height, fps, x, y, scale, false)
            })
            .await;
            tokio::time::sleep(Duration::from_millis(150)).await;
            let actual = list_monitors()
                .await
                .ok()
                .and_then(|list| list.into_iter().find(|m| m.name == virt.name))
                .unwrap_or(virt);
            info!(
                output = %actual.name,
                width = actual.width,
                height = actual.height,
                scale = actual.scale,
                x = actual.x,
                y = actual.y,
                "attached Sidecar to lume-comp virtual display"
            );
            return Ok(Self {
                output_name: actual.name,
                is_virtual: true,
                width: actual.width.max(1) as u32,
                height: actual.height.max(1) as u32,
                fps: actual.refresh_rate.round().max(30.0) as u32,
                scale: actual.scale,
                x: actual.x,
                y: actual.y,
                comp: None,
                comp_events: None,
                torn_down: false,
            });
        }

        // Remove any stale HEADLESS-sidecar left by a previous hard crash.
        if before.iter().any(|m| m.name == DEFAULT_VIRTUAL_NAME) {
            let _ = run_hyprctl(&["output", "remove", DEFAULT_VIRTUAL_NAME]).await;
            tokio::time::sleep(Duration::from_millis(120)).await;
        }

        let before_names: HashSet<String> = list_monitors()
            .await
            .unwrap_or(before.clone())
            .into_iter()
            .map(|m| m.name)
            .collect();

        // Try creating named headless output first; fall back to unnamed if older syntax.
        if run_hyprctl(&["output", "create", "headless", DEFAULT_VIRTUAL_NAME])
            .await
            .is_err()
        {
            run_hyprctl(&["output", "create", "headless"]).await?;
        }

        // Wait briefly for Hyprland to register the new output.
        let mut created_name = None;
        for _ in 0..15 {
            tokio::time::sleep(Duration::from_millis(60)).await;
            if let Ok(after) = list_monitors().await {
                if let Some(found) = after
                    .iter()
                    .find(|m| m.name == DEFAULT_VIRTUAL_NAME || (!before_names.contains(&m.name) && m.name.starts_with("HEADLESS")))
                {
                    created_name = Some(found.name.clone());
                    break;
                }
            }
        }

        let output_name = created_name
            .ok_or_else(|| "Hyprland did not expose a HEADLESS output after creation".to_string())?;

        let current_physical: Vec<HyprMonitor> = before
            .into_iter()
            .filter(|m| m.name != output_name && !m.name.starts_with("HEADLESS"))
            .collect();
        let (x, y) = compute_placement(&current_physical, placement, width, height, scale);

        configure_monitor(&output_name, width, height, fps, x, y, scale).await?;
        tokio::time::sleep(Duration::from_millis(120)).await;

        info!(
            %output_name,
            width,
            height,
            fps,
            scale,
            x,
            y,
            "created Hyprland Sidecar virtual display"
        );

        Ok(Self {
            output_name,
            is_virtual: true,
            width,
            height,
            fps,
            scale,
            x,
            y,
            comp: None,
            comp_events: None,
            torn_down: false,
        })
    }

    /// A display made by `lume-comp`: a virtual output that extends the desktop, or an output that
    /// exists, mirrored. `width` and `height` are the device's screen.
    #[allow(clippy::too_many_arguments)]
    async fn create_comp(
        sock: PathBuf,
        mode: SidecarMode,
        placement: SidecarPlacement,
        mirror_output: Option<&str>,
        width: u32,
        height: u32,
        fps: u32,
        scale: f32,
    ) -> Result<Self, String> {
        let request = match mode {
            SidecarMode::Mirror => {
                let target = match mirror_output {
                    Some(name) => name.to_string(),
                    None => {
                        let monitors = tokio::task::spawn_blocking(lume_comp_list_monitors)
                            .await
                            .map_err(|e| e.to_string())??;
                        mirror_target(&monitors)
                            .ok_or_else(|| "no enabled monitor found to mirror".to_string())?
                    }
                };
                comp_request(CompMode::Mirror, width, height, fps, scale, Some(target))
            }
            _ => {
                if placement != SidecarPlacement::Right {
                    // lume-comp places a new output right of the others; it can be moved in Settings.
                    info!(?placement, "lume-comp places the Sidecar output on the right");
                }
                comp_request(CompMode::Extend, width, height, fps, scale, None)
            }
        };
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let session = tokio::task::spawn_blocking(move || CompSession::start(&sock, &request, tx))
            .await
            .map_err(|e| e.to_string())??;
        let info = session.info.clone();
        info!(
            id = info.id,
            output = %info.output,
            mode = ?info.mode,
            touch = %info.touch_device,
            pen = %info.pen_device,
            fit = ?info.fit,
            "lume-comp Sidecar session started"
        );
        // The stream carries the captured picture: the tablet's screen when extending, the
        // mirrored output when mirroring (the device fits it into `fit`).
        let (w, h) = if info.mode == CompMode::Mirror {
            (info.output_width.max(1) as u32, info.output_height.max(1) as u32)
        } else {
            (info.width, info.height)
        };
        Ok(Self {
            output_name: info.output.clone(),
            is_virtual: info.virtual_output,
            width: w,
            height: h,
            fps,
            scale,
            x: 0,
            y: 0,
            comp: Some(session),
            comp_events: Some(rx),
            torn_down: false,
        })
    }

    pub async fn reconfigure(
        &mut self,
        width: u32,
        height: u32,
        fps: u32,
        scale: f32,
    ) -> Result<(), String> {
        if let Some(mut session) = self.comp.take() {
            let target = (session.info.mode == CompMode::Mirror).then(|| session.info.output.clone());
            let mode = session.info.mode;
            let request = comp_request(mode, width, height, fps, scale, target);
            let (session, result) = tokio::task::spawn_blocking(move || {
                let result = session.change(&request);
                (session, result)
            })
            .await
            .map_err(|e| e.to_string())?;
            let info = session.info.clone();
            self.comp = Some(session);
            result?;
            self.output_name = info.output.clone();
            (self.width, self.height) = if info.mode == CompMode::Mirror {
                (info.output_width.max(1) as u32, info.output_height.max(1) as u32)
            } else {
                (info.width, info.height)
            };
            self.fps = fps;
            self.scale = scale;
            info!(output = %self.output_name, width, height, fps, scale, "reconfigured lume-comp Sidecar session");
            return Ok(());
        }
        if !self.is_virtual {
            return Ok(());
        }
        if is_lume_comp() {
            let cur = list_monitors().await?;
            let out_name = self.output_name.clone();
            let (x, y) = (self.x, self.y);
            tokio::task::spawn_blocking(move || {
                lume_comp_set_output(&cur, &out_name, width, height, fps, x, y, scale, false)
            })
            .await
            .map_err(|e| e.to_string())??;
        } else {
            configure_monitor(&self.output_name, width, height, fps, self.x, self.y, scale).await?;
        }
        self.width = width;
        self.height = height;
        self.fps = fps;
        self.scale = scale;
        info!(output = %self.output_name, width, height, fps, scale, "reconfigured virtual display");
        Ok(())
    }

    pub async fn teardown(&mut self) {
        if let Some(mut session) = self.comp.take() {
            self.torn_down = true;
            info!(output = %self.output_name, "ending lume-comp Sidecar session");
            let _ = tokio::task::spawn_blocking(move || session.stop()).await;
            return;
        }
        if self.torn_down || !self.is_virtual {
            return;
        }
        self.torn_down = true;
        if is_lume_comp() {
            info!(output = %self.output_name, "disabling lume-comp virtual display");
            if let Ok(cur) = list_monitors().await {
                let out_name = self.output_name.clone();
                let (w, h, fps, x, y, sc) = (self.width, self.height, self.fps, self.x, self.y, self.scale);
                let _ = tokio::task::spawn_blocking(move || {
                    lume_comp_set_output(&cur, &out_name, w, h, fps, x, y, sc, true)
                })
                .await;
            }
            return;
        }
        info!(output = %self.output_name, "removing Hyprland Sidecar virtual display");
        if let Err(e) = run_hyprctl(&["output", "remove", &self.output_name]).await {
            warn!(output = %self.output_name, error = %e, "failed to remove virtual display");
        }
    }
}

impl Drop for SidecarDisplay {
    fn drop(&mut self) {
        // A lume-comp session ends when its connection closes, which dropping `comp` does.
        if self.comp.is_some() || self.torn_down || !self.is_virtual {
            return;
        }
        self.torn_down = true;
        if is_lume_comp() {
            if let Ok(cur) = lume_comp_list_monitors() {
                let _ = lume_comp_set_output(
                    &cur,
                    &self.output_name,
                    self.width,
                    self.height,
                    self.fps,
                    self.x,
                    self.y,
                    self.scale,
                    true,
                );
            }
            return;
        }
        let mut cmd = std::process::Command::new("hyprctl");
        if let Some(sig) = hypr_signature() {
            cmd.env("HYPRLAND_INSTANCE_SIGNATURE", sig);
        }
        let _ = cmd
            .args(["output", "remove", &self.output_name])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn comp_request(
    mode: CompMode,
    width: u32,
    height: u32,
    fps: u32,
    scale: f32,
    target: Option<String>,
) -> StartRequest {
    let extend = mode == CompMode::Extend;
    StartRequest {
        mode,
        width,
        height,
        refresh_mhz: extend.then_some(fps.clamp(1, 500) * 1000),
        scale: extend.then_some(f64::from(scale)),
        name: None,
        target,
        resume: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(name: &str, disabled: bool) -> HyprMonitor {
        HyprMonitor {
            name: name.into(),
            width: 1920,
            height: 1080,
            x: 0,
            y: 0,
            scale: 1.0,
            transform: 0,
            refresh_rate: 60.0,
            disabled,
        }
    }

    #[test]
    fn mirror_prefers_a_real_screen_and_never_a_sidecar_one() {
        let desk = [mon("SIDECAR-1", false), mon("HEADLESS-2", false), mon("DP-1", true), mon("HDMI-A-1", false)];
        assert_eq!(mirror_target(&desk).as_deref(), Some("HDMI-A-1"));
        // a VM: the only screen is virtio-gpu's Virtual-1, and it is still the one to mirror
        let vm = [mon("SIDECAR-1", false), mon("Virtual-1", false)];
        assert_eq!(mirror_target(&vm).as_deref(), Some("Virtual-1"));
        assert_eq!(mirror_target(&[mon("SIDECAR-1", false), mon("DP-1", true)]), None);
    }

    #[test]
    fn comp_requests_carry_what_each_mode_takes() {
        let extend = comp_request(CompMode::Extend, 2560, 1600, 60, 1.5, None);
        assert_eq!((extend.refresh_mhz, extend.scale), (Some(60_000), Some(1.5)));
        let mirror = comp_request(CompMode::Mirror, 2560, 1600, 60, 1.5, Some("HDMI-A-1".into()));
        assert_eq!((mirror.refresh_mhz, mirror.scale), (None, None));
        assert_eq!(mirror.target.as_deref(), Some("HDMI-A-1"));
    }

    fn sample_monitors() -> Vec<HyprMonitor> {
        vec![
            HyprMonitor {
                name: "eDP-1".into(),
                width: 1920,
                height: 1200,
                x: 0,
                y: 0,
                scale: 1.0,
                transform: 0,
                refresh_rate: 60.0,
                disabled: false,
            },
            HyprMonitor {
                name: "HDMI-A-1".into(),
                width: 3840,
                height: 2160,
                x: 1920,
                y: 0,
                scale: 1.6,
                transform: 0,
                refresh_rate: 60.0,
                disabled: false,
            },
        ]
    }

    #[test]
    fn placement_right_avoids_gaps_with_fractional_scale() {
        let ms = sample_monitors();
        // HDMI-A-1 logical width = 3840 / 1.6 = 2400 -> max_x = 1920 + 2400 = 4320
        assert_eq!(
            compute_placement(&ms, SidecarPlacement::Right, 2560, 1600, 1.5),
            (4320, 0)
        );
    }

    #[test]
    fn placement_left_accounts_for_virtual_logical_width() {
        let ms = sample_monitors();
        // Virtual logical width = 2400 / 1.5 = 1600 -> x = -1600
        assert_eq!(
            compute_placement(&ms, SidecarPlacement::Left, 2400, 1600, 1.5),
            (-1600, 0)
        );
    }

    #[test]
    fn recommended_scale_matches_device_classes() {
        assert_eq!(recommended_scale(2560, 1600, 266), 1.5);
        assert_eq!(recommended_scale(1920, 1200, 200), 1.25);
        assert_eq!(recommended_scale(1920, 896, 425), 1.25);
        assert_eq!(recommended_scale(1280, 800, 160), 1.0);
    }
}
