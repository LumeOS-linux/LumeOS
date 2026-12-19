// SPDX-License-Identifier: GPL-3.0-only
//! XDG Desktop Portal FileChooser backend (`lume-files --portal`).
//!
//! Claims `org.freedesktop.impl.portal.desktop.lume-files` on the session bus
//! and serves `org.freedesktop.impl.portal.FileChooser` at
//! `/org/freedesktop/portal/desktop`. Each request spawns a dedicated
//! `lume-files --chooser` window so the portal daemon stays headless (~few MB
//! RAM, no GPU context) and supports concurrent or cancelled requests cleanly.

use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::process::Command;
use tokio::sync::oneshot;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::chooser::{ChooserKind, ChooserRequest, ChooserResponse, FileFilter, FilterRule, PortalChoice};

pub const PORTAL_BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.lume-files";
pub const PORTAL_OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";

static NEXT_REQ_ID: AtomicU64 = AtomicU64::new(1);

/// Runs the headless XDG FileChooser portal backend until the session bus closes.
pub fn run() -> Result<(), String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("failed to create tokio runtime: {e}"))?;

    rt.block_on(async move {
        let conn = zbus::Connection::session()
            .await
            .map_err(|e| format!("failed to connect to session D-Bus: {e}"))?;

        let portal = FileChooserPortal { conn: conn.clone() };
        conn.object_server()
            .at(PORTAL_OBJECT_PATH, portal)
            .await
            .map_err(|e| format!("failed to export FileChooser portal: {e}"))?;

        conn.request_name(PORTAL_BUS_NAME)
            .await
            .map_err(|e| format!("failed to acquire {PORTAL_BUS_NAME}: {e}"))?;

        log::info!("serving org.freedesktop.impl.portal.FileChooser on {PORTAL_BUS_NAME}");
        std::future::pending::<()>().await;
        Ok(())
    })
}

struct RequestHandle {
    cancel: Mutex<Option<oneshot::Sender<()>>>,
}

impl RequestHandle {
    fn new(tx: oneshot::Sender<()>) -> Self {
        Self { cancel: Mutex::new(Some(tx)) }
    }
}

#[zbus::interface(name = "org.freedesktop.impl.portal.Request")]
impl RequestHandle {
    fn close(&self) {
        if let Ok(mut guard) = self.cancel.lock()
            && let Some(tx) = guard.take()
        {
            let _ = tx.send(());
        }
    }
}

struct FileChooserPortal {
    conn: zbus::Connection,
}

#[zbus::interface(name = "org.freedesktop.impl.portal.FileChooser")]
impl FileChooserPortal {
    async fn open_file(
        &self,
        handle: OwnedObjectPath,
        _app_id: String,
        _parent_window: String,
        title: String,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<(u32, HashMap<String, OwnedValue>)> {
        let req = parse_request(ChooserKind::OpenFile, title, &options);
        Ok(self.run_chooser(handle, req).await)
    }

    async fn save_file(
        &self,
        handle: OwnedObjectPath,
        _app_id: String,
        _parent_window: String,
        title: String,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<(u32, HashMap<String, OwnedValue>)> {
        let req = parse_request(ChooserKind::SaveFile, title, &options);
        Ok(self.run_chooser(handle, req).await)
    }

    async fn save_files(
        &self,
        handle: OwnedObjectPath,
        _app_id: String,
        _parent_window: String,
        title: String,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<(u32, HashMap<String, OwnedValue>)> {
        let req = parse_request(ChooserKind::SaveFiles, title, &options);
        Ok(self.run_chooser(handle, req).await)
    }
}

impl FileChooserPortal {
    async fn run_chooser(
        &self,
        handle: OwnedObjectPath,
        req: ChooserRequest,
    ) -> (u32, HashMap<String, OwnedValue>) {
        let (cancel_tx, cancel_rx) = oneshot::channel();
        if let Err(err) = self.conn.object_server().at(&handle, RequestHandle::new(cancel_tx)).await {
            log::warn!("failed to register Request handle {handle}: {err}");
        }

        let outcome = spawn_and_wait(&req, cancel_rx).await;

        let _ = self.conn.object_server().remove::<RequestHandle, _>(&handle).await;
        outcome
    }
}

struct TempPair {
    in_path: PathBuf,
    out_path: PathBuf,
}

impl TempPair {
    fn create(req: &ChooserRequest) -> Result<Self, String> {
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(std::env::temp_dir);
        let pid = std::process::id();
        let seq = NEXT_REQ_ID.fetch_add(1, Ordering::Relaxed);
        let in_path = base.join(format!("lume-files-chooser-{pid}-{seq}.in.json"));
        let out_path = base.join(format!("lume-files-chooser-{pid}-{seq}.out.json"));

        let payload = serde_json::to_vec(req).map_err(|e| format!("serialize request: {e}"))?;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&in_path)
            .map_err(|e| format!("create {}: {e}", in_path.display()))?;
        std::io::Write::write_all(&mut f, &payload)
            .map_err(|e| format!("write {}: {e}", in_path.display()))?;

        Ok(Self { in_path, out_path })
    }
}

impl Drop for TempPair {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.in_path);
        let _ = std::fs::remove_file(&self.out_path);
    }
}

async fn spawn_and_wait(
    req: &ChooserRequest,
    cancel_rx: oneshot::Receiver<()>,
) -> (u32, HashMap<String, OwnedValue>) {
    let pair = match TempPair::create(req) {
        Ok(p) => p,
        Err(err) => {
            log::warn!("portal temp file setup failed: {err}");
            return (2, HashMap::new());
        }
    };

    let exe = match std::env::current_exe() {
        Ok(p) => {
            // After an atomic binary replacement (`mv -f`), Linux appends
            // " (deleted)" to `/proc/self/exe`. Strip it if the replaced binary
            // exists at the original path so the portal keeps working without a restart.
            if !p.exists() {
                if let Some(clean) = p.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
                    let candidate = PathBuf::from(clean);
                    if candidate.exists() { candidate } else { p }
                } else {
                    p
                }
            } else {
                p
            }
        }
        Err(err) => {
            log::warn!("failed to resolve lume-files executable: {err}");
            return (2, HashMap::new());
        }
    };

    let mut cmd = Command::new(&exe);
    cmd.arg("--chooser")
        .arg("--chooser-in")
        .arg(&pair.in_path)
        .arg("--chooser-out")
        .arg(&pair.out_path)
        .stdin(std::process::Stdio::null());
    let mut child = match crate::gsettings::spawn_tied(cmd) {
        Ok(c) => c,
        Err(err) => {
            log::warn!("failed to spawn lume-files --chooser: {err}");
            return (2, HashMap::new());
        }
    };

    tokio::select! {
        status = child.wait() => {
            if let Err(err) = status {
                log::warn!("error waiting for lume-files --chooser: {err}");
                return (2, HashMap::new());
            }
            read_response_file(&pair.out_path)
        }
        _ = cancel_rx => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            (2, HashMap::new())
        }
    }
}

fn read_response_file(path: &Path) -> (u32, HashMap<String, OwnedValue>) {
    let bytes = match std::fs::read(path) {
        Ok(b) if !b.is_empty() => b,
        _ => return (1, HashMap::new()),
    };
    let resp: ChooserResponse = match serde_json::from_slice(&bytes) {
        Ok(r) => r,
        Err(err) => {
            log::warn!("invalid chooser response JSON: {err}");
            return (2, HashMap::new());
        }
    };
    if resp.response != 0 {
        return (resp.response, HashMap::new());
    }
    (0, build_results(resp))
}

fn build_results(resp: ChooserResponse) -> HashMap<String, OwnedValue> {
    let mut map: HashMap<String, OwnedValue> = HashMap::new();
    if let Ok(v) = OwnedValue::try_from(Value::from(resp.uris)) {
        map.insert("uris".into(), v);
    }
    if let Some(filter) = resp.current_filter {
        let rules: Vec<(u32, String)> = filter
            .rules
            .into_iter()
            .map(|r| match r {
                FilterRule::Glob(g) => (0u32, g),
                FilterRule::Mime(m) => (1u32, m),
            })
            .collect();
        if let Ok(v) = OwnedValue::try_from(Value::from((filter.name, rules))) {
            map.insert("current_filter".into(), v);
        }
    }
    if !resp.choices.is_empty()
        && let Ok(v) = OwnedValue::try_from(Value::from(resp.choices))
    {
        map.insert("choices".into(), v);
    }
    if let Some(writable) = resp.writable {
        map.insert("writable".into(), OwnedValue::from(writable));
    }
    map
}

fn parse_request(
    kind: ChooserKind,
    title: String,
    options: &HashMap<String, OwnedValue>,
) -> ChooserRequest {
    let accept_label = opt_string(options, "accept_label");
    let multiple = opt_bool(options, "multiple").unwrap_or(false);
    let directory = opt_bool(options, "directory").unwrap_or(false);
    let current_folder = opt_path_bytes(options, "current_folder");
    let current_name = opt_string(options, "current_name");
    let current_file = opt_path_bytes(options, "current_file");
    let files = opt_files(options, "files");

    let mut filters = opt_filters(options, "filters");
    let mut current_filter = None;
    if let Some(cf) = opt_single_filter(options, "current_filter") {
        if let Some(pos) = filters.iter().position(|f| f == &cf) {
            current_filter = Some(pos);
        } else {
            filters.insert(0, cf);
            current_filter = Some(0);
        }
    } else if !filters.is_empty() {
        current_filter = Some(0);
    }

    let choices = opt_choices(options, "choices");

    ChooserRequest {
        kind,
        title,
        accept_label,
        multiple,
        directory,
        current_folder,
        current_name,
        current_file,
        files,
        filters,
        current_filter,
        choices,
    }
}

fn opt_string(options: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    let val = options.get(key)?.try_clone().ok()?;
    String::try_from(val).ok()
}

fn opt_bool(options: &HashMap<String, OwnedValue>, key: &str) -> Option<bool> {
    options.get(key).and_then(|v| bool::try_from(v).ok())
}

fn opt_path_bytes(options: &HashMap<String, OwnedValue>, key: &str) -> Option<PathBuf> {
    let val = options.get(key)?.try_clone().ok()?;
    let bytes = Vec::<u8>::try_from(val).ok()?;
    bytes_to_path(bytes)
}

fn bytes_to_path(mut bytes: Vec<u8>) -> Option<PathBuf> {
    while bytes.last() == Some(&0) {
        bytes.pop();
    }
    if bytes.is_empty() {
        return None;
    }
    Some(PathBuf::from(OsString::from_vec(bytes)))
}

fn opt_files(options: &HashMap<String, OwnedValue>, key: &str) -> Vec<String> {
    let Some(val) = options.get(key).and_then(|v| v.try_clone().ok()) else {
        return Vec::new();
    };
    let Ok(list) = Vec::<Vec<u8>>::try_from(val) else {
        return Vec::new();
    };
    list.into_iter()
        .filter_map(|mut b| {
            while b.last() == Some(&0) {
                b.pop();
            }
            if b.is_empty() {
                None
            } else {
                Some(String::from_utf8_lossy(&b).into_owned())
            }
        })
        .collect()
}

type RawFilter = (String, Vec<(u32, String)>);

fn convert_filter((name, rules): RawFilter) -> FileFilter {
    let rules = rules
        .into_iter()
        .filter_map(|(kind, pat)| match kind {
            0 => Some(FilterRule::Glob(pat)),
            1 => Some(FilterRule::Mime(pat)),
            _ => None,
        })
        .collect();
    FileFilter { name, rules }
}

fn opt_filters(options: &HashMap<String, OwnedValue>, key: &str) -> Vec<FileFilter> {
    let Some(val) = options.get(key).and_then(|v| v.try_clone().ok()) else {
        return Vec::new();
    };
    let Ok(raw) = Vec::<RawFilter>::try_from(val) else {
        return Vec::new();
    };
    raw.into_iter().map(convert_filter).collect()
}

fn opt_single_filter(options: &HashMap<String, OwnedValue>, key: &str) -> Option<FileFilter> {
    let val = options.get(key)?.try_clone().ok()?;
    let raw = RawFilter::try_from(val).ok()?;
    Some(convert_filter(raw))
}

type RawChoice = (String, String, Vec<(String, String)>, String);

fn opt_choices(options: &HashMap<String, OwnedValue>, key: &str) -> Vec<PortalChoice> {
    let Some(val) = options.get(key).and_then(|v| v.try_clone().ok()) else {
        return Vec::new();
    };
    let Ok(raw) = Vec::<RawChoice>::try_from(val) else {
        return Vec::new();
    };
    raw.into_iter()
        .map(|(id, label, options, selected)| PortalChoice { id, label, options, selected })
        .collect()
}
