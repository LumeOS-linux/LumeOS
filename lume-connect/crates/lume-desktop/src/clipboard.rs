use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use lume_protocol::{ClipKind, MAX_CLIP_CHARS, MAX_IMAGE_BYTES, Message, PeerInfo, content_hash};
use serde::Serialize;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::RwLock;
use tracing::{debug, info, warn};

use crate::DaemonState;

const MAX_HISTORY_ITEMS: usize = 50;
const LOCAL_DUP_WINDOW: Duration = Duration::from_millis(1500);
const REMOTE_DUP_WINDOW: Duration = Duration::from_secs(2);
const WATCHER_BOOT_SUPPRESS: Duration = Duration::from_millis(1200);

#[derive(Debug, Clone, Serialize)]
pub struct HistoryEntry {
    pub id: i64,
    pub ts: i64,
    pub de: String,
    pub para: Vec<String>,
    pub kind: String,
    pub mime: String,
    pub size: usize,
    pub previa: String,
    pub segredo: bool,
    pub disponivel: bool,
    #[serde(skip_serializing_if = "Option::is_none", rename = "miniaturaArquivo")]
    pub miniatura_arquivo: Option<String>,
    #[serde(skip)]
    pub raw_text: Option<String>,
}

pub struct ClipboardManager {
    runtime_dir: PathBuf,
    self_device_id: String,
    /// Hash of the clip we just wrote to Wayland via wl-copy, so the local watcher doesn't echo it back.
    echo_hash: RwLock<Option<String>>,
    /// Last local clip hash + time, to ignore rapid duplicate wl-paste --watch triggers.
    last_local: RwLock<Option<(String, Instant)>>,
    /// Last remote clip hash + time, to ignore duplicate remote deliveries.
    last_remote: RwLock<Option<(String, Instant)>>,
    history: RwLock<VecDeque<HistoryEntry>>,
    next_id: AtomicI64,
}

impl ClipboardManager {
    pub fn new(runtime_dir: PathBuf, self_device_id: String) -> Self {
        Self {
            runtime_dir,
            self_device_id,
            echo_hash: RwLock::new(None),
            last_local: RwLock::new(None),
            last_remote: RwLock::new(None),
            history: RwLock::new(VecDeque::with_capacity(MAX_HISTORY_ITEMS)),
            next_id: AtomicI64::new(1),
        }
    }

    pub async fn write_hub_compat(&self, self_id: &str, online_peers: &[PeerInfo]) {
        let mut online_ids = vec![self_id.to_string()];
        let mut aparelhos = serde_json::Map::new();
        aparelhos.insert(
            self_id.to_string(),
            json!({ "clip": true, "app": false, "pausado": false }),
        );
        for p in online_peers {
            online_ids.push(p.device_id.clone());
            aparelhos.insert(
                p.device_id.clone(),
                json!({ "clip": !p.paused, "app": true, "pausado": p.paused }),
            );
        }
        let payload = json!({
            "online": online_ids,
            "aparelhos": aparelhos,
            "ts": chrono::Utc::now().timestamp(),
        });
        atomic_write_json(&self.runtime_dir.join("clipsync-hub.json"), &payload).await;
    }

    pub async fn record_incoming(&self, from: &str, kind: ClipKind, size: usize) {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let kind_str = match kind {
            ClipKind::Text => "text",
            ClipKind::Image => "image",
        };
        self.record_event(now_ms, "in", kind_str, size, "", from, &[], "incoming", "")
            .await;
    }

    pub async fn apply_remote_clip(
        &self,
        from: &str,
        kind: ClipKind,
        text: Option<String>,
        mime: Option<String>,
        data_b64: Option<String>,
        hash: String,
        secret: bool,
    ) {
        {
            let cur = self.last_remote.read().await;
            if let Some((prev, at)) = cur.as_ref()
                && *prev == hash
                && at.elapsed() < REMOTE_DUP_WINDOW
            {
                return;
            }
        }
        let Some(wd) = resolve_wayland_display(&self.runtime_dir) else {
            warn!(%from, "no active Wayland display found; cannot apply remote clip");
            return;
        };

        let now_ms = chrono::Utc::now().timestamp_millis();
        match kind {
            ClipKind::Text => {
                let Some(t) = text else { return };
                let applied_hash = content_hash(t.as_bytes());
                *self.echo_hash.write().await = Some(applied_hash);
                if let Err(e) =
                    wl_copy_bytes(&self.runtime_dir, &wd, "text/plain;charset=utf-8", t.as_bytes(), secret)
                        .await
                {
                    *self.echo_hash.write().await = None;
                    warn!(error = %e, wayland_display = %wd, "wl-copy text failed");
                    return;
                }
                *self.last_remote.write().await = Some((hash, Instant::now()));
                let preview = if secret {
                    "••••••••".to_string()
                } else {
                    t.chars().take(120).collect()
                };
                self.record_event(
                    now_ms,
                    "in",
                    "text",
                    t.chars().count(),
                    &preview,
                    from,
                    &[],
                    "received",
                    "",
                )
                .await;
                self.push_history(HistoryEntry {
                    id: self.next_id.fetch_add(1, Ordering::Relaxed),
                    ts: now_ms,
                    de: from.to_string(),
                    para: vec![self.self_device_id.clone()],
                    kind: "text".into(),
                    mime: String::new(),
                    size: t.chars().count(),
                    previa: preview,
                    segredo: secret,
                    disponivel: !secret,
                    miniatura_arquivo: None,
                    raw_text: if secret { None } else { Some(t) },
                })
                .await;
            }
            ClipKind::Image => {
                let Some(b64) = data_b64 else { return };
                let Ok(bytes) = B64.decode(b64.as_bytes()) else {
                    warn!("invalid base64 image from {from}");
                    return;
                };
                let mime_str = mime.unwrap_or_else(|| "image/png".into());
                // Convert non-PNG/GIF images to PNG via python Pillow if available (Chrome/Electron require image/png).
                let (copy_mime, copy_bytes) = if mime_str == "image/png" || mime_str == "image/gif" {
                    (mime_str.clone(), bytes)
                } else {
                    match convert_to_png(&bytes).await {
                        Some(png) => ("image/png".to_string(), png),
                        None => (mime_str.clone(), bytes),
                    }
                };
                // Store hash of the bytes actually placed on Wayland so wl-paste --watch doesn't echo back.
                let applied_hash = content_hash(&copy_bytes);
                *self.echo_hash.write().await = Some(applied_hash);
                if let Err(e) =
                    wl_copy_bytes(&self.runtime_dir, &wd, &copy_mime, &copy_bytes, false).await
                {
                    *self.echo_hash.write().await = None;
                    warn!(error = %e, wayland_display = %wd, "wl-copy image failed");
                    return;
                }
                *self.last_remote.write().await = Some((hash, Instant::now()));
                let img_path = self.runtime_dir.join(format!("clipsync-img-{now_ms}.png"));
                let _ = tokio::fs::write(&img_path, &copy_bytes).await;
                let img_path_str = img_path.to_string_lossy().to_string();

                self.record_event(
                    now_ms,
                    "in",
                    "image",
                    copy_bytes.len(),
                    "",
                    from,
                    &[],
                    "received",
                    &img_path_str,
                )
                .await;
                self.push_history(HistoryEntry {
                    id: self.next_id.fetch_add(1, Ordering::Relaxed),
                    ts: now_ms,
                    de: from.to_string(),
                    para: vec![self.self_device_id.clone()],
                    kind: "image".into(),
                    mime: copy_mime,
                    size: copy_bytes.len(),
                    previa: String::new(),
                    segredo: false,
                    disponivel: true,
                    miniatura_arquivo: Some(img_path_str),
                    raw_text: None,
                })
                .await;
            }
        }
    }

    async fn should_skip_local(&self, hash: &str, is_boot: bool) -> bool {
        if is_boot {
            *self.last_local.write().await = Some((hash.to_string(), Instant::now()));
            return true;
        }
        {
            let mut echo = self.echo_hash.write().await;
            if echo.as_deref() == Some(hash) {
                *echo = None;
                *self.last_local.write().await = Some((hash.to_string(), Instant::now()));
                return true;
            }
        }
        {
            let mut last = self.last_local.write().await;
            if let Some((prev, at)) = last.as_ref()
                && prev == hash
                && at.elapsed() < LOCAL_DUP_WINDOW
            {
                return true;
            }
            *last = Some((hash.to_string(), Instant::now()));
        }
        false
    }

    pub async fn handle_local_wayland_change(
        &self,
        state: &DaemonState,
        wayland_display: &str,
        is_boot: bool,
    ) {
        let types = match list_wayland_mime_types(&self.runtime_dir, wayland_display).await {
            Ok(t) => t,
            Err(e) => {
                debug!(error = %e, "wl-paste --list-types failed");
                return;
            }
        };
        if types.is_empty() {
            return;
        }
        let secret = types
            .iter()
            .any(|t| t == "x-kde-passwordManagerHint");

        let online = state.online_devices().await;
        let peer_ids: Vec<String> = online.iter().map(|p| p.device_id.clone()).collect();
        let now_ms = chrono::Utc::now().timestamp_millis();

        let first_is_image = types
            .first()
            .is_some_and(|t| t.starts_with("image/"));
        let img_mime = types
            .iter()
            .find(|t| matches!(t.as_str(), "image/png" | "image/jpeg" | "image/webp" | "image/gif"))
            .cloned();

        let has_text = types
            .iter()
            .any(|t| t == "text/plain;charset=utf-8" || t == "text/plain" || t == "UTF8_STRING");

        let prefer_image = img_mime.is_some() && (first_is_image || !has_text);

        if prefer_image && let Some(mime) = img_mime {
            let Ok(bytes) = wl_paste_bytes(&self.runtime_dir, wayland_display, &mime).await else {
                return;
            };
            if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
                return;
            }
            let hash = content_hash(&bytes);
            if self.should_skip_local(&hash, is_boot).await {
                return;
            }

            let img_path = self.runtime_dir.join(format!("clipsync-img-{now_ms}.png"));
            let _ = tokio::fs::write(&img_path, &bytes).await;
            let img_path_str = img_path.to_string_lossy().to_string();

            let sent = if !peer_ids.is_empty() {
                let _ = state
                    .send_message(Message::ClipIncoming {
                        from: String::new(),
                        to: None,
                        kind: ClipKind::Image,
                        size: bytes.len(),
                        hash: hash.clone(),
                    })
                    .await;
                state
                    .send_message(Message::Clip {
                        from: String::new(),
                        to: None,
                        kind: ClipKind::Image,
                        text: None,
                        mime: Some(mime.clone()),
                        data_b64: Some(B64.encode(&bytes)),
                        hash: hash.clone(),
                        secret: false,
                    })
                    .await
                    .is_ok()
            } else {
                false
            };

            info!(kind = "image", %mime, bytes = bytes.len(), sent, peers = ?peer_ids, "processed local clip");
            self.record_event(
                now_ms,
                "out",
                "image",
                bytes.len(),
                "",
                "",
                if sent { &peer_ids } else { &[] },
                if sent { "sent" } else { "local" },
                &img_path_str,
            )
            .await;
            self.push_history(HistoryEntry {
                id: self.next_id.fetch_add(1, Ordering::Relaxed),
                ts: now_ms,
                de: self.self_device_id.clone(),
                para: if sent { peer_ids } else { vec![] },
                kind: "image".into(),
                mime,
                size: bytes.len(),
                previa: String::new(),
                segredo: false,
                disponivel: true,
                miniatura_arquivo: Some(img_path_str),
                raw_text: None,
            })
            .await;
            return;
        }

        if has_text {
            let bytes = match wl_paste_bytes(&self.runtime_dir, wayland_display, "text/plain;charset=utf-8").await {
                Ok(b) => b,
                Err(_) => match wl_paste_bytes(&self.runtime_dir, wayland_display, "text/plain").await {
                    Ok(b) => b,
                    Err(_) => return,
                },
            };
            let text = String::from_utf8_lossy(&bytes).to_string();
            if text.is_empty() || text.chars().count() > MAX_CLIP_CHARS {
                return;
            }
            let hash = content_hash(text.as_bytes());
            if self.should_skip_local(&hash, is_boot).await {
                return;
            }

            let sent = if !peer_ids.is_empty() {
                state
                    .send_message(Message::Clip {
                        from: String::new(),
                        to: None,
                        kind: ClipKind::Text,
                        text: Some(text.clone()),
                        mime: None,
                        data_b64: None,
                        hash: hash.clone(),
                        secret,
                    })
                    .await
                    .is_ok()
            } else {
                false
            };

            let preview = if secret {
                "••••••••".to_string()
            } else {
                text.chars().take(120).collect()
            };

            info!(kind = "text", chars = text.chars().count(), secret, sent, peers = ?peer_ids, "processed local clip");
            self.record_event(
                now_ms,
                "out",
                "text",
                text.chars().count(),
                &preview,
                "",
                if sent { &peer_ids } else { &[] },
                if sent { "sent" } else { "local" },
                "",
            )
            .await;
            self.push_history(HistoryEntry {
                id: self.next_id.fetch_add(1, Ordering::Relaxed),
                ts: now_ms,
                de: self.self_device_id.clone(),
                para: if sent { peer_ids } else { vec![] },
                kind: "text".into(),
                mime: String::new(),
                size: text.chars().count(),
                previa: preview,
                segredo: secret,
                disponivel: !secret,
                miniatura_arquivo: None,
                raw_text: if secret { None } else { Some(text) },
            })
            .await;
        }
    }

    async fn push_history(&self, entry: HistoryEntry) {
        let mut evicted_files = Vec::new();
        let items: Vec<HistoryEntry> = {
            let mut h = self.history.write().await;
            h.push_front(entry);
            while h.len() > MAX_HISTORY_ITEMS {
                if let Some(evicted) = h.pop_back()
                    && let Some(path) = evicted.miniatura_arquivo
                {
                    evicted_files.push(path);
                }
            }
            h.iter().cloned().collect()
        };
        let payload = json!({
            "itens": items,
            "ts": chrono::Utc::now().timestamp_millis(),
        });
        let written =
            atomic_write_json(&self.runtime_dir.join("clipsync-historico.json"), &payload).await;
        if written {
            for path in evicted_files {
                if !items
                    .iter()
                    .any(|item| item.miniatura_arquivo.as_deref() == Some(path.as_str()))
                {
                    let _ = tokio::fs::remove_file(path).await;
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_event(
        &self,
        ts: i64,
        dir: &str,
        kind: &str,
        size: usize,
        preview: &str,
        from: &str,
        to: &[String],
        state: &str,
        image: &str,
    ) {
        let to_names: Vec<&str> = to.iter().map(|id| display_name(id)).collect();
        let payload = json!({
            "seq": ts,
            "ts": ts,
            "preview": preview,
            "to": to,
            "toNames": to_names,
            "from": from,
            "fromName": if from.is_empty() { "" } else { display_name(from) },
            "reason": "",
            "dir": dir,
            "kind": kind,
            "size": size,
            "state": state,
            "image": image,
        });
        atomic_write_json(&self.runtime_dir.join("clipsync-event.json"), &payload).await;
    }
}

pub fn resolve_wayland_display(runtime_dir: &Path) -> Option<String> {
    if let Ok(wd) = std::env::var("WAYLAND_DISPLAY") {
        let wd = wd.trim();
        if !wd.is_empty() && runtime_dir.join(wd).exists() {
            return Some(wd.to_string());
        }
    }
    let entries = std::fs::read_dir(runtime_dir).ok()?;
    let mut candidates: Vec<(std::time::SystemTime, String)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("wayland-") || name.ends_with(".lock") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileTypeExt;
            if !meta.file_type().is_socket() {
                continue;
            }
        }
        let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        candidates.push((mtime, name));
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    candidates.into_iter().next().map(|(_, name)| name)
}

pub fn spawn_wayland_watcher(state: DaemonState, clip: Arc<ClipboardManager>) {
    tokio::spawn(async move {
        let mut logged_waiting = false;
        loop {
            let Some(wd) = resolve_wayland_display(&clip.runtime_dir) else {
                if !logged_waiting {
                    warn!(
                        runtime_dir = %clip.runtime_dir.display(),
                        "waiting for active Wayland display socket to start wl-paste watcher"
                    );
                    logged_waiting = true;
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            };
            logged_waiting = false;
            info!(wayland_display = %wd, "starting wl-paste --watch for bidirectional ClipSync");

            let mut child = match Command::new("wl-paste")
                .args(["--watch", "sh", "-c", "cat >/dev/null; echo CHANGED"])
                .env("XDG_RUNTIME_DIR", &clip.runtime_dir)
                .env("WAYLAND_DISPLAY", &wd)
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(c) => c,
                Err(e) => {
                    warn!(error = %e, wayland_display = %wd, "failed to spawn wl-paste --watch; retrying in 5s");
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    continue;
                }
            };

            let started = Instant::now();
            if let Some(stdout) = child.stdout.take() {
                let mut reader = BufReader::new(stdout).lines();
                while let Ok(Some(_line)) = reader.next_line().await {
                    let is_boot = started.elapsed() < WATCHER_BOOT_SUPPRESS;
                    clip.handle_local_wayland_change(&state, &wd, is_boot).await;
                }
            }
            let status = child.wait().await;
            warn!(?status, wayland_display = %wd, "wl-paste --watch exited; retrying in 2s");
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
}

async fn list_wayland_mime_types(
    runtime_dir: &Path,
    wayland_display: &str,
) -> std::io::Result<Vec<String>> {
    let out = Command::new("wl-paste")
        .arg("--list-types")
        .env("XDG_RUNTIME_DIR", runtime_dir)
        .env("WAYLAND_DISPLAY", wayland_display)
        .output()
        .await?;
    if !out.status.success() {
        return Ok(vec![]);
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect())
}

async fn wl_paste_bytes(
    runtime_dir: &Path,
    wayland_display: &str,
    mime: &str,
) -> std::io::Result<Vec<u8>> {
    let out = Command::new("wl-paste")
        .args(["--no-newline", "--type", mime])
        .env("XDG_RUNTIME_DIR", runtime_dir)
        .env("WAYLAND_DISPLAY", wayland_display)
        .output()
        .await?;
    if !out.status.success() {
        return Err(std::io::Error::other("wl-paste failed"));
    }
    Ok(out.stdout)
}

/// `wl-copy` arguments. A secret also offers `x-kde-passwordManagerHint`
/// (`--sensitive`), as the clip came from the other side: clipboard managers
/// keep it out of their history, and our own watcher reads it back as secret.
fn wl_copy_args(mime: &str, sensitive: bool) -> Vec<&str> {
    let mut args = vec!["--type", mime];
    if sensitive {
        args.push("--sensitive");
    }
    args
}

/// One `wl-copy`. A secret goes with `--sensitive` or not at all: when that
/// fails (a wl-copy older than 2.3) it is an error, never plain text.
async fn wl_copy_bytes(
    runtime_dir: &Path,
    wayland_display: &str,
    mime: &str,
    bytes: &[u8],
    sensitive: bool,
) -> std::io::Result<()> {
    wl_copy_with("wl-copy", runtime_dir, wayland_display, mime, bytes, sensitive).await
}

async fn wl_copy_with(
    program: &str,
    runtime_dir: &Path,
    wayland_display: &str,
    mime: &str,
    bytes: &[u8],
    sensitive: bool,
) -> std::io::Result<()> {
    let mut child = Command::new(program)
        .args(wl_copy_args(mime, sensitive))
        .env("XDG_RUNTIME_DIR", runtime_dir)
        .env("WAYLAND_DISPLAY", wayland_display)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(bytes).await?;
    }
    let status = child.wait().await?;
    if !status.success() {
        return Err(std::io::Error::other(format!(
            "wl-copy exited with {status}"
        )));
    }
    Ok(())
}

async fn convert_to_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut child = Command::new("python3")
        .args([
            "-c",
            "import sys,io; from PIL import Image,ImageOps; im=ImageOps.exif_transpose(Image.open(io.BytesIO(sys.stdin.buffer.read()))); o=io.BytesIO(); im.save(o,'PNG'); sys.stdout.buffer.write(o.getvalue())",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(bytes).await.ok()?;
    }
    let out = child.wait_with_output().await.ok()?;
    if out.status.success() && !out.stdout.is_empty() {
        Some(out.stdout)
    } else {
        None
    }
}

async fn atomic_write_json(path: &Path, val: &serde_json::Value) -> bool {
    let Ok(raw) = serde_json::to_string(val) else { return false };
    let tmp = path.with_extension("json.tmp");
    if tokio::fs::write(&tmp, raw).await.is_ok() {
        return tokio::fs::rename(&tmp, path).await.is_ok();
    }
    false
}

fn display_name(id: &str) -> &str {
    match id {
        "desktop" | "pc" => "Desktop",
        "phone" => "Phone",
        "tablet" | "tab" => "Tablet",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_from_the_other_side_stays_secret_here() {
        assert_eq!(
            wl_copy_args("text/plain;charset=utf-8", true),
            ["--type", "text/plain;charset=utf-8", "--sensitive"]
        );
        assert_eq!(wl_copy_args("image/png", false), ["--type", "image/png"]);
    }

    /// A wl-copy that does not take --sensitive: the secret is not copied at
    /// all (one call, an error), never again as plain text.
    #[tokio::test]
    async fn a_secret_wl_copy_cannot_mark_is_not_copied() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("lume-fake-wl-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (bin, log) = (dir.join("wl-copy"), dir.join("log"));
        std::fs::write(
            &bin,
            format!(
                "#!/bin/sh\ncat > /dev/null\necho \"$*\" >> '{}'\ncase \"$*\" in *--sensitive*) exit 1 ;; esac\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let program = bin.to_str().unwrap();
        let text = "text/plain;charset=utf-8";
        let got = wl_copy_with(program, &dir, "wayland-x", text, b"hunter2", true).await;
        assert!(got.is_err());
        let calls = std::fs::read_to_string(&log).unwrap();
        assert_eq!(calls.lines().collect::<Vec<_>>(), ["--type text/plain;charset=utf-8 --sensitive"]);
        // A clip that is no secret goes as before.
        assert!(wl_copy_with(program, &dir, "wayland-x", text, b"hello", false).await.is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn image_entry(id: i64, img_path: &Path) -> HistoryEntry {
        HistoryEntry {
            id,
            ts: 1_000 + id,
            de: "desktop".into(),
            para: vec![],
            kind: "image".into(),
            mime: "image/png".into(),
            size: 4,
            previa: String::new(),
            segredo: false,
            disponivel: true,
            miniatura_arquivo: Some(img_path.to_string_lossy().to_string()),
            raw_text: None,
        }
    }

    #[tokio::test]
    async fn push_history_deletes_only_evicted_image_after_json_and_leaves_older_files() {
        let dir = std::env::temp_dir()
            .join(format!("lume-desktop-clip-evict-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Pre-existing untracked file on disk must never be swept.
        let untracked = dir.join("clipsync-img-000001.png");
        std::fs::write(&untracked, b"keep").unwrap();

        let mgr = ClipboardManager::new(dir.clone(), "desktop".into());
        let total = MAX_HISTORY_ITEMS + 10;
        let mut paths = Vec::with_capacity(total);
        for i in 0..total {
            let p = dir.join(format!("clipsync-img-{}.png", 1000 + i));
            std::fs::write(&p, b"png!").unwrap();
            mgr.push_history(image_entry(i as i64 + 1, &p)).await;
            paths.push(p);
        }

        // JSON lists only the MAX_HISTORY_ITEMS newest entries, and every one exists on disk.
        let raw = std::fs::read_to_string(dir.join("clipsync-historico.json")).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let itens = parsed["itens"].as_array().unwrap();
        assert_eq!(itens.len(), MAX_HISTORY_ITEMS);
        for item in itens {
            let file = item["miniaturaArquivo"].as_str().unwrap();
            assert!(Path::new(file).exists(), "retained thumbnail missing: {file}");
        }

        // The 10 evicted files were removed.
        for evicted in &paths[..10] {
            assert!(!evicted.exists(), "evicted thumbnail leaked: {}", evicted.display());
        }
        // The 50 retained files remain.
        for kept in &paths[10..] {
            assert!(kept.exists(), "retained thumbnail disappeared: {}", kept.display());
        }
        // The pre-existing untracked file was NOT touched.
        assert!(untracked.exists(), "pre-existing untracked image must not be swept");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn push_history_keeps_evicted_image_if_json_write_fails() {
        let dir = std::env::temp_dir()
            .join(format!("lume-desktop-clip-order-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mgr = ClipboardManager::new(dir.clone(), "desktop".into());
        let first = dir.join("clipsync-img-1.png");
        std::fs::write(&first, b"first").unwrap();
        mgr.push_history(image_entry(1, &first)).await;

        for i in 2..=MAX_HISTORY_ITEMS {
            let p = dir.join(format!("clipsync-img-{i}.png"));
            std::fs::write(&p, b"png!").unwrap();
            mgr.push_history(image_entry(i as i64, &p)).await;
        }
        assert!(first.exists());

        // Block atomic_write_json by replacing the target JSON path with a directory.
        let json_path = dir.join("clipsync-historico.json");
        let _ = std::fs::remove_file(&json_path);
        std::fs::create_dir_all(&json_path).unwrap();

        let extra = dir.join("clipsync-img-extra.png");
        std::fs::write(&extra, b"extra").unwrap();
        mgr.push_history(image_entry((MAX_HISTORY_ITEMS + 1) as i64, &extra)).await;

        assert!(
            first.exists(),
            "evicted image must not be deleted before clipsync-historico.json is written"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
