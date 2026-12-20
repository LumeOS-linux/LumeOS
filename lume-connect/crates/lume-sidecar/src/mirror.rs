//! Native ultra-low-latency Android -> PC screen mirror (`lume-sidecar mirror`).
//!
//! 100% LumeOS-native, zero external mirroring dependencies (`scrcpy`-free):
//! - Embeds our own 14 KB Android DEX server (`com.lume.mirror.MirrorServer`) directly
//!   inside `lume-sidecar` and launches it over USB `adb reverse` (`TCP_NODELAY` +
//!   `TCP_QUICKACK`), auto-detecting the device's native refresh rate (120 Hz on S22 Ultra,
//!   60 Hz on Tab S7 FE).
//! - Decodes the H.265 / H.264 stream on the AMD/Intel VCN hardware decoder
//!   (`h265parse`/`h264parse` -> `vah265dec`/`vah264dec` -> `vapostproc` -> `waylandsink`)
//!   with **0 frames held** and **0.34–0.50 ms** zero-copy DMA-BUF presentation directly into
//!   Hyprland.
//! - Hosts `waylandsink` inside a single native Wayland `xdg_toplevel` window that forwards
//!   mouse clicks/drags, right-click Back, middle-click Home, wheel scroll, keyboard
//!   input, and multi-finger touch directly to Android with `<1 ms` latency.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use gstreamer as gst;
use gstreamer::glib::translate::from_glib_full;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use gstreamer_video::prelude::{VideoOverlayExt, VideoOverlayExtManual};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::fs::{MemfdFlags, memfd_create};
use sha2::{Digest, Sha256};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tracing::{debug, info, warn};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool,
    wl_surface, wl_touch,
};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

/// Embedded 14 KB native Android mirror DEX server (built from `mirror-server/`).
const LUME_MIRROR_DEX: &[u8] = include_bytes!("../assets/lume-mirror-server.dex");
const MIRROR_REMOTE_DEX: &str = "/data/local/tmp/lume-mirror-server.dex";
const MIRROR_MAIN_CLASS: &str = "com.lume.mirror.MirrorServer";

#[link(name = "gstwayland-1.0")]
unsafe extern "C" {
    fn gst_wl_display_handle_context_new(
        display: *mut libc::c_void,
    ) -> *mut gst::ffi::GstContext;
}

/// Configuration for `lume-sidecar mirror`.
#[derive(Debug, Clone)]
pub struct MirrorConfig {
    /// Remote device_id managed by lumed (e.g. "s22" or "tab") — zero ADB, works over LAN & 4G.
    pub device: Option<String>,
    pub serial: Option<String>,
    pub force_relay: bool,
    pub relay_url: Option<String>,
    pub relay_token: Option<String>,
    pub codec: String, // "h265" or "h264"
    pub max_size: u32,
    pub max_fps: u32,      // 0 = auto-detect device native refresh rate
    pub bitrate_mbps: u32, // 0 = auto (24 USB, 16 LAN, 8 relay/4G)
    pub screen_off: bool,
    pub stay_awake: bool,
    pub new_display: Option<String>,
}

impl Default for MirrorConfig {
    fn default() -> Self {
        Self {
            device: None,
            serial: None,
            force_relay: false,
            relay_url: None,
            relay_token: None,
            codec: "h265".into(),
            max_size: 1600,
            max_fps: 0,
            bitrate_mbps: 0,
            screen_off: false,
            stay_awake: true,
            new_display: None,
        }
    }
}

/// Unified blocking byte stream for USB/LAN `TcpStream` or `lume-relay` `UnixStream` bridge.
enum StreamIo {
    Tcp(TcpStream),
    Unix(UnixStream),
}

impl StreamIo {
    fn set_read_timeout(&self, dur: Option<Duration>) -> std::io::Result<()> {
        match self {
            Self::Tcp(s) => s.set_read_timeout(dur),
            Self::Unix(s) => s.set_read_timeout(dur),
        }
    }
}

impl Read for StreamIo {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Tcp(s) => s.read(buf),
            Self::Unix(s) => s.read(buf),
        }
    }
}

impl Write for StreamIo {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Tcp(s) => s.write(buf),
            Self::Unix(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Tcp(s) => s.flush(),
            Self::Unix(s) => s.flush(),
        }
    }
}

fn ensure_wayland_env() {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return;
    }
    let rt = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/run/user/1000".into());
    for candidate in ["wayland-1", "wayland-0"] {
        if PathBuf::from(&rt).join(candidate).exists() {
            // SAFETY: called once before connecting to Wayland.
            unsafe {
                std::env::set_var("WAYLAND_DISPLAY", candidate);
            }
            return;
        }
    }
}

fn parse_adb_devices(stdout: &str) -> (Option<(String, String)>, Option<(String, String)>) {
    let mut usb_dev = None;
    let mut wifi_dev = None;
    for line in stdout.lines().skip(1) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() < 2 || parts[1] != "device" {
            continue;
        }
        let serial = parts[0];
        let is_usb =
            parts.iter().any(|p| p.starts_with("usb:")) && !serial.contains("._adb-tls-connect.");
        let model = parts
            .iter()
            .find_map(|p| p.strip_prefix("model:"))
            .unwrap_or(serial)
            .replace('_', " ");
        if is_usb {
            if usb_dev.is_none() {
                usb_dev = Some((serial.to_string(), model));
            }
        } else if wifi_dev.is_none() {
            wifi_dev = Some((serial.to_string(), model));
        }
    }
    (usb_dev, wifi_dev)
}

/// Detects an attached Android device, preferring physical USB and automatically
/// falling back to wireless ADB (including `adb mdns services` auto-connect).
/// Returns `(serial, model, is_wireless)`.
fn detect_device_serial() -> Result<(String, String, bool), String> {
    let query = || -> Result<String, String> {
        let out = Command::new("adb")
            .args(["devices", "-l"])
            .output()
            .map_err(|e| format!("failed to run adb: {e}"))?;
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    };
    let (usb_dev, wifi_dev) = parse_adb_devices(&query()?);
    if let Some((s, m)) = usb_dev {
        return Ok((s, m, false));
    }
    if let Some((s, m)) = wifi_dev {
        return Ok((s, m, true));
    }

    // Try auto-connecting discovered wireless ADB mDNS endpoints.
    if let Ok(mdns) = Command::new("adb").args(["mdns", "services"]).output() {
        let text = String::from_utf8_lossy(&mdns.stdout);
        for line in text.lines().skip(1) {
            if let Some(addr) = line.split_whitespace().last()
                && addr.contains(':')
            {
                let _ = Command::new("adb")
                    .args(["connect", addr])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
        let (usb2, wifi2) = parse_adb_devices(&query()?);
        if let Some((s, m)) = usb2 {
            return Ok((s, m, false));
        }
        if let Some((s, m)) = wifi2 {
            return Ok((s, m, true));
        }
    }

    Err("no USB or wireless Android device found via `adb devices -l`".into())
}

fn resolve_device_lan_ip(serial: &str) -> Option<IpAddr> {
    // Fast path: serial is `ip:port`
    if let Some((host, _)) = serial.rsplit_once(':')
        && let Ok(ip) = host.parse::<IpAddr>()
    {
        return Some(ip);
    }
    // Fallback: ask Android for its wlan0 IPv4 address.
    let out = Command::new("adb")
        .args(["-s", serial, "shell", "ip", "-4", "addr", "show", "wlan0"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    for tok in text.split_whitespace() {
        if let Some((ip_str, _)) = tok.split_once('/')
            && let Ok(ip) = ip_str.parse::<IpAddr>()
            && !ip.is_loopback()
        {
            return Some(ip);
        }
    }
    None
}

fn rand_auth_token() -> String {
    let mut raw = [0u8; 16];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom")
        && f.read_exact(&mut raw).is_ok()
    {
        return raw.iter().map(|b| format!("{b:02x}")).collect();
    }
    format!(
        "{:016x}{:016x}",
        rand_session_id() as u64,
        std::process::id() as u64 ^ 0x517c_c1b7_2722_0a95
    )
}

fn load_relay_url_from_env_file() -> Option<String> {
    let home = std::env::var("HOME").ok()?;
    let path = PathBuf::from(home).join(".config/lume-connect/env");
    let content = std::fs::read_to_string(path).ok()?;
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix("LUME_RELAY_URL=") {
            let v = val.trim().trim_matches('"').trim_matches('\'');
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

fn lume_ctl_exec(device: &str, shell_cmd: &str) -> Result<String, String> {
    let out = Command::new("lume-ctl")
        .args(["exec", device, shell_cmd])
        .output()
        .map_err(|e| format!("failed running `lume-ctl exec`: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("lume-ctl exec failed: {}", err.trim()));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let parsed: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("invalid lume-ctl JSON: {e}"))?;
    if !parsed.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
        return Err(format!("lume-ctl error: {}", text.trim()));
    }
    let data = parsed.get("data");
    let stdout = data
        .and_then(|d| d.get("stdout"))
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .to_string();
    if !data.and_then(|d| d.get("ok")).and_then(|v| v.as_bool()).unwrap_or(true) {
        return Err(format!("remote shell on `{device}` failed: {}", stdout.trim()));
    }
    Ok(stdout)
}

fn sync_dex_via_lume_ctl(device: &str) -> Result<(), String> {
    let mut hasher = Sha256::new();
    hasher.update(LUME_MIRROR_DEX);
    let expected_sha = hex::encode(hasher.finalize());

    if let Ok(cur) = lume_ctl_exec(
        device,
        &format!("sha256sum {MIRROR_REMOTE_DEX} 2>/dev/null || true"),
    ) && cur.trim().starts_with(&expected_sha)
    {
        debug!(%device, "remote lume-mirror-server.dex already up to date");
        return Ok(());
    }

    let b64 = base64::engine::general_purpose::STANDARD.encode(LUME_MIRROR_DEX);
    let cmd = format!(
        "rm -f {MIRROR_REMOTE_DEX} && printf '%s' '{b64}' | base64 -d > {MIRROR_REMOTE_DEX} && chmod 444 {MIRROR_REMOTE_DEX}"
    );
    lume_ctl_exec(device, &cmd)?;
    info!(
        %device,
        bytes = LUME_MIRROR_DEX.len(),
        "synced native lume-mirror-server.dex via lumed"
    );
    Ok(())
}

fn parse_wlan_ip_from_brief(text: &str) -> Option<IpAddr> {
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 3 && parts[0].starts_with("wlan") {
            for tok in &parts[2..] {
                if let Some((ip_s, _)) = tok.split_once('/')
                    && let Ok(ip) = ip_s.parse::<IpAddr>()
                    && !ip.is_loopback()
                {
                    return Some(ip);
                }
            }
        }
    }
    None
}

fn same_lan_reachable(target_ip: IpAddr) -> bool {
    let IpAddr::V4(t4) = target_ip else {
        return false;
    };
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else {
        return false;
    };
    if sock.connect((target_ip, 5555)).is_err() {
        return false;
    }
    let Ok(SocketAddr::V4(l4)) = sock.local_addr() else {
        return false;
    };
    let a = l4.ip().octets();
    let b = t4.octets();
    a[0] == b[0] && a[1] == b[1] && a[2] == b[2]
}

fn parse_refresh_rate_text(text: &str) -> u32 {
    for line in text.lines() {
        if let Some(idx) = line.find("renderFrameRate ") {
            let rest = &line[idx + "renderFrameRate ".len()..];
            let num: String = rest
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            if let Ok(v) = num.parse::<f32>()
                && (30.0..=240.0).contains(&v)
            {
                return v.round() as u32;
            }
        }
    }
    60
}

fn spawn_relay_ws_bridge(
    relay_url: String,
    token: String,
    session: String,
) -> Result<
    (
        StreamIo,
        StreamIo,
        std::sync::mpsc::Receiver<Result<(), String>>,
        std::thread::JoinHandle<()>,
    ),
    String,
> {
    let (video_read, mut video_write) =
        UnixStream::pair().map_err(|e| format!("UnixStream::pair(video) failed: {e}"))?;
    let (ctrl_read, ctrl_write) =
        UnixStream::pair().map_err(|e| format!("UnixStream::pair(ctrl) failed: {e}"))?;

    let (joined_tx, joined_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();

    let handle = std::thread::Builder::new()
        .name("lume-mirror-relay-ws".into())
        .spawn(move || {
            #[allow(deprecated)]
            let _ = rustls::crypto::ring::default_provider().install_default();
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                let _ = joined_tx.send(Err("failed creating tokio runtime for relay".into()));
                return;
            };
            rt.block_on(async move {
                let (mut ws, _) = match tokio_tungstenite::connect_async(&relay_url).await {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = joined_tx.send(Err(format!("relay WSS connect failed: {e}")));
                        return;
                    }
                };
                let join = serde_json::json!({
                    "type": "stream_join",
                    "token": token,
                    "session": session,
                });
                if let Err(e) = ws.send(WsMessage::Text(join.to_string().into())).await {
                    let _ = joined_tx.send(Err(format!("relay stream_join send failed: {e}")));
                    return;
                }
                let _ = joined_tx.send(Ok(()));

                // Wait for stream_ready from lume-relay once Android joins the session.
                let wait_ready = tokio::time::timeout(Duration::from_secs(16), async {
                    while let Some(frame) = ws.next().await {
                        match frame {
                            Ok(WsMessage::Text(txt)) => {
                                if txt.contains("stream_ready") {
                                    return Ok(());
                                }
                                if txt.contains("\"error\"") {
                                    return Err(format!("relay error: {txt}"));
                                }
                            }
                            Ok(WsMessage::Ping(p)) => {
                                let _ = ws.send(WsMessage::Pong(p)).await;
                            }
                            Ok(WsMessage::Close(_)) => {
                                return Err("relay closed before stream_ready".into());
                            }
                            Err(e) => return Err(format!("relay read error: {e}")),
                            _ => {}
                        }
                    }
                    Err("relay stream ended before ready".into())
                })
                .await;

                match wait_ready {
                    Ok(Ok(())) => {
                        let _ = ready_tx.send(Ok(()));
                    }
                    Ok(Err(e)) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                    Err(_) => {
                        let _ = ready_tx.send(Err("timed out waiting for device to join relay".into()));
                        return;
                    }
                }

                let (mut ws_tx, mut ws_rx) = ws.split();
                let (ctrl_tx, mut ctrl_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(128);

                // Blocking reader thread for local ctrl_read -> async WS Binary sender.
                let ctrl_reader = std::thread::Builder::new()
                    .name("lume-mirror-ctrl-up".into())
                    .spawn(move || {
                        let mut r = ctrl_read;
                        let mut buf = [0u8; 2048];
                        loop {
                            match r.read(&mut buf) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => {
                                    if ctrl_tx.blocking_send(buf[..n].to_vec()).is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                    });

                let tx_task = async {
                    while let Some(pkt) = ctrl_rx.recv().await {
                        if ws_tx.send(WsMessage::Binary(pkt.into())).await.is_err() {
                            break;
                        }
                    }
                    let _ = ws_tx.send(WsMessage::Close(None)).await;
                };

                let rx_task = async {
                    while let Some(frame) = ws_rx.next().await {
                        match frame {
                            Ok(WsMessage::Binary(data)) => {
                                if video_write.write_all(&data).is_err() {
                                    break;
                                }
                            }
                            Ok(WsMessage::Close(_)) | Err(_) => break,
                            _ => {}
                        }
                    }
                };

                tokio::select! {
                    _ = tx_task => {}
                    _ = rx_task => {}
                }
                let _ = ctrl_reader.map(|h| h.join());
            });
        })
        .map_err(|e| format!("failed spawning relay bridge thread: {e}"))?;

    match joined_rx.recv_timeout(Duration::from_secs(8)) {
        Ok(Ok(())) => Ok((StreamIo::Unix(video_read), StreamIo::Unix(ctrl_write), ready_rx, handle)),
        Ok(Err(e)) => Err(e),
        Err(_) => Err("timed out connecting to lume-relay WSS".into()),
    }
}

fn detect_device_refresh_rate(serial: &str) -> u32 {
    let Ok(out) = Command::new("adb")
        .args(["-s", serial, "shell", "dumpsys", "display"])
        .output()
    else {
        return 60;
    };
    parse_refresh_rate_text(&String::from_utf8_lossy(&out.stdout))
}

fn set_socket_low_latency(stream: &TcpStream) {
    let _ = stream.set_nodelay(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let one: libc::c_int = 1;
        unsafe {
            libc::setsockopt(
                stream.as_raw_fd(),
                libc::IPPROTO_TCP,
                libc::TCP_QUICKACK,
                (&one as *const libc::c_int).cast(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
    }
}

/// Thread-safe writer to `MirrorServer`'s control channel.
#[derive(Clone)]
struct MirrorControl {
    stream: Arc<Mutex<StreamIo>>,
    video_w: Arc<AtomicU32>,
    video_h: Arc<AtomicU32>,
}

impl MirrorControl {
    fn send_raw(&self, bytes: &[u8]) {
        if let Ok(mut s) = self.stream.lock() {
            let _ = s.write_all(bytes);
        }
    }

    /// `INJECT_TOUCH_EVENT` (type = 2):
    /// `u8 type(2), u8 action(0=DOWN,1=UP,2=MOVE), u64 pointer_id, i32 x, i32 y,
    ///  u16 screen_w, u16 screen_h, u16 pressure, u32 action_btn, u32 buttons`
    fn send_touch(&self, action: u8, pointer_id: u64, x: i32, y: i32, pressure: u16, buttons: u32) {
        let w = self.video_w.load(Ordering::Relaxed).max(1) as u16;
        let h = self.video_h.load(Ordering::Relaxed).max(1) as u16;
        let cx = x.clamp(0, i32::from(w.saturating_sub(1)));
        let cy = y.clamp(0, i32::from(h.saturating_sub(1)));
        let mut pkt = [0u8; 32];
        pkt[0] = 2;
        pkt[1] = action;
        pkt[2..10].copy_from_slice(&pointer_id.to_be_bytes());
        pkt[10..14].copy_from_slice(&cx.to_be_bytes());
        pkt[14..18].copy_from_slice(&cy.to_be_bytes());
        pkt[18..20].copy_from_slice(&w.to_be_bytes());
        pkt[20..22].copy_from_slice(&h.to_be_bytes());
        pkt[22..24].copy_from_slice(&pressure.to_be_bytes());
        pkt[24..28].copy_from_slice(&0u32.to_be_bytes());
        pkt[28..32].copy_from_slice(&buttons.to_be_bytes());
        self.send_raw(&pkt);
    }

    /// `INJECT_SCROLL_EVENT` (type = 3):
    /// `u8 type(3), i32 x, i32 y, u16 w, u16 h, i16 hscroll, i16 vscroll, i32 buttons`
    fn send_scroll(&self, x: i32, y: i32, hscroll: f32, vscroll: f32) {
        let w = self.video_w.load(Ordering::Relaxed).max(1) as u16;
        let h = self.video_h.load(Ordering::Relaxed).max(1) as u16;
        let cx = x.clamp(0, i32::from(w.saturating_sub(1)));
        let cy = y.clamp(0, i32::from(h.saturating_sub(1)));
        let hs = (hscroll.clamp(-1.0, 1.0) * 32767.0) as i16;
        let vs = (vscroll.clamp(-1.0, 1.0) * 32767.0) as i16;
        let mut pkt = [0u8; 21];
        pkt[0] = 3;
        pkt[1..5].copy_from_slice(&cx.to_be_bytes());
        pkt[5..9].copy_from_slice(&cy.to_be_bytes());
        pkt[9..11].copy_from_slice(&w.to_be_bytes());
        pkt[11..13].copy_from_slice(&h.to_be_bytes());
        pkt[13..15].copy_from_slice(&hs.to_be_bytes());
        pkt[15..17].copy_from_slice(&vs.to_be_bytes());
        pkt[17..21].copy_from_slice(&0i32.to_be_bytes());
        self.send_raw(&pkt);
    }

    /// `INJECT_KEYCODE` (type = 0):
    /// `u8 type(0), u8 action(0=DOWN,1=UP), u32 keycode, u32 repeat, u32 metastate`
    fn send_key(&self, action: u8, android_keycode: u32, metastate: u32) {
        let mut pkt = [0u8; 14];
        pkt[0] = 0;
        pkt[1] = action;
        pkt[2..6].copy_from_slice(&android_keycode.to_be_bytes());
        pkt[6..10].copy_from_slice(&0u32.to_be_bytes());
        pkt[10..14].copy_from_slice(&metastate.to_be_bytes());
        self.send_raw(&pkt);
    }

    /// `SET_DISPLAY_POWER` (type = 10): `u8 type(10), u8 on(0|1)`
    fn set_display_power(&self, on: bool) {
        self.send_raw(&[10, u8::from(on)]);
    }
}

/// Maps a point `(px, py)` inside a `(win_w, win_h)` window to aspect-fitted Android
/// video coordinates `(ax, ay)` inside `(vid_w, vid_h)`.
pub fn map_window_to_video(
    px: f64,
    py: f64,
    win_w: i32,
    win_h: i32,
    vid_w: u32,
    vid_h: u32,
) -> (i32, i32) {
    let ww = (win_w.max(1)) as f64;
    let wh = (win_h.max(1)) as f64;
    let vw = (vid_w.max(1)) as f64;
    let vh = (vid_h.max(1)) as f64;
    let win_ar = ww / wh;
    let vid_ar = vw / vh;
    let (ox, oy, rw, rh) = if win_ar > vid_ar {
        let rh = wh;
        let rw = wh * vid_ar;
        ((ww - rw) * 0.5, 0.0, rw, rh)
    } else {
        let rw = ww;
        let rh = ww / vid_ar;
        (0.0, (wh - rh) * 0.5, rw, rh)
    };
    let nx = ((px - ox) / rw.max(1.0)).clamp(0.0, 1.0);
    let ny = ((py - oy) / rh.max(1.0)).clamp(0.0, 1.0);
    ((nx * vw).round() as i32, (ny * vh).round() as i32)
}

/// Maps Linux evdev keycode (from `wl_keyboard::Event::Key`) to Android `KeyEvent.KEYCODE_*`.
fn linux_key_to_android(evdev: u32) -> Option<u32> {
    Some(match evdev {
        1 => 4,    // ESC -> KEYCODE_BACK
        2 => 8,    // 1
        3 => 9,    // 2
        4 => 10,   // 3
        5 => 11,   // 4
        6 => 12,   // 5
        7 => 13,   // 6
        8 => 14,   // 7
        9 => 15,   // 8
        10 => 16,  // 9
        11 => 7,   // 0
        12 => 69,  // MINUS
        13 => 70,  // EQUALS
        14 => 67,  // BACKSPACE -> DEL
        15 => 61,  // TAB
        16 => 45,  // Q
        17 => 51,  // W
        18 => 33,  // E
        19 => 46,  // R
        20 => 48,  // T
        21 => 53,  // Y
        22 => 49,  // U
        23 => 37,  // I
        24 => 43,  // O
        25 => 44,  // P
        26 => 71,  // LEFT_BRACKET
        27 => 72,  // RIGHT_BRACKET
        28 => 66,  // ENTER
        29 => 113, // LEFT_CTRL
        30 => 29,  // A
        31 => 47,  // S
        32 => 32,  // D
        33 => 34,  // F
        34 => 35,  // G
        35 => 36,  // H
        36 => 38,  // J
        37 => 39,  // K
        38 => 40,  // L
        39 => 74,  // SEMICOLON
        40 => 75,  // APOSTROPHE
        41 => 68,  // GRAVE
        42 => 59,  // LEFT_SHIFT
        43 => 73,  // BACKSLASH
        44 => 54,  // Z
        45 => 52,  // X
        46 => 31,  // C
        47 => 50,  // V
        48 => 30,  // B
        49 => 42,  // N
        50 => 41,  // M
        51 => 55,  // COMMA
        52 => 56,  // PERIOD
        53 => 76,  // SLASH
        54 => 60,  // RIGHT_SHIFT
        56 => 57,  // LEFT_ALT
        57 => 62,  // SPACE
        58 => 115, // CAPS_LOCK
        97 => 114, // RIGHT_CTRL
        100 => 58, // RIGHT_ALT
        102 => 122, // MOVE_HOME
        103 => 19, // DPAD_UP
        104 => 92, // PAGE_UP
        105 => 21, // DPAD_LEFT
        106 => 22, // DPAD_RIGHT
        107 => 123, // MOVE_END
        108 => 20, // DPAD_DOWN
        109 => 93, // PAGE_DOWN
        111 => 112, // FORWARD_DEL
        125 => 3,  // LEFT_META -> HOME
        _ => return None,
    })
}

struct MirrorWindowState {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    viewporter: Option<wp_viewporter::WpViewporter>,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    touch: Option<wl_touch::WlTouch>,

    surface: Option<wl_surface::WlSurface>,
    viewport: Option<wp_viewport::WpViewport>,
    bg_buffer: Option<wl_buffer::WlBuffer>,
    xdg_surface: Option<xdg_surface::XdgSurface>,
    xdg_toplevel: Option<xdg_toplevel::XdgToplevel>,

    win_w: i32,
    win_h: i32,
    configured: bool,
    closed: bool,

    // Pointer / Touch / Keyboard state
    ptr_x: f64,
    ptr_y: f64,
    left_down: bool,
    scroll_dx: f32,
    scroll_dy: f32,
    meta_state: u32,
    touch_coords: HashMap<i32, (f64, f64)>,

    control: MirrorControl,
    overlay: Option<gst_video::VideoOverlay>,
}

impl MirrorWindowState {
    fn map_xy(&self, px: f64, py: f64) -> (i32, i32) {
        map_window_to_video(
            px,
            py,
            self.win_w,
            self.win_h,
            self.control.video_w.load(Ordering::Relaxed),
            self.control.video_h.load(Ordering::Relaxed),
        )
    }

    fn apply_size(&mut self, w: i32, h: i32) {
        if w > 0 && h > 0 {
            self.win_w = w;
            self.win_h = h;
        }
        if let Some(ref vp) = self.viewport {
            vp.set_destination(self.win_w.max(1), self.win_h.max(1));
        }
        if let (Some(surf), Some(buf)) = (&self.surface, &self.bg_buffer) {
            surf.attach(Some(buf), 0, 0);
            surf.damage_buffer(0, 0, 1, 1);
            surf.commit();
        }
        if let Some(ref ov) = self.overlay {
            let _ = ov.set_render_rectangle(0, 0, self.win_w.max(1), self.win_h.max(1));
            ov.expose();
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for MirrorWindowState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    state.compositor =
                        Some(registry.bind(name, version.min(5), qh, ()));
                }
                "wl_shm" => {
                    state.shm = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "xdg_wm_base" => {
                    state.wm_base = Some(registry.bind(name, version.min(5), qh, ()));
                }
                "wp_viewporter" => {
                    state.viewporter = Some(registry.bind(name, 1, qh, ()));
                }
                "wl_seat" => {
                    state.seat = Some(registry.bind(name, version.min(7), qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for MirrorWindowState {
    fn event(
        _: &mut Self,
        _: &wl_compositor::WlCompositor,
        _: wl_compositor::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for MirrorWindowState {
    fn event(
        _: &mut Self,
        _: &wl_surface::WlSurface,
        _: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm::WlShm, ()> for MirrorWindowState {
    fn event(
        _: &mut Self,
        _: &wl_shm::WlShm,
        _: wl_shm::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm_pool::WlShmPool, ()> for MirrorWindowState {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for MirrorWindowState {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wp_viewporter::WpViewporter, ()> for MirrorWindowState {
    fn event(
        _: &mut Self,
        _: &wp_viewporter::WpViewporter,
        _: wp_viewporter::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wp_viewport::WpViewport, ()> for MirrorWindowState {
    fn event(
        _: &mut Self,
        _: &wp_viewport::WpViewport,
        _: wp_viewport::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for MirrorWindowState {
    fn event(
        _: &mut Self,
        wm: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for MirrorWindowState {
    fn event(
        state: &mut Self,
        xdg_surf: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surf.ack_configure(serial);
            state.configured = true;
            let (w, h) = (state.win_w, state.win_h);
            state.apply_size(w, h);
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for MirrorWindowState {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                if width > 0 && height > 0 {
                    state.win_w = width;
                    state.win_h = height;
                }
            }
            xdg_toplevel::Event::Close => {
                state.closed = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for MirrorWindowState {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            if caps.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            }
            if caps.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
            if caps.contains(wl_seat::Capability::Touch) && state.touch.is_none() {
                state.touch = Some(seat.get_touch(qh, ()));
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for MirrorWindowState {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface_x,
                surface_y,
                ..
            } => {
                state.ptr_x = surface_x;
                state.ptr_y = surface_y;
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.ptr_x = surface_x;
                state.ptr_y = surface_y;
                if state.left_down {
                    let (ax, ay) = state.map_xy(surface_x, surface_y);
                    state.control.send_touch(2, 1, ax, ay, 0xffff, 1);
                }
            }
            wl_pointer::Event::Button {
                button,
                state: WEnum::Value(btn_state),
                ..
            } => {
                let pressed = btn_state == wl_pointer::ButtonState::Pressed;
                match button {
                    272 => {
                        // Left click -> Android touch down/up
                        state.left_down = pressed;
                        let (ax, ay) = state.map_xy(state.ptr_x, state.ptr_y);
                        state.control.send_touch(
                            if pressed { 0 } else { 1 },
                            1,
                            ax,
                            ay,
                            if pressed { 0xffff } else { 0 },
                            u32::from(pressed),
                        );
                    }
                    273 => {
                        // Right click -> Android Back
                        state.control.send_key(if pressed { 0 } else { 1 }, 4, 0);
                    }
                    274 => {
                        // Middle click -> Android Home
                        state.control.send_key(if pressed { 0 } else { 1 }, 3, 0);
                    }
                    _ => {}
                }
            }
            wl_pointer::Event::Axis {
                axis: WEnum::Value(ax),
                value,
                ..
            } => {
                // Wayland scroll value is in surface px (positive = down/right).
                // Android MotionEvent AXIS_VSCROLL expects positive = scroll UP.
                match ax {
                    wl_pointer::Axis::VerticalScroll => {
                        state.scroll_dy += (-value as f32) / 18.0;
                    }
                    wl_pointer::Axis::HorizontalScroll => {
                        state.scroll_dx += (-value as f32) / 18.0;
                    }
                    _ => {}
                }
            }
            wl_pointer::Event::Frame => {
                if state.scroll_dx.abs() > 0.01 || state.scroll_dy.abs() > 0.01 {
                    let (ax, ay) = state.map_xy(state.ptr_x, state.ptr_y);
                    state
                        .control
                        .send_scroll(ax, ay, state.scroll_dx, state.scroll_dy);
                    state.scroll_dx = 0.0;
                    state.scroll_dy = 0.0;
                }
            }
            wl_pointer::Event::Leave { .. } => {
                if state.left_down {
                    state.left_down = false;
                    let (ax, ay) = state.map_xy(state.ptr_x, state.ptr_y);
                    state.control.send_touch(1, 1, ax, ay, 0, 0);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for MirrorWindowState {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Modifiers { mods_depressed, .. } => {
                let mut meta = 0u32;
                if (mods_depressed & 0x01) != 0 {
                    meta |= 0x01 | 0x40; // META_SHIFT_ON | META_SHIFT_LEFT_ON
                }
                if (mods_depressed & 0x04) != 0 {
                    meta |= 0x1000 | 0x2000; // META_CTRL_ON | META_CTRL_LEFT_ON
                }
                if (mods_depressed & 0x08) != 0 {
                    meta |= 0x02 | 0x10; // META_ALT_ON | META_ALT_LEFT_ON
                }
                state.meta_state = meta;
            }
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(kstate),
                ..
            } => {
                if let Some(android_kc) = linux_key_to_android(key) {
                    let action = if kstate == wl_keyboard::KeyState::Pressed {
                        0
                    } else {
                        1
                    };
                    state.control.send_key(action, android_kc, state.meta_state);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_touch::WlTouch, ()> for MirrorWindowState {
    fn event(
        state: &mut Self,
        _: &wl_touch::WlTouch,
        event: wl_touch::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_touch::Event::Down { id, x, y, .. } => {
                state.touch_coords.insert(id, (x, y));
                let (ax, ay) = state.map_xy(x, y);
                state
                    .control
                    .send_touch(0, (id as u64) + 100, ax, ay, 0xffff, 0);
            }
            wl_touch::Event::Motion { id, x, y, .. } => {
                state.touch_coords.insert(id, (x, y));
                let (ax, ay) = state.map_xy(x, y);
                state
                    .control
                    .send_touch(2, (id as u64) + 100, ax, ay, 0xffff, 0);
            }
            wl_touch::Event::Up { id, .. } => {
                if let Some((x, y)) = state.touch_coords.remove(&id) {
                    let (ax, ay) = state.map_xy(x, y);
                    state.control.send_touch(1, (id as u64) + 100, ax, ay, 0, 0);
                }
            }
            wl_touch::Event::Cancel => {
                let pts: Vec<(i32, (f64, f64))> = state.touch_coords.drain().collect();
                for (id, (x, y)) in pts {
                    let (ax, ay) = state.map_xy(x, y);
                    state.control.send_touch(1, (id as u64) + 100, ax, ay, 0, 0);
                }
            }
            _ => {}
        }
    }
}

fn recv_exact<R: Read>(stream: &mut R, buf: &mut [u8]) -> std::io::Result<()> {
    stream.read_exact(buf)
}

fn create_1x1_shm_buffer(
    shm: &wl_shm::WlShm,
    qh: &QueueHandle<MirrorWindowState>,
) -> Result<wl_buffer::WlBuffer, String> {
    let fd = memfd_create(c"lume-mirror-bg", MemfdFlags::CLOEXEC)
        .map_err(|e| format!("memfd_create failed: {e}"))?;
    let mut file = std::fs::File::from(fd);
    // Opaque dark pixel (ARGB8888 little-endian: B=0x10, G=0x0d, R=0x0c, A=0xff)
    file.write_all(&[0x10, 0x0d, 0x0c, 0xff])
        .map_err(|e| format!("write shm backdrop failed: {e}"))?;
    let pool = shm.create_pool(file.as_fd(), 4, qh, ());
    let buf = pool.create_buffer(0, 1, 1, 4, wl_shm::Format::Argb8888, qh, ());
    pool.destroy();
    Ok(buf)
}

/// Runs the native zero-copy Android -> PC mirror window until closed.
pub fn run_android_mirror(cfg: MirrorConfig) -> Result<(), String> {
    ensure_wayland_env();
    gst::init().map_err(|e| format!("gst::init failed: {e}"))?;

    struct CleanupGuard {
        adb_serial: Option<String>,
        rev_name: Option<String>,
        lume_device: Option<String>,
        remote_pid: Option<String>,
    }
    impl Drop for CleanupGuard {
        fn drop(&mut self) {
            if let (Some(serial), Some(rev)) = (&self.adb_serial, &self.rev_name) {
                let _ = Command::new("adb")
                    .args(["-s", serial, "reverse", "--remove", rev])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            if let (Some(dev), Some(pid)) = (&self.lume_device, &self.remote_pid) {
                let _ = lume_ctl_exec(dev, &format!("kill {pid} 2>/dev/null || true"));
            }
        }
    }

    let (model, target_fps, mut srv_child, _cleanup, mut video_sock, ctrl_sock, relay_bridge) =
        if let Some(ref dev) = cfg.device {
            // Zero-ADB path via `lume-ctl exec <device>` (works on LAN AND 4G via lume-relay!).
            sync_dex_via_lume_ctl(dev)?;
            let ip_brief = lume_ctl_exec(dev, "ip -4 -brief addr show").unwrap_or_default();
            let lan_ip = parse_wlan_ip_from_brief(&ip_brief).filter(|&ip| same_lan_reachable(ip));
            let disp_txt = lume_ctl_exec(dev, "dumpsys display | grep -m1 renderFrameRate")
                .unwrap_or_default();
            let native_fps = parse_refresh_rate_text(&disp_txt);

            if !cfg.force_relay && let Some(dev_ip) = lan_ip {
                // Always cap wireless (Wi-Fi LAN) default to 60 Hz unless --max-fps is explicitly set.
                let fps = if cfg.max_fps > 0 {
                    cfg.max_fps
                } else {
                    native_fps.min(60)
                };
                let bitrate_mbps = if cfg.bitrate_mbps > 0 { cfg.bitrate_mbps } else { 14 };
                let bitrate_bps = bitrate_mbps.clamp(2, 50) * 1_000_000;
                let token = rand_auth_token();

                info!(
                    device = %dev,
                    transport = %format!("direct-lan-tcp ({dev_ip}, zero-adb)"),
                    codec = %cfg.codec,
                    max_size = cfg.max_size,
                    fps,
                    bitrate_mbps,
                    "launching 100% native zero-copy Android -> PC mirror (VA-API DMA-BUF -> Wayland)"
                );

                let launch_cmd = format!(
                    "rm -f /data/local/tmp/lume-mirror.out /data/local/tmp/lume-mirror.err; \
                     setsid env LUME_MIRROR_TOKEN={token} CLASSPATH={MIRROR_REMOTE_DEX} \
                     app_process / {MIRROR_MAIN_CLASS} listen=0 codec={} max_size={} max_fps={} bitrate={} \
                     >/data/local/tmp/lume-mirror.out 2>/data/local/tmp/lume-mirror.err </dev/null & \
                     PID=$!; sleep 0.35; echo PID=$PID; cat /data/local/tmp/lume-mirror.out",
                    cfg.codec, cfg.max_size, fps, bitrate_bps
                );
                let out = lume_ctl_exec(dev, &launch_cmd)?;
                let mut remote_pid = None;
                let mut remote_port = None;
                for line in out.lines() {
                    if let Some(p) = line.trim().strip_prefix("PID=") {
                        remote_pid = Some(p.to_string());
                    } else if let Some(p) = line.trim().strip_prefix("LUME_LISTEN=")
                        && let Ok(port) = p.parse::<u16>()
                    {
                        remote_port = Some(port);
                    }
                }
                let remote_port = match remote_port {
                    Some(p) => p,
                    None => {
                        let err = lume_ctl_exec(dev, "cat /data/local/tmp/lume-mirror.err 2>/dev/null || true")
                            .unwrap_or_default();
                        return Err(format!("MirrorServer did not announce listen port: {}", err.trim()));
                    }
                };
                let remote_addr = SocketAddr::new(dev_ip, remote_port);
                let connect_authed = |label: &str| -> Result<StreamIo, String> {
                    let mut sock = TcpStream::connect_timeout(&remote_addr, Duration::from_secs(5))
                        .map_err(|e| format!("direct LAN connect ({label}) to {remote_addr} failed: {e}"))?;
                    set_socket_low_latency(&sock);
                    sock.write_all(token.as_bytes())
                        .map_err(|e| format!("write auth ({label}) failed: {e}"))?;
                    Ok(StreamIo::Tcp(sock))
                };
                let vs = connect_authed("video")?;
                let cs = connect_authed("control")?;
                let cleanup = CleanupGuard {
                    adb_serial: None,
                    rev_name: None,
                    lume_device: Some(dev.clone()),
                    remote_pid,
                };
                (dev.clone(), fps, None, cleanup, vs, cs, None)
            } else {
                // Off-LAN (4G / CGNAT) or forced relay -> lume-relay WSS binary bridge!
                let relay_url = cfg
                    .relay_url
                    .clone()
                    .or_else(load_relay_url_from_env_file)
                    .ok_or_else(|| {
                        "missing LUME_RELAY_URL (pass --relay-url or set in ~/.config/lume-connect/env)".to_string()
                    })?;
                let relay_token = cfg
                    .relay_token
                    .clone()
                    .ok_or_else(|| "missing master token (~/.config/lume-connect/token)".to_string())?;
                let fps = if cfg.max_fps > 0 {
                    cfg.max_fps
                } else {
                    native_fps.min(60)
                };
                let max_size = if cfg.max_size == 1600 {
                    1280 // Smarter 4G default: 592x1280 HEVC CBR @ 5Mbps stays silky smooth on cellular uplink!
                } else {
                    cfg.max_size
                };
                let bitrate_mbps = if cfg.bitrate_mbps > 0 { cfg.bitrate_mbps } else { 5 };
                let bitrate_bps = bitrate_mbps.clamp(2, 50) * 1_000_000;
                let session = rand_auth_token();

                info!(
                    device = %dev,
                    transport = %format!("lume-relay-wss ({relay_url})"),
                    codec = %cfg.codec,
                    max_size,
                    fps,
                    bitrate_mbps,
                    "launching 100% native zero-copy Android -> PC mirror over lume-relay (4G/WAN CBR+ABR)"
                );

                let (vs, cs, ready_rx, bridge_handle) =
                    spawn_relay_ws_bridge(relay_url.clone(), relay_token.clone(), session.clone())?;

                let launch_cmd = format!(
                    "rm -f /data/local/tmp/lume-mirror.err; \
                     setsid env LUME_MIRROR_TOKEN='{relay_token}' CLASSPATH={MIRROR_REMOTE_DEX} \
                     app_process / {MIRROR_MAIN_CLASS} relay='{relay_url}' session='{session}' \
                     codec={} max_size={} max_fps={} bitrate={} \
                     >/dev/null 2>/data/local/tmp/lume-mirror.err </dev/null & \
                     echo PID=$!",
                    cfg.codec, max_size, fps, bitrate_bps
                );
                let out = lume_ctl_exec(dev, &launch_cmd)?;
                let remote_pid = out
                    .lines()
                    .find_map(|l| l.trim().strip_prefix("PID=").map(str::to_string));

                let cleanup = CleanupGuard {
                    adb_serial: None,
                    rev_name: None,
                    lume_device: Some(dev.clone()),
                    remote_pid,
                };

                match ready_rx.recv_timeout(Duration::from_secs(16)) {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        let remote_err = lume_ctl_exec(
                            dev,
                            "cat /data/local/tmp/lume-mirror.err 2>/dev/null || true",
                        )
                        .unwrap_or_default();
                        return Err(format!("{e} (device stderr: {})", remote_err.trim()));
                    }
                    Err(_) => {
                        let remote_err = lume_ctl_exec(
                            dev,
                            "cat /data/local/tmp/lume-mirror.err 2>/dev/null || true",
                        )
                        .unwrap_or_default();
                        return Err(format!(
                            "timed out waiting for device to join lume-relay (device stderr: {})",
                            remote_err.trim()
                        ));
                    }
                }

                (dev.clone(), fps, None, cleanup, vs, cs, Some(bridge_handle))
            }
        } else {
            // Existing USB / Wireless ADB path
            let (serial, model, is_wireless) = match cfg.serial.clone() {
                Some(s) => {
                    let wireless = s.contains(':') || s.contains("._adb-tls-connect.");
                    (s.clone(), s, wireless)
                }
                None => detect_device_serial()?,
            };
            let target_fps = if cfg.max_fps > 0 {
                cfg.max_fps
            } else {
                let native = detect_device_refresh_rate(&serial);
                if is_wireless { native.min(60) } else { native }
            };

            // Push our embedded native DEX server (read-only for Android 14+ dynamic code safety).
            let tmp_dex =
                std::env::temp_dir().join(format!("lume-mirror-server-{}.dex", std::process::id()));
            std::fs::write(&tmp_dex, LUME_MIRROR_DEX)
                .map_err(|e| format!("failed staging embedded mirror DEX: {e}"))?;
            let push_rc = Command::new("adb")
                .args([
                    "-s",
                    &serial,
                    "push",
                    tmp_dex.to_str().unwrap_or("/tmp/lume-mirror-server.dex"),
                    MIRROR_REMOTE_DEX,
                ])
                .stdout(Stdio::null())
                .status()
                .map_err(|e| format!("adb push failed: {e}"));
            let _ = std::fs::remove_file(&tmp_dex);
            let push_rc = push_rc?;
            if !push_rc.success() {
                return Err("adb push lume-mirror-server.dex failed".into());
            }
            let _ = Command::new("adb")
                .args(["-s", &serial, "shell", "chmod", "444", MIRROR_REMOTE_DEX])
                .status();

            let wireless_ip = if is_wireless {
                resolve_device_lan_ip(&serial)
            } else {
                None
            };
            let bitrate_mbps = if cfg.bitrate_mbps > 0 {
                cfg.bitrate_mbps
            } else if is_wireless {
                16
            } else {
                24
            };
            let bitrate_bps = bitrate_mbps.clamp(2, 50) * 1_000_000;

            let (srv_child, cleanup, video_sock, ctrl_sock) = if let Some(dev_ip) = wireless_ip {
                let token = rand_auth_token();
                let server_args = format!(
                    "CLASSPATH={MIRROR_REMOTE_DEX} app_process / {MIRROR_MAIN_CLASS} \
                     listen=0 auth={token} codec={} max_size={} max_fps={} bitrate={}",
                    cfg.codec, cfg.max_size, target_fps, bitrate_bps
                );
                info!(
                    %serial,
                    %model,
                    transport = %format!("direct-lan-tcp ({dev_ip})"),
                    codec = %cfg.codec,
                    max_size = cfg.max_size,
                    fps = target_fps,
                    bitrate_mbps,
                    "launching 100% native zero-copy Android -> PC mirror (VA-API DMA-BUF -> Wayland)"
                );

                let mut srv_child: Child = Command::new("adb")
                    .args(["-s", &serial, "shell", &server_args])
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .map_err(|e| format!("failed spawning lume-mirror-server: {e}"))?;

                let stdout = srv_child
                    .stdout
                    .take()
                    .ok_or_else(|| "missing lume-mirror-server stdout".to_string())?;
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                let mut remote_port: Option<u16> = None;
                for _ in 0..16 {
                    line.clear();
                    let n = reader
                        .read_line(&mut line)
                        .map_err(|e| format!("reading LUME_LISTEN failed: {e}"))?;
                    if n == 0 {
                        break;
                    }
                    if let Some(rest) = line.trim().strip_prefix("LUME_LISTEN=")
                        && let Ok(p) = rest.parse::<u16>()
                    {
                        remote_port = Some(p);
                        break;
                    }
                }
                let remote_port = match remote_port {
                    Some(p) => p,
                    None => {
                        let mut err_txt = String::new();
                        if let Some(mut se) = srv_child.stderr.take() {
                            let _ = se.read_to_string(&mut err_txt);
                        }
                        let _ = srv_child.kill();
                        let _ = srv_child.wait();
                        return Err(format!(
                            "lume-mirror-server did not announce listen port: {}",
                            err_txt.trim()
                        ));
                    }
                };

                let remote_addr = SocketAddr::new(dev_ip, remote_port);
                let connect_authed = |label: &str| -> Result<StreamIo, String> {
                    let mut sock = TcpStream::connect_timeout(&remote_addr, Duration::from_secs(5))
                        .map_err(|e| {
                            format!("direct LAN connect ({label}) to {remote_addr} failed: {e}")
                        })?;
                    set_socket_low_latency(&sock);
                    sock.write_all(token.as_bytes())
                        .map_err(|e| format!("write auth ({label}) failed: {e}"))?;
                    Ok(StreamIo::Tcp(sock))
                };
                let video_sock = connect_authed("video")?;
                let ctrl_sock = connect_authed("control")?;
                let cleanup = CleanupGuard {
                    adb_serial: Some(serial.clone()),
                    rev_name: None,
                    lume_device: None,
                    remote_pid: None,
                };
                (Some(srv_child), cleanup, video_sock, ctrl_sock)
            } else {
                let listener = TcpListener::bind("127.0.0.1:0")
                    .map_err(|e| format!("bind mirror listener failed: {e}"))?;
                let local_port = listener.local_addr().map_err(|e| e.to_string())?.port();
                let session_id = format!("{:08x}", rand_session_id());
                let sock_name = format!("lume_mirror_{session_id}");
                let rev_name = format!("localabstract:{sock_name}");
                let rev_rc = Command::new("adb")
                    .args([
                        "-s",
                        &serial,
                        "reverse",
                        &rev_name,
                        &format!("tcp:{local_port}"),
                    ])
                    .stdout(Stdio::null())
                    .status()
                    .map_err(|e| format!("adb reverse failed: {e}"))?;
                if !rev_rc.success() {
                    return Err("adb reverse for lume-mirror-server failed".into());
                }

                let server_args = format!(
                    "CLASSPATH={MIRROR_REMOTE_DEX} app_process / {MIRROR_MAIN_CLASS} \
                     socket={sock_name} codec={} max_size={} max_fps={} bitrate={}",
                    cfg.codec, cfg.max_size, target_fps, bitrate_bps
                );
                info!(
                    %serial,
                    %model,
                    transport = "adb-reverse-usb",
                    codec = %cfg.codec,
                    max_size = cfg.max_size,
                    fps = target_fps,
                    bitrate_mbps,
                    "launching 100% native zero-copy Android -> PC mirror (VA-API DMA-BUF -> Wayland)"
                );

                let mut srv_child: Child = Command::new("adb")
                    .args(["-s", &serial, "shell", &server_args])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .spawn()
                    .map_err(|e| format!("failed spawning lume-mirror-server: {e}"))?;

                let cleanup = CleanupGuard {
                    adb_serial: Some(serial.clone()),
                    rev_name: Some(rev_name),
                    lume_device: None,
                    remote_pid: None,
                };

                let _ = listener.set_nonblocking(true);
                let accept_with_timeout =
                    |listener: &TcpListener, srv: &mut Child, label: &str| -> Result<TcpStream, String> {
                        let deadline = Instant::now() + Duration::from_secs(6);
                        loop {
                            match listener.accept() {
                                Ok((stream, _)) => {
                                    let _ = stream.set_nonblocking(false);
                                    return Ok(stream);
                                }
                                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                    if let Ok(Some(status)) = srv.try_wait() {
                                        let mut err_txt = String::new();
                                        if let Some(mut se) = srv.stderr.take() {
                                            let _ = se.read_to_string(&mut err_txt);
                                        }
                                        return Err(format!(
                                            "lume-mirror-server exited ({status}) before {label} connect: {}",
                                            err_txt.trim()
                                        ));
                                    }
                                    if Instant::now() >= deadline {
                                        return Err(format!(
                                            "timed out waiting for mirror {label} socket"
                                        ));
                                    }
                                    std::thread::sleep(Duration::from_millis(15));
                                }
                                Err(e) => {
                                    return Err(format!("mirror {label} socket accept failed: {e}"));
                                }
                            }
                        }
                    };

                let video_sock = accept_with_timeout(&listener, &mut srv_child, "video")?;
                set_socket_low_latency(&video_sock);
                let ctrl_sock = accept_with_timeout(&listener, &mut srv_child, "control")?;
                set_socket_low_latency(&ctrl_sock);
                (
                    Some(srv_child),
                    cleanup,
                    StreamIo::Tcp(video_sock),
                    StreamIo::Tcp(ctrl_sock),
                )
            };
            (model, target_fps, srv_child, cleanup, video_sock, ctrl_sock, None)
        };

    // Read 16-byte Lume Mirror v1 header: "LMV1" (4B) | codec (4B) | width (u32 BE) | height (u32 BE).
    let mut meta = [0u8; 16];
    recv_exact(&mut video_sock, &mut meta)
        .map_err(|e| format!("read Lume Mirror video header failed: {e}"))?;
    if &meta[0..4] != b"LMV1" {
        return Err(format!(
            "unexpected Lume Mirror header magic: {:?}",
            &meta[0..4]
        ));
    }
    let codec_id = String::from_utf8_lossy(&meta[4..8]).to_string();
    let init_w = u32::from_be_bytes([meta[8], meta[9], meta[10], meta[11]]).max(160);
    let init_h = u32::from_be_bytes([meta[12], meta[13], meta[14], meta[15]]).max(160);

    let video_w = Arc::new(AtomicU32::new(init_w));
    let video_h = Arc::new(AtomicU32::new(init_h));
    let control = MirrorControl {
        stream: Arc::new(Mutex::new(ctrl_sock)),
        video_w: video_w.clone(),
        video_h: video_h.clone(),
    };
    if cfg.screen_off {
        control.set_display_power(false);
    }

    // Compute clean initial desktop window dimensions preserving exact Android aspect ratio.
    // Landscape `1000x625` logical = `1600x1000` physical pixels at 1.6x HiDPI scale (1:1 sharp!).
    let (init_win_w, init_win_h) = if init_w >= init_h {
        let w = 1000i32;
        let h = ((w as f64) * (init_h as f64) / (init_w as f64)).round() as i32;
        (w, h.max(360))
    } else {
        let h = 920i32;
        let w = ((h as f64) * (init_w as f64) / (init_h as f64)).round() as i32;
        (w.max(320), h)
    };

    // Connect to Wayland and build native `xdg_toplevel` window.
    let conn = Connection::connect_to_env()
        .map_err(|e| format!("Wayland connect failed: {e}"))?;
    let mut eq = conn.new_event_queue::<MirrorWindowState>();
    let qh = eq.handle();
    let _reg = conn.display().get_registry(&qh, ());

    let mut state = MirrorWindowState {
        compositor: None,
        shm: None,
        wm_base: None,
        viewporter: None,
        seat: None,
        pointer: None,
        keyboard: None,
        touch: None,
        surface: None,
        viewport: None,
        bg_buffer: None,
        xdg_surface: None,
        xdg_toplevel: None,
        win_w: init_win_w,
        win_h: init_win_h,
        configured: false,
        closed: false,
        ptr_x: 0.0,
        ptr_y: 0.0,
        left_down: false,
        scroll_dx: 0.0,
        scroll_dy: 0.0,
        meta_state: 0,
        touch_coords: HashMap::new(),
        control: control.clone(),
        overlay: None,
    };

    eq.roundtrip(&mut state)
        .map_err(|e| format!("Wayland registry roundtrip failed: {e}"))?;
    eq.roundtrip(&mut state)
        .map_err(|e| format!("Wayland seat roundtrip failed: {e}"))?;

    let compositor = state
        .compositor
        .clone()
        .ok_or_else(|| "Wayland compositor missing wl_compositor".to_string())?;
    let shm = state
        .shm
        .clone()
        .ok_or_else(|| "Wayland compositor missing wl_shm".to_string())?;
    let wm_base = state
        .wm_base
        .clone()
        .ok_or_else(|| "Wayland compositor missing xdg_wm_base".to_string())?;

    let surface = compositor.create_surface(&qh, ());
    let viewport = state
        .viewporter
        .as_ref()
        .map(|vp| vp.get_viewport(&surface, &qh, ()));
    let bg_buf = create_1x1_shm_buffer(&shm, &qh)?;
    let xdg_surf = wm_base.get_xdg_surface(&surface, &qh, ());
    let xdg_top = xdg_surf.get_toplevel(&qh, ());
    xdg_top.set_title(format!("Lume Mirror — {model} ({target_fps}Hz)"));
    xdg_top.set_app_id("org.lumeos.Mirror".into());
    surface.commit();

    state.surface = Some(surface.clone());
    state.viewport = viewport;
    state.bg_buffer = Some(bg_buf);
    state.xdg_surface = Some(xdg_surf);
    state.xdg_toplevel = Some(xdg_top);

    // Wait for initial XDG Configure so Hyprland assigns our window size.
    let conf_deadline = Instant::now() + Duration::from_secs(2);
    while !state.configured && !state.closed && Instant::now() < conf_deadline {
        eq.roundtrip(&mut state)
            .map_err(|e| format!("XDG configure roundtrip failed: {e}"))?;
    }

    // Build zero-copy GStreamer AMD/Intel VA-API decode -> `waylandsink` pipeline!
    let is_hevc = codec_id.eq_ignore_ascii_case("h265") || codec_id.eq_ignore_ascii_case("hevc");
    let (parse_name, dec_name, src_caps_str) = if is_hevc {
        (
            "h265parse",
            "vah265dec",
            "video/x-h265,stream-format=byte-stream,alignment=au",
        )
    } else {
        (
            "h264parse",
            "vah264dec",
            "video/x-h264,stream-format=byte-stream,alignment=au",
        )
    };

    let pipeline = gst::Pipeline::new();
    let appsrc = gst_app::AppSrc::builder()
        .name("mirror-src")
        .is_live(true)
        .format(gst::Format::Time)
        .do_timestamp(false)
        .build();
    let src_caps = src_caps_str
        .parse::<gst::Caps>()
        .map_err(|e| format!("invalid mirror caps: {e}"))?;
    appsrc.set_caps(Some(&src_caps));

    let parser = gst::ElementFactory::make(parse_name)
        .build()
        .map_err(|e| format!("{parse_name} unavailable: {e}"))?;
    let decoder = gst::ElementFactory::make(dec_name)
        .build()
        .map_err(|e| format!("{dec_name} unavailable: {e}"))?;
    if !is_hevc && decoder.has_property("compliance", None) {
        decoder.set_property_from_str("compliance", "flexible");
    }
    let vapost = gst::ElementFactory::make("vapostproc")
        .build()
        .map_err(|e| format!("vapostproc unavailable: {e}"))?;
    let sink = gst::ElementFactory::make("waylandsink")
        .name("mirror-wlsink")
        .property("sync", false)
        .build()
        .map_err(|e| format!("waylandsink unavailable: {e}"))?;

    pipeline
        .add_many([appsrc.upcast_ref(), &parser, &decoder, &vapost, &sink])
        .map_err(|e| format!("mirror pipeline add_many failed: {e}"))?;
    gst::Element::link_many([appsrc.upcast_ref(), &parser, &decoder, &vapost, &sink])
        .map_err(|e| format!("mirror pipeline link_many failed: {e}"))?;

    // Share our live `wl_display*` and embed `waylandsink` into our `wl_surface*`!
    let wl_display_ptr = conn.backend().display_ptr() as *mut libc::c_void;
    let wl_surface_handle = surface.id().as_ptr() as usize;
    let wl_ctx = unsafe {
        let raw = gst_wl_display_handle_context_new(wl_display_ptr);
        from_glib_full::<_, gst::Context>(raw)
    };
    pipeline.set_context(&wl_ctx);
    sink.set_context(&wl_ctx);

    let overlay = sink
        .clone()
        .dynamic_cast::<gst_video::VideoOverlay>()
        .map_err(|_| "waylandsink does not implement GstVideoOverlay".to_string())?;
    unsafe {
        overlay.set_window_handle(wl_surface_handle);
    }
    let _ = overlay.set_render_rectangle(0, 0, state.win_w.max(1), state.win_h.max(1));
    state.overlay = Some(overlay.clone());

    // Track live rotation / video caps changes + decode latency on `waylandsink`'s sink pad!
    let push_times: Arc<Mutex<HashMap<u64, Instant>>> = Arc::new(Mutex::new(HashMap::new()));
    let push_times_probe = push_times.clone();
    let vw_probe = video_w.clone();
    let vh_probe = video_h.clone();
    if let Some(pad) = sink.static_pad("sink") {
        let dec_stats = Arc::new(Mutex::new((0.0f32, 0.0f32, 0u32, Instant::now())));
        pad.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
            if let Some(gst::PadProbeData::Event(ref ev)) = info.data
                && let gst::EventView::Caps(caps_ev) = ev.view()
                && let Some(s) = caps_ev.caps().structure(0)
                && let (Ok(w), Ok(h)) = (s.get::<i32>("width"), s.get::<i32>("height"))
                && w > 0
                && h > 0
            {
                vw_probe.store(w as u32, Ordering::Relaxed);
                vh_probe.store(h as u32, Ordering::Relaxed);
                info!(
                    width = w,
                    height = h,
                    caps = %caps_ev.caps(),
                    "mirror sink caps negotiated"
                );
            }
            gst::PadProbeReturn::Ok
        });
        pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            if let Some(gst::PadProbeData::Buffer(ref buf)) = info.data
                && let Some(pts) = buf.pts()
                && let Ok(mut map) = push_times_probe.lock()
                && let Some(t0) = map.remove(&pts.nseconds())
                && let Ok(mut st) = dec_stats.lock()
            {
                let ms = t0.elapsed().as_secs_f32() * 1000.0;
                st.0 += ms;
                if ms > st.1 {
                    st.1 = ms;
                }
                st.2 += 1;
                let el = st.3.elapsed().as_secs_f32();
                if el >= 2.0 && st.2 > 0 {
                    info!(
                        fps = format!("{:.1}", st.2 as f32 / el),
                        pc_dec_avg_ms = format!("{:.2}", st.0 / st.2 as f32),
                        pc_dec_max_ms = format!("{:.2}", st.1),
                        "Lume Mirror live stats"
                    );
                    st.0 = 0.0;
                    st.1 = 0.0;
                    st.2 = 0;
                    st.3 = Instant::now();
                }
            }
            gst::PadProbeReturn::Ok
        });
    }

    // Sync bus handler in case waylandsink asks for display context or window handle asynchronously.
    if let Some(bus) = pipeline.bus() {
        let ctx_sync = wl_ctx.clone();
        let ov_sync = overlay.clone();
        bus.set_sync_handler(move |_, msg| {
            match msg.view() {
                gst::MessageView::NeedContext(nc) => {
                    if nc.context_type() == "GstWaylandDisplayHandleContextType"
                        && let Some(src) = msg.src()
                        && let Ok(el) = src.clone().dynamic_cast::<gst::Element>()
                    {
                        el.set_context(&ctx_sync);
                    }
                }
                gst::MessageView::Element(_) => {
                    if gst_video::is_video_overlay_prepare_window_handle_message(msg) {
                        unsafe {
                            ov_sync.set_window_handle(wl_surface_handle);
                        }
                    }
                }
                _ => {}
            }
            gst::BusSyncReply::Pass
        });
    }

    pipeline
        .set_state(gst::State::Playing)
        .map_err(|e| format!("mirror pipeline failed to start: {e}"))?;

    info!(
        codec = %codec_id,
        width = init_w,
        height = init_h,
        window_w = state.win_w,
        window_h = state.win_h,
        "Lume Mirror window live (zero-copy VA-API DMA-BUF)"
    );

    // Video reader thread: pumps native Lume Mirror packets straight into GStreamer appsrc!
    let stop = Arc::new(AtomicBool::new(false));
    let stop_rx = stop.clone();
    let appsrc_rx = appsrc.clone();
    let push_times_rx = push_times.clone();
    let rx_thread = std::thread::Builder::new()
        .name("lume-mirror-rx".into())
        .spawn(move || {
            let _ = video_sock.set_read_timeout(Some(Duration::from_millis(200)));
            let mut hdr = [0u8; 12];
            let mut cfg_nal: Vec<u8> = Vec::new();
            let mut frame_idx: u64 = 0;
            let aud: &[u8] = if is_hevc {
                &[0x00, 0x00, 0x00, 0x01, 0x46, 0x01, 0x50]
            } else {
                &[0x00, 0x00, 0x00, 0x01, 0x09, 0x30]
            };

            let recv_interruptible =
                |sock: &mut StreamIo, buf: &mut [u8], stop: &AtomicBool| -> std::io::Result<()> {
                    let mut pos = 0;
                    while pos < buf.len() {
                        if stop.load(Ordering::Relaxed) {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::Interrupted,
                                "stopped",
                            ));
                        }
                        match sock.read(&mut buf[pos..]) {
                            Ok(0) => {
                                return Err(std::io::Error::new(
                                    std::io::ErrorKind::UnexpectedEof,
                                    "peer closed video stream",
                                ));
                            }
                            Ok(n) => pos += n,
                            Err(e)
                                if e.kind() == std::io::ErrorKind::WouldBlock
                                    || e.kind() == std::io::ErrorKind::TimedOut
                                    || e.kind() == std::io::ErrorKind::Interrupted =>
                            {
                                continue;
                            }
                            Err(e) => return Err(e),
                        }
                    }
                    Ok(())
                };

            while !stop_rx.load(Ordering::Relaxed) {
                if let Err(e) = recv_interruptible(&mut video_sock, &mut hdr, &stop_rx) {
                    if !stop_rx.load(Ordering::Relaxed) {
                        warn!(error = %e, "mirror video header stream closed");
                    }
                    stop_rx.store(true, Ordering::Relaxed);
                    break;
                }
                let pts_flags = u64::from_be_bytes([
                    hdr[0], hdr[1], hdr[2], hdr[3], hdr[4], hdr[5], hdr[6], hdr[7],
                ]);
                let size = u32::from_be_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]) as usize;
                if size == 0 || size > 16 * 1024 * 1024 {
                    continue;
                }
                let mut payload = vec![0u8; size];
                if let Err(e) = recv_interruptible(&mut video_sock, &mut payload, &stop_rx) {
                    if !stop_rx.load(Ordering::Relaxed) {
                        warn!(error = %e, size, "mirror video payload stream closed");
                    }
                    stop_rx.store(true, Ordering::Relaxed);
                    break;
                }

                let is_config = (pts_flags & (1u64 << 63)) != 0;
                let is_keyframe = (pts_flags & (1u64 << 62)) != 0;
                if is_config {
                    cfg_nal = payload;
                    continue;
                }

                // Prepend AUD (and SPS/PPS/VPS on keyframes) so `h265parse` flushes with 0-frame delay!
                let mut au = Vec::with_capacity(
                    aud.len() + if is_keyframe { cfg_nal.len() } else { 0 } + payload.len(),
                );
                au.extend_from_slice(aud);
                if is_keyframe && !cfg_nal.is_empty() {
                    au.extend_from_slice(&cfg_nal);
                }
                au.extend_from_slice(&payload);

                let pts_ns = frame_idx * 8_333_333;
                frame_idx += 1;
                if let Ok(mut map) = push_times_rx.lock() {
                    if map.len() > 64 {
                        map.clear();
                    }
                    map.insert(pts_ns, Instant::now());
                }

                let mut buf = gst::Buffer::from_mut_slice(au);
                if let Some(bm) = buf.get_mut() {
                    bm.set_pts(gst::ClockTime::from_nseconds(pts_ns));
                }
                if appsrc_rx.push_buffer(buf).is_err() {
                    stop_rx.store(true, Ordering::Relaxed);
                    break;
                }
            }
        })
        .map_err(|e| format!("failed spawning mirror rx thread: {e}"))?;

    // Main Wayland event loop (handles input, resize, and window close cleanly).
    while !state.closed && !stop.load(Ordering::Relaxed) {
        if let Err(e) = eq.dispatch_pending(&mut state) {
            warn!(error = %e, "Wayland dispatch error");
            break;
        }
        let _ = conn.flush();
        if state.closed || stop.load(Ordering::Relaxed) {
            break;
        }
        if let Some(guard) = eq.prepare_read() {
            let fd = guard.connection_fd();
            let mut pfd = [PollFd::new(&fd, PollFlags::IN)];
            let _ = poll(
                &mut pfd,
                Some(&rustix::event::Timespec {
                    tv_sec: 0,
                    tv_nsec: 30_000_000,
                }),
            );
            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(io_err))
                    if io_err.kind() == std::io::ErrorKind::WouldBlock
                        || io_err.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => {
                    warn!(error = %e, "Wayland read error");
                    break;
                }
            }
            let _ = eq.dispatch_pending(&mut state);
        }
    }

    stop.store(true, Ordering::Relaxed);
    if cfg.screen_off {
        control.set_display_power(true);
    }
    let _ = pipeline.set_state(gst::State::Null);
    if let Some(mut child) = srv_child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
    drop(_cleanup);
    drop(state);
    drop(control);
    let _ = rx_thread.join();
    if let Some(h) = relay_bridge {
        let _ = h.join();
    }

    Ok(())
}

fn rand_session_id() -> u32 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0x1234_5678);
    (nanos ^ (std::process::id().wrapping_mul(0x9e37_79b9))) & 0x7fff_ffff
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_letterboxed_window_coords_accurately() {
        // 16:10 video (1440x900) inside a wider 2000x900 window -> 280px black bars left/right
        assert_eq!(map_window_to_video(280.0, 0.0, 2000, 900, 1440, 900), (0, 0));
        assert_eq!(
            map_window_to_video(1000.0, 450.0, 2000, 900, 1440, 900),
            (720, 450)
        );
        assert_eq!(
            map_window_to_video(1720.0, 900.0, 2000, 900, 1440, 900),
            (1440, 900)
        );
    }
}
