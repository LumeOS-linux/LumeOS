use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use lume_protocol::{
    ClipKind, MAX_CLIP_CHARS, MAX_IMAGE_BYTES, MAX_IMAGE_PIXELS, Message, PeerInfo, content_hash,
};
use serde::Serialize;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::RwLock;
use tracing::{debug, info, warn};

use crate::DaemonState;
use crate::image_head;

const MAX_HISTORY_ITEMS: usize = 50;
const LOCAL_DUP_WINDOW: Duration = Duration::from_millis(1500);
const REMOTE_DUP_WINDOW: Duration = Duration::from_secs(2);
const WATCHER_BOOT_SUPPRESS: Duration = Duration::from_millis(1200);
/// What a password manager offers along with the text it copies.
const SECRET_HINT: &str = "x-kde-passwordManagerHint";
/// A copy is looked at again this long after it was read, and goes out only if it is still the
/// same offer: one replaced by another, marked this time, is the other's to deal with.
const SETTLE: Duration = Duration::from_millis(150);
const MASKED: &str = "••••••••";
/// How long an image from another device may take to become a PNG.
const CONVERT_TIMEOUT: Duration = Duration::from_secs(60);
/// The biggest PNG taken from it: the runtime directory, where one is kept, is memory.
const MAX_PNG_BYTES: usize = 64 * 1024 * 1024;
/// Changes that come together are looked at once: the watcher tells of each, and only the
/// clipboard as it is now can still be read.
const TOGETHER: Duration = Duration::from_millis(5);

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

    /// Removes what an earlier lumed left in the runtime directory: its history, its last event
    /// and its images. An older version kept the size of a password there, and a secret image
    /// whole. Only the names lumed gives, and of a link only the link.
    pub(crate) async fn forget_last_run(&self) {
        let Ok(mut dir) = tokio::fs::read_dir(&self.runtime_dir).await else { return };
        while let Ok(Some(entry)) = dir.next_entry().await {
            if entry.file_name().to_str().is_some_and(is_ours) {
                // Never follows a link, and fails on a directory.
                let _ = tokio::fs::remove_file(entry.path()).await;
            }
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
        self.record_event(now_ms, "in", kind_str, size, "", from, &[], "incoming", "", "")
            .await;
    }

    /// Puts a clip from another device on the clipboard. `Err` says why it was left out, in a
    /// word that goes to the log, to the sender and to the shell's toast.
    #[allow(clippy::too_many_arguments)]
    pub async fn apply_remote_clip(
        &self,
        from: &str,
        kind: ClipKind,
        text: Option<String>,
        data_b64: Option<String>,
        hash: String,
        secret: bool,
    ) -> Result<(), &'static str> {
        let kind_str = match kind {
            ClipKind::Text => "text",
            ClipKind::Image => "image",
        };
        let applied = self.apply_checked(from, kind, text, data_b64, hash, secret).await;
        if let Err(reason) = applied {
            let now_ms = chrono::Utc::now().timestamp_millis();
            self.record_event(now_ms, "in", kind_str, 0, "", from, &[], "refused", "", reason)
                .await;
        }
        applied
    }

    #[allow(clippy::too_many_arguments)]
    async fn apply_checked(
        &self,
        from: &str,
        kind: ClipKind,
        text: Option<String>,
        data_b64: Option<String>,
        hash: String,
        secret: bool,
    ) -> Result<(), &'static str> {
        {
            let cur = self.last_remote.read().await;
            if let Some((prev, at)) = cur.as_ref()
                && *prev == hash
                && at.elapsed() < REMOTE_DUP_WINDOW
            {
                return Ok(());
            }
        }
        let Some(wd) = resolve_wayland_display(&self.runtime_dir) else {
            warn!(%from, "no active Wayland display found; cannot apply remote clip");
            return Err("no-display");
        };

        let now_ms = chrono::Utc::now().timestamp_millis();
        match kind {
            ClipKind::Text => {
                let t = text.filter(|t| !t.is_empty()).ok_or("invalid")?;
                if t.chars().count() > MAX_CLIP_CHARS {
                    return Err("too-big");
                }
                let applied_hash = content_hash(t.as_bytes());
                *self.echo_hash.write().await = Some(applied_hash);
                if let Err(e) =
                    wl_copy_bytes(&self.runtime_dir, &wd, "text/plain;charset=utf-8", t.as_bytes(), secret)
                        .await
                {
                    *self.echo_hash.write().await = None;
                    warn!(error = %e, wayland_display = %wd, "wl-copy text failed");
                    return Err("not-copied");
                }
                *self.last_remote.write().await = Some((hash, Instant::now()));
                let (preview, size) = shown(&t, secret);
                self.record_event(
                    now_ms,
                    "in",
                    "text",
                    size,
                    &preview,
                    from,
                    &[],
                    "received",
                    "",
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
                    size,
                    previa: preview,
                    segredo: secret,
                    disponivel: !secret,
                    miniatura_arquivo: None,
                    raw_text: if secret { None } else { Some(t) },
                })
                .await;
            }
            ClipKind::Image => {
                let b64 = data_b64.filter(|b| !b.is_empty()).ok_or("invalid")?;
                // The length first: what is too big is not even decoded from base64.
                if b64.len() > MAX_IMAGE_BYTES.div_ceil(3) * 4 {
                    return Err("too-big");
                }
                let bytes = B64.decode(b64.as_bytes()).map_err(|_| "invalid")?;
                if bytes.len() > MAX_IMAGE_BYTES {
                    return Err("too-big");
                }
                let (found, width, height) = image_head::head(&bytes).ok_or("unsupported")?;
                if width == 0 || height == 0 {
                    return Err("invalid");
                }
                if u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
                    return Err("too-big");
                }
                // Convert non-PNG/GIF images to PNG via python Pillow if available (Chrome/Electron require image/png).
                // What it refuses stays out. Without it, the image goes as what we found it to
                // be, whatever the sender calls it: its size was checked above.
                let (copy_mime, copy_bytes) = if found == "image/png" || found == "image/gif" {
                    (found, bytes)
                } else {
                    match convert_to_png(found, &bytes).await? {
                        Some(png) => ("image/png", png),
                        // Few programs read these two, and here nothing could.
                        None if matches!(found, "image/heic" | "image/avif") => return Err("unsupported"),
                        None => (found, bytes),
                    }
                };
                // Store hash of the bytes actually placed on Wayland so wl-paste --watch doesn't echo back.
                let applied_hash = content_hash(&copy_bytes);
                *self.echo_hash.write().await = Some(applied_hash);
                if let Err(e) =
                    wl_copy_bytes(&self.runtime_dir, &wd, copy_mime, &copy_bytes, secret).await
                {
                    *self.echo_hash.write().await = None;
                    warn!(error = %e, wayland_display = %wd, "wl-copy image failed");
                    return Err("not-copied");
                }
                *self.last_remote.write().await = Some((hash, Instant::now()));
                let img_path = self.keep_image(now_ms, &copy_bytes, secret).await;
                let size = if secret { 0 } else { copy_bytes.len() };
                let preview = if secret { MASKED } else { "" };
                self.record_event(
                    now_ms,
                    "in",
                    "image",
                    size,
                    preview,
                    from,
                    &[],
                    "received",
                    img_path.as_deref().unwrap_or(""),
                    "",
                )
                .await;
                self.push_history(HistoryEntry {
                    id: self.next_id.fetch_add(1, Ordering::Relaxed),
                    ts: now_ms,
                    de: from.to_string(),
                    para: vec![self.self_device_id.clone()],
                    kind: "image".into(),
                    mime: copy_mime.into(),
                    size,
                    previa: preview.into(),
                    segredo: secret,
                    disponivel: !secret,
                    miniatura_arquivo: img_path,
                    raw_text: None,
                })
                .await;
            }
        }
        Ok(())
    }

    /// Keeps an image for the shell's thumbnails and gives its path. A secret one is not kept.
    async fn keep_image(&self, now_ms: i64, bytes: &[u8], secret: bool) -> Option<String> {
        if secret {
            return None;
        }
        let path = self.runtime_dir.join(format!("clipsync-img-{now_ms}.png"));
        let _ = tokio::fs::write(&path, bytes).await;
        Some(path.to_string_lossy().to_string())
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
        // Whatever else it offers: a password, the QR code of one, rich text, a file's path.
        let secret = types.iter().any(|t| t.eq_ignore_ascii_case(SECRET_HINT));

        let online = state.online_devices().await;
        let peer_ids: Vec<String> = online.iter().map(|p| p.device_id.clone()).collect();
        let now_ms = chrono::Utc::now().timestamp_millis();
        // A secret stays here; that is worth a word only when it could have gone somewhere.
        let reason = if secret && !peer_ids.is_empty() { "sensitive" } else { "" };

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
            if !self.still_offers(wayland_display, &types, &mime, &bytes).await {
                return;
            }
            let hash = content_hash(&bytes);
            if self.should_skip_local(&hash, is_boot).await {
                return;
            }

            let img_path = self.keep_image(now_ms, &bytes, secret).await;
            let sent = if !secret && !peer_ids.is_empty() {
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
                        secret,
                    })
                    .await
                    .is_ok()
            } else {
                false
            };

            let size = if secret { 0 } else { bytes.len() };
            let preview = if secret { MASKED } else { "" };
            info!(kind = "image", %mime, bytes = size, secret, sent, peers = ?peer_ids, "processed local clip");
            self.record_event(
                now_ms,
                "out",
                "image",
                size,
                preview,
                "",
                if sent { &peer_ids } else { &[] },
                if sent { "sent" } else { "local" },
                img_path.as_deref().unwrap_or(""),
                reason,
            )
            .await;
            self.push_history(HistoryEntry {
                id: self.next_id.fetch_add(1, Ordering::Relaxed),
                ts: now_ms,
                de: self.self_device_id.clone(),
                para: if sent { peer_ids } else { vec![] },
                kind: "image".into(),
                mime,
                size,
                previa: preview.into(),
                segredo: secret,
                disponivel: !secret,
                miniatura_arquivo: img_path,
                raw_text: None,
            })
            .await;
            return;
        }

        if has_text {
            let utf8 = "text/plain;charset=utf-8";
            let (mime, bytes) = match wl_paste_bytes(&self.runtime_dir, wayland_display, utf8).await {
                Ok(b) => (utf8, b),
                Err(_) => match wl_paste_bytes(&self.runtime_dir, wayland_display, "text/plain").await {
                    Ok(b) => ("text/plain", b),
                    Err(_) => return,
                },
            };
            let text = String::from_utf8_lossy(&bytes).to_string();
            if text.is_empty() || text.chars().count() > MAX_CLIP_CHARS {
                return;
            }
            if !self.still_offers(wayland_display, &types, mime, &bytes).await {
                return;
            }
            let hash = content_hash(text.as_bytes());
            if self.should_skip_local(&hash, is_boot).await {
                return;
            }

            let sent = if !secret && !peer_ids.is_empty() {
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

            let (preview, size) = shown(&text, secret);
            info!(kind = "text", chars = size, secret, sent, peers = ?peer_ids, "processed local clip");
            self.record_event(
                now_ms,
                "out",
                "text",
                size,
                &preview,
                "",
                if sent { &peer_ids } else { &[] },
                if sent { "sent" } else { "local" },
                "",
                reason,
            )
            .await;
            self.push_history(HistoryEntry {
                id: self.next_id.fetch_add(1, Ordering::Relaxed),
                ts: now_ms,
                de: self.self_device_id.clone(),
                para: if sent { peer_ids } else { vec![] },
                kind: "text".into(),
                mime: String::new(),
                size,
                previa: preview,
                segredo: secret,
                disponivel: !secret,
                miniatura_arquivo: None,
                raw_text: if secret { None } else { Some(text) },
            })
            .await;
        }
    }

    /// Whether the clipboard still holds what was read from it ([`SETTLE`]): the same types, and
    /// the same `bytes` behind `mime`. When not, the watcher tells of the new offer by itself.
    async fn still_offers(&self, wayland_display: &str, types: &[String], mime: &str, bytes: &[u8]) -> bool {
        tokio::time::sleep(SETTLE).await;
        let again = wl_paste_bytes(&self.runtime_dir, wayland_display, mime).await;
        // The types last: a mark that came while the bytes were read is seen.
        again.is_ok_and(|b| b == bytes)
            && list_wayland_mime_types(&self.runtime_dir, wayland_display).await.is_ok_and(|now| now == types)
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
        reason: &str,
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
            "reason": reason,
            "dir": dir,
            "kind": kind,
            "size": size,
            "state": state,
            "image": image,
        });
        atomic_write_json(&self.runtime_dir.join("clipsync-event.json"), &payload).await;
    }
}

/// Whether lumed gives this name to a file of the clipboard's in the runtime directory.
fn is_ours(name: &str) -> bool {
    let image = name.strip_prefix("clipsync-img-").and_then(|n| n.strip_suffix(".png"));
    let list = name.strip_suffix(".tmp").unwrap_or(name);
    image.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        || matches!(list, "clipsync-historico.json" | "clipsync-event.json")
}

/// What the shell may show of a text, and its size: neither, for a secret.
fn shown(text: &str, secret: bool) -> (String, usize) {
    if secret { (MASKED.into(), 0) } else { (text.chars().take(120).collect(), text.chars().count()) }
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
                    while let Ok(Ok(Some(_))) = tokio::time::timeout(TOGETHER, reader.next_line()).await {}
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

/// `bytes`, an image whose head says `mime`, as a PNG. Pillow opens it as that format and no
/// other (it knows some that run programs), measures it again before it decodes, and has a limit
/// of memory, of time and of what it gives back. `Err`: it is not to be used. `Ok(None)`: there
/// is no python3 or no Pillow here, so nobody looked.
async fn convert_to_png(mime: &str, bytes: &[u8]) -> Result<Option<Vec<u8>>, &'static str> {
    const SCRIPT: &str = "\
import sys,io,resource
try:
    from PIL import Image,ImageOps
except ImportError:
    sys.exit(4)
resource.setrlimit(resource.RLIMIT_AS,(2<<30,2<<30))
f,pixels,most=sys.argv[1],int(sys.argv[2]),int(sys.argv[3])
Image.init()
if f not in Image.OPEN: sys.exit(5)
try:
    im=Image.open(io.BytesIO(sys.stdin.buffer.read()),formats=[f])
    if im.size[0]*im.size[1]>pixels: sys.exit(3)
    o=io.BytesIO()
    ImageOps.exif_transpose(im).save(o,'PNG')
except (MemoryError,Image.DecompressionBombError):
    sys.exit(3)
if o.tell()>most: sys.exit(3)
sys.stdout.buffer.write(o.getbuffer())
";
    let format = mime.trim_start_matches("image/").to_ascii_uppercase();
    let spawned = Command::new("python3")
        .args(["-c", SCRIPT, &format, &MAX_IMAGE_PIXELS.to_string(), &MAX_PNG_BYTES.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("invalid"),
    };
    let converted = async {
        if let Some(mut stdin) = child.stdin.take() {
            // It may end before it reads all: its exit code says why.
            let _ = stdin.write_all(bytes).await;
        }
        let mut png = Vec::new();
        if let Some(stdout) = child.stdout.take() {
            stdout.take(MAX_PNG_BYTES as u64 + 1).read_to_end(&mut png).await.map_err(|_| "invalid")?;
        }
        if png.len() > MAX_PNG_BYTES {
            return Err("too-big");
        }
        match child.wait().await.map_err(|_| "invalid")?.code() {
            Some(0) if image_head::head(&png).is_some_and(|(m, ..)| m == "image/png") => Ok(Some(png)),
            Some(3) => Err("too-big"),
            Some(4) => Ok(None),
            Some(5) => Err("unsupported"),
            _ => Err("invalid"),
        }
    };
    tokio::time::timeout(CONVERT_TIMEOUT, converted).await.unwrap_or(Err("too-big"))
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
