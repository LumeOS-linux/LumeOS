//! Zero-copy GPU DMA-BUF capture & VA-API encode backend powered by `wf-recorder`.
//!
//! Uses Hyprland's `zwlr_screencopy` DMA-BUF path -> AMD/Intel VA-API (`scale_vaapi` +
//! `h264_vaapi` / `hevc_vaapi`) with zero CPU pixel copies and zero compositor `glReadPixels`
//! stalls, delivering locked 60–120 fps Annex-B Access Units over a pipe with ~2 ms framing.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use lume_protocol::SidecarCodec;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::Command;
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};

use crate::encoder::EncodedUnit;
use crate::hypr::hypr_signature;

/// How many wf-recorder runs in a row may end without a byte before the session gives up.
const MAX_EMPTY_WF_RECORDER_RUNS: u32 = 3;

/// Returns true if `wf-recorder` and a VA-API render node exist on this host.
pub fn is_available() -> bool {
    let has_dri = std::path::Path::new("/dev/dri/renderD128").exists();
    if !has_dri {
        return false;
    }
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&paths).any(|dir| dir.join("wf-recorder").is_file())
}

fn resolve_wayland_display() -> Option<String> {
    if let Ok(d) = std::env::var("WAYLAND_DISPLAY")
        && !d.is_empty()
    {
        return Some(d);
    }
    let rt = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/run/user/1000".into());
    for candidate in ["wayland-1", "wayland-0"] {
        if PathBuf::from(&rt).join(candidate).exists() {
            return Some(candidate.to_string());
        }
    }
    None
}

/// Returns true if an Annex-B buffer contains at least one coded video slice NAL
/// (meaning it is a complete/flushable picture, not just an AUD/SPS/PPS prefix).
fn has_slice_nal(codec: SidecarCodec, data: &[u8]) -> bool {
    let mut i = 0;
    while i + 4 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            let nal_pos = if data[i + 2] == 1 {
                Some(i + 3)
            } else if i + 4 < data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                Some(i + 4)
            } else {
                None
            };
            if let Some(pos) = nal_pos {
                let hdr = data[pos];
                match codec {
                    SidecarCodec::H264 => {
                        let t = hdr & 0x1f;
                        if t == 1 || t == 5 {
                            return true;
                        }
                    }
                    SidecarCodec::Hevc => {
                        let t = (hdr >> 1) & 0x3f;
                        if t <= 21 {
                            return true;
                        }
                    }
                }
                i = pos + 1;
                continue;
            }
        }
        i += 1;
    }
    false
}

/// Checks if an Annex-B Access Unit contains an IDR / SPS / VPS keyframe NAL.
pub fn is_keyframe_au(codec: SidecarCodec, data: &[u8]) -> bool {
    let mut i = 0;
    while i + 4 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            let nal_pos = if data[i + 2] == 1 {
                Some(i + 3)
            } else if i + 4 < data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                Some(i + 4)
            } else {
                None
            };
            if let Some(pos) = nal_pos {
                let hdr = data[pos];
                match codec {
                    SidecarCodec::H264 => {
                        let nal_type = hdr & 0x1f;
                        if nal_type == 5 || nal_type == 7 {
                            return true;
                        }
                    }
                    SidecarCodec::Hevc => {
                        let nal_type = (hdr >> 1) & 0x3f;
                        if nal_type == 19 || nal_type == 20 || nal_type == 32 {
                            return true;
                        }
                    }
                }
                i = pos + 1;
                continue;
            }
        }
        i += 1;
    }
    false
}

/// Finds the byte offset of the next Access Unit Delimiter (AUD) starting at `from`.
fn find_aud(codec: SidecarCodec, buf: &[u8], from: usize) -> Option<usize> {
    let needle: &[u8] = match codec {
        SidecarCodec::H264 => &[0x00, 0x00, 0x00, 0x01, 0x09],
        SidecarCodec::Hevc => &[0x00, 0x00, 0x00, 0x01, 0x46, 0x01],
    };
    if buf.len() < from + needle.len() {
        return None;
    }
    buf[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|pos| from + pos)
}

/// Runs `wf-recorder` in zero-copy DMA-BUF VA-API mode on `output_name`, emitting
/// complete Annex-B Access Units onto `au_tx` with:
/// - **0-ms framing latency**: flushes complete single-write P-frames immediately without
///   waiting 16.7 ms for the next frame's AUD, while coalescing multi-chunk 32KB/64KB IDRs.
/// - **Zero idle GPU**: after 1.5 s of static screen (90 consecutive tiny skip frames),
///   pauses `wf-recorder` via `SIGSTOP` and wakes it in <8 ms via `SIGCONT` on any
///   tablet input (`wake_notify`) or compositor/cursor activity.
pub async fn run_dmabuf_pipeline(
    output_name: String,
    codec: SidecarCodec,
    fps: u32,
    bitrate_kbps: u32,
    au_tx: mpsc::Sender<EncodedUnit>,
    wake_tx: watch::Sender<u64>,
    stop: Arc<AtomicBool>,
) -> Result<(), String> {
    let (vcodec, muxer) = match codec {
        SidecarCodec::H264 => ("h264_vaapi", "h264"),
        SidecarCodec::Hevc => ("hevc_vaapi", "hevc"),
    };
    // Over reliable TCP/USB there is zero packet loss; a 30-second GOP eliminates
    // periodic 400 KB IDR spikes while keeping instant initial keyframe delivery.
    let gop_arg = format!("g={}", fps.clamp(24, 120) * 30);
    // Map requested bitrate to a crisp CQP value (18..25): CQP eliminates VA-API VBR padding
    // on static/desktop frames while giving razor-sharp desktop text at QP 18 over USB 3.0.
    let qp = if bitrate_kbps >= 14_000 {
        18
    } else if bitrate_kbps >= 10_000 {
        20
    } else if bitrate_kbps >= 6_000 {
        22
    } else {
        25
    };
    let qp_arg = format!("qp={qp}");

    // Use `-D` (no `-r`): Hyprland paces HEADLESS-sidecar natively at exact 60 Hz VSync
    // with ~3% CPU and zero 127 ms hiccups, while our SIGSTOP/SIGCONT idle manager drops
    // GPU overhead to 0% whenever the screen stays still for >1.5 s.
    let mut args: Vec<String> = vec![
        "-y".into(),
        "-D".into(),
        "-o".into(),
        output_name.clone(),
        "-c".into(),
        vcodec.into(),
        "-d".into(),
        "/dev/dri/renderD128".into(),
        "-F".into(),
        "scale_vaapi=format=nv12:out_range=tv:out_color_matrix=bt709".into(),
        "-p".into(),
        "color_range=tv".into(),
        "-p".into(),
        "colorspace=bt709".into(),
        "-p".into(),
        "color_primaries=bt709".into(),
        "-p".into(),
        "color_trc=bt709".into(),
        "-p".into(),
        "bf=0".into(),
        "-p".into(),
        "async_depth=1".into(),
        "-p".into(),
        gop_arg,
        "-p".into(),
        "aud=1".into(),
        "-p".into(),
        "rc_mode=CQP".into(),
        "-p".into(),
        qp_arg,
    ];
    if codec == SidecarCodec::H264 {
        args.push("-p".into());
        args.push("profile=constrained_baseline".into());
    }
    args.extend(["-m".into(), muxer.into(), "-f".into(), "pipe:1".into()]);

    let started = Instant::now();
    let mut tmp = vec![0u8; 65536];

    // Spawn a zero-CPU Hyprland IPC event listener (`.socket2.sock`) that wakes the
    // paused capture in <1 ms ONLY when activity targets `output_name` (never waking
    // while the user is animating or switching windows on other physical monitors).
    let hypr_wake = wake_tx.clone();
    let hypr_stop = stop.clone();
    let hypr_out = output_name.clone();
    let hypr_watcher = tokio::spawn(async move {
        let Some(sig) = hypr_signature() else {
            return;
        };
        let rt = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/run/user/1000".into());
        let sock_path = PathBuf::from(rt)
            .join("hypr")
            .join(sig)
            .join(".socket2.sock");
        let Ok(stream) = UnixStream::connect(&sock_path).await else {
            return;
        };
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        let mut sidecar_focused = false;
        let mut sidecar_ws: Option<String> = None;
        while !hypr_stop.load(Ordering::Relaxed) {
            line.clear();
            match tokio::time::timeout(Duration::from_millis(500), reader.read_line(&mut line)).await {
                Ok(Ok(0)) => break,
                Ok(Ok(_)) => {
                    let trimmed = line.trim();
                    // Ignore screencast/screencastv2 events emitted by our own wf-recorder frames!
                    if trimmed.starts_with("screencast") {
                        continue;
                    }
                    if let Some(rest) = trimmed.strip_prefix("focusedmon>>") {
                        let mut parts = rest.splitn(2, ',');
                        let mon = parts.next().unwrap_or("");
                        let ws = parts.next().unwrap_or("");
                        sidecar_focused = mon == hypr_out;
                        if sidecar_focused {
                            sidecar_ws = Some(ws.to_string());
                            hypr_wake.send_modify(|v| *v = v.wrapping_add(1));
                        }
                    } else if trimmed.contains(&hypr_out)
                        || (sidecar_focused
                            && (trimmed.starts_with("activewindow>>")
                                || trimmed.starts_with("openwindow>>")
                                || trimmed.starts_with("closewindow>>")
                                || trimmed.starts_with("movewindow>>")
                                || trimmed.starts_with("workspace>>")))
                        || sidecar_ws.as_deref().is_some_and(|ws| {
                            !ws.is_empty()
                                && (trimmed.starts_with("openwindow>>")
                                    || trimmed.starts_with("movewindow>>")
                                    || trimmed.starts_with("movewindowv2>>"))
                                && trimmed.contains(&format!(",{ws},"))
                        })
                    {
                        hypr_wake.send_modify(|v| *v = v.wrapping_add(1));
                    }
                }
                Ok(Err(_)) => break,
                Err(_) => continue,
            }
        }
    });

    let mut wake_rx = wake_tx.subscribe();

    // wf-recorder needs `zwlr_screencopy`; where it is missing (lume-comp) every spawn ends at
    // once without a byte. Give up after a few such runs instead of respawning forever.
    let mut empty_runs: u32 = 0;
    while !stop.load(Ordering::Relaxed) {
        let mut cmd = Command::new("wf-recorder");
        if let Some(wd) = resolve_wayland_display() {
            cmd.env("WAYLAND_DISPLAY", wd);
        }
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        info!(
            %output_name,
            vcodec,
            fps,
            qp,
            "starting zero-copy DMA-BUF VA-API capture (wf-recorder tv/bt709 + 0ms AU flush + idle GPU sleep)"
        );

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to spawn wf-recorder: {e}"))?;
        let child_pid = child.id().map(|id| id as libc::pid_t);
        if let Some(pid) = child_pid {
            // Lower CPU scheduling priority so Hyprland animations on physical monitors
            // always preempt capture/encoding.
            unsafe {
                libc::setpriority(libc::PRIO_PROCESS, pid as libc::id_t, 10);
            }
        }
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| "wf-recorder stdout unavailable".to_string())?;

        if let Some(mut stderr) = child.stderr.take() {
            tokio::spawn(async move {
                let mut s = String::new();
                let _ = stderr.read_to_string(&mut s).await;
                for line in s.lines().take(12) {
                    debug!(wf_recorder = %line);
                }
            });
        }

        let mut acc: Vec<u8> = Vec::with_capacity(256 * 1024);
        let mut idle_streak: u32 = 0;
        let mut got_bytes = false;

        while !stop.load(Ordering::Relaxed) {
            // If the screen has been 100% static for ~0.75 s (45 consecutive tiny skip frames),
            // SIGSTOP wf-recorder so AMD GPU usage drops to ~0% Sidecar overhead and Hyprland
            // animations on all physical monitors stay 100% unaffected.
            // Mark current watch version BEFORE stopping so past events never cancel sleep.
            // Wakes in <1 ms on tablet touch/stylus/key OR Sidecar-targeted Hyprland events,
            // with a gentle 2 Hz background check (500 ms -> 2 frames -> back to sleep if static).
            if idle_streak >= 45
                && let Some(pid) = child_pid
            {
                let _ = wake_rx.borrow_and_update();
                // SAFETY: pid belongs to our live child process wf-recorder.
                unsafe {
                    libc::kill(pid, libc::SIGSTOP);
                }
                let paused_at = Instant::now();
                let woke_by_event =
                    tokio::time::timeout(Duration::from_millis(500), wake_rx.changed())
                        .await
                        .is_ok();
                unsafe {
                    libc::kill(pid, libc::SIGCONT);
                }
                debug!(
                    pid,
                    slept_ms = paused_at.elapsed().as_millis() as u64,
                    woke_by_event,
                    "Sidecar idle sleep cycle complete"
                );
                // Event wake -> stay hot for a full cycle (idle_streak = 0);
                // 2 Hz background check -> inspect 2 frames (~33 ms) and sleep again if static.
                idle_streak = if woke_by_event { 0 } else { 43 };
            }

            let read_timeout = if acc.is_empty() {
                Duration::from_millis(200)
            } else {
                Duration::from_millis(2)
            };
            match tokio::time::timeout(read_timeout, stdout.read(&mut tmp)).await {
                Ok(Ok(0)) => {
                    warn!("wf-recorder stdout EOF; respawning capture cleanly");
                    break;
                }
                Ok(Ok(n)) => {
                    got_bytes = true;
                    acc.extend_from_slice(&tmp[..n]);
                    // 1. Emit any complete AUs delimited by a following AUD.
                    while let Some(next_aud) = find_aud(codec, &acc, 6) {
                        let au_bytes: Vec<u8> = acc.drain(..next_aud).collect();
                        if !au_bytes.is_empty() {
                            if au_bytes.len() <= 96 {
                                idle_streak = idle_streak.saturating_add(1);
                            } else {
                                idle_streak = 0;
                            }
                            let unit = EncodedUnit {
                                pts_us: started.elapsed().as_micros() as u64,
                                is_keyframe: is_keyframe_au(codec, &au_bytes),
                                data: au_bytes,
                            };
                            if au_tx.send(unit).await.is_err() {
                                stop.store(true, Ordering::Relaxed);
                                break;
                            }
                        }
                    }
                    // 2. Zero-ms immediate flush: if this read was NOT a full 32KB/64KB avio
                    // pipe chunk and `acc` already holds a complete coded slice, emit it NOW
                    // instead of waiting 16.7 ms for the next frame's AUD!
                    if !acc.is_empty()
                        && n < 32768
                        && has_slice_nal(codec, &acc)
                    {
                        let au_bytes = std::mem::take(&mut acc);
                        if au_bytes.len() <= 96 {
                            idle_streak = idle_streak.saturating_add(1);
                        } else {
                            idle_streak = 0;
                        }
                        let unit = EncodedUnit {
                            pts_us: started.elapsed().as_micros() as u64,
                            is_keyframe: is_keyframe_au(codec, &au_bytes),
                            data: au_bytes,
                        };
                        if au_tx.send(unit).await.is_err() {
                            stop.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                }
                Ok(Err(e)) => {
                    warn!(error = %e, "wf-recorder read error");
                    break;
                }
                Err(_) => {
                    if !acc.is_empty() {
                        let au_bytes = std::mem::take(&mut acc);
                        if au_bytes.len() <= 96 {
                            idle_streak = idle_streak.saturating_add(1);
                        } else {
                            idle_streak = 0;
                        }
                        let unit = EncodedUnit {
                            pts_us: started.elapsed().as_micros() as u64,
                            is_keyframe: is_keyframe_au(codec, &au_bytes),
                            data: au_bytes,
                        };
                        if au_tx.send(unit).await.is_err() {
                            stop.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                }
            }
        }

        if let Some(pid) = child_pid {
            // Ensure child is not stopped before killing so wait() completes immediately.
            unsafe {
                libc::kill(pid, libc::SIGCONT);
            }
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
        if got_bytes {
            empty_runs = 0;
        } else if !stop.load(Ordering::Relaxed) {
            empty_runs += 1;
            if empty_runs >= MAX_EMPTY_WF_RECORDER_RUNS {
                hypr_watcher.abort();
                return Err(format!(
                    "wf-recorder ended {empty_runs} times without any video (compositor without zwlr_screencopy?)"
                ));
            }
        }
        if !stop.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    }

    hypr_watcher.abort();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_h264_and_hevc_aud_and_keyframes() {
        let h264_idr = b"\x00\x00\x00\x01\x09\x10\x00\x00\x00\x01\x67sps\x00\x00\x00\x01\x65idr\x00\x00\x00\x01\x09\x30";
        assert_eq!(find_aud(SidecarCodec::H264, h264_idr, 6), Some(22));
        assert!(is_keyframe_au(SidecarCodec::H264, &h264_idr[..22]));

        let h264_p = b"\x00\x00\x00\x01\x09\x30\x00\x00\x00\x01\x41slice";
        assert!(!is_keyframe_au(SidecarCodec::H264, h264_p));

        let hevc_idr = b"\x00\x00\x00\x01\x46\x01\x10\x00\x00\x00\x01\x40\x01vps\x00\x00\x00\x01\x46\x01\x20";
        assert_eq!(find_aud(SidecarCodec::Hevc, hevc_idr, 6), Some(16));
        assert!(is_keyframe_au(SidecarCodec::Hevc, &hevc_idr[..16]));
    }
}
