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
//! handed out to `am start` or `am broadcast` (which only the shell user can
//! reach: the activities and the receiver require `android.permission.DUMP`).
//! A token reads only its own
//! files, and nothing else on the computer. The token never leaves the app
//! (its drop URIs carry an id of its own), and it lives only as long as the
//! app's control connection: the drag ending, a cancel, a failure or the app
//! going away revoke it, and a read in progress stops.
//!
//! The other way (files dragged on the device, brought to the desktop), the
//! same bridge serves a **catch** session: `CatchReceiver` puts a thin strip
//! on the edge that faces the desktop and says when a drag is over it. It is a
//! broadcast receiver, not an activity: an activity started mid-gesture becomes
//! the top task for a moment, and that ends what the user was dragging (the
//! Samsung Edge Panel closes, a home screen page swipe snaps back). Only
//! once the daemon has asked it to take the drop (the pointer goes to the
//! desktop with it) may it offer files and send them; they land in a private
//! inbox ([`crate::bring`]).

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, info, warn};

use crate::adb::adb;

/// Lume Connect, whose drag activity takes the files.
pub const APK_PACKAGE: &str = "com.lume.connect";
/// "Lume Connect (dev)": the module alone, for a test bench only.
pub const DEV_APK_PACKAGE: &str = "com.lume.connect.dev";
const DRAG_ACTIVITY: &str = "com.lume.connect.universal.DragActivity";
const CATCH_RECEIVER: &str = "com.lume.connect.universal.CatchReceiver";
/// What `CatchReceiver` answers (`setResult(7, "lume-catch")`).
const CATCH_ANSWER: &str = "result=7, data=\"lume-catch\"";
/// Tokens revoked lately, remembered so a late `hello` is not a warning.
const RECENT_ENDED: usize = 64;
/// A package found signed right is trusted this long before it is read again
/// (a catcher goes up for every drag on the device).
const CERT_TRUST: Duration = Duration::from_secs(120);
/// SHA-256 of Lume Connect's release signing certificate
/// (`CN=Gabriel Rieger, O=gfr08, C=BR`). `LUME_UNIVERSAL_APK_CERT` overrides it.
const RELEASE_CERT_SHA256: Option<&str> =
    Some("b470469d0c02a261bd7ee701fdbcbeb524c337e1ccaa3ab76c3d5e314c41cd47");
/// Where files go when no app takes them.
pub const DOWNLOADS: &str = "/sdcard/Download";
/// A token the app has not claimed (no `hello`) is dropped after this.
const UNCLAIMED_TTL: Duration = Duration::from_secs(20);
/// A claimed token lives as long as the app's control connection (the app
/// closes it once its copies are complete), and never longer than this.
const SESSION_MAX: Duration = Duration::from_secs(10 * 60);
/// The first line of a connection must come this soon.
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
/// Connections served at once (the app needs two: control and one fetch).
const MAX_CONNECTIONS: usize = 8;
/// A reader that takes nothing for this long is dropped.
const WRITE_STALL: Duration = Duration::from_secs(30);
const MAX_LINE: usize = 4096;
/// A catcher's offer is one line: up to [`crate::bring::MAX_FILES`] names
/// (255 chars each, JSON-escaped) and their types.
const MAX_OFFER_LINE: usize = 128 * 1024;

/// A file larger than this (or a folder holding more) is not carried.
pub const MAX_FILE: u64 = 4 << 30;
/// One drag carries at most this much; what comes after is left out.
pub const MAX_TOTAL: u64 = 8 << 30;
/// A folder with more entries than this (at any depth) is not carried.
pub const MAX_FOLDER_ENTRIES: usize = 2000;
/// The device app copies a drag of at most this much; larger ones go to
/// Download with `adb push`.
pub const APK_MAX_TOTAL: u64 = 1 << 30;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileMeta {
    #[serde(skip)]
    pub path: PathBuf,
    pub name: String,
    /// Bytes (a folder: the sum of its files).
    pub size: u64,
    pub mime: String,
    #[serde(skip)]
    pub dir: bool,
    /// Device and inode when described: the file served must still be this one.
    #[serde(skip)]
    pub id: (u64, u64),
}

/// What the carried paths are. Only absolute paths of regular files and
/// folders are kept, never through a symlink of their own, never under
/// `/proc`, `/sys` or `/dev`, within [`MAX_FILE`] each and [`MAX_TOTAL`] in
/// all; a folder only if nothing inside is a symlink or a special file and it
/// has at most [`MAX_FOLDER_ENTRIES`] entries.
pub fn describe(paths: &[String]) -> Vec<FileMeta> {
    let mut total = 0u64;
    let mut out = Vec::new();
    for p in paths {
        let Some(f) = carriable(Path::new(p)) else {
            warn!(path = %p, "not carried: not a plain file or folder, or too large");
            continue;
        };
        if total + f.size > MAX_TOTAL {
            warn!(path = %p, "not carried: the drag is too large");
            continue;
        }
        total += f.size;
        out.push(f);
    }
    out
}

fn carriable(path: &Path) -> Option<FileMeta> {
    use std::os::unix::fs::MetadataExt;
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return None;
    }
    // The path itself is never followed: a symlink is not carried.
    let meta = std::fs::symlink_metadata(path).ok()?;
    let kind = meta.file_type();
    if !kind.is_file() && !kind.is_dir() {
        return None;
    }
    // Where it really is: a link among its parents may lead into /proc.
    let real = path.canonicalize().ok()?;
    if ["/proc", "/sys", "/dev"].iter().any(|d| real.starts_with(d)) {
        return None;
    }
    let name = safe_name(path.file_name()?.to_str()?);
    let size = if kind.is_dir() {
        folder_size(path)?
    } else {
        meta.len()
    };
    if size > MAX_FILE {
        return None;
    }
    Some(FileMeta {
        mime: if kind.is_dir() {
            "inode/directory".into()
        } else {
            mime_of(&name).into()
        },
        size,
        dir: kind.is_dir(),
        id: (meta.dev(), meta.ino()),
        path: path.to_path_buf(),
        name,
    })
}

/// The bytes a folder holds, if it may be pushed as is: only regular files
/// and folders inside (`adb push` would follow a symlink), at most
/// [`MAX_FOLDER_ENTRIES`] entries and [`MAX_FILE`] bytes.
fn folder_size(root: &Path) -> Option<u64> {
    let (mut entries, mut size) = (0usize, 0u64);
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).ok()? {
            let e = e.ok()?;
            entries += 1;
            if entries > MAX_FOLDER_ENTRIES {
                return None;
            }
            let meta = std::fs::symlink_metadata(e.path()).ok()?;
            let kind = meta.file_type();
            if kind.is_dir() {
                stack.push(e.path());
            } else if kind.is_file() {
                size += meta.len();
                if size > MAX_FILE {
                    return None;
                }
            } else {
                return None;
            }
        }
    }
    Some(size)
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
        s = "file".into();
    }
    while s.len() > 200 {
        s.pop();
    }
    s
}

/// `name`, or `name (1).ext`, `name (2).ext`… whichever is not taken.
/// `taken` holds lowercase names: shared storage ignores case.
pub fn unique_name(taken: &HashSet<String>, name: &str) -> String {
    let free = |c: &str| !taken.contains(&c.to_lowercase());
    if free(name) {
        return name.to_string();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (1..)
        .map(|n| format!("{stem} ({n}){ext}"))
        .find(|c| free(c))
        .expect("unbounded")
}

/// The names in Download, lowercase, from `ls -1a`; an `ls` that failed
/// means nothing is known, and nothing may be written.
pub fn taken_names(ls_ok: bool, out: &[u8]) -> Result<HashSet<String>, String> {
    if !ls_ok {
        return Err(format!("cannot list {DOWNLOADS}"));
    }
    Ok(String::from_utf8_lossy(out)
        .lines()
        .map(|l| l.trim_end_matches('\r').to_lowercase())
        .collect())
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
    let mut taken = taken_names(ls.status.success(), &ls.stdout)?;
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
            .arg(sh_quote(&file_uri(&dest)))
            .output()
            .await;
        taken.insert(name.to_lowercase());
        saved.push(name);
    }
    let text = match saved.as_slice() {
        [one] => format!("{one} salvo em Downloads"),
        many => format!("{} arquivos salvos em Downloads", many.len()),
    };
    notify(serial, &text).await;
    Ok(saved)
}

/// `file://` URI of a device path (`#`, `?`, `%`, spaces and the rest encoded).
pub fn file_uri(path: &str) -> String {
    let mut out = String::from("file://");
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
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
    /// Catch session: a drag is over the strip (`over`) or left it (`out`).
    Over,
    Out,
    /// Catch session: the strip will take the drop (answer to `take`).
    Taking,
    /// Catch session: the dropped files, before they are sent.
    Offer { files: Vec<crate::bring::Offered> },
    /// Catch session: every file went out.
    Sent,
    /// First line of a connection that sends file `index` of the offer.
    Put { token: String, index: usize },
}

#[derive(Debug)]
pub enum Cmd {
    /// End the drag now; the sender is answered when it has.
    Cancel(oneshot::Sender<()>),
    /// Catch session: take the drop that comes next; answered when it will.
    Take(oneshot::Sender<()>),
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
    /// Catch session: a drag is over the strip, or not any more.
    Over(bool),
    /// Catch session: the files offered were taken into this inbox.
    Offered(Arc<crate::bring::Inbox>),
    /// Catch session: every offered file is complete in the inbox.
    Complete,
}

/// The device's side of a catch session, as the bridge sees it.
#[derive(Debug, Default)]
struct Catch {
    /// The daemon asked the app to take the drop: an offer may come.
    taking: bool,
    inbox: Option<Arc<crate::bring::Inbox>>,
    offered: Vec<crate::bring::Offered>,
    /// Per file: being received, or complete.
    busy: Vec<bool>,
    done: Vec<bool>,
    /// Bytes the drop may still bring.
    left: u64,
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
    /// A catch session (files from the device), not a drag to it.
    catch: Option<Arc<Mutex<Catch>>>,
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
    /// Packages that may take a drag, with the SHA-256 of the certificate
    /// each must be signed with.
    targets: Arc<Vec<(&'static str, String)>>,
    sessions: Arc<Mutex<HashMap<String, Session>>>,
    /// Device-side port of each serial's `adb reverse`.
    reverse: Arc<Mutex<HashMap<String, u16>>>,
    /// (serial, package) found signed with its certificate, and when.
    trusted: Arc<Mutex<HashMap<(String, &'static str), Instant>>>,
    /// (serial, package) whose app left the catcher's broadcast unanswered (an
    /// older Lume Connect), and when: not asked again for [`CERT_TRUST`].
    unanswered: Arc<Mutex<HashMap<(String, &'static str), Instant>>>,
    /// Tokens revoked lately, newest last.
    ended: Arc<Mutex<VecDeque<String>>>,
    /// `adb reverse` set up and taken down one at a time, so the removal for an
    /// ended session never undoes the tunnel a newer one of the device set up.
    reverse_ops: Arc<tokio::sync::Mutex<()>>,
    /// The adb binary ([`adb`], or a fake one in tests).
    adb: Arc<str>,
}

/// How the app is started for a session.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Start {
    /// `am start -W` of an activity (a drag to the device: it must be in front).
    Activity(&'static str),
    /// `am broadcast` to a receiver (the catcher: nothing comes to the front).
    Broadcast(&'static str),
}

impl Bridge {
    pub async fn start(
        events: mpsc::Sender<(String, String, ApkEvent)>,
    ) -> std::io::Result<Self> {
        let targets = apk_targets(
            std::env::var("LUME_UNIVERSAL_APK_CERT").ok().as_deref(),
            std::env::var("LUME_UNIVERSAL_DEV_APK").ok().as_deref(),
        );
        if targets.is_empty() {
            info!("no Lume Connect signing certificate known: drops go to Download");
        }
        let mut b = Self::start_with(
            events,
            Ttl {
                unclaimed: UNCLAIMED_TTL,
                max: SESSION_MAX,
            },
        )
        .await?;
        b.targets = Arc::new(targets);
        Ok(b)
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
            targets: Arc::default(),
            sessions: Arc::default(),
            reverse: Arc::default(),
            trusted: Arc::default(),
            unanswered: Arc::default(),
            ended: Arc::default(),
            reverse_ops: Arc::default(),
            adb: adb().into(),
        };
        let b = bridge.clone();
        let slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    continue;
                };
                // Anything beyond a few at once is not the app: closed at once.
                let Ok(slot) = slots.clone().try_acquire_owned() else {
                    continue;
                };
                let (b, events) = (b.clone(), events.clone());
                tokio::spawn(async move {
                    if let Err(why) = b.serve(stream, events).await {
                        warn!(why, "drag bridge connection");
                    }
                    drop(slot);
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
        self.open_session(serial, files, None)
    }

    /// Registers a catch session for `serial` (files from the device).
    pub fn open_catch(
        &self,
        serial: &str,
    ) -> std::io::Result<(String, mpsc::UnboundedSender<Cmd>)> {
        self.open_session(serial, Vec::new(), Some(Arc::default()))
    }

    fn open_session(
        &self,
        serial: &str,
        files: Vec<FileMeta>,
        catch: Option<Arc<Mutex<Catch>>>,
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
                catch,
            },
        );
        Ok((token, tx))
    }

    /// Ends `token` now: no new read, and reads in progress stop. A device
    /// with no token left loses its `adb reverse`.
    pub fn revoke(&self, token: &str) {
        let serial = {
            let mut s = self.sessions.lock().unwrap();
            let Some(sess) = s.remove(token) else {
                return;
            };
            sess.gone.store(true, Ordering::Relaxed);
            let mut ended = self.ended.lock().unwrap();
            if ended.len() == RECENT_ENDED {
                ended.pop_front();
            }
            ended.push_back(token.to_string());
            let idle = !s.values().any(|v| v.serial == sess.serial);
            idle.then_some(sess.serial)
        };
        if let Some(serial) = serial {
            self.remove_reverse(&serial);
        }
    }

    /// Takes the device's `adb reverse` down, unless a session of it is still
    /// live by the time it runs (after any setup under way).
    fn remove_reverse(&self, serial: &str) {
        let b = self.clone();
        let serial = serial.to_string();
        tokio::spawn(async move {
            let _one_at_a_time = b.reverse_ops.lock().await;
            if b.sessions.lock().unwrap().values().any(|v| v.serial == serial) {
                return;
            }
            let Some(port) = b.reverse.lock().unwrap().remove(&serial) else {
                return;
            };
            let _ = Command::new(&*b.adb)
                .args(["-s", &serial, "reverse", "--remove", &format!("tcp:{port}")])
                .output()
                .await;
        });
    }

    /// `token` is still a live session: its drag has not ended.
    fn is_live(&self, token: &str) -> bool {
        self.sessions
            .lock()
            .unwrap()
            .get(token)
            .is_some_and(|s| s.live(&self.ttl))
    }

    pub fn forget_device(&self, serial: &str) {
        self.trusted.lock().unwrap().retain(|(s, _), _| s != serial);
        self.unanswered.lock().unwrap().retain(|(s, _), _| s != serial);
        self.sessions.lock().unwrap().retain(|_, v| {
            let keep = v.serial != serial;
            if !keep {
                v.gone.store(true, Ordering::Relaxed);
            }
            keep
        });
        self.remove_reverse(serial);
    }

    /// `adb reverse` for `serial` (the same device port as before when it is
    /// still free), then `am start` of the drag activity of the first target
    /// installed and signed with its expected certificate. `Ok(false)`: no
    /// such app (not there, too old, or signed by someone else).
    pub async fn launch(&self, serial: &str, token: &str) -> Result<bool, String> {
        self.launch_app(serial, token, Start::Activity(DRAG_ACTIVITY), "").await
    }

    /// Like [`Self::launch`], for the catcher of a drag on the device, on the
    /// device's `facing` edge, by a broadcast (nothing comes to the front, so
    /// the gesture under way goes on). `Ok(false)` also for a Lume Connect too
    /// old to have the receiver. The overlay permission it needs is the user's
    /// to give, in the app: nothing grants it from here.
    pub async fn launch_catch(
        &self,
        serial: &str,
        token: &str,
        facing: crate::wire::Edge,
    ) -> Result<bool, String> {
        let extra = format!("--es edge {}", facing.name());
        self.launch_app(serial, token, Start::Broadcast(CATCH_RECEIVER), &extra).await
    }

    async fn launch_app(
        &self,
        serial: &str,
        token: &str,
        start: Start,
        extra: &str,
    ) -> Result<bool, String> {
        if self.targets.is_empty() {
            return Ok(false);
        }
        let skip = |package: &'static str| {
            matches!(start, Start::Broadcast(_))
                && self
                    .unanswered
                    .lock()
                    .unwrap()
                    .get(&(serial.to_string(), package))
                    .is_some_and(|t| t.elapsed() < CERT_TRUST)
        };
        if self.targets.iter().all(|(package, _)| skip(package)) {
            return Ok(false);
        }
        // A drag that ended meanwhile starts nothing (no tunnel, no app).
        let one_at_a_time = self.reverse_ops.lock().await;
        if !self.is_live(token) {
            return Ok(false);
        }
        let known = self.reverse.lock().unwrap().get(serial).copied();
        let host = format!("tcp:{}", self.port);
        let mut device_port = None;
        for want in [known, None] {
            let spec = format!("tcp:{}", want.unwrap_or(0));
            let out = Command::new(&*self.adb)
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
        // Revoked from here on, the removal queued behind this lock takes the
        // tunnel down again.
        drop(one_at_a_time);
        for (package, cert) in self.targets.iter() {
            if skip(package) {
                continue;
            }
            // Whoever answers this start gets the token: only our own app may.
            let key = (serial.to_string(), *package);
            let fresh = self
                .trusted
                .lock()
                .unwrap()
                .get(&key)
                .is_some_and(|t| t.elapsed() < CERT_TRUST);
            match if fresh { Ok(Some(cert.clone())) } else { package_cert(serial, package).await } {
                Ok(Some(got)) if got == *cert => {
                    self.trusted.lock().unwrap().insert(key, Instant::now());
                }
                Ok(Some(got)) => {
                    warn!(%serial, package, got, "not signed with the expected certificate: not used");
                    continue;
                }
                Ok(None) => continue,
                Err(why) => {
                    warn!(%serial, package, why, "cannot read the package signature: not used");
                    continue;
                }
            }
            if !self.is_live(token) {
                return Ok(false);
            }
            let cmd = start_command(start, package, device_port, token, extra);
            let out = Command::new(&*self.adb)
                .args(["-s", serial, "shell", &cmd])
                .output()
                .await
                .map_err(|e| e.to_string())?;
            let text = String::from_utf8_lossy(&out.stdout).to_string()
                + &String::from_utf8_lossy(&out.stderr);
            match start {
                Start::Activity(class) if am_started(&text) => {
                    info!(%serial, activity = %format!("{package}/{class}"), "drag activity started");
                    return Ok(true);
                }
                Start::Broadcast(class) if catch_answered(&text) => {
                    debug!(%serial, receiver = %format!("{package}/{class}"), "catcher up");
                    return Ok(true);
                }
                Start::Broadcast(_) if text.contains("Broadcast completed") => {
                    // Ours, signed right, but without the receiver: an older
                    // app. Its catcher would be an activity, which ends the
                    // gesture under way: no catcher until it is updated.
                    info!(%serial, package, "Lume Connect without the catch receiver: drags on the device stay there until it is updated");
                    self.unanswered
                        .lock()
                        .unwrap()
                        .insert((serial.to_string(), *package), Instant::now());
                    continue;
                }
                _ => {}
            }
            // Not answering as ours: read again next time.
            self.trusted.lock().unwrap().remove(&(serial.to_string(), *package));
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
                // The file described, still: not one put in its place since
                // (a symlink, a rename), and no more than its size then.
                // Never through a link, and never waiting on a FIFO put there.
                let src = {
                    use std::os::unix::fs::OpenOptionsExt;
                    std::fs::OpenOptions::new()
                        .read(true)
                        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                        .open(&file.path)
                }
                .map_err(|e| e.to_string())?;
                let meta = src.metadata().map_err(|e| e.to_string())?;
                {
                    use std::os::unix::fs::MetadataExt;
                    if !meta.file_type().is_file() || (meta.dev(), meta.ino()) != file.id {
                        return Err("the file changed since the drag".into());
                    }
                }
                let mut src = tokio::fs::File::from_std(src).take(file.size);
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    if gone.load(Ordering::Relaxed) {
                        return Err("token revoked".into());
                    }
                    let n = src.read(&mut buf).await.map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    tokio::time::timeout(WRITE_STALL, w.write_all(&buf[..n]))
                        .await
                        .map_err(|_| "reader stalled")?
                        .map_err(|e| e.to_string())?;
                }
                w.shutdown().await.map_err(|e| e.to_string())?;
                Ok(())
            }
            FromApk::Put { token, index } => {
                let (serial, catch, gone) = {
                    let s = self.sessions.lock().unwrap();
                    let sess = s
                        .get(&token)
                        .filter(|v| v.live(&self.ttl) && v.cmds.is_none())
                        .ok_or("unknown token")?;
                    let catch = sess.catch.clone().ok_or("not a catch session")?;
                    (sess.serial.clone(), catch, sess.gone.clone())
                };
                let (inbox, file, limit) = {
                    let mut c = catch.lock().unwrap();
                    let inbox = c.inbox.clone().ok_or("nothing offered")?;
                    if index >= c.offered.len() || c.done[index] {
                        return Err("file not expected".into());
                    }
                    // One at a time: what is left of the drop is known
                    // exactly before each file (parallel sends would each
                    // get the whole remainder).
                    if c.busy.iter().any(|b| *b) {
                        return Err("one file at a time".into());
                    }
                    let limit = crate::bring::limit_of(&c.offered[index], c.left);
                    let file = inbox.create_file(index).map_err(|e| e.to_string())?;
                    c.busy[index] = true;
                    (inbox, file, limit)
                };
                let result = crate::bring::receive(&mut r, file, limit, gone).await;
                let complete = {
                    let mut c = catch.lock().unwrap();
                    c.busy[index] = false;
                    match &result {
                        Ok(n) => {
                            c.done[index] = true;
                            c.left = c.left.saturating_sub(*n);
                        }
                        Err(_) => inbox.remove_file(index),
                    }
                    c.done.iter().all(|d| *d)
                };
                let ev = |e| (serial.clone(), token.clone(), e);
                match result {
                    Ok(bytes) => {
                        info!(%serial, index, bytes, "file from the device complete");
                        let _ = w.write_all(b"{\"t\":\"ok\"}\n").await;
                        if complete {
                            let _ = events.send(ev(ApkEvent::Complete)).await;
                        }
                        Ok(())
                    }
                    Err(why) => {
                        let _ = events
                            .send(ev(ApkEvent::Failed(format!("file {index}: {why}"))))
                            .await;
                        Err(why)
                    }
                }
            }
            FromApk::Hello { token } => {
                let (serial, files, catch, mut cmds) = {
                    let mut s = self.sessions.lock().unwrap();
                    let Some(sess) = s.get_mut(&token).filter(|v| v.live(&self.ttl)) else {
                        if self.ended.lock().unwrap().contains(&token) {
                            // The drag ended (the button came up) before the
                            // app connected: nothing to do, and no fault.
                            debug!("hello for a session that already ended");
                            return Ok(());
                        }
                        return Err("unknown token".into());
                    };
                    let cmds = sess.cmds.take().ok_or("token already used")?;
                    sess.at = Instant::now();
                    (sess.serial.clone(), sess.files.clone(), sess.catch.clone(), cmds)
                };
                let first = match catch {
                    Some(_) => serde_json::json!({ "t": "catch" }),
                    None => serde_json::json!({ "t": "files", "files": &*files }),
                };
                w.write_all(format!("{first}\n").as_bytes())
                    .await
                    .map_err(|e| e.to_string())?;
                let mut cancel: Option<oneshot::Sender<()>> = None;
                let mut take: Option<oneshot::Sender<()>> = None;
                let ev = |e| (serial.clone(), token.clone(), e);
                // The daemon may let go of a drag (it ended on the device)
                // while the app still copies its files: only an explicit
                // close ends it, else the app closing or the maximum.
                let mut daemon_has_it = true;
                let end = tokio::time::sleep(self.ttl.max);
                tokio::pin!(end);
                loop {
                    tokio::select! {
                        () = &mut end => break,
                        line = read_line_max(&mut r, if catch.is_some() { MAX_OFFER_LINE } else { MAX_LINE }) => {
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
                                Ok(FromApk::Over) if catch.is_some() => ApkEvent::Over(true),
                                Ok(FromApk::Out) if catch.is_some() => ApkEvent::Over(false),
                                Ok(FromApk::Taking) => {
                                    if let Some(t) = take.take() {
                                        let _ = t.send(());
                                    }
                                    continue;
                                }
                                Ok(FromApk::Offer { files }) => {
                                    let Some(c) = &catch else { continue };
                                    let (answer, e) = match take_offer(c, files) {
                                        Ok(inbox) => ("send", ApkEvent::Offered(inbox)),
                                        Err(why) => ("refuse", ApkEvent::Failed(why)),
                                    };
                                    let line = format!("{{\"t\":\"{answer}\"}}\n");
                                    if w.write_all(line.as_bytes()).await.is_err() {
                                        break;
                                    }
                                    e
                                }
                                Ok(FromApk::Sent) => {
                                    info!(%serial, "the device sent every file");
                                    continue;
                                }
                                _ => continue,
                            };
                            if events.send(ev(e)).await.is_err() {
                                break;
                            }
                        }
                        cmd = cmds.recv(), if daemon_has_it => {
                            let line = match cmd {
                                Some(Cmd::Cancel(done)) => {
                                    cancel = Some(done);
                                    r#"{"t":"cancel"}"#
                                }
                                Some(Cmd::Take(done)) => {
                                    let Some(c) = &catch else { continue };
                                    c.lock().unwrap().taking = true;
                                    take = Some(done);
                                    r#"{"t":"take"}"#
                                }
                                Some(Cmd::Close) => r#"{"t":"close"}"#,
                                None => {
                                    daemon_has_it = false;
                                    continue;
                                }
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

/// The files a catcher offers, once it was asked to take the drop, and only
/// once: a private inbox for them.
fn take_offer(
    catch: &Mutex<Catch>,
    files: Vec<crate::bring::Offered>,
) -> Result<Arc<crate::bring::Inbox>, String> {
    let mut c = catch.lock().unwrap();
    if !c.taking || c.inbox.is_some() {
        return Err("an offer nobody asked for".into());
    }
    crate::bring::offer_ok(&files)?;
    let base = crate::bring::base_dir().map_err(|e| e.to_string())?;
    crate::bring::sweep(&base, crate::bring::KEEP);
    let inbox = Arc::new(crate::bring::Inbox::create(&base, &files).map_err(|e| e.to_string())?);
    c.busy = vec![false; files.len()];
    c.done = vec![false; files.len()];
    c.left = crate::bring::MAX_TOTAL;
    c.offered = files;
    c.inbox = Some(inbox.clone());
    Ok(inbox)
}

async fn read_line<R: tokio::io::AsyncBufRead + Unpin>(r: &mut R) -> Result<String, String> {
    read_line_max(r, MAX_LINE).await
}

async fn read_line_max<R: tokio::io::AsyncBufRead + Unpin>(
    r: &mut R,
    max: usize,
) -> Result<String, String> {
    let mut buf = Vec::new();
    let mut limited = r.take(max as u64);
    let n = limited
        .read_until(b'\n', &mut buf)
        .await
        .map_err(|e| e.to_string())?;
    if n == 0 || buf.last() != Some(&b'\n') {
        return Err("closed or line too long".into());
    }
    String::from_utf8(buf).map_err(|e| e.to_string())
}

/// The apps a drag may be handed to: Lume Connect when its certificate is
/// known (`release`, or the built-in one), and "Lume Connect (dev)" only when
/// a bench opts in by giving its certificate (`dev`, from
/// `LUME_UNIVERSAL_DEV_APK`). A value that is not a SHA-256 is ignored.
pub fn apk_targets(release: Option<&str>, dev: Option<&str>) -> Vec<(&'static str, String)> {
    let sha = |v: &str| {
        let v = v.trim().to_ascii_lowercase().replace(':', "");
        (v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit())).then_some(v)
    };
    let mut out = Vec::new();
    if let Some(c) = release.and_then(sha).or_else(|| RELEASE_CERT_SHA256.map(String::from)) {
        out.push((APK_PACKAGE, c));
    }
    if let Some(c) = dev.and_then(sha) {
        out.push((DEV_APK_PACKAGE, c));
    }
    out
}

/// The SHA-256 (hex) of the certificate `package` is signed with on the
/// device, read from its APK's signature block the way Android finds it.
/// `None`: not installed.
pub async fn package_cert(serial: &str, package: &str) -> Result<Option<String>, String> {
    let shell = |cmd: String| async move {
        let out = Command::new(adb())
            .args(["-s", serial, "exec-out", &cmd])
            .output()
            .await
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(format!("adb failed: {cmd}"));
        }
        Ok::<_, String>(out.stdout)
    };
    let text = shell(format!("pm path {}", sh_quote(package))).await.unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    let Some(apk) = text
        .lines()
        .filter_map(|l| l.trim().strip_prefix("package:"))
        .find(|p| p.ends_with("/base.apk"))
    else {
        return Ok(None);
    };
    let q = sh_quote(apk);
    let sdk: u32 = String::from_utf8_lossy(&shell("getprop ro.build.version.sdk".into()).await?)
        .trim()
        .parse()
        .map_err(|_| "no SDK level")?;
    let size: u64 = String::from_utf8_lossy(&shell(format!("stat -c %s {q}")).await?)
        .trim()
        .parse()
        .map_err(|_| "no size")?;
    let tail = shell(format!("tail -c {EOCD_SEARCH} {q}")).await?;
    if tail.len() as u64 != size.min(EOCD_SEARCH as u64) {
        return Err("short read of the zip end".into());
    }
    let cd = central_dir_offset(&tail, size).ok_or("no valid zip end record")?;
    if cd < 32 {
        return Err("bad central directory offset".into());
    }
    // The footer (block size, magic) sits right before the central directory,
    // which starts with its own signature.
    let foot = shell(format!("tail -c +{} {q} | head -c 28", cd - 24 + 1)).await?;
    if foot.len() != 28 || foot[24..] != CD_SIGNATURE {
        return Err("no central directory where the end record says".into());
    }
    let len = signing_block_len(&foot[..24]).ok_or("no APK signing block")?;
    let start = cd.checked_sub(len + 8).ok_or("bad signing block")?;
    let block = shell(format!("tail -c +{} {q} | head -c {}", start + 1, len + 8)).await?;
    signer_cert_sha256(&block, sdk).map(Some)
}

/// The end-of-central-directory record is in the last 64 KiB + 22 bytes.
const EOCD_SEARCH: usize = 65_557;
const EOCD_SIGNATURE: [u8; 4] = *b"PK\x05\x06";
const CD_SIGNATURE: [u8; 4] = *b"PK\x01\x02";
const SIGNING_BLOCK_MAGIC: &[u8; 16] = b"APK Sig Block 42";
/// A signing block larger than this is not ours.
const MAX_SIGNING_BLOCK: u64 = 1 << 20;
/// Signature scheme ids in the signing block.
const SCHEME_V2: u32 = 0x7109_871a;
const SCHEME_V3: u32 = 0xf053_68c0;
const SCHEME_V31: u32 = 0x1b93_ad61;

/// Offset of the central directory, from the last `tail` bytes of a zip file
/// of `size` bytes. The end record is the one Android takes: the nearest the
/// end whose comment ends exactly at the end of the file (a record inside a
/// comment does not), and the central directory must end where it begins.
pub fn central_dir_offset(tail: &[u8], size: u64) -> Option<u64> {
    let base = size.checked_sub(tail.len() as u64)?;
    let u16_at = |i: usize| u16::from_le_bytes([tail[i], tail[i + 1]]) as usize;
    let u32_at = |i: usize| u32::from_le_bytes(tail[i..i + 4].try_into().unwrap()) as u64;
    let at = (0..=tail.len().checked_sub(22)?)
        .rev()
        .find(|&i| tail[i..i + 4] == EOCD_SIGNATURE && i + 22 + u16_at(i + 20) == tail.len())?;
    let (cd_size, cd) = (u32_at(at + 12), u32_at(at + 16));
    (cd + cd_size == base + at as u64).then_some(cd)
}

/// Size of the signing block (without its first 8 bytes) from its 24-byte
/// footer.
pub fn signing_block_len(foot: &[u8]) -> Option<u64> {
    if foot.len() != 24 || &foot[8..] != SIGNING_BLOCK_MAGIC {
        return None;
    }
    let len = u64::from_le_bytes(foot[..8].try_into().ok()?);
    (24..=MAX_SIGNING_BLOCK).contains(&len).then_some(len)
}

/// The SHA-256 of the certificate an APK signing block holds, if Android
/// (at SDK level `sdk`) can only have verified that one: every v2, v3 and
/// v3.1 scheme present has exactly one signer, all with the same
/// certificate; v2 is there, or v3 applies to this device (a v3.1 alone, or
/// a v3 Android skips, would leave the check to a scheme not read here); and
/// no scheme appears twice (Android reads the first, a map the last).
pub fn signer_cert_sha256(block: &[u8], sdk: u32) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    fn take<'a>(b: &mut &'a [u8], n: usize) -> Result<&'a [u8], String> {
        if b.len() < n {
            return Err("truncated signing block".into());
        }
        let (h, t) = b.split_at(n);
        *b = t;
        Ok(h)
    }
    fn u32_of(b: &mut &[u8]) -> Result<u32, String> {
        Ok(u32::from_le_bytes(take(b, 4)?.try_into().unwrap()))
    }
    fn u32_prefixed<'a>(b: &mut &'a [u8]) -> Result<&'a [u8], String> {
        let n = u32_of(b)? as usize;
        take(b, n)
    }
    /// The one signer's certificate, and the SDK levels it is for (v3).
    fn one_signer(mut v: &[u8], v3: bool) -> Result<(&[u8], u32, u32), String> {
        let mut signers = u32_prefixed(&mut v)?;
        let mut signer = u32_prefixed(&mut signers)?;
        if !signers.is_empty() {
            return Err("more than one signer".into());
        }
        let mut signed = u32_prefixed(&mut signer)?;
        let _digests = u32_prefixed(&mut signed)?;
        let mut certs = u32_prefixed(&mut signed)?;
        let cert = u32_prefixed(&mut certs)?;
        if cert.is_empty() {
            return Err("no certificate".into());
        }
        if !v3 {
            return Ok((cert, 0, u32::MAX));
        }
        let (signed_min, signed_max) = (u32_of(&mut signed)?, u32_of(&mut signed)?);
        let (min, max) = (u32_of(&mut signer)?, u32_of(&mut signer)?);
        if (min, max) != (signed_min, signed_max) {
            return Err("signer SDK range not the signed one".into());
        }
        Ok((cert, min, max))
    }

    if sdk < 24 {
        return Err("Android too old for v2 signatures".into());
    }
    // size (8) | pairs | size (8) | magic (16)
    if block.len() < 32 || block[block.len() - 16..] != *SIGNING_BLOCK_MAGIC {
        return Err("not a signing block".into());
    }
    let head = u64::from_le_bytes(block[..8].try_into().unwrap());
    let foot = u64::from_le_bytes(block[block.len() - 24..block.len() - 16].try_into().unwrap());
    if head != foot || usize::try_from(head).ok().and_then(|h| h.checked_add(8)) != Some(block.len()) {
        return Err("signing block size does not match".into());
    }
    let mut pairs = &block[8..block.len() - 24];
    let mut seen = HashSet::new();
    let mut schemes = HashMap::new();
    while !pairs.is_empty() {
        let n = u64::from_le_bytes(take(&mut pairs, 8)?.try_into().unwrap());
        let n = usize::try_from(n).map_err(|_| "bad pair")?;
        let mut pair = take(&mut pairs, n)?;
        let id = u32_of(&mut pair)?;
        if !seen.insert(id) {
            return Err("a scheme appears twice".into());
        }
        if [SCHEME_V2, SCHEME_V3, SCHEME_V31].contains(&id) {
            schemes.insert(id, pair);
        }
    }
    let mut cert: Option<&[u8]> = None;
    let mut v3_applies = false;
    for id in [SCHEME_V2, SCHEME_V3, SCHEME_V31] {
        let Some(value) = schemes.get(&id) else { continue };
        let (c, min, max) = one_signer(value, id != SCHEME_V2)?;
        if cert.is_some_and(|other| other != c) {
            return Err("schemes signed with different certificates".into());
        }
        cert = Some(c);
        if id == SCHEME_V3 {
            v3_applies = sdk >= 28 && (min..=max).contains(&sdk);
        }
    }
    if !schemes.contains_key(&SCHEME_V2) && !v3_applies {
        return Err("no v2 or v3 signature this device checks".into());
    }
    let cert = cert.ok_or("no v2/v3 signature")?;
    Ok(Sha256::digest(cert).iter().map(|x| format!("{x:02x}")).collect())
}

/// The `adb shell` command that starts `start` of `package`.
fn start_command(start: Start, package: &str, port: u16, token: &str, extra: &str) -> String {
    let args = format!("--ei port {port} --es token {token} {extra}");
    match start {
        // NEW_TASK | NO_ANIMATION.
        Start::Activity(class) => format!("am start -W -f 0x10010000 -n {package}/{class} {args}"),
        // RECEIVER_FOREGROUND | INCLUDE_STOPPED_PACKAGES; to the user in front
        // only (am broadcast goes to every user by default).
        Start::Broadcast(class) => {
            format!("am broadcast -f 0x10000020 --user current -n {package}/{class} {args}")
        }
    }
    .trim_end()
    .to_string()
}

/// `am broadcast` output: did `CatchReceiver` take it?
pub fn catch_answered(text: &str) -> bool {
    !text.contains("Exception") && text.contains(CATCH_ANSWER)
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
        // Shared storage ignores case.
        let taken = taken_names(true, b"Foto.jpg\r\nfoto (1).JPG\n").unwrap();
        assert_eq!(unique_name(&taken, "foto.jpg"), "foto (2).jpg");
        assert_eq!(unique_name(&taken, "FOTO.JPG"), "FOTO (2).JPG");
        // A listing that failed writes nothing.
        assert!(taken_names(false, b"").is_err());
    }

    /// A flood of connections gets nothing; the app still gets in once one
    /// of them goes.
    #[tokio::test]
    async fn the_bridge_takes_a_few_connections_at_once() {
        let (etx, _erx) = mpsc::channel(8);
        let b = Bridge::start(etx).await.unwrap();
        let (token, _cmds) = b.open("SER", Vec::new()).unwrap();
        let port = b.port;
        let mut held = Vec::new();
        for _ in 0..MAX_CONNECTIONS {
            held.push(TcpStream::connect(("127.0.0.1", port)).await.unwrap());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        let hello = format!("{{\"t\":\"hello\",\"token\":\"{token}\"}}\n");
        let try_hello = || async {
            let s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            let (r, mut w) = s.into_split();
            let _ = w.write_all(hello.as_bytes()).await;
            tokio::time::timeout(Duration::from_secs(2), read_line(&mut BufReader::new(r))).await.unwrap()
        };
        assert!(try_hello().await.is_err(), "over the limit: closed");
        held.pop();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(try_hello().await.unwrap().contains("\"files\""));
    }

    #[test]
    fn names_are_made_safe_for_the_device() {
        assert_eq!(safe_name("Relatório: final?.pdf"), "Relatório_ final_.pdf");
        assert_eq!(safe_name(".bashrc"), "bashrc");
        assert_eq!(safe_name("..."), "file");
        assert_eq!(safe_name("a\nb"), "a_b");
        assert!(safe_name(&"é".repeat(300)).len() <= 200);
    }

    #[test]
    fn scanned_paths_are_encoded() {
        assert_eq!(
            file_uri("/sdcard/Download/a #1?50% é.pdf"),
            "file:///sdcard/Download/a%20%231%3F50%25%20%C3%A9.pdf"
        );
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
    fn only_known_certificates_name_an_app() {
        let a = "EA:46".repeat(16);
        let a_hex = "ea46".repeat(16);
        let built_in = (APK_PACKAGE, RELEASE_CERT_SHA256.unwrap().to_string());
        // Nothing given: Lume Connect with its built-in release certificate.
        assert_eq!(apk_targets(None, None), vec![built_in.clone()]);
        // The dev app only with the bench's opt-in, never as a fallback, after Lume Connect.
        assert_eq!(apk_targets(None, Some(&a)), vec![built_in.clone(), (DEV_APK_PACKAGE, a_hex.clone())]);
        // A given release certificate wins over the built-in one.
        assert_eq!(apk_targets(Some(&a), None), vec![(APK_PACKAGE, a_hex.clone())]);
        assert_eq!(apk_targets(Some("1"), Some("yes")), vec![built_in], "not a SHA-256: ignored");
    }

    fn pre(b: &[u8]) -> Vec<u8> {
        let mut v = (b.len() as u32).to_le_bytes().to_vec();
        v.extend_from_slice(b);
        v
    }

    /// A scheme value with `signers` signers of `cert`; v3 ones (with an SDK
    /// range) when `sdk` is given.
    fn scheme(cert: &[u8], signers: usize, sdk: Option<(u32, u32)>) -> Vec<u8> {
        let range = |(a, b): (u32, u32)| [a.to_le_bytes(), b.to_le_bytes()].concat();
        let mut signed = [pre(&pre(b"digest")), pre(&pre(cert))].concat();
        let mut signer = Vec::new();
        if let Some(r) = sdk {
            signed.extend(range(r));
            signed.extend(pre(b""));
            signer = [pre(&signed), range(r), pre(b"sigs"), pre(b"key")].concat();
        } else {
            signed.extend(pre(b""));
            signer.extend([pre(&signed), pre(b"sigs"), pre(b"key")].concat());
        }
        pre(&vec![pre(&signer); signers].concat())
    }

    fn pair(id: u32, v: Vec<u8>) -> Vec<u8> {
        let mut p = ((v.len() + 4) as u64).to_le_bytes().to_vec();
        p.extend_from_slice(&id.to_le_bytes());
        p.extend_from_slice(&v);
        p
    }

    fn block_of(pairs: Vec<u8>) -> Vec<u8> {
        let len = (pairs.len() + 24) as u64;
        [len.to_le_bytes().to_vec(), pairs, len.to_le_bytes().to_vec(), b"APK Sig Block 42".to_vec()].concat()
    }

    fn sha(b: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
    }

    /// An end record pointing at a central directory of `cd_len` bytes at
    /// `cd_at`, with `comment`.
    fn eocd(cd_at: u32, cd_len: u32, comment: &[u8]) -> Vec<u8> {
        let mut e = vec![0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 1, 0, 1, 0];
        e.extend_from_slice(&cd_len.to_le_bytes());
        e.extend_from_slice(&cd_at.to_le_bytes());
        e.extend_from_slice(&(comment.len() as u16).to_le_bytes());
        e.extend_from_slice(comment);
        e
    }

    const SDK: u32 = 34;

    /// A zip with an APK signing block built by hand: the certificate of its
    /// one signer is found.
    #[test]
    fn the_signing_certificate_is_read_from_the_apk() {
        let any = Some((24, u32::MAX));
        let both = block_of([pair(SCHEME_V2, scheme(b"lume", 1, None)), pair(SCHEME_V3, scheme(b"lume", 1, any))].concat());
        assert_eq!(signer_cert_sha256(&both, SDK).unwrap(), sha(b"lume"));
        let v2 = block_of(pair(SCHEME_V2, scheme(b"only", 1, None)));
        assert_eq!(signer_cert_sha256(&v2, SDK).unwrap(), sha(b"only"));
        let v3 = block_of(pair(SCHEME_V3, scheme(b"v3", 1, any)));
        assert_eq!(signer_cert_sha256(&v3, SDK).unwrap(), sha(b"v3"));
        // An unknown pair (padding, other data) is left alone.
        let padded = block_of([pair(0x4242_4242, vec![0; 8]), pair(SCHEME_V2, scheme(b"only", 1, None))].concat());
        assert_eq!(signer_cert_sha256(&padded, SDK).unwrap(), sha(b"only"));
        assert!(signer_cert_sha256(&block_of(pair(SCHEME_V2, scheme(b"x", 2, None))), SDK).is_err(), "two signers");
        assert!(signer_cert_sha256(&block_of(pair(0x42, scheme(b"x", 1, None))), SDK).is_err(), "v1 only");
        assert!(signer_cert_sha256(&v2, 23).is_err(), "Android without v2");
        assert!(signer_cert_sha256(&v2[..v2.len() - 30], SDK).is_err());

        // Placed in a zip: the footer and the end record lead to it.
        let entries = b"PK\x03\x04 some entries".to_vec();
        let cd = b"PK\x01\x02 central".to_vec();
        let cd_at = (entries.len() + v2.len()) as u32;
        let zip = [entries, v2.clone(), cd.clone(), eocd(cd_at, cd.len() as u32, b"")].concat();
        let cd_off = central_dir_offset(&zip, zip.len() as u64).unwrap();
        assert_eq!(cd_off, cd_at as u64);
        let foot = &zip[cd_off as usize - 24..cd_off as usize];
        let len = signing_block_len(foot).unwrap();
        let start = cd_off - len - 8;
        assert_eq!(&zip[start as usize..cd_off as usize], &v2[..]);
        assert!(signing_block_len(&[0u8; 24]).is_none());
        // Only the end of a larger file: offsets still from its start.
        let tail = &zip[10..];
        assert_eq!(central_dir_offset(tail, zip.len() as u64), Some(cd_at as u64));
    }

    /// B1, vector 1: an end record hidden in the zip comment, pointing at a
    /// signing block of someone else's certificate, is not the one taken.
    #[test]
    fn an_end_record_in_the_comment_is_not_taken() {
        let real = block_of(pair(SCHEME_V2, scheme(b"attacker", 1, None)));
        let fake = block_of(pair(SCHEME_V2, scheme(b"lume", 1, None)));
        let entries = [b"PK\x03\x04 data ".to_vec(), fake.clone(), b"PK\x01\x02 fake cd".to_vec()].concat();
        let fake_cd_at = (b"PK\x03\x04 data ".len() + fake.len()) as u32;
        let cd = b"PK\x01\x02 central".to_vec();
        let cd_at = (entries.len() + real.len()) as u32;
        // The fake record claims a comment that does not end at the end of the file.
        let comment = eocd(fake_cd_at, 9, b"")[..20].iter().copied().chain([5, 0]).collect::<Vec<u8>>();
        let zip = [entries, real, cd.clone(), eocd(cd_at, cd.len() as u32, &comment)].concat();
        assert_eq!(central_dir_offset(&zip, zip.len() as u64), Some(cd_at as u64));
        let foot = &zip[cd_at as usize - 24..cd_at as usize];
        let len = signing_block_len(foot).unwrap();
        let block = &zip[(cd_at as u64 - len - 8) as usize..cd_at as usize];
        assert_eq!(signer_cert_sha256(block, SDK).unwrap(), sha(b"attacker"));

        // An end record whose central directory does not end where it
        // begins is no end record at all.
        let zip = [b"PK\x03\x04 x".to_vec(), cd.clone(), eocd(3, cd.len() as u32, b"")].concat();
        assert_eq!(central_dir_offset(&zip, zip.len() as u64), None);
        // A comment running past the end: none either.
        let mut cut = [b"PK\x03\x04 x".to_vec(), cd.clone(), eocd(10, cd.len() as u32, b"abc")].concat();
        cut.truncate(cut.len() - 1);
        assert_eq!(central_dir_offset(&cut, cut.len() as u64), None);
    }

    /// B1, vector 2: a scheme twice (Android reads the first) is refused.
    #[test]
    fn a_scheme_twice_is_refused() {
        let twice = block_of([pair(SCHEME_V2, scheme(b"attacker", 1, None)), pair(SCHEME_V2, scheme(b"lume", 1, None))].concat());
        assert!(signer_cert_sha256(&twice, SDK).is_err());
        let any = Some((24, u32::MAX));
        let v3_twice = block_of(
            [pair(SCHEME_V2, scheme(b"lume", 1, None)), pair(SCHEME_V3, scheme(b"attacker", 1, any)), pair(SCHEME_V3, scheme(b"lume", 1, any))].concat(),
        );
        assert!(signer_cert_sha256(&v3_twice, SDK).is_err());
    }

    /// B1, vector 3: every scheme present must name the same certificate, and
    /// one Android checks must be there.
    #[test]
    fn every_scheme_names_the_same_certificate() {
        let any = Some((24, u32::MAX));
        // v3.1 alone: Android 12 ignores it.
        let v31 = block_of(pair(SCHEME_V31, scheme(b"lume", 1, Some((33, u32::MAX)))));
        assert!(signer_cert_sha256(&v31, SDK).is_err());
        // v3.1 of one certificate over a v2 of another.
        let split = block_of([pair(SCHEME_V2, scheme(b"attacker", 1, None)), pair(SCHEME_V31, scheme(b"lume", 1, any))].concat());
        assert!(signer_cert_sha256(&split, SDK).is_err());
        let split = block_of([pair(SCHEME_V2, scheme(b"lume", 1, None)), pair(SCHEME_V3, scheme(b"attacker", 1, any))].concat());
        assert!(signer_cert_sha256(&split, SDK).is_err());
        // A v3 for other SDK levels alone: Android would skip it.
        let other = block_of(pair(SCHEME_V3, scheme(b"lume", 1, Some((40, u32::MAX)))));
        assert!(signer_cert_sha256(&other, SDK).is_err());
        assert!(signer_cert_sha256(&block_of(pair(SCHEME_V3, scheme(b"lume", 1, any))), 27).is_err(), "no v3 before 28");
        // The same with a v2 of the same certificate: fine.
        let ok = block_of([pair(SCHEME_V2, scheme(b"lume", 1, None)), pair(SCHEME_V3, scheme(b"lume", 1, Some((40, u32::MAX))))].concat());
        assert_eq!(signer_cert_sha256(&ok, SDK).unwrap(), sha(b"lume"));
        let all = block_of(
            [pair(SCHEME_V2, scheme(b"lume", 1, None)), pair(SCHEME_V3, scheme(b"lume", 1, any)), pair(SCHEME_V31, scheme(b"lume", 1, any))].concat(),
        );
        assert_eq!(signer_cert_sha256(&all, SDK).unwrap(), sha(b"lume"));
    }

    /// The block's sizes and magic agree with each other.
    #[test]
    fn a_signing_block_is_whole() {
        let good = block_of(pair(SCHEME_V2, scheme(b"lume", 1, None)));
        let mut head = good.clone();
        head[0] ^= 1;
        assert!(signer_cert_sha256(&head, SDK).is_err(), "header size");
        let mut magic = good.clone();
        let n = magic.len();
        magic[n - 1] = b'3';
        assert!(signer_cert_sha256(&magic, SDK).is_err(), "magic");
        let mut longer = good.clone();
        longer.insert(8, 0);
        assert!(signer_cert_sha256(&longer, SDK).is_err(), "length");
    }

    #[test]
    fn only_plain_files_and_folders_within_limits_are_carried() {
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(format!("lume-carry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("ok/sub")).unwrap();
        std::fs::write(dir.join("ok/sub/a.txt"), b"abc").unwrap();
        std::fs::write(dir.join("f.txt"), b"12").unwrap();
        symlink(dir.join("f.txt"), dir.join("link.txt")).unwrap();
        std::fs::create_dir_all(dir.join("leaky")).unwrap();
        symlink("/etc", dir.join("leaky/etc")).unwrap();
        symlink("/proc/self", dir.join("proclink")).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(dir.join("fifo")).status().unwrap().success());
        std::fs::create_dir_all(dir.join("piped")).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(dir.join("piped/p")).status().unwrap().success());
        let names = |paths: &[String]| describe(paths).into_iter().map(|f| f.name).collect::<Vec<_>>();
        let p = |s: &str| dir.join(s).display().to_string();

        assert_eq!(names(&[p("f.txt"), p("ok")]), ["f.txt", "ok"]);
        let ok = describe(&[p("ok")]);
        assert_eq!((ok[0].size, ok[0].dir), (3, true), "a folder's size is its files'");
        for bad in [
            "f.txt".to_string(),                        // relative
            format!("{}/ok/../f.txt", dir.display()),    // ..
            p("link.txt"),                               // a symlink itself
            p("leaky"),                                  // a symlink inside a folder
            p("fifo"),                                   // special file
            p("piped"),                                  // special file inside
            "/proc/self/environ".into(),
            format!("{}/proclink/environ", dir.display()), // into /proc through a link
            "/sys/kernel/mm/transparent_hugepage/enabled".into(),
            "/dev/null".into(),
        ] {
            assert!(describe(std::slice::from_ref(&bad)).is_empty(), "{bad} was carried");
        }

        // Sizes: one file over the cap; the drag stops adding at the total.
        let sparse = |n: &str, len: u64| {
            std::fs::File::create(dir.join(n)).unwrap().set_len(len).unwrap();
            p(n)
        };
        assert!(describe(&[sparse("huge", MAX_FILE + 1)]).is_empty());
        let three = 3 << 30;
        let got = describe(&[sparse("a", three), sparse("b", three), sparse("c", three), p("f.txt")]);
        assert_eq!(got.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["a", "b", "f.txt"]);

        // Entries: a folder with too many is left out.
        std::fs::create_dir_all(dir.join("many")).unwrap();
        for i in 0..=MAX_FOLDER_ENTRIES {
            std::fs::write(dir.join(format!("many/{i}")), b"").unwrap();
        }
        assert!(describe(&[p("many")]).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The bridge serves the file described, no more than its size then, and
    /// nothing once another file has taken its path.
    #[tokio::test]
    async fn the_bridge_serves_the_file_that_was_dragged() {
        let (etx, _erx) = mpsc::channel(8);
        let b = Bridge::start(etx).await.unwrap();
        let dir = std::env::temp_dir().join(format!("lume-same-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"1234").unwrap();
        std::fs::write(dir.join("secret"), b"secret").unwrap();
        let files = describe(&[dir.join("a.txt").display().to_string()]);
        let (token, _cmds) = b.open("SER", files).unwrap();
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
        // Grown since: only what there was.
        use std::io::Write as _;
        std::fs::OpenOptions::new().append(true).open(dir.join("a.txt")).unwrap().write_all(b"5678").unwrap();
        assert_eq!(get(token.clone()).await, b"1234");
        // Replaced by a link to another file: nothing.
        std::fs::remove_file(dir.join("a.txt")).unwrap();
        std::os::unix::fs::symlink(dir.join("secret"), dir.join("a.txt")).unwrap();
        assert!(get(token.clone()).await.is_empty());
        // Replaced by a FIFO nobody writes: nothing, and at once (B3).
        std::fs::remove_file(dir.join("a.txt")).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(dir.join("a.txt")).status().unwrap().success());
        let got = tokio::time::timeout(Duration::from_secs(2), get(token)).await;
        assert!(got.expect("the bridge waited on a FIFO").is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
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

    /// A fake `adb` for one test: logs its arguments, answers `reverse tcp:0`
    /// with a port and `am broadcast` as an app with (`7`) or without (`0`) the
    /// receiver, per the `mode` file next to it.
    fn fake_adb(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("lume-fake-adb-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (bin, log, mode) = (dir.join("adb"), dir.join("log"), dir.join("mode"));
        std::fs::write(&mode, "7").unwrap();
        let script = format!(
            r#"#!/bin/sh
echo "$*" >> '{log}'
case "$*" in
  *"reverse --remove"*) exit 0 ;;
  *"reverse tcp:0 "*) echo 38123 ;;
  *"am broadcast"*)
    echo "Broadcasting: Intent {{ flg=0x10000020 cmp=x (has extras) }}"
    if [ "$(cat '{mode}')" = 7 ]; then echo 'Broadcast completed: result=7, data="lume-catch"'; else echo 'Broadcast completed: result=0'; fi ;;
  *"am start"*) echo "Starting: Intent {{ cmp=x }}"; echo "Status: ok" ;;
esac
"#,
            log = log.display(),
            mode = mode.display()
        );
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        (bin, log, mode)
    }

    async fn bridge_with(adb: &Path) -> Bridge {
        let (etx, _erx) = mpsc::channel(8);
        let mut b = Bridge::start_with(etx, Ttl { unclaimed: UNCLAIMED_TTL, max: SESSION_MAX }).await.unwrap();
        b.adb = adb.to_string_lossy().into();
        b.targets = Arc::new(vec![(APK_PACKAGE, "cert".to_string())]);
        // Signed right, as package_cert would say.
        b.trusted.lock().unwrap().insert(("SER".into(), APK_PACKAGE), Instant::now());
        b
    }

    fn log_of(log: &Path) -> Vec<String> {
        std::fs::read_to_string(log).unwrap_or_default().lines().map(str::to_string).collect()
    }

    /// `launch_catch` sends a broadcast to the receiver, for the user in front,
    /// never `am start`; an app without the receiver is not asked again soon.
    #[tokio::test]
    async fn the_catcher_goes_up_by_a_broadcast_not_an_activity() {
        let (adb, log, mode) = fake_adb("bcast");
        let b = bridge_with(&adb).await;
        let (t, _c) = b.open_catch("SER").unwrap();
        assert_eq!(b.launch_catch("SER", &t, crate::wire::Edge::Top).await, Ok(true));
        let seen = log_of(&log);
        assert_eq!(seen[0], format!("-s SER reverse tcp:0 tcp:{}", b.port));
        assert_eq!(
            seen[1],
            format!("-s SER shell am broadcast -f 0x10000020 --user current -n com.lume.connect/com.lume.connect.universal.CatchReceiver --ei port 38123 --es token {t} --es edge top")
        );
        assert!(!seen.iter().any(|l| l.contains("am start")));
        // An older app: unanswered, so no catcher, and not asked again for a while.
        std::fs::write(&mode, "0").unwrap();
        let (t2, _c2) = b.open_catch("SER").unwrap();
        assert_eq!(b.launch_catch("SER", &t2, crate::wire::Edge::Left).await, Ok(false));
        let (t3, _c3) = b.open_catch("SER").unwrap();
        assert_eq!(b.launch_catch("SER", &t3, crate::wire::Edge::Left).await, Ok(false));
        let broadcasts = log_of(&log).iter().filter(|l| l.contains("am broadcast")).count();
        assert_eq!(broadcasts, 2, "the old app was asked again: {:?}", log_of(&log));
        assert!(!log_of(&log).iter().any(|l| l.contains("am start")));
        // The drag to the device still goes by its activity.
        let (d, _dc) = b.open("SER", Vec::new()).unwrap();
        assert_eq!(b.launch("SER", &d).await, Ok(true));
        assert!(log_of(&log).last().unwrap().contains("shell am start -W -f 0x10010000 -n com.lume.connect/com.lume.connect.universal.DragActivity"));
        let _ = std::fs::remove_dir_all(adb.parent().unwrap());
    }

    /// A drag that ended before its catcher went up starts nothing; the tunnel
    /// of a device goes only when none of its sessions is left.
    #[tokio::test]
    async fn an_ended_drag_starts_nothing_and_keeps_a_newer_tunnel() {
        let (adb, log, _mode) = fake_adb("revoke");
        let b = bridge_with(&adb).await;
        let (t0, _c0) = b.open_catch("SER").unwrap();
        b.revoke(&t0);
        assert_eq!(b.launch_catch("SER", &t0, crate::wire::Edge::Top).await, Ok(false));
        assert!(log_of(&log).is_empty(), "{:?}", log_of(&log));

        let (t1, _c1) = b.open_catch("SER").unwrap();
        assert_eq!(b.launch_catch("SER", &t1, crate::wire::Edge::Top).await, Ok(true));
        let (t2, _c2) = b.open_catch("SER").unwrap();
        b.revoke(&t1);
        tokio::time::sleep(Duration::from_millis(300)).await;
        // t2 still uses the tunnel: it stays.
        assert!(!log_of(&log).iter().any(|l| l.contains("--remove")), "{:?}", log_of(&log));
        assert_eq!(b.reverse.lock().unwrap().get("SER"), Some(&38123));
        b.revoke(&t2);
        tokio::time::sleep(Duration::from_millis(300)).await;
        let removed: Vec<_> = log_of(&log).into_iter().filter(|l| l.contains("--remove")).collect();
        assert_eq!(removed, vec!["-s SER reverse --remove tcp:38123".to_string()]);
        assert!(b.reverse.lock().unwrap().get("SER").is_none());
        let _ = std::fs::remove_dir_all(adb.parent().unwrap());
    }

    /// A catcher whose drag ended before it said hello is let go quietly; a
    /// token never handed out is still refused.
    #[tokio::test]
    async fn a_late_hello_for_an_ended_catch_is_no_fault() {
        let (etx, _erx) = mpsc::channel(8);
        let b = Bridge::start(etx).await.unwrap();
        let (token, _cmds) = b.open_catch("SER").unwrap();
        b.revoke(&token);
        assert!(b.ended.lock().unwrap().contains(&token));
        // The late hello is Ok (no warning), a stranger is an error.
        let pair = || async {
            let l = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let port = l.local_addr().unwrap().port();
            let (c, s) = tokio::join!(TcpStream::connect(("127.0.0.1", port)), l.accept());
            (c.unwrap(), s.unwrap().0)
        };
        let (etx, _erx) = mpsc::channel(8);
        let (mut c, s) = pair().await;
        c.write_all(format!("{{\"t\":\"hello\",\"token\":\"{token}\"}}\n").as_bytes()).await.unwrap();
        assert_eq!(b.serve(s, etx.clone()).await, Ok(()));
        let (mut c, s) = pair().await;
        c.write_all(b"{\"t\":\"hello\",\"token\":\"00\"}\n").await.unwrap();
        assert_eq!(b.serve(s, etx).await, Err("unknown token".to_string()));
        // At most the last few are remembered.
        for _ in 0..RECENT_ENDED {
            let (t, _c) = b.open_catch("SER").unwrap();
            b.revoke(&t);
        }
        assert!(!b.ended.lock().unwrap().contains(&token));
        assert_eq!(b.ended.lock().unwrap().len(), RECENT_ENDED);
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

    /// B2: the daemon letting go of a drag (dropped on the device) leaves
    /// the copies running: the token lives until the app closes its control
    /// connection, or the maximum; an explicit close still ends it.
    #[tokio::test]
    async fn a_dropped_drag_keeps_its_copies_going() {
        let (etx, mut erx) = mpsc::channel(8);
        let ttl = Ttl {
            unclaimed: Duration::from_secs(5),
            max: Duration::from_secs(3),
        };
        let b = Bridge::start_with(etx, ttl).await.unwrap();
        let dir = std::env::temp_dir().join(format!("lume-keep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let big = dir.join("big.bin");
        std::fs::write(&big, vec![7u8; 64 << 20]).unwrap();
        let files = describe(&[big.display().to_string()]);
        let port = b.port;
        let hello = |token: String| async move {
            let s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            let (r, mut w) = s.into_split();
            let mut r = BufReader::new(r);
            w.write_all(format!("{{\"t\":\"hello\",\"token\":\"{token}\"}}\n").as_bytes()).await.unwrap();
            read_line(&mut r).await.unwrap();
            (r, w)
        };

        // The daemon drops its side mid-copy: the copy completes.
        let (token, cmds) = b.open("SER", files.clone()).unwrap();
        let (mut r, w) = hello(token.clone()).await;
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(format!("{{\"t\":\"get\",\"token\":\"{token}\",\"index\":0}}\n").as_bytes()).await.unwrap();
        let mut first = vec![0u8; 4096];
        s.read_exact(&mut first).await.unwrap();
        drop(cmds);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut rest = Vec::new();
        s.read_to_end(&mut rest).await.unwrap();
        assert_eq!(first.len() + rest.len(), 64 << 20, "the copy was cut");
        // Nothing was said to the app, and the token is still good.
        assert!(tokio::time::timeout(Duration::from_millis(100), read_line(&mut r)).await.is_err());
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(format!("{{\"t\":\"get\",\"token\":\"{token}\",\"index\":0}}\n").as_bytes()).await.unwrap();
        let mut one = [0u8; 1];
        s.read_exact(&mut one).await.unwrap();
        drop(s);
        // The app closing ends it.
        drop((r, w));
        let (_, tok, e) = tokio::time::timeout(Duration::from_secs(2), erx.recv()).await.unwrap().unwrap();
        assert!(tok == token && matches!(e, ApkEvent::Gone));
        assert!(!b.sessions.lock().unwrap().contains_key(&token));

        // An app that never closes: the maximum ends it.
        let (token, cmds) = b.open("SER", files.clone()).unwrap();
        let (mut r, _w) = hello(token.clone()).await;
        drop(cmds);
        let (_, tok, e) = tokio::time::timeout(Duration::from_secs(6), erx.recv()).await.unwrap().unwrap();
        assert!(tok == token && matches!(e, ApkEvent::Gone));
        assert!(read_line(&mut r).await.is_err(), "the connection closed");

        // An explicit close still closes at once.
        let (token, cmds) = b.open("SER", files).unwrap();
        let (mut r, _w) = hello(token.clone()).await;
        cmds.send(Cmd::Close).unwrap();
        assert_eq!(read_line(&mut r).await.unwrap(), "{\"t\":\"close\"}\n");
        let (_, tok, e) = tokio::time::timeout(Duration::from_millis(500), erx.recv()).await.unwrap().unwrap();
        assert!(tok == token && matches!(e, ApkEvent::Gone));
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
