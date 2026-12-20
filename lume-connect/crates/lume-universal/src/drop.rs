//! Files dragged on the desktop and carried to the device by the pointer.
//!
//! Two ways to deliver them, chosen per drag:
//!
//! - **With Lume Connect on the device** (its `DragActivity`): the daemon starts
//!   it with `am start` and a one-time token. It connects back over `adb
//!   reverse` to [`Bridge`], gets the list, says it is ready, and the mouse
//!   button goes down on it: it starts an Android drag of the files (content
//!   URIs of its own provider) and the user drops them on any app that takes
//!   drops. It fetches the bytes over the same bridge meanwhile. A drop that no
//!   app takes saves them in Download.
//! - **Without** (not installed, an older version, a folder in the drag, or the
//!   button came up before the app was ready): the drop saves them in
//!   `/sdcard/Download` with `adb push`, and a notification says so.
//!
//! The bridge listens on 127.0.0.1 only, and answers only for a token it
//! handed out to `am start` (which only the shell user can reach: the
//! activity requires `android.permission.DUMP`). A token reads only its own
//! files, and nothing else on the computer. The token never leaves the app
//! (its drop URIs carry an id of its own), and it lives only as long as the
//! app's control connection: the drag ending, a cancel, a failure or the app
//! going away revoke it, and a read in progress stops.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};
use tracing::{info, warn};

use crate::adb::adb;

/// Lume Connect's drag activity, then the same in "Lume Connect (dev)" (the module
/// alone, for testing beside an app signed with another key).
pub const APK_ACTIVITIES: [&str; 2] = [
    "com.lume.connect/com.lume.connect.universal.DragActivity",
    "com.lume.connect.dev/com.lume.connect.universal.DragActivity",
];
/// Where files go when no app takes them.
pub const DOWNLOADS: &str = "/sdcard/Download";
/// A token the app has not claimed (no `hello`) is dropped after this.
const UNCLAIMED_TTL: Duration = Duration::from_secs(20);
/// A claimed token lives as long as the app's control connection (the app
/// closes it once its copies are complete), and never longer than this.
const SESSION_MAX: Duration = Duration::from_secs(10 * 60);
/// The first line of a connection must come this soon.
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_LINE: usize = 4096;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileMeta {
    #[serde(skip)]
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub mime: String,
    #[serde(skip)]
    pub dir: bool,
}

/// What the carried paths are; missing ones and anything but regular files
/// and folders are left out.
pub fn describe(paths: &[String]) -> Vec<FileMeta> {
    paths
        .iter()
        .filter_map(|p| {
            let path = PathBuf::from(p);
            let meta = std::fs::metadata(&path).ok()?;
            if !meta.is_file() && !meta.is_dir() {
                return None;
            }
            let name = safe_name(path.file_name()?.to_str()?);
            Some(FileMeta {
                mime: if meta.is_dir() {
                    "inode/directory".into()
                } else {
                    mime_of(&name).into()
                },
                size: if meta.is_file() { meta.len() } else { 0 },
                dir: meta.is_dir(),
                path,
                name,
            })
        })
        .collect()
}

/// A name the device can store as is: no path separators, no control
/// characters, not hidden, not empty, at most 200 bytes (FAT/sdcardfs
/// limits leave room for " (99)").
pub fn safe_name(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    while s.starts_with('.') {
        s.remove(0);
    }
    if s.trim().is_empty() {
        s = "arquivo".into();
    }
    while s.len() > 200 {
        s.pop();
    }
    s
}

/// `name`, or `name (1).ext`, `name (2).ext`… whichever is not taken.
pub fn unique_name(taken: &HashSet<String>, name: &str) -> String {
    if !taken.contains(name) {
        return name.to_string();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (1..)
        .map(|n| format!("{stem} ({n}){ext}"))
        .find(|c| !taken.contains(c))
        .expect("unbounded")
}

pub fn mime_of(name: &str) -> &'static str {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "svg" => "image/svg+xml",
        "mp4" | "m4v" => "video/mp4",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "flac" => "audio/flac",
        "wav" => "audio/x-wav",
        "pdf" => "application/pdf",
        "txt" | "log" | "md" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "json" => "application/json",
        "zip" => "application/zip",
        "apk" => "application/vnd.android.package-archive",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "odt" => "application/vnd.oasis.opendocument.text",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        _ => "application/octet-stream",
    }
}

/// Single-quotes `s` for the device shell (`adb shell` joins its arguments
/// into one command line).
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Saves `files` in Download with `adb push` (folders included), never over
/// an existing name, and posts a notification. Returns the names used.
pub async fn save_to_downloads(serial: &str, files: &[FileMeta]) -> Result<Vec<String>, String> {
    let ls = Command::new(adb())
        .args(["-s", serial, "shell", "ls", "-1a", DOWNLOADS])
        .output()
        .await
        .map_err(|e| e.to_string())?;
    let mut taken: HashSet<String> = String::from_utf8_lossy(&ls.stdout)
        .lines()
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect();
    let mut saved = Vec::new();
    for f in files {
        let name = unique_name(&taken, &f.name);
        let dest = format!("{DOWNLOADS}/{name}");
        let out = Command::new(adb())
            .args(["-s", serial, "push"])
            .arg(&f.path)
            .arg(&dest)
            .output()
            .await
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        // Indexed now, not at the next scan: galleries and pickers see it.
        let _ = Command::new(adb())
            .args(["-s", serial, "shell", "am", "broadcast", "-a"])
            .arg("android.intent.action.MEDIA_SCANNER_SCAN_FILE")
            .arg("-d")
            .arg(sh_quote(&format!("file://{dest}")))
            .output()
            .await;
        taken.insert(name.clone());
        saved.push(name);
    }
    let text = match saved.as_slice() {
        [one] => format!("{one} salvo em Downloads"),
        many => format!("{} arquivos salvos em Downloads", many.len()),
    };
    notify(serial, &text).await;
    Ok(saved)
}

/// A notification from the shell user (no app needed on the device).
pub async fn notify(serial: &str, text: &str) {
    let cmd = format!(
        "cmd notification post -t {} lume-universal {}",
        sh_quote("Lume"),
        sh_quote(text)
    );
    let _ = Command::new(adb())
        .args(["-s", serial, "shell", &cmd])
        .output()
        .await;
}

/// 128 random bits, hex.
pub fn new_token() -> std::io::Result<String> {
    use std::io::Read;
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// What the device app says on its control connection.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum FromApk {
    Hello { token: String },
    Get { token: String, index: usize },
    /// Shown and waiting for the button.
    Ready,
    /// The Android drag started.
    Dragging,
    /// It could not start one; the drop falls back to Download.
    Failed { why: String },
    /// The drag ended; `accepted`: an app took the drop.
    Ended { accepted: bool },
    /// The drag was ended on request ([`Cmd::Cancel`]).
    Cancelled,
    /// Saved in Download by the app (no app took the drop).
    Saved { names: Vec<String> },
}

#[derive(Debug)]
pub enum Cmd {
    /// End the drag now; the sender is answered when it has.
    Cancel(oneshot::Sender<()>),
    /// Nothing more will come for this token: close.
    Close,
}

/// Events for the main loop.
#[derive(Debug)]
pub enum ApkEvent {
    Ready,
    Dragging,
    Failed(String),
    Ended { accepted: bool },
    Gone,
}

struct Session {
    serial: String,
    files: Arc<Vec<FileMeta>>,
    /// `None` once the app has claimed the token.
    cmds: Option<mpsc::UnboundedReceiver<Cmd>>,
    /// Opened, then claimed.
    at: Instant,
    /// Set when the token is revoked: reads in progress stop.
    gone: Arc<AtomicBool>,
}

impl Session {
    fn live(&self, ttl: &Ttl) -> bool {
        let limit = if self.cmds.is_some() { ttl.unclaimed } else { ttl.max };
        self.at.elapsed() < limit
    }
}

#[derive(Clone, Copy)]
struct Ttl {
    unclaimed: Duration,
    max: Duration,
}

/// The TCP side of the device app's connections (one listener for every
/// device; each device reaches it through its own `adb reverse`).
#[derive(Clone)]
pub struct Bridge {
    port: u16,
    ttl: Ttl,
    sessions: Arc<Mutex<HashMap<String, Session>>>,
    /// Device-side port of each serial's `adb reverse`.
    reverse: Arc<Mutex<HashMap<String, u16>>>,
}

impl Bridge {
    pub async fn start(
        events: mpsc::Sender<(String, String, ApkEvent)>,
    ) -> std::io::Result<Self> {
        Self::start_with(
            events,
            Ttl {
                unclaimed: UNCLAIMED_TTL,
                max: SESSION_MAX,
            },
        )
        .await
    }

    async fn start_with(
        events: mpsc::Sender<(String, String, ApkEvent)>,
        ttl: Ttl,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let bridge = Self {
            port,
            ttl,
            sessions: Arc::default(),
            reverse: Arc::default(),
        };
        let b = bridge.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    continue;
                };
                let (b, events) = (b.clone(), events.clone());
                tokio::spawn(async move {
                    if let Err(why) = b.serve(stream, events).await {
                        warn!(why, "drag bridge connection");
                    }
                });
            }
        });
        info!(port, "drag bridge listening on 127.0.0.1");
        Ok(bridge)
    }

    /// Registers `files` for `serial` under a new token; the commands sender
    /// reaches the app once it connects.
    pub fn open(
        &self,
        serial: &str,
        files: Vec<FileMeta>,
    ) -> std::io::Result<(String, mpsc::UnboundedSender<Cmd>)> {
        let token = new_token()?;
        let (tx, rx) = mpsc::unbounded_channel();
        let mut s = self.sessions.lock().unwrap();
        let ttl = self.ttl;
        s.retain(|_, v| {
            let live = v.live(&ttl);
            if !live {
                v.gone.store(true, Ordering::Relaxed);
            }
            live
        });
        s.insert(
            token.clone(),
            Session {
                serial: serial.to_string(),
                files: Arc::new(files),
                cmds: Some(rx),
                at: Instant::now(),
                gone: Arc::default(),
            },
        );
        Ok((token, tx))
    }

    /// Ends `token` now: no new read, and reads in progress stop.
    pub fn revoke(&self, token: &str) {
        if let Some(sess) = self.sessions.lock().unwrap().remove(token) {
            sess.gone.store(true, Ordering::Relaxed);
        }
    }

    pub fn forget_device(&self, serial: &str) {
        self.sessions.lock().unwrap().retain(|_, v| {
            let keep = v.serial != serial;
            if !keep {
                v.gone.store(true, Ordering::Relaxed);
            }
            keep
        });
        if let Some(port) = self.reverse.lock().unwrap().remove(serial) {
            let serial = serial.to_string();
            tokio::spawn(async move {
                let _ = Command::new(adb())
                    .args(["-s", &serial, "reverse", "--remove", &format!("tcp:{port}")])
                    .output()
                    .await;
            });
        }
    }

    /// `adb reverse` for `serial` (the same device port as before when it is
    /// still free), then `am start` of the drag activity. `Ok(false)`: the app
    /// is not there (or too old).
    pub async fn launch(&self, serial: &str, token: &str) -> Result<bool, String> {
        let known = self.reverse.lock().unwrap().get(serial).copied();
        let host = format!("tcp:{}", self.port);
        let mut device_port = None;
        for want in [known, None] {
            let spec = format!("tcp:{}", want.unwrap_or(0));
            let out = Command::new(adb())
                .args(["-s", serial, "reverse", &spec, &host])
                .output()
                .await
                .map_err(|e| e.to_string())?;
            if out.status.success() {
                // tcp:0 prints the port it chose.
                let printed = String::from_utf8_lossy(&out.stdout).trim().parse().ok();
                device_port = want.or(printed);
                if device_port.is_some() {
                    break;
                }
            }
            if known.is_none() {
                break;
            }
        }
        let Some(device_port) = device_port else {
            return Err("adb reverse failed".into());
        };
        self.reverse
            .lock()
            .unwrap()
            .insert(serial.to_string(), device_port);
        for activity in APK_ACTIVITIES {
            let cmd = format!(
                "am start -W -f 0x10010000 -n {activity} --ei port {device_port} --es token {token}"
            );
            let out = Command::new(adb())
                .args(["-s", serial, "shell", &cmd])
                .output()
                .await
                .map_err(|e| e.to_string())?;
            let text = String::from_utf8_lossy(&out.stdout).to_string()
                + &String::from_utf8_lossy(&out.stderr);
            if am_started(&text) {
                info!(%serial, activity, "drag activity started");
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn serve(
        &self,
        stream: TcpStream,
        events: mpsc::Sender<(String, String, ApkEvent)>,
    ) -> Result<(), String> {
        let (r, mut w) = stream.into_split();
        let mut r = BufReader::new(r);
        let first = tokio::time::timeout(HELLO_TIMEOUT, read_line(&mut r))
            .await
            .map_err(|_| "no hello")??;
        let msg: FromApk = serde_json::from_str(&first).map_err(|e| e.to_string())?;
        match msg {
            FromApk::Get { token, index } => {
                let (file, gone) = {
                    let s = self.sessions.lock().unwrap();
                    let sess = s
                        .get(&token)
                        .filter(|v| v.live(&self.ttl))
                        .ok_or("unknown token")?;
                    let file = sess.files.get(index).filter(|f| !f.dir).cloned();
                    (file.ok_or("no such file")?, sess.gone.clone())
                };
                let mut src = tokio::fs::File::open(&file.path)
                    .await
                    .map_err(|e| e.to_string())?;
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    if gone.load(Ordering::Relaxed) {
                        return Err("token revoked".into());
                    }
                    let n = src.read(&mut buf).await.map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    w.write_all(&buf[..n]).await.map_err(|e| e.to_string())?;
                }
                w.shutdown().await.map_err(|e| e.to_string())?;
                Ok(())
            }
            FromApk::Hello { token } => {
                let (serial, files, mut cmds) = {
                    let mut s = self.sessions.lock().unwrap();
                    let sess = s
                        .get_mut(&token)
                        .filter(|v| v.live(&self.ttl))
                        .ok_or("unknown token")?;
                    let cmds = sess.cmds.take().ok_or("token already used")?;
                    sess.at = Instant::now();
                    (sess.serial.clone(), sess.files.clone(), cmds)
                };
                let list = serde_json::json!({ "t": "files", "files": &*files });
                w.write_all(format!("{list}\n").as_bytes())
                    .await
                    .map_err(|e| e.to_string())?;
                let mut cancel: Option<oneshot::Sender<()>> = None;
                let ev = |e| (serial.clone(), token.clone(), e);
                loop {
                    tokio::select! {
                        line = read_line(&mut r) => {
                            let Ok(line) = line else { break };
                            let e = match serde_json::from_str::<FromApk>(&line) {
                                Ok(FromApk::Ready) => ApkEvent::Ready,
                                Ok(FromApk::Dragging) => ApkEvent::Dragging,
                                Ok(FromApk::Failed { why }) => ApkEvent::Failed(why),
                                Ok(FromApk::Ended { accepted }) => ApkEvent::Ended { accepted },
                                Ok(FromApk::Cancelled) => {
                                    if let Some(c) = cancel.take() {
                                        let _ = c.send(());
                                    }
                                    continue;
                                }
                                Ok(FromApk::Saved { names }) => {
                                    info!(%serial, ?names, "saved in Download by the app");
                                    continue;
                                }
                                _ => continue,
                            };
                            if events.send(ev(e)).await.is_err() {
                                break;
                            }
                        }
                        cmd = cmds.recv() => {
                            let line = match cmd {
                                Some(Cmd::Cancel(done)) => {
                                    cancel = Some(done);
                                    r#"{"t":"cancel"}"#
                                }
                                Some(Cmd::Close) | None => r#"{"t":"close"}"#,
                            };
                            if w.write_all(format!("{line}\n").as_bytes()).await.is_err()
                                || line.contains("close")
                            {
                                break;
                            }
                        }
                    }
                }
                // The control connection is the token's life.
                self.revoke(&token);
                let _ = events.send(ev(ApkEvent::Gone)).await;
                Ok(())
            }
            _ => Err("unexpected first message".into()),
        }
    }
}

async fn read_line<R: tokio::io::AsyncBufRead + Unpin>(r: &mut R) -> Result<String, String> {
    let mut buf = Vec::new();
    let mut limited = r.take(MAX_LINE as u64);
    let n = limited
        .read_until(b'\n', &mut buf)
        .await
        .map_err(|e| e.to_string())?;
    if n == 0 || buf.last() != Some(&b'\n') {
        return Err("closed or line too long".into());
    }
    String::from_utf8(buf).map_err(|e| e.to_string())
}

/// `am start` output: did the activity start?
pub fn am_started(text: &str) -> bool {
    !text.contains("Error") && !text.contains("Exception") && text.contains("Starting")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_never_overwrite_what_is_in_download() {
        let taken: HashSet<String> = ["a.pdf", "a (1).pdf", "notes", "b.tar.gz"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(unique_name(&taken, "a.pdf"), "a (2).pdf");
        assert_eq!(unique_name(&taken, "c.pdf"), "c.pdf");
        assert_eq!(unique_name(&taken, "notes"), "notes (1)");
        assert_eq!(unique_name(&taken, "b.tar.gz"), "b.tar (1).gz");
        assert_eq!(unique_name(&taken, ".x"), ".x");
    }

    #[test]
    fn names_are_made_safe_for_the_device() {
        assert_eq!(safe_name("Relatório: final?.pdf"), "Relatório_ final_.pdf");
        assert_eq!(safe_name(".bashrc"), "bashrc");
        assert_eq!(safe_name("..."), "arquivo");
        assert_eq!(safe_name("a\nb"), "a_b");
        assert!(safe_name(&"é".repeat(300)).len() <= 200);
    }

    #[test]
    fn quoting_survives_quotes() {
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
    }

    #[test]
    fn mime_types_follow_the_extension() {
        assert_eq!(mime_of("Foto.JPG"), "image/jpeg");
        assert_eq!(mime_of("x.tar.gz"), "application/octet-stream");
        assert_eq!(mime_of("README"), "application/octet-stream");
    }

    #[test]
    fn only_existing_files_and_folders_are_carried() {
        let dir = std::env::temp_dir().join(format!("lume-drop-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("pasta")).unwrap();
        std::fs::write(dir.join("a.png"), b"12345").unwrap();
        let got = describe(&[
            dir.join("a.png").display().to_string(),
            dir.join("pasta").display().to_string(),
            dir.join("missing").display().to_string(),
            "/dev/null".into(),
        ]);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].name.as_str(), got[0].size, got[0].mime.as_str(), got[0].dir), ("a.png", 5, "image/png", false));
        assert!(got[1].dir);
        // Paths never reach the device app.
        let json = serde_json::to_string(&got[0]).unwrap();
        assert!(!json.contains("lume-drop"), "{json}");
    }

    #[test]
    fn am_start_output_tells_whether_the_app_is_there() {
        assert!(am_started(
            "Starting: Intent { flg=0x10010000 cmp=com.lume.connect/.universal.DragActivity }\nStatus: ok\n"
        ));
        assert!(!am_started(
            "Starting: Intent { cmp=com.lume.connect/.universal.DragActivity }\nError type 3\nError: Activity class {com.lume.connect/com.lume.connect.universal.DragActivity} does not exist.\n"
        ));
        assert!(!am_started(
            "Exception occurred while executing 'start':\njava.lang.SecurityException: Permission Denial"
        ));
    }

    #[tokio::test]
    async fn the_bridge_serves_only_its_tokens_files() {
        let (etx, mut erx) = mpsc::channel(8);
        let b = Bridge::start(etx).await.unwrap();
        let dir = std::env::temp_dir().join(format!("lume-bridge-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"conteudo").unwrap();
        let files = describe(&[dir.join("a.txt").display().to_string()]);
        let (token, cmds) = b.open("SER", files).unwrap();
        let port = b.port;

        // Data: the right token gets the bytes; anything else gets nothing.
        let get = |line: String| async move {
            let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            s.write_all(line.as_bytes()).await.unwrap();
            let mut out = Vec::new();
            let _ = s.read_to_end(&mut out).await;
            out
        };
        assert_eq!(get(format!("{{\"t\":\"get\",\"token\":\"{token}\",\"index\":0}}\n")).await, b"conteudo");
        assert!(get("{\"t\":\"get\",\"token\":\"00\",\"index\":0}\n".into()).await.is_empty());
        assert!(get(format!("{{\"t\":\"get\",\"token\":\"{token}\",\"index\":1}}\n")).await.is_empty());

        // Control: the list (no local path), events up, a cancel answered.
        let s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (r, mut w) = s.into_split();
        let mut r = BufReader::new(r);
        w.write_all(format!("{{\"t\":\"hello\",\"token\":\"{token}\"}}\n").as_bytes()).await.unwrap();
        let list = read_line(&mut r).await.unwrap();
        assert!(list.contains("\"name\":\"a.txt\"") && list.contains("\"size\":8"), "{list}");
        assert!(!list.contains("lume-bridge"), "{list}");
        w.write_all(b"{\"t\":\"ready\"}\n").await.unwrap();
        let (ser, tok, e) = erx.recv().await.unwrap();
        assert_eq!((ser.as_str(), tok == token), ("SER", true));
        assert!(matches!(e, ApkEvent::Ready));
        let (done_tx, done_rx) = oneshot::channel();
        cmds.send(Cmd::Cancel(done_tx)).unwrap();
        assert_eq!(read_line(&mut r).await.unwrap(), "{\"t\":\"cancel\"}\n");
        w.write_all(b"{\"t\":\"cancelled\"}\n").await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), done_rx).await.unwrap().unwrap();

        // A token connects once.
        let s2 = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (r2, mut w2) = s2.into_split();
        w2.write_all(format!("{{\"t\":\"hello\",\"token\":\"{token}\"}}\n").as_bytes()).await.unwrap();
        assert!(read_line(&mut BufReader::new(r2)).await.is_err());

        // The control connection closing ends the token: its files are gone.
        drop((r, w));
        let (_, tok, e) = tokio::time::timeout(Duration::from_secs(2), erx.recv()).await.unwrap().unwrap();
        assert!(tok == token && matches!(e, ApkEvent::Gone));
        assert!(get(format!("{{\"t\":\"get\",\"token\":\"{token}\",\"index\":0}}\n")).await.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A token nobody claims expires; a claimed one lives until its maximum.
    #[tokio::test]
    async fn tokens_do_not_outlive_their_drag() {
        let (etx, _erx) = mpsc::channel(8);
        let ttl = Ttl {
            unclaimed: Duration::from_millis(200),
            max: Duration::from_millis(600),
        };
        let b = Bridge::start_with(etx, ttl).await.unwrap();
        let dir = std::env::temp_dir().join(format!("lume-ttl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        let files = describe(&[dir.join("a.txt").display().to_string()]);
        let port = b.port;
        let get = |token: String| async move {
            let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            s.write_all(format!("{{\"t\":\"get\",\"token\":\"{token}\",\"index\":0}}\n").as_bytes())
                .await
                .unwrap();
            let mut out = Vec::new();
            let _ = s.read_to_end(&mut out).await;
            out
        };
        let (unclaimed, _c1) = b.open("SER", files.clone()).unwrap();
        assert_eq!(get(unclaimed.clone()).await, b"x");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(get(unclaimed).await.is_empty(), "an unclaimed token expired");

        let (claimed, _c2) = b.open("SER", files.clone()).unwrap();
        let s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (r, mut w) = s.into_split();
        w.write_all(format!("{{\"t\":\"hello\",\"token\":\"{claimed}\"}}\n").as_bytes()).await.unwrap();
        read_line(&mut BufReader::new(r)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(get(claimed.clone()).await, b"x", "claimed: still readable");
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(get(claimed.clone()).await.is_empty(), "past the maximum");

        // Revoking stops a read in progress.
        let big = dir.join("big.bin");
        std::fs::write(&big, vec![7u8; 32 << 20]).unwrap();
        let (tok, _c3) = b.open("SER", describe(&[big.display().to_string()])).unwrap();
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(format!("{{\"t\":\"get\",\"token\":\"{tok}\",\"index\":0}}\n").as_bytes()).await.unwrap();
        let mut first = vec![0u8; 4096];
        s.read_exact(&mut first).await.unwrap();
        b.revoke(&tok);
        let mut rest = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut rest)).await.unwrap();
        assert!(rest.len() + first.len() < 32 << 20, "the read stopped at {}", rest.len());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
