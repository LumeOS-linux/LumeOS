// SPDX-License-Identifier: GPL-3.0-or-later
//! Settings → Connected Devices: Lume Connect (`lumed`), Cross-Device
//! preferences, and Syncthing local REST API (`127.0.0.1:8384`).
//!
//! Uses only `std` + `serde_json` + `libc` (zero extra crate dependencies).

use crate::store::Store;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const PREFS_KEY: &str = "connected_devices";
const LUMED_TIMEOUT: Duration = Duration::from_millis(250);
const LUMED_ACTION_TIMEOUT: Duration = Duration::from_millis(2000);
const SYNCTHING_TIMEOUT: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerDevice {
    pub id: String,
    pub name: String,
    pub kind: String,      // "phone" | "tablet" | "laptop" | "desktop"
    pub online: bool,
    pub transport: String, // e.g. "Tailscale Direct · 14 ms" or "WSS Relay" or "Offline"
    pub battery: Option<u8>,
    pub charging: bool,
    pub signal: String,
    pub clip_sync: bool,
    pub notif_mirror: bool,
    pub radios: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LumeConnectState {
    pub daemon_running: bool,
    pub socket_exists: bool,
    pub relay_url: String,
    pub token_present: bool,
    pub preferred_transport: String, // "tailscale" | "relay" | "bt"
    pub devices: Vec<PeerDevice>,
    pub pairing_pin: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrossDevicePrefs {
    pub clip_sync: bool,
    pub clip_images: bool,
    pub clip_max_mb: u32,
    pub clip_privacy_guard: bool,
    pub receive_dir: String,
    pub mirror_notifications: bool,
    pub remote_radios: bool,
    pub low_battery_pct: u32,
    pub auto_link_syncthing: bool,
    pub pause_on_metered: bool,
    pub syncthing_pill_mode: String, // "auto" | "always" | "hidden"
    pub syncthing_limit_mb: u32,
}

impl Default for CrossDevicePrefs {
    fn default() -> Self {
        Self {
            clip_sync: true,
            clip_images: true,
            clip_max_mb: 10,
            clip_privacy_guard: true,
            receive_dir: "~/Downloads".to_string(),
            mirror_notifications: true,
            remote_radios: true,
            low_battery_pct: 20,
            auto_link_syncthing: true,
            pause_on_metered: true,
            syncthing_pill_mode: "auto".to_string(),
            syncthing_limit_mb: 0,
        }
    }
}

impl CrossDevicePrefs {
    pub fn load(store: &Store) -> Self {
        let def = Self::default();
        let Some(obj) = store.object(PREFS_KEY) else {
            return def;
        };
        let get_bool = |k: &str, d: bool| obj.get(k).and_then(Value::as_bool).unwrap_or(d);
        let get_u32 = |k: &str, d: u32| {
            obj.get(k)
                .and_then(|v| {
                    v.as_u64()
                        .and_then(|n| u32::try_from(n).ok())
                        .or_else(|| v.as_f64().filter(|f| f.is_finite() && *f >= 0.0).map(|f| f.round() as u32))
                })
                .unwrap_or(d)
        };
        let get_str = |k: &str, d: String| {
            obj.get(k).and_then(Value::as_str).map(str::to_string).unwrap_or(d)
        };

        let pill_mode = match get_str("syncthing_pill_mode", def.syncthing_pill_mode.clone()).as_str() {
            "always" => "always".to_string(),
            "hidden" => "hidden".to_string(),
            _ => "auto".to_string(),
        };

        Self {
            clip_sync: get_bool("clip_sync", def.clip_sync),
            clip_images: get_bool("clip_images", def.clip_images),
            clip_max_mb: get_u32("clip_max_mb", def.clip_max_mb).clamp(1, 256),
            clip_privacy_guard: get_bool("clip_privacy_guard", def.clip_privacy_guard),
            receive_dir: get_str("receive_dir", def.receive_dir),
            mirror_notifications: get_bool("mirror_notifications", def.mirror_notifications),
            remote_radios: get_bool("remote_radios", def.remote_radios),
            low_battery_pct: get_u32("low_battery_pct", def.low_battery_pct).clamp(5, 50),
            auto_link_syncthing: get_bool("auto_link_syncthing", def.auto_link_syncthing),
            pause_on_metered: get_bool("pause_on_metered", def.pause_on_metered),
            syncthing_pill_mode: pill_mode,
            syncthing_limit_mb: get_u32("syncthing_limit_mb", def.syncthing_limit_mb).clamp(0, 1000),
        }
    }

    pub fn save(&self, store: &mut Store) {
        let val = json!({
            "clip_sync": self.clip_sync,
            "clip_images": self.clip_images,
            "clip_max_mb": self.clip_max_mb,
            "clip_privacy_guard": self.clip_privacy_guard,
            "receive_dir": self.receive_dir,
            "mirror_notifications": self.mirror_notifications,
            "remote_radios": self.remote_radios,
            "low_battery_pct": self.low_battery_pct,
            "auto_link_syncthing": self.auto_link_syncthing,
            "pause_on_metered": self.pause_on_metered,
            "syncthing_pill_mode": self.syncthing_pill_mode,
            "syncthing_limit_mb": self.syncthing_limit_mb,
        });
        if let Err(e) = store.set(PREFS_KEY, val) {
            log::warn!("devices: save cross-device prefs failed: {e}");
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncFolder {
    pub id: String,
    pub label: String,
    pub path: String,
    pub mode: String,    // "Send & Receive" | "Send Only" | "Receive Only"
    pub state: String,   // "Up to date" | "Syncing" | "Paused" | "Scanning"
    pub pct: u8,
    pub summary: String, // e.g. "1.4 GB · 2,840 files"
    pub peers: Vec<String>,
    pub paused: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncthingState {
    pub running: bool,
    pub api_available: bool,
    pub web_url: String,
    pub connected_peers: usize,
    pub total_peers: usize,
    pub all_paused: bool,
    pub folders: Vec<SyncFolder>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub connect: LumeConnectState,
    pub syncthing: SyncthingState,
}

/// Blocking snapshot of lumed + Syncthing (call via `tokio::task::spawn_blocking`).
pub fn read_snapshot(store: &Store) -> Snapshot {
    Snapshot {
        connect: read_lume_connect(store),
        syncthing: read_syncthing(),
    }
}

pub fn restart_lumed() -> Result<(), String> {
    let out = Command::new("systemctl")
        .args(["--user", "restart", "lumed.service"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("systemctl: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if stderr.is_empty() { format!("systemctl exited with {}", out.status) } else { stderr })
    }
}

pub fn ping_device(id: &str) -> Result<String, String> {
    let id = id.trim();
    if id.is_empty() {
        return Err("missing device id".into());
    }
    let started = Instant::now();
    let req = json!({ "cmd": "phone_status", "device": id });
    let resp = lumed_rpc(&req, LUMED_ACTION_TIMEOUT)?;
    if resp.get("ok").and_then(Value::as_bool) == Some(true) {
        let ms = resp
            .get("data")
            .and_then(|d| d.get("ms"))
            .and_then(Value::as_u64)
            .unwrap_or_else(|| started.elapsed().as_millis() as u64);
        Ok(format!("Pong from {id} ({ms} ms)"))
    } else {
        let err = resp
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("device did not respond");
        Err(err.to_string())
    }
}

pub fn send_test_clip() -> Result<String, String> {
    let req = json!({
        "cmd": "clip_send",
        "text": "Lume Connect test clip",
        "secret": false,
        "to": Value::Null,
    });
    let resp = lumed_rpc(&req, LUMED_ACTION_TIMEOUT)?;
    if resp.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok("Test clip sent to online devices".into())
    } else {
        let err = resp.get("error").and_then(Value::as_str).unwrap_or("clip_send failed");
        Err(err.to_string())
    }
}

pub(crate) fn pipe_to_command(program: &str, args: &[&str], data: &[u8]) -> Result<(), String> {
    // wl-copy forks a long-lived background daemon that serves the selection and
    // inherits stderr; pass stdin via memfd_create in app.slice with null stderr.
    let capture_stderr = Path::new(program).file_name().and_then(|s| s.to_str()) != Some("wl-copy");
    if !capture_stderr {
        use std::io::Seek;
        use std::os::unix::io::FromRawFd;
        // SAFETY: memfd_create(2) returns a new owned fd (MFD_CLOEXEC) or -1.
        let fd = unsafe { libc::memfd_create(c"lume-clip".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 { return Err(format!("{program}: {}", std::io::Error::last_os_error())); }
        let mut stdin = unsafe { std::fs::File::from_raw_fd(fd) };
        stdin.write_all(data).and_then(|()| stdin.rewind()).map_err(|e| format!("{program}: {e}"))?;
        let scoped = std::env::var_os("XDG_RUNTIME_DIR").is_some_and(|d| PathBuf::from(d).join("systemd/private").exists())
            && std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("systemd-run").is_file()));
        let status = if scoped {
            Command::new("systemd-run")
                .args(["--user", "--scope", "--slice=app.slice", "--collect", "--quiet", "--description=wl-copy", "--", program])
                .args(args).stdin(Stdio::from(stdin.try_clone().map_err(|e| format!("{program}: {e}"))?))
                .stdout(Stdio::null()).stderr(Stdio::null()).status()
                .ok().filter(|s| s.success())
        } else { None };
        let status = match status {
            Some(s) => s,
            None => {
                let _ = stdin.rewind();
                Command::new(program).args(args).stdin(Stdio::from(stdin)).stdout(Stdio::null()).stderr(Stdio::null())
                    .status().map_err(|e| format!("{program}: {e}"))?
            }
        };
        return if status.success() { Ok(()) } else { Err(format!("{program} exited with {status}")) };
    }
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(if capture_stderr { Stdio::piped() } else { Stdio::null() })
        .spawn()
        .map_err(|e| format!("{program}: {e}"))?;
    if let Some(mut stdin) = child.stdin.take()
        && let Err(e) = stdin.write_all(data)
    {
        drop(stdin);
        let _ = child.wait();
        return Err(format!("{program} write: {e}"));
    }
    if capture_stderr {
        let out = child.wait_with_output().map_err(|e| format!("{program}: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Err(if stderr.is_empty() {
                format!("{program} exited with {}", out.status)
            } else {
                stderr
            })
        }
    } else {
        let status = child.wait().map_err(|e| format!("{program}: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("{program} exited with {status}"))
        }
    }
}

/// Copies the relay token as a secret, or not at all ([`crate::clipboard::copy_secret`]).
pub fn copy_token_to_clipboard() -> Result<(), String> {
    copy_token(&lume_token_path(), crate::clipboard::copy_secret)
}

fn copy_token(token_path: &Path, copy: impl FnOnce(&str) -> Result<(), String>) -> Result<(), String> {
    let token = std::fs::read_to_string(token_path)
        .map_err(|e| format!("cannot read {}: {e}", token_path.display()))?;
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return Err("lume-connect token file is empty".into());
    }
    copy(trimmed)
}

pub fn open_syncthing_ui() -> Result<(), String> {
    let url = syncthing_endpoint().web_url;
    spawn_xdg_open(&url)
}

pub fn syncthing_rescan(folder_id: Option<&str>) -> Result<(), String> {
    let cfg = syncthing_endpoint();
    let api_key = cfg.api_key.ok_or_else(|| "Syncthing API key not found".to_string())?;
    let path = match folder_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => format!("/rest/db/scan?folder={}", url_encode(id)),
        None => "/rest/db/scan".to_string(),
    };
    let resp = http_request(&cfg.host_port, "POST", &path, &api_key, None)?;
    if resp.status >= 200 && resp.status < 300 {
        Ok(())
    } else {
        Err(format!("Syncthing scan returned HTTP {}", resp.status))
    }
}

pub fn syncthing_set_folder_paused(folder_id: &str, paused: bool) -> Result<(), String> {
    let cfg = syncthing_endpoint();
    let api_key = cfg.api_key.ok_or_else(|| "Syncthing API key not found".to_string())?;
    let path = format!("/rest/config/folders/{}", url_encode(folder_id.trim()));
    let body = json!({ "paused": paused }).to_string();
    let resp = http_request(&cfg.host_port, "PATCH", &path, &api_key, Some(&body))?;
    if resp.status >= 200 && resp.status < 300 {
        Ok(())
    } else {
        Err(format!("Syncthing folder update returned HTTP {}", resp.status))
    }
}

pub fn syncthing_set_all_paused(paused: bool) -> Result<(), String> {
    let cfg = syncthing_endpoint();
    let api_key = cfg.api_key.ok_or_else(|| "Syncthing API key not found".to_string())?;
    let folders_resp = http_request(&cfg.host_port, "GET", "/rest/config/folders", &api_key, None)?;
    if folders_resp.status < 200 || folders_resp.status >= 300 {
        return Err(format!("Syncthing folders query returned HTTP {}", folders_resp.status));
    }
    let list: Value = serde_json::from_str(&folders_resp.body)
        .map_err(|e| format!("invalid folders JSON: {e}"))?;
    let ids: Vec<String> = list
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|f| f.get("id").and_then(Value::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    if ids.is_empty() {
        let ep = if paused { "/rest/system/pause" } else { "/rest/system/resume" };
        let resp = http_request(&cfg.host_port, "POST", ep, &api_key, None)?;
        if resp.status >= 200 && resp.status < 300 {
            return Ok(());
        }
        return Err(format!("Syncthing returned HTTP {}", resp.status));
    }

    for id in ids {
        syncthing_set_folder_paused(&id, paused)?;
    }
    Ok(())
}

pub fn syncthing_add_folder(label: &str, path: &str, mode: &str) -> Result<(), String> {
    let label = label.trim();
    let raw_path = path.trim();
    if label.is_empty() || raw_path.is_empty() {
        return Err("Folder label and path are required".into());
    }
    let cfg = syncthing_endpoint();
    let api_key = cfg.api_key.ok_or_else(|| "Syncthing API key not found".to_string())?;
    let st_type = match mode.trim().to_ascii_lowercase().as_str() {
        "send only" | "sendonly" => "sendonly",
        "receive only" | "receiveonly" => "receiveonly",
        _ => "sendreceive",
    };
    let expanded = expand_tilde(raw_path);
    let slug = slugify_folder_id(label);
    let body = json!({
        "id": slug,
        "label": label,
        "path": expanded,
        "type": st_type,
        "paused": false,
    })
    .to_string();
    let resp = http_request(&cfg.host_port, "POST", "/rest/config/folders", &api_key, Some(&body))?;
    if resp.status >= 200 && resp.status < 300 {
        Ok(())
    } else {
        Err(format!("Syncthing add folder returned HTTP {}: {}", resp.status, resp.body.trim()))
    }
}

pub fn open_folder(path: &str) -> Result<(), String> {
    let expanded = expand_tilde(path.trim());
    if expanded.is_empty() {
        return Err("empty folder path".into());
    }
    spawn_xdg_open(&expanded)
}

// ---- Lume Connect internals ----------------------------------------------

fn runtime_dir() -> PathBuf {
    if let Ok(rt) = std::env::var("XDG_RUNTIME_DIR")
        && !rt.is_empty()
    {
        return PathBuf::from(rt);
    }
    let uid = unsafe { libc::geteuid() };
    PathBuf::from(format!("/run/user/{uid}"))
}

fn home_dir() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default())
}

fn lume_socket_path() -> PathBuf {
    runtime_dir().join("lume-connect.sock")
}

fn lume_devices_cache_path() -> PathBuf {
    runtime_dir().join("lume-devices.json")
}

fn lume_env_path() -> PathBuf {
    home_dir().join(".config/lume-connect/env")
}

fn lume_token_path() -> PathBuf {
    if let Some(env_token) = read_env_var(&lume_env_path(), &["LUME_TOKEN_FILE"]) {
        return PathBuf::from(expand_tilde(&env_token));
    }
    home_dir().join(".config/lume-connect/token")
}

fn systemctl_user_active(unit: &str) -> bool {
    Command::new("systemctl")
        .args(["--user", "is-active", "--quiet", unit])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn read_env_var(path: &PathBuf, keys: &[&str]) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let line = trimmed.strip_prefix("export ").unwrap_or(trimmed).trim();
        let Some((k, v)) = line.split_once('=') else { continue };
        let k = k.trim();
        if keys.iter().any(|want| *want == k) {
            let v = v.trim().trim_matches('"').trim_matches('\'').trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

fn lumed_rpc(req: &Value, timeout: Duration) -> Result<Value, String> {
    let sock = lume_socket_path();
    let mut stream = UnixStream::connect(&sock)
        .map_err(|e| format!("cannot connect to {}: {e}", sock.display()))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let mut payload = serde_json::to_string(req).map_err(|e| e.to_string())?;
    payload.push('\n');
    stream
        .write_all(payload.as_bytes())
        .map_err(|e| format!("lumed write: {e}"))?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let n = reader
        .read_line(&mut line)
        .map_err(|e| format!("lumed read: {e}"))?;
    if n == 0 {
        return Err("lumed closed connection without reply".into());
    }
    serde_json::from_str(&line).map_err(|e| format!("lumed invalid JSON: {e}"))
}

fn read_lume_connect(store: &Store) -> LumeConnectState {
    let daemon_running = systemctl_user_active("lumed.service");
    let socket_path = lume_socket_path();
    let socket_exists = socket_path.exists();
    let relay_url = read_env_var(&lume_env_path(), &["LUME_RELAY_URL", "RELAY_URL"]).unwrap_or_default();
    let token_path = lume_token_path();
    let token_str = std::fs::read_to_string(&token_path).ok().unwrap_or_default();
    let token_present = !token_str.trim().is_empty();
    let pairing_pin = derive_pairing_pin(token_str.trim());

    let preferred_transport = store
        .object(PREFS_KEY)
        .and_then(|o| o.get("preferred_transport"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| "tailscale".to_string());

    let mut devices = Vec::new();

    // Primary: live Unix socket status query (short 250ms timeout, never hangs).
    let status_data = if socket_exists {
        lumed_rpc(&json!({ "cmd": "status" }), LUMED_TIMEOUT)
            .ok()
            .filter(|v| v.get("ok").and_then(Value::as_bool) == Some(true))
            .and_then(|v| v.get("data").cloned())
    } else {
        None
    };

    // Fallback: $XDG_RUNTIME_DIR/lume-devices.json written by lumed.
    let status_data = status_data.or_else(|| {
        std::fs::read_to_string(lume_devices_cache_path())
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
    });

    if let Some(data) = status_data {
        let relay_connected = data
            .get("relay_connected")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let local_id = data
            .get("device_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        if let Some(arr) = data.get("online").and_then(Value::as_array) {
            for peer in arr {
                if let Some(dev) = parse_peer_device(peer, local_id, relay_connected) {
                    devices.push(dev);
                }
            }
        }
    }

    LumeConnectState {
        daemon_running,
        socket_exists,
        relay_url,
        token_present,
        preferred_transport,
        devices,
        pairing_pin,
    }
}

fn parse_peer_device(peer: &Value, local_id: &str, relay_connected: bool) -> Option<PeerDevice> {
    let obj = peer.as_object()?;
    let id = obj.get("device_id").or_else(|| obj.get("id"))?.as_str()?.to_string();
    if !local_id.is_empty() && id == local_id {
        return None;
    }
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&id)
        .to_string();
    let role = obj.get("role").and_then(Value::as_str).unwrap_or("");
    let kind = infer_device_kind(role, &id, &name).to_string();
    let paused = obj.get("paused").and_then(Value::as_bool).unwrap_or(false);
    let caps: Vec<&str> = obj
        .get("capabilities")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();

    let transport = if let Some(t) = obj.get("transport").and_then(Value::as_str) {
        t.to_string()
    } else if paused {
        "Paused".to_string()
    } else if relay_connected {
        "WSS Relay".to_string()
    } else {
        "Tailscale Direct".to_string()
    };

    let battery = obj
        .get("battery")
        .and_then(|b| {
            b.as_u64()
                .or_else(|| b.get("level").and_then(Value::as_u64))
        })
        .map(|n| n.min(100) as u8);
    let charging = obj
        .get("charging")
        .and_then(Value::as_bool)
        .or_else(|| obj.get("battery").and_then(|b| b.get("charging")).and_then(Value::as_bool))
        .unwrap_or(false);
    let signal = obj
        .get("signal")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| if paused { "Paused".to_string() } else { "Connected".to_string() });

    let clip_sync = caps.contains(&"clipboard");
    let notif_mirror = caps.contains(&"bus") || caps.contains(&"notifications");
    let radios = caps.contains(&"phone_status") || caps.contains(&"radios");

    Some(PeerDevice {
        id,
        name,
        kind,
        online: !paused,
        transport,
        battery,
        charging,
        signal,
        clip_sync,
        notif_mirror,
        radios,
    })
}

fn infer_device_kind(role: &str, id: &str, name: &str) -> &'static str {
    let combined = format!("{} {}", id.to_ascii_lowercase(), name.to_ascii_lowercase());
    if combined.contains("tab") || combined.contains("ipad") || combined.contains("tablet") {
        return "tablet";
    }
    if combined.contains("laptop") || combined.contains("book") || combined.contains("thinkpad") {
        return "laptop";
    }
    match role.to_ascii_lowercase().as_str() {
        "android" | "phone" | "mobile" => "phone",
        "tablet" => "tablet",
        "laptop" => "laptop",
        "desktop" => "desktop",
        _ => "phone",
    }
}

/// Derives a short display-only pairing verification code without exposing the token.
fn derive_pairing_pin(token: &str) -> String {
    if token.is_empty() {
        return "—".to_string();
    }
    let mut h: u32 = 2166136261;
    for b in token.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(16777619);
    }
    let code = h % 1_000_000;
    format!("{:03} {:03}", code / 1000, code % 1000)
}

// ---- Syncthing internals -------------------------------------------------

struct SyncthingEndpoint {
    host_port: String,
    web_url: String,
    api_key: Option<String>,
}

fn syncthing_config_paths() -> [PathBuf; 2] {
    let home = home_dir();
    let state_xml = if let Ok(s) = std::env::var("XDG_STATE_HOME")
        && !s.is_empty()
    {
        PathBuf::from(s).join("syncthing/config.xml")
    } else {
        home.join(".local/state/syncthing/config.xml")
    };
    let config_xml = if let Ok(c) = std::env::var("XDG_CONFIG_HOME")
        && !c.is_empty()
    {
        PathBuf::from(c).join("syncthing/config.xml")
    } else {
        home.join(".config/syncthing/config.xml")
    };
    [state_xml, config_xml]
}

fn syncthing_endpoint() -> SyncthingEndpoint {
    for path in syncthing_config_paths() {
        if let Ok(raw) = std::fs::read_to_string(&path) {
            let api_key = parse_syncthing_api_key(&raw);
            let host_port = parse_syncthing_gui_address(&raw).unwrap_or_else(|| "127.0.0.1:8384".into());
            let web_url = if host_port.starts_with("http://") || host_port.starts_with("https://") {
                host_port.clone()
            } else {
                format!("http://{host_port}")
            };
            return SyncthingEndpoint { host_port, web_url, api_key };
        }
    }
    SyncthingEndpoint {
        host_port: "127.0.0.1:8384".into(),
        web_url: "http://127.0.0.1:8384".into(),
        api_key: None,
    }
}

/// Extracts `<apikey>...</apikey>` from Syncthing's `config.xml`.
pub(crate) fn parse_syncthing_api_key(xml: &str) -> Option<String> {
    extract_xml_tag(xml, "apikey")
}

/// Extracts `<address>...</address>` inside `<gui ...>...</gui>` from Syncthing's `config.xml`.
pub(crate) fn parse_syncthing_gui_address(xml: &str) -> Option<String> {
    let gui_start = xml.find("<gui")?;
    let gui_end = xml[gui_start..].find("</gui>").map(|i| gui_start + i)?;
    let gui_block = &xml[gui_start..gui_end];
    extract_xml_tag(gui_block, "address")
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    let val = xml[start..end].trim();
    if val.is_empty() { None } else { Some(val.to_string()) }
}

fn read_syncthing() -> SyncthingState {
    let running = systemctl_user_active("syncthing.service");
    let ep = syncthing_endpoint();
    let mut state = SyncthingState {
        running,
        api_available: false,
        web_url: ep.web_url,
        connected_peers: 0,
        total_peers: 0,
        all_paused: false,
        folders: Vec::new(),
    };

    let Some(api_key) = ep.api_key else {
        return state;
    };

    let folders_json = match http_get_json(&ep.host_port, "/rest/config/folders", &api_key) {
        Ok(v) => v,
        Err(_) => return state,
    };
    state.api_available = true;

    let devices_json = http_get_json(&ep.host_port, "/rest/config/devices", &api_key).ok();
    let conns_json = http_get_json(&ep.host_port, "/rest/system/connections", &api_key).ok();

    let mut device_names: HashMap<String, String> = HashMap::new();
    if let Some(arr) = devices_json.as_ref().and_then(Value::as_array) {
        for d in arr {
            if let Some(id) = d.get("deviceID").and_then(Value::as_str) {
                let name = d
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(id);
                device_names.insert(id.to_string(), name.to_string());
            }
        }
    }

    if let Some(conns) = conns_json
        .as_ref()
        .and_then(|v| v.get("connections"))
        .and_then(Value::as_object)
    {
        state.total_peers = conns.len();
        state.connected_peers = conns
            .values()
            .filter(|c| c.get("connected").and_then(Value::as_bool) == Some(true))
            .count();
    } else if !device_names.is_empty() {
        state.total_peers = device_names.len().saturating_sub(1);
    }

    if let Some(arr) = folders_json.as_array() {
        for f in arr {
            let Some(id) = f.get("id").and_then(Value::as_str) else { continue };
            let label = f
                .get("label")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(id)
                .to_string();
            let path = f.get("path").and_then(Value::as_str).unwrap_or("").to_string();
            let paused = f.get("paused").and_then(Value::as_bool).unwrap_or(false);
            let mode = match f.get("type").and_then(Value::as_str).unwrap_or("sendreceive") {
                "sendonly" => "Send Only",
                "receiveonly" => "Receive Only",
                _ => "Send & Receive",
            }
            .to_string();

            let peers: Vec<String> = f
                .get("devices")
                .and_then(Value::as_array)
                .map(|devs| {
                    devs.iter()
                        .filter_map(|d| d.get("deviceID").and_then(Value::as_str))
                        .map(|did| {
                            device_names
                                .get(did)
                                .cloned()
                                .unwrap_or_else(|| did.chars().take(7).collect())
                        })
                        .collect()
                })
                .unwrap_or_default();

            let (folder_state, pct, summary) = if paused {
                ("Paused".to_string(), 0, "Paused".to_string())
            } else {
                let status_path = format!("/rest/db/status?folder={}", url_encode(id));
                match http_get_json(&ep.host_port, &status_path, &api_key) {
                    Ok(st) => summarize_folder_status(&st),
                    Err(_) => ("Up to date".to_string(), 100, String::new()),
                }
            };

            state.folders.push(SyncFolder {
                id: id.to_string(),
                label,
                path,
                mode,
                state: folder_state,
                pct,
                summary,
                peers,
                paused,
            });
        }
    }

    state.all_paused = !state.folders.is_empty() && state.folders.iter().all(|f| f.paused);
    state
}

fn summarize_folder_status(st: &Value) -> (String, u8, String) {
    let raw_state = st.get("state").and_then(Value::as_str).unwrap_or("idle");
    let global_bytes = st.get("globalBytes").and_then(Value::as_u64).unwrap_or(0);
    let in_sync_bytes = st.get("inSyncBytes").and_then(Value::as_u64).unwrap_or(0);
    let need_bytes = st.get("needBytes").and_then(Value::as_u64).unwrap_or(0);
    let global_files = st.get("globalFiles").and_then(Value::as_u64).unwrap_or(0);

    let pct = if global_bytes == 0 {
        100
    } else if need_bytes == 0 {
        100
    } else {
        ((in_sync_bytes as f64 / global_bytes as f64) * 100.0).round().clamp(0.0, 99.0) as u8
    };

    let display_state = match raw_state {
        "scanning" | "scan-waiting" => "Scanning",
        "syncing" | "sync-preparing" | "sync-waiting" => "Syncing",
        _ if need_bytes > 0 => "Syncing",
        _ => "Up to date",
    }
    .to_string();

    let summary = format!("{} · {} files", format_bytes(global_bytes), format_count(global_files));
    (display_state, pct, summary)
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn format_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

// ---- minimal HTTP/1.1 client over std::net::TcpStream --------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HttpResponse {
    pub status: u16,
    pub body: String,
}

fn http_get_json(host_port: &str, path: &str, api_key: &str) -> Result<Value, String> {
    let resp = http_request(host_port, "GET", path, api_key, None)?;
    if resp.status < 200 || resp.status >= 300 {
        return Err(format!("HTTP {}", resp.status));
    }
    serde_json::from_str(&resp.body).map_err(|e| format!("invalid JSON: {e}"))
}

fn http_request(
    host_port: &str,
    method: &str,
    path: &str,
    api_key: &str,
    body: Option<&str>,
) -> Result<HttpResponse, String> {
    let addr = resolve_socket_addr(host_port)?;
    let mut stream = TcpStream::connect_timeout(&addr, SYNCTHING_TIMEOUT)
        .map_err(|e| format!("connect {host_port}: {e}"))?;
    let _ = stream.set_read_timeout(Some(SYNCTHING_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SYNCTHING_TIMEOUT));

    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host_port}\r\nX-API-Key: {api_key}\r\nConnection: close\r\n"
    );
    if let Some(b) = body {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", b.len()));
        req.push_str("\r\n");
        req.push_str(b);
    } else {
        req.push_str("\r\n");
    }

    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("http write: {e}"))?;

    let mut raw = Vec::new();
    match stream.read_to_end(&mut raw) {
        Ok(_) => {}
        Err(e) if !raw.is_empty() && e.kind() == std::io::ErrorKind::WouldBlock => {}
        Err(e) if !raw.is_empty() && e.kind() == std::io::ErrorKind::TimedOut => {}
        Err(e) => return Err(format!("http read: {e}")),
    }

    parse_http_response(&raw)
}

fn resolve_socket_addr(host_port: &str) -> Result<SocketAddr, String> {
    let cleaned = host_port
        .strip_prefix("http://")
        .or_else(|| host_port.strip_prefix("https://"))
        .unwrap_or(host_port);
    cleaned
        .to_socket_addrs()
        .map_err(|e| format!("resolve {host_port}: {e}"))?
        .next()
        .ok_or_else(|| format!("no socket address for {host_port}"))
}

pub(crate) fn parse_http_response(raw: &[u8]) -> Result<HttpResponse, String> {
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "malformed HTTP response (missing header terminator)".to_string())?;
    let header_str = std::str::from_utf8(&raw[..sep]).map_err(|e| e.to_string())?;
    let body_bytes = &raw[sep + 4..];

    let mut lines = header_str.lines();
    let status_line = lines.next().ok_or_else(|| "empty HTTP status line".to_string())?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("invalid HTTP status line: {status_line}"))?;

    let is_chunked = lines.any(|line| {
        if let Some((k, v)) = line.split_once(':') {
            k.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
        } else {
            false
        }
    });

    let decoded = if is_chunked {
        decode_chunked(body_bytes)?
    } else {
        body_bytes.to_vec()
    };

    let body = String::from_utf8_lossy(&decoded).into_owned();
    Ok(HttpResponse { status, body })
}

fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let Some(crlf) = data.windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_str = std::str::from_utf8(&data[..crlf])
            .map_err(|e| e.to_string())?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let size = usize::from_str_radix(size_str, 16)
            .map_err(|e| format!("invalid chunk size '{size_str}': {e}"))?;
        data = &data[crlf + 2..];
        if size == 0 {
            break;
        }
        if data.len() < size {
            out.extend_from_slice(data);
            break;
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size..];
        if data.starts_with(b"\r\n") {
            data = &data[2..];
        }
    }
    Ok(out)
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn slugify_folder_id(label: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in label.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() { "folder".to_string() } else { trimmed }
}

fn expand_tilde(path: &str) -> String {
    if path == "~" {
        return std::env::var("HOME").unwrap_or_else(|_| "~".to_string());
    }
    if let Some(rest) = path.strip_prefix("~/") {
        let home = std::env::var("HOME").unwrap_or_default();
        if !home.is_empty() {
            return format!("{home}/{rest}");
        }
    }
    path.to_string()
}

fn spawn_reaped(program: &str, args: &[&str]) -> Result<u32, String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{program}: {e}"))?;
    let pid = child.id();
    // Reaped when it exits: lume-settings is resident (exit_on_close=false).
    let _ = std::thread::Builder::new()
        .name("xdg-open-reap".into())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(pid)
}

fn spawn_xdg_open(target: &str) -> Result<(), String> {
    if lume_wm::lume_comp::try_exec_command("xdg-open", [target]).handled() { return Ok(()); }
    spawn_reaped("xdg-open", &[target]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_syncthing_xml_apikey_and_gui_address() {
        let xml = r#"
<configuration version="37">
    <device id="AAA">
        <address>dynamic</address>
    </device>
    <gui enabled="true" tls="false">
        <address>127.0.0.1:8384</address>
        <apikey>superSecretKey123456</apikey>
        <theme>default</theme>
    </gui>
</configuration>
"#;
        assert_eq!(parse_syncthing_api_key(xml).as_deref(), Some("superSecretKey123456"));
        assert_eq!(parse_syncthing_gui_address(xml).as_deref(), Some("127.0.0.1:8384"));
        assert_eq!(parse_syncthing_api_key("<gui></gui>"), None);
    }

    #[test]
    fn parses_plain_and_chunked_http_responses() {
        let plain = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"ok\":true}";
        let r1 = parse_http_response(plain).unwrap();
        assert_eq!(r1.status, 200);
        assert_eq!(r1.body, "{\"ok\":true}");

        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n6\r\n{\"a\":1\r\n5\r\n,\"b\":\r\n2\r\n2}\r\n0\r\n\r\n";
        let r2 = parse_http_response(chunked).unwrap();
        assert_eq!(r2.status, 200);
        assert_eq!(r2.body, "{\"a\":1,\"b\":2}");
    }

    #[test]
    fn cross_device_prefs_roundtrip() {
        let dir = std::env::temp_dir().join(format!("lume-devices-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");

        let mut store = Store::open(&path);
        store.allow_create();

        let prefs = CrossDevicePrefs {
            clip_sync: false,
            clip_images: false,
            clip_max_mb: 25,
            clip_privacy_guard: true,
            receive_dir: "~/Inbox".into(),
            mirror_notifications: false,
            remote_radios: true,
            low_battery_pct: 15,
            auto_link_syncthing: false,
            pause_on_metered: false,
            syncthing_pill_mode: "always".into(),
            syncthing_limit_mb: 50,
        };
        prefs.save(&mut store);
        let reloaded = CrossDevicePrefs::load(&store);
        assert_eq!(reloaded, prefs);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_lume_peer_and_folder_summary() {
        let peer_json = json!({
            "device_id": "phone-01",
            "name": "My Phone",
            "role": "android",
            "paused": false,
            "capabilities": ["shell", "clipboard", "bt", "phone_status", "bus"]
        });
        let dev = parse_peer_device(&peer_json, "desktop-01", true).unwrap();
        assert_eq!(dev.id, "phone-01");
        assert_eq!(dev.kind, "phone");
        assert!(dev.online);
        assert_eq!(dev.transport, "WSS Relay");
        assert!(dev.clip_sync);
        assert!(dev.notif_mirror);
        assert!(dev.radios);

        // Local device is filtered out.
        assert!(parse_peer_device(&peer_json, "phone-01", true).is_none());

        let (st, pct, summary) = summarize_folder_status(&json!({
            "state": "idle",
            "globalBytes": 1_503_238_553_u64,
            "inSyncBytes": 1_503_238_553_u64,
            "needBytes": 0_u64,
            "globalFiles": 2840_u64
        }));
        assert_eq!(st, "Up to date");
        assert_eq!(pct, 100);
        assert_eq!(summary, "1.4 GB · 2,840 files");
    }

    fn is_own_child(pid: u32) -> bool {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return false;
        };
        let Some(rest) = stat.rsplit(") ").next() else {
            return false;
        };
        let mut fields = rest.split_whitespace();
        let _state = fields.next();
        let ppid: Option<u32> = fields.next().and_then(|s| s.parse().ok());
        ppid == Some(std::process::id())
    }

    #[test]
    fn spawn_reaped_reaps_child_and_reports_missing_binary() {
        let pid = spawn_reaped("/bin/true", &[]).unwrap();
        let start = std::time::Instant::now();
        while is_own_child(pid) && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!is_own_child(pid), "child {pid} must be reaped, not left as a zombie");

        let err = spawn_reaped("/nonexistent-lume-xdg-open", &["https://example.invalid"])
            .expect_err("missing binary error must still be returned");
        assert!(err.contains("nonexistent-lume-xdg-open"));
    }

    #[test]
    fn pipe_to_command_reaps_child_when_stdin_write_fails() {
        let pid_file = std::env::temp_dir().join(format!("lume-devices-pipe-{}.pid", std::process::id()));
        let _ = std::fs::remove_file(&pid_file);
        let cmd = format!("echo $$ >'{}'; exec <&-; exit 1", pid_file.display());
        let payload = vec![b'x'; 256 * 1024];
        let err = pipe_to_command("/bin/sh", &["-c", &cmd], &payload)
            .expect_err("closed stdin should fail");
        assert!(err.contains("write:"), "expected stdin write error, got: {err}");
        let pid: u32 = std::fs::read_to_string(&pid_file)
            .expect("child wrote pid")
            .trim()
            .parse()
            .unwrap();
        let _ = std::fs::remove_file(&pid_file);
        assert!(!is_own_child(pid), "child {pid} must be reaped after error ({err})");
    }

    #[test]
    fn the_token_is_copied_as_a_secret_or_not_at_all() {
        use crate::clipboard::{copy_secret_with, fake::WlCopy};
        for knows_the_mark in [true, false] {
            let wl_copy = WlCopy::new(&format!("token-{knows_the_mark}"), knows_the_mark);
            let token = wl_copy.dir().join("token");
            std::fs::write(&token, "relay-token-f96\n").unwrap();
            let got = copy_token(&token, |t| copy_secret_with(&wl_copy.program(), t));
            assert_eq!(got.is_ok(), knows_the_mark, "{got:?}");
            assert!(!format!("{got:?}").contains("relay-token"), "{got:?}");
            assert_eq!(wl_copy.copied().as_deref(), knows_the_mark.then_some("relay-token-f96"));
            let calls = wl_copy.calls();
            assert!(!calls.is_empty() && calls.iter().all(|c| c.ends_with(" --sensitive")), "{calls:?}");
            assert!(!calls.concat().contains("relay-token"), "{calls:?}");
        }
    }

    #[test]
    fn pipe_to_command_wl_copy_does_not_wait_for_inherited_stderr_and_other_programs_keep_stderr() {
        use std::os::unix::fs::symlink;

        struct Cleanup {
            dir: PathBuf,
            bg_pid_file: PathBuf,
        }
        impl Drop for Cleanup {
            fn drop(&mut self) {
                if let Ok(text) = std::fs::read_to_string(&self.bg_pid_file)
                    && let Ok(pid) = text.trim().parse::<libc::pid_t>()
                {
                    unsafe {
                        libc::kill(pid, libc::SIGKILL);
                    }
                }
                let _ = std::fs::remove_dir_all(&self.dir);
            }
        }

        let dir = std::env::temp_dir().join(format!("lume-devices-wlcopy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out_file = dir.join("copied.txt");
        let bg_pid_file = dir.join("daemon.pid");
        let _cleanup = Cleanup { dir: dir.clone(), bg_pid_file: bg_pid_file.clone() };

        // Symlink `wl-copy` to `/bin/sh` instead of writing a freshly created
        // executable script so parallel test forks cannot hold a write fd to
        // the target inode and trigger Linux ETXTBSY (os error 26).
        let fake_wl_copy = dir.join("wl-copy");
        symlink("/bin/sh", &fake_wl_copy).unwrap();
        // Emulate wl-copy: read stdin, spawn a background holder that inherits
        // stderr, and exit 0 immediately.
        let script = format!(
            "cat > '{}'\nsleep 20 </dev/null >/dev/null &\necho $! > '{}'\nexit 0\n",
            out_file.display(),
            bg_pid_file.display(),
        );

        let started = Instant::now();
        pipe_to_command(fake_wl_copy.to_str().unwrap(), &["-c", &script], b"relay-token-abc")
            .expect("wl-copy mock should succeed immediately");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "wl-copy blocked on background holder's stderr ({:?})",
            started.elapsed()
        );
        assert_eq!(std::fs::read_to_string(&out_file).unwrap(), "relay-token-abc");

        // Non-wl-copy callers still capture stderr on failure.
        let err = pipe_to_command("/bin/sh", &["-c", "echo helper-failed >&2; exit 3"], b"")
            .expect_err("non-zero non-wl-copy command should return stderr");
        assert_eq!(err, "helper-failed");
    }
}
