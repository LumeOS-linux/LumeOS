//! The running service: compositor socket on one side, `adb` (the cable) or
//! the sealed channel to the Lume app (Wi-Fi, `net.rs`) on the other. The cable
//! is preferred; a change of way waits for the end of a visit that still works.
//!
//! Idle cost: with no linked device on the cable it waits on `adb
//! track-devices` and nothing else (no timer, no polling). With a device it
//! also waits on the compositor socket; timers exist only while something is
//! pending (coalesced motion, the placement gap, the keyboard grace period, a
//! compositor that is not up yet).

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::net::unix::OwnedWriteHalf;
use tokio::sync::{mpsc, oneshot, watch};
use tracing::{info, warn};

use crate::adb::{self, HidProc, UsbDevice};
use crate::bring::Inbox;
use crate::channel::{Inject, Status, ToDevice, Which};
use crate::config::{Config, DeviceLink, EdgeLink};
use crate::drop::{self as dropping, ApkEvent, Bridge, Cmd, FileMeta};
use crate::hid;
use crate::net;
use crate::pause;
use crate::peers;
use crate::session::{Controller, CORNER_GAP_MS, EDGE_GAP_MS, LinkParams, Out, SLAM, Side};
use crate::typist::{self, Layout, Typist};
use crate::wire::{self, BringOutcome, FromComp, LeaveReason, ToComp};

/// The keyboard device stays this long after a visit: going back and forth
/// does not recreate it, and Android's on-screen keyboard comes back after.
pub const KEYBOARD_GRACE: Duration = Duration::from_secs(10);
/// Lets Android open a new input device before the first report reaches it.
const REGISTER_DELAY_MS: u32 = 150;
const COMP_RETRY: Duration = Duration::from_secs(3);
/// `hid` runs on `app_process` (ART): it may take a while to fail. The edge
/// is armed only after this, without holding up the other devices.
const HID_SETTLE: Duration = Duration::from_millis(1500);
/// A keyboard device that failed to start is not retried sooner than this.
const KEYBOARD_RETRY: Duration = Duration::from_secs(2);
/// Events from the compositor waiting for the main loop. When `adb` stalls
/// the queue fills, the reader stops reading, the compositor's backlog grows
/// and it drops us past its own limit: memory stays bounded on both sides.
const INTERNAL_QUEUE: usize = 1024;
/// The device app has this long to end its drag before the button comes up
/// anyway.
const CANCEL_WAIT: Duration = Duration::from_millis(400);
/// Most files carried in one drag (the compositor sends at most as many).
const MAX_CARRY: usize = 512;
/// The catcher has this long to say it takes the drop before the button
/// comes up on the device anyway (then nothing is brought).
const TAKE_WAIT: Duration = Duration::from_millis(400);
/// A device whose app may not show the catcher (the user has not allowed
/// "display over other apps") is not asked again sooner than this.
const NO_OVERLAY_RETRY: Duration = Duration::from_secs(600);
/// Files brought from the device that no drop answered for this long after
/// they were complete go to Downloads (a compositor that ignores `Bring`).
const BRING_UNCLAIMED: Duration = Duration::from_secs(300);

#[derive(Debug, Clone)]
pub struct Options {
    /// Empty when there is no private runtime directory: then nothing connects.
    pub comp_socket: PathBuf,
    pub config: PathBuf,
    /// Executables accepted as the compositor besides `lume-comp`
    /// (`LUME_UNIVERSAL_COMP_EXE`, `:`-separated; for test benches).
    pub comp_exes: Vec<PathBuf>,
    /// The way without the cable. Without a key of the pair there is none.
    pub net: net::Options,
}

impl Default for Options {
    fn default() -> Self {
        // No fallback to a shared directory such as /tmp: whoever binds there
        // first would get the keystrokes.
        let rt = std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        Self {
            comp_socket: std::env::var_os("LUME_UNIVERSAL_SOCK")
                .map(PathBuf::from)
                .or_else(|| rt.map(|rt| rt.join("lume-universal.sock")))
                .unwrap_or_default(),
            config: crate::config::default_path(),
            comp_exes: std::env::var_os("LUME_UNIVERSAL_COMP_EXE")
                .map(|v| std::env::split_paths(&v).collect())
                .unwrap_or_default(),
            net: net::Options::from_env(),
        }
    }
}

/// The socket's other end must be our own user's `lume-comp`: anything else
/// could pose as the compositor and read what we send (or feed us events).
fn check_comp_peer(stream: &UnixStream, extra: &[PathBuf]) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let cred = stream.peer_cred().map_err(|e| e.to_string())?;
    let me = std::fs::metadata("/proc/self")
        .map_err(|e| e.to_string())?
        .uid();
    if cred.uid() != me {
        return Err(format!("peer uid {} is not ours", cred.uid()));
    }
    let pid = cred.pid().ok_or("peer pid unknown")?;
    let exe = std::fs::read_link(format!("/proc/{pid}/exe")).map_err(|e| format!("cannot see which program it is: {e}"))?;
    if comp_exe_allowed(&exe, extra) {
        Ok(())
    } else {
        Err(format!("peer {} is not lume-comp", exe.display()))
    }
}

fn comp_exe_allowed(exe: &std::path::Path, extra: &[PathBuf]) -> bool {
    // A compositor whose binary was replaced on disk while it runs (the new
    // one is installed for the next login) reads as `<path> (deleted)`:
    // still that path. Only that exact suffix; the uid check is unchanged.
    use std::os::unix::ffi::OsStrExt;
    let raw = exe.as_os_str().as_bytes();
    let exe = std::path::Path::new(std::ffi::OsStr::from_bytes(raw.strip_suffix(b" (deleted)").unwrap_or(raw)));
    extra.iter().any(|e| e == exe) || exe.file_name().is_some_and(|n| n == "lume-comp")
}

/// The compositor refused by [`check_comp_peer`], until one is accepted: it is asked again every
/// [`COMP_RETRY`], and the user is told once for each reason.
struct CompRefused {
    why: String,
    /// In a row, for that reason.
    times: u32,
    told: Arc<AtomicBool>,
}

/// One alone is not told: a compositor on its way out can look like it.
const REFUSED_BEFORE_TOLD: u32 = 2;

/// Counts a refusal; `tell` shows the text, and takes the flag back if it could not (at login the
/// notifications may come up later than this): the next refusal tries again.
fn comp_refused(last: &mut Option<CompRefused>, why: &str, tell: fn(String, Arc<AtomicBool>)) {
    if last.as_ref().is_none_or(|l| l.why != why) {
        *last = Some(CompRefused { why: why.to_string(), times: 0, told: Arc::default() });
    }
    let Some(l) = last else { return };
    l.times = l.times.saturating_add(1);
    if l.times >= REFUSED_BEFORE_TOLD && !l.told.swap(true, Ordering::Relaxed) {
        tell(refused_text(why), l.told.clone());
    }
}

fn refused_text(why: &str) -> String {
    format!(
        "The mouse and the keyboard cannot go to your devices: Lume did not trust the desktop it found ({why}). Sign out and in again; if it goes on, it needs fixing."
    )
}

enum Internal {
    /// Which devices the Sidecar sessions pause (serial → what they do),
    /// as check `seq` found with `adb`; and the Android names it read.
    Paused {
        seq: u64,
        map: std::collections::BTreeMap<String, String>,
        names: Vec<(String, String)>,
    },
    Size {
        serial: String,
        /// The [`Dev::life`] that asked.
        life: u64,
        size: Option<(u32, u32)>,
        /// Android's pointer speed setting, when it was asked for.
        speed: Option<i32>,
        /// Which Android it is, when that was.
        sdk: Option<u8>,
    },
    Comp(u64, FromComp),
    CompClosed(u64),
    /// `am start` of the drag activity answered: `Ok(false)` when the app is
    /// not there.
    Launched {
        serial: String,
        token: String,
        result: Result<bool, String>,
    },
    /// The same for the catcher of a drag on the device.
    CatchLaunched {
        serial: String,
        token: String,
        result: Result<bool, String>,
    },
    /// Pairing ids found for configured devices (serial → id).
    Peers(peers::Known),
    /// The desktop's keyboard layout, for devices that take text.
    Layout(Option<Layout>),
    /// Files of bring `id` were moved to Downloads.
    Saved { id: u32, names: Vec<String> },
}

/// The catcher on the device's facing edge, while a drag may be held there.
struct CatchLink {
    token: String,
    cmds: mpsc::UnboundedSender<Cmd>,
    /// The device's side it is up on.
    facing: wire::Edge,
}

impl CatchLink {
    fn close(self, bridge: Option<&Bridge>) {
        let _ = self.cmds.send(Cmd::Close);
        if let Some(b) = bridge {
            b.revoke(&self.token);
        }
    }
}

/// Files dragged on the device, on their way to a desktop drop.
struct Bring {
    serial: String,
    token: String,
    /// Kept so the catcher stays until its files are in; closed at the end.
    link: Option<CatchLink>,
    inbox: Option<std::sync::Arc<Inbox>>,
    /// Every file is in the inbox (since then).
    complete: Option<Instant>,
    failed: bool,
    /// The compositor's word on the desktop drag.
    ended: Option<BringOutcome>,
}

/// The device app's side of a carried drag.
struct ApkLink {
    token: String,
    cmds: mpsc::UnboundedSender<Cmd>,
    /// The button went down on it: from then on it may be dragging before
    /// it says so.
    pressed: bool,
    /// Its Android drag is on: the drop is its to handle.
    dragging: bool,
    /// Dropped while it was pressed but not yet dragging: whether the drop
    /// is its or goes to Download waits for its word (or this deadline).
    pending: Option<(Instant, Vec<FileMeta>)>,
}

/// How long a drop waits for the app to say whether it is dragging.
const PENDING_DROP_WAIT: Duration = Duration::from_secs(2);

/// Where a drop goes.
#[derive(Debug, PartialEq)]
enum DropRoute {
    /// The app's Android drag takes it.
    App,
    /// The app had the button but has not said it drags: wait for it.
    Wait,
    /// No app drag: `adb push` to Download.
    Download,
}

fn drop_route(apk: Option<&ApkLink>, on_device: bool) -> DropRoute {
    match apk {
        Some(a) if on_device && a.dragging => DropRoute::App,
        Some(a) if on_device && a.pressed => DropRoute::Wait,
        _ => DropRoute::Download,
    }
}

/// A cancel must reach the app (and be answered) before the button comes up
/// once the button went down on it, dragging or about to.
fn must_cancel(apk: Option<&ApkLink>) -> bool {
    apk.is_some_and(|a| a.pressed)
}

fn save_in_download(serial: &str, files: Vec<FileMeta>) {
    if files.is_empty() {
        return;
    }
    let serial = serial.to_string();
    tokio::spawn(async move {
        match dropping::save_to_downloads(&serial, &files).await {
            Ok(names) => info!(%serial, ?names, "saved in Download"),
            Err(why) => warn!(%serial, why, "could not save in Download"),
        }
    });
}

impl ApkLink {
    /// Nothing more for the app: it closes, and its token is revoked.
    fn close(self, bridge: Option<&Bridge>) {
        let _ = self.cmds.send(Cmd::Close);
        if let Some(b) = bridge {
            b.revoke(&self.token);
        }
    }
}

/// The way to a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Via {
    Usb,
    /// Connection `id` of the sealed channel. `touch`: its app makes touches
    /// and text of what it gets, not a mouse and a keyboard.
    Wifi { id: u64, touch: bool },
}

impl Via {
    fn name(self) -> &'static str {
        match self {
            Via::Usb => "usb",
            Via::Wifi { .. } => "wifi",
        }
    }
}

/// A paired device on the sealed channel.
struct NetDev {
    id: u64,
    tx: mpsc::Sender<ToDevice>,
    /// What it last said of itself.
    status: Option<Status>,
    /// Which Android it is, once it said.
    sdk: Option<u8>,
    /// Told that its cable is what is used ([`ToDevice::Rest`]).
    resting: bool,
}

/// One HID device on the phone, whichever way its reports go.
enum Hid {
    Adb(HidProc),
    /// `buttons`: pressed on it, as far as it was told.
    Net { which: Which, tx: mpsc::Sender<ToDevice>, gone: bool, buttons: u8 },
}

impl Hid {
    async fn open(link: &Path, serial: &str, which: Which) -> std::io::Result<Self> {
        let (name, product, descriptor) = match which {
            Which::Mouse => ("Lume Universal Mouse", hid::MOUSE_PRODUCT_ID, hid::MOUSE_DESCRIPTOR),
            Which::Keyboard => ("Lume Universal Keyboard", hid::KEYBOARD_PRODUCT_ID, hid::KEYBOARD_DESCRIPTOR),
        };
        let mut lines = hid::register_line(1, name, product, descriptor);
        lines.push_str(&hid::delay_line(1, REGISTER_DELAY_MS));
        match link {
            Path::Adb => HidProc::spawn(serial, &lines).await.map(Hid::Adb),
            Path::Net(tx) => {
                tx.try_send(ToDevice::HidOpen { which, lines }).map_err(std::io::Error::other)?;
                Ok(Hid::Net { which, tx: tx.clone(), gone: false, buttons: 0 })
            }
        }
    }

    async fn send(&mut self, line: String) -> std::io::Result<()> {
        match self {
            Hid::Adb(p) => p.send(&line).await,
            // Never waits: a device that far behind is not there any more.
            Hid::Net { which, tx, .. } => tx
                .try_send(ToDevice::HidLine { which: *which, line })
                .map_err(std::io::Error::other),
        }
    }

    /// `lines` is `r`, and what `hid` has to wait after it. By itself it is motion, of which
    /// what counts is where it ends.
    async fn mouse(&mut self, r: &hid::MouseReport, lines: String, alone: bool) -> std::io::Result<()> {
        let Hid::Net { tx, buttons, .. } = self else { return self.send(lines).await };
        let m = if alone && r.buttons == *buttons {
            ToDevice::Move { buttons: r.buttons, dx: r.dx.into(), dy: r.dy.into(), wheel: r.wheel.into(), pan: r.pan.into() }
        } else {
            *buttons = r.buttons;
            ToDevice::Press { buttons: r.buttons, lines }
        };
        tx.try_send(m).map_err(std::io::Error::other)
    }

    fn exited(&mut self) -> bool {
        match self {
            Hid::Adb(p) => p.exited(),
            Hid::Net { gone, tx, .. } => *gone || tx.is_closed(),
        }
    }

    async fn close(self) {
        match self {
            Hid::Adb(p) => p.close().await,
            Hid::Net { which, tx, .. } => {
                let _ = tx.try_send(ToDevice::HidClose { which });
            }
        }
    }
}

/// Where a new HID device of a phone is made.
enum Path {
    Adb,
    Net(mpsc::Sender<ToDevice>),
}

struct Dev {
    /// Which linking of this serial it is: an answer to an earlier one, over
    /// another cable or way, is stale.
    life: u64,
    via: Via,
    /// Its end of the sealed channel, when it is on that.
    net: Option<mpsc::Sender<ToDevice>>,
    /// Makes text of the keys for it (`Via::Wifi { touch: true }`).
    typist: Option<Typist>,
    /// Its links (compositor id, stretch of an edge): one or more.
    links: Vec<(u8, EdgeLink)>,
    serial: String,
    cfg: DeviceLink,
    ctl: Option<Controller>,
    mouse: Option<Hid>,
    keyboard: Option<Hid>,
    keyboard_grace: Option<Instant>,
    keyboard_retry: Option<Instant>,
    /// Mouse process started, waiting [`HID_SETTLE`] to see it stays up.
    starting: Option<Starting>,
    /// Pointer speed read from the device (used unless the config sets one).
    device_speed: Option<i32>,
    /// Which Android it is (`Build.VERSION.SDK_INT`), once known: they accelerate a mouse differently.
    sdk: Option<u8>,
    /// A click over there may have been on that very setting: read it again.
    speed_check: Option<Instant>,
    /// Its screen and speed are being asked with `adb`.
    asking: Asking,
    /// That question, ended with the device.
    question: Option<tokio::task::AbortHandle>,
    failed: bool,
    /// Paths of the drag the pointer carried, while the list comes in.
    carry_paths: Vec<String>,
    /// The carried files, until they are dropped.
    carry_files: Vec<FileMeta>,
    apk: Option<ApkLink>,
    catch: Option<CatchLink>,
    /// The app said it may not show the catcher: not asked until then.
    no_overlay: Option<Instant>,
    /// The desktop was told so once.
    no_overlay_told: bool,
}

/// One question at a time for each device: a cable that hangs `adb` must not
/// pile them up.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Asking {
    No,
    Out,
    /// Asked for once more meanwhile: what is out may answer from before.
    OutAndAgain,
}

struct Starting {
    proc: Hid,
    ctl: Controller,
    ready_at: Instant,
}

struct Daemon {
    opts: Options,
    t0: Instant,
    tx: mpsc::Sender<Internal>,
    comp: Option<(u64, OwnedWriteHalf)>,
    comp_gen: u64,
    comp_retry: Option<Instant>,
    comp_lost: bool,
    comp_refused: Option<CompRefused>,
    /// Shows a refusal. Another one only in tests.
    tell_refused: fn(String, Arc<AtomicBool>),
    devs: HashMap<String, Dev>,
    lives: u64,
    on_cable: Vec<UsbDevice>,
    /// Paired devices on the sealed channel, by pairing id.
    nets: HashMap<String, NetDev>,
    /// The echo of the visit under way over the cable ([`crate::rtt`]).
    cable_rtt: Option<(String, oneshot::Sender<()>)>,
    /// The pairing ids worth listening for.
    peers: watch::Sender<BTreeSet<String>>,
    /// A connection turned out dead, or a visit ended: which way each device
    /// goes is looked at again after this event.
    reroute: bool,
    layout: Layout,
    /// Pairing ids found for devices the configuration has none for.
    known: peers::Known,
    /// When to ask the paired devices again who they are, and after how long
    /// the next time.
    ask_peers: Option<Instant>,
    ask_left: u8,
    ask_wait: Duration,
    /// Started at the first carried drag.
    bridge: Option<Bridge>,
    apk_tx: mpsc::Sender<(String, String, ApkEvent)>,
    brings: HashMap<u32, Bring>,
    next_bring: u32,
    /// Devices in a Sidecar session: left alone until it ends (serial →
    /// what the session is, for the state file).
    paused: std::collections::BTreeMap<String, String>,
    /// While some device is paused: when to make sure its `lume-sidecar`
    /// still runs (a crash pokes nobody).
    pause_check: Option<Instant>,
    /// The configured devices and their modes, for the state file.
    cfg_devs: Vec<(String, crate::config::Mode, Option<String>)>,
    /// Pairing ids whose pause is to be taken back, until when, and who waits to hear of it.
    resume: HashMap<String, (Instant, Vec<Asked>)>,
    state: pause::StateFile,
    state_dirty: bool,
    /// The latest Sidecar check: an older one's answer is stale.
    sidecar_gen: u64,
    /// That check still waits for `adb`: a device that just came on the
    /// cable gets no mouse until it says whether it is paused.
    sidecar_pending: bool,
    /// A device on the cable was left out for that.
    deferred: bool,
    /// Android's names read for the Sidecar check, per serial on the cable.
    android_names: HashMap<String, String>,
    /// Off only in tests: no `adb` query is started.
    ask_adb: bool,
    /// The `adb` the screen and the speed are asked with.
    adb: String,
}

/// Asking the paired devices who they are: first wait (each next one twice as long), and how
/// many times. Then not until something changes: the configuration, the cable, or a device
/// coming online.
const ASK_PEERS: Duration = Duration::from_secs(20);
const ASK_TIMES: u8 = 5;

/// How often a pause is checked against a `lume-sidecar` that may be gone.
const PAUSE_CHECK: Duration = Duration::from_secs(5);
/// After a button comes up on the device, its pointer speed is read again this
/// much later: once the setting it may have changed is written.
const SPEED_CHECK: Duration = Duration::from_millis(400);
/// How long the first question about a device may take.
const FIRST_QUERY_WAIT: Duration = Duration::from_secs(30);

/// In `state.json`, of a device the person paused on itself. The desktop's own notice and Settings
/// go by these words.
const PAUSED_THERE: &str = "paused on the device";
/// What was asked of a device that is not there waits so long for it.
const RESUME_WAIT: Duration = Duration::from_secs(15);
/// Turned on here while it was away: its pause is taken back if it comes within this long.
const RESUME_LATER: Duration = Duration::from_secs(600);

/// Who asked, and gets the answer.
type Asked = oneshot::Sender<Result<(), String>>;

/// The way to the one that runs ([`run`]).
static RESUME: std::sync::OnceLock<mpsc::Sender<(String, Asked)>> = std::sync::OnceLock::new();

/// Takes back the pause the person made on the device `serial` (of the configuration). `Ok` once
/// the device says that it takes the pointer again.
pub async fn resume(serial: &str) -> Result<(), String> {
    let (tx, rx) = oneshot::channel();
    let to = RESUME.get().ok_or("Universal Control is not running")?;
    to.send((serial.to_string(), tx)).await.map_err(|_| "Universal Control is not running")?;
    match tokio::time::timeout(RESUME_WAIT, rx).await {
        Ok(Ok(said)) => said,
        _ => Err("the device did not answer".into()),
    }
}

/// Runs until the process ends. Until a device is linked in the
/// configuration it only waits for SIGHUP (nothing else runs, adb included).
pub async fn run(opts: Options) -> std::io::Result<()> {
    let mut hup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())?;
    let (ask_tx, mut asks) = mpsc::channel(8);
    let _ = RESUME.set(ask_tx);
    while !Config::load(&opts.config).is_ok_and(|c| !c.universal_links().is_empty()) {
        info!(config = %opts.config.display(), "no device linked: waiting for SIGHUP");
        hup.recv().await;
    }
    let (dev_tx, mut dev_rx) = mpsc::unbounded_channel();
    adb::track_devices(dev_tx);
    let (tx, mut rx) = mpsc::channel(INTERNAL_QUEUE);
    let (apk_tx, mut apk_rx) = mpsc::channel(64);
    let poke = bind_poke();
    let online = opts.net.online.clone();
    let (net_tx, mut net_rx) = mpsc::channel(64);
    let mut d = Daemon::new(opts, tx, apk_tx);
    let net = net::serve(d.opts.net.clone(), d.peers.subscribe(), net_tx);
    // Ends with this future: nothing listens on behalf of a daemon that is gone.
    let mut tasks = tokio::task::JoinSet::new();
    tasks.spawn(net);
    d.reload_peers();
    d.look_for_peers();
    d.check_sidecar().await;
    let mut poke_buf = [0u8; 64];
    info!(socket = %d.opts.comp_socket.display(), config = %d.opts.config.display(), "lume-universal ready");
    loop {
        let deadline = d.next_deadline();
        let sleep = async {
            match deadline {
                Some(t) => tokio::time::sleep_until(t.into()).await,
                None => std::future::pending().await,
            }
        };
        let poked = async {
            match &poke {
                Some(p) => p.recv(&mut poke_buf).await.ok(),
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            Some(list) = dev_rx.recv() => {
                // Whether a device is paused before it gets a mouse.
                // One that just came on the cable can say who it is.
                if list.iter().any(|n| !d.on_cable.iter().any(|o| o.serial == n.serial)) {
                    d.look_for_peers();
                }
                d.on_cable = list;
                d.check_sidecar().await;
                let list = std::mem::take(&mut d.on_cable);
                d.devices_changed(list).await;
            }
            Some(_) = poked => d.check_sidecar().await,
            Some(ev) = rx.recv() => d.internal(ev).await,
            Some(ev) = net_rx.recv() => d.net_event(ev).await,
            Some((serial, asked)) = asks.recv() => d.resume(&serial, asked),
            Some((serial, token, ev)) = apk_rx.recv() => d.apk_event(&serial, &token, ev).await,
            _ = sleep => d.tick().await,
            _ = hup.recv() => d.reload().await,
            () = online.notified() => d.look_for_peers(),
        }
        if std::mem::take(&mut d.comp_lost) {
            d.comp_closed().await;
        }
        if std::mem::take(&mut d.reroute) {
            let list = std::mem::take(&mut d.on_cable);
            d.devices_changed(list).await;
        }
        if std::mem::take(&mut d.state_dirty) {
            d.write_state();
        }
    }
}

/// The datagram socket `lume-sidecar` pokes when its sessions change.
fn bind_poke() -> Option<tokio::net::UnixDatagram> {
    let path = pause::poke_path()?;
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::remove_file(&path);
    match tokio::net::UnixDatagram::bind(&path) {
        Ok(s) => Some(s),
        Err(e) => {
            warn!(error = %e, "no poke socket: Sidecar sessions are seen only when the cable changes");
            None
        }
    }
}

impl Daemon {
    fn new(opts: Options, tx: mpsc::Sender<Internal>, apk_tx: mpsc::Sender<(String, String, ApkEvent)>) -> Self {
        let known_path = peers::path_beside(&opts.config);
        Daemon {
            opts,
            t0: Instant::now(),
            tx,
            comp: None,
            comp_gen: 0,
            comp_retry: None,
            comp_lost: false,
            comp_refused: None,
            tell_refused: notify_refused,
            devs: HashMap::new(),
            lives: 0,
            on_cable: Vec::new(),
            nets: HashMap::new(),
            cable_rtt: None,
            peers: watch::channel(BTreeSet::new()).0,
            reroute: false,
            layout: Layout::default(),
            known: peers::load(&known_path),
            ask_peers: None,
            ask_left: 0,
            ask_wait: ASK_PEERS,
            bridge: None,
            apk_tx,
            brings: HashMap::new(),
            next_bring: 0,
            paused: Default::default(),
            pause_check: None,
            cfg_devs: Vec::new(),
            resume: HashMap::new(),
            state: pause::StateFile::default(),
            state_dirty: true,
            sidecar_gen: 0,
            sidecar_pending: false,
            deferred: false,
            android_names: HashMap::new(),
            ask_adb: true,
            adb: adb::adb(),
        }
    }

    fn now(&self) -> Duration {
        self.t0.elapsed()
    }

    fn next_deadline(&self) -> Option<Instant> {
        let mut best = self.comp_retry;
        let mut take = |t: Instant| {
            best = Some(best.map_or(t, |b: Instant| b.min(t)));
        };
        if let Some(t) = self.pause_check {
            take(t);
        }
        if let Some(t) = self.ask_peers {
            take(t);
        }
        for d in self.devs.values() {
            if let Some(t) = d.ctl.as_ref().and_then(|c| c.deadline()) {
                take(self.t0 + t);
            }
            if let Some(t) = d.typist.as_ref().and_then(Typist::deadline) {
                take(self.t0 + t);
            }
            if let Some(t) = d.speed_check {
                take(t);
            }
            if let Some(t) = d.keyboard_grace {
                take(t);
            }
            if let Some(s) = &d.starting {
                take(s.ready_at);
            }
            if let Some((t, _)) = d.apk.as_ref().and_then(|a| a.pending.as_ref()) {
                take(*t);
            }
        }
        for b in self.brings.values() {
            if let (Some(t), None) = (b.complete, b.ended) {
                take(t + BRING_UNCLAIMED);
            }
        }
        best
    }

    /// Only what changed is redone: moving one device in Settings must not
    /// tear down the others. A device that failed gets a fresh try.
    async fn reload(&mut self) {
        info!("configuration reloaded");
        self.reload_peers();
        self.look_for_peers();
        let failed: Vec<String> = self
            .devs
            .iter()
            .filter(|(_, d)| d.failed)
            .map(|(s, _)| s.clone())
            .collect();
        for s in failed {
            self.drop_dev(&s).await;
        }
        // A device turned to Universal may be in a Sidecar session already.
        self.check_sidecar().await;
        let list = std::mem::take(&mut self.on_cable);
        self.devices_changed(list).await;
    }

    /// Reads the Sidecar sessions again. What is known without `adb` (the
    /// pairing id, the configured name, the model on the cable, a name read
    /// before) pauses at once; what `adb` has to tell (Android's name, the
    /// reverse) is read off the main loop, and only adds to the pause until
    /// it answers. An older check's answer is dropped.
    async fn check_sidecar(&mut self) {
        self.sidecar_gen += 1;
        let seq = self.sidecar_gen;
        let live = pause::live();
        if live.sessions.is_empty() {
            self.sidecar_pending = false;
            self.set_paused(Default::default()).await;
            return;
        }
        let cfg = self.load_config().unwrap_or_default();
        let idents: Vec<pause::Ident> = cfg
            .devices
            .iter()
            .filter(|d| d.mode == crate::config::Mode::Universal)
            .map(|d| pause::Ident {
                serial: d.serial.clone(),
                peer: d.peer().map(str::to_string),
                name: d.name.clone(),
                android_name: self.android_names.get(&d.serial).cloned(),
                model: self
                    .on_cable
                    .iter()
                    .find(|c| c.serial == d.serial)
                    .map(|c| c.model.clone())
                    .filter(|m| !m.is_empty()),
                ..pause::Ident::default()
            })
            .collect();
        let known = pause::paused(&idents, &live.sessions);
        if !pause::needs_adb(&idents, &live.sessions) {
            self.sidecar_pending = false;
            self.set_paused(known).await;
            return;
        }
        let mut early = self.paused.clone();
        early.extend(known.clone());
        self.sidecar_pending = true;
        self.set_paused(early).await;
        // Asked of every device on the cable with no pairing id that is not
        // matched already, all at once and both questions together: a hung
        // device costs one QUERY_WAIT (3 s), under PAUSE_CHECK.
        let ask: Vec<(usize, String, bool)> = if self.ask_adb {
            idents
                .iter()
                .enumerate()
                .filter(|(_, i)| {
                    i.peer.is_none() && !known.contains_key(&i.serial) && self.on_cable.iter().any(|c| c.serial == i.serial)
                })
                .map(|(n, i)| (n, i.serial.clone(), i.android_name.is_none()))
                .collect()
        } else {
            Vec::new()
        };
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let mut idents = idents;
            let reverse = format!("tcp:{}", live.port);
            let port = live.port;
            let asked: Vec<_> = ask
                .into_iter()
                .map(|(n, serial, want_name)| {
                    let reverse = reverse.clone();
                    tokio::spawn(async move {
                        let name = async {
                            if want_name {
                                adb::device_name(&serial).await
                            } else {
                                None
                            }
                        };
                        let rev = async { port != 0 && adb::reverse_list(&serial).await.iter().any(|r| r.split_whitespace().any(|t| t == reverse)) };
                        let (name, rev) = tokio::join!(name, rev);
                        (n, name, rev)
                    })
                })
                .collect();
            let mut names = Vec::new();
            for h in asked {
                let Ok((n, name, rev)) = h.await else {
                    continue;
                };
                let i = &mut idents[n];
                if let Some(name) = name {
                    names.push((i.serial.clone(), name.clone()));
                    i.android_name = Some(name);
                }
                i.reversed = rev;
            }
            let map = pause::paused(&idents, &live.sessions);
            let _ = tx.send(Internal::Paused { seq, map, names }).await;
        });
    }

    async fn set_paused(&mut self, paused: std::collections::BTreeMap<String, String>) {
        self.pause_check = (!paused.is_empty()).then(|| Instant::now() + PAUSE_CHECK);
        if paused == self.paused && !(self.deferred && !self.sidecar_pending) {
            return;
        }
        for (serial, what) in &paused {
            if !self.paused.contains_key(serial) {
                info!(%serial, %what, "in a Sidecar session: Universal Control paused for it");
            }
        }
        for serial in self.paused.keys() {
            if !paused.contains_key(serial) {
                info!(%serial, "Sidecar session over: Universal Control back for it");
            }
        }
        self.paused = paused;
        self.state_dirty = true;
        let list = std::mem::take(&mut self.on_cable);
        self.devices_changed(list).await;
    }

    /// `state.json` for Settings, when something in it changed.
    fn write_state(&mut self) {
        let now = self.state_rows();
        if let Some(st) = self.state.update(now, &self.known, pause::unix_now()) {
            pause::StateFile::write(&st);
        }
    }

    /// (serial, state, way, detail) of every configured device.
    fn state_rows(&self) -> Vec<(String, &'static str, &'static str, String)> {
        use crate::config::Mode;
        self.cfg_devs
            .iter()
            .map(|(serial, mode, peer)| {
                let net = peer.as_ref().and_then(|p| self.nets.get(p));
                let via = match self.devs.get(serial) {
                    Some(d) => d.via.name(),
                    None if self.on_cable.iter().any(|c| &c.serial == serial) => "usb",
                    None if net.is_some() => "wifi",
                    None => "",
                };
                let (state, detail) = if let Some(what) = self.paused.get(serial) {
                    ("paused_sidecar", what.clone())
                } else if *mode == Mode::Off {
                    ("off", String::new())
                } else if *mode == Mode::Sidecar {
                    ("off", "sidecar mode".to_string())
                } else {
                    match self.devs.get(serial) {
                        Some(d) if d.failed => ("error", "the device refused the mouse (hid)".to_string()),
                        // What Settings says of it is by these words.
                        Some(d) if d.ctl.is_some() && matches!(d.via, Via::Wifi { touch: true, .. }) => ("active", "touch only".to_string()),
                        Some(d) if d.ctl.is_some() => ("active", String::new()),
                        Some(_) => ("idle", "linking".to_string()),
                        None if net.and_then(|n| n.status).is_some_and(|s| s.inject == Inject::Paused) => {
                            ("idle", PAUSED_THERE.to_string())
                        }
                        None if via == "wifi" && net.is_some_and(|n| n.status.is_none_or(|s| s.inject == Inject::None)) => {
                            ("idle", "not allowed in the app".to_string())
                        }
                        None if via.is_empty() && peer.as_ref().is_some_and(|p| self.has_key(p)) => {
                            ("idle", "not reachable".to_string())
                        }
                        None if via.is_empty() => ("idle", "not on the cable".to_string()),
                        None => ("idle", "no link that crosses".to_string()),
                    }
                };
                (serial.clone(), state, via, detail)
            })
            .collect()
    }

    async fn devices_changed(&mut self, list: Vec<UsbDevice>) {
        let now = self.now();
        self.on_cable = list;
        self.deferred = false;
        let on_cable = &self.on_cable;
        self.android_names.retain(|s, _| on_cable.iter().any(|c| &c.serial == s));
        let cfg = self.load_config().unwrap_or_else(|e| {
            warn!(error = %e, "cannot read the configuration");
            Config::default()
        });
        let before = std::mem::replace(
            &mut self.cfg_devs,
            cfg.devices.iter().map(|d| (d.serial.clone(), d.mode, d.peer().map(str::to_string))).collect(),
        );
        self.turned_on(&before);
        self.state_dirty = true;
        let mut wanted: HashMap<String, (DeviceLink, Vec<(u8, EdgeLink)>)> = HashMap::new();
        let mut vias: HashMap<String, Via> = HashMap::new();
        for (id, d, l) in cfg.universal_links() {
            // In a Sidecar session: left alone until it ends.
            if self.paused.contains_key(&d.serial) {
                continue;
            }
            if let Some(via) = self.via_of(d) {
                vias.insert(d.serial.clone(), via);
                wanted.entry(d.serial.clone()).or_insert_with(|| (d.clone(), Vec::new())).1.push((id, l));
            }
        }
        let gone: Vec<String> = self
            .devs
            .iter()
            .filter(|(s, d)| {
                wanted.get(*s).is_none_or(|(l, _)| !same_session(l, &d.cfg))
                    // Another way now: at once if the one in use is gone, else
                    // when the visit is over ([`Self::visit_ended`]).
                    || vias.get(*s).is_some_and(|v| *v != d.via)
                        && !(d.ctl.as_ref().is_some_and(Controller::visiting) && self.way_works(d))
            })
            .map(|(s, _)| s.clone())
            .collect();
        for s in gone {
            self.drop_dev(&s).await;
        }
        // Moved, given or relieved of a link (Settings > Displays): the
        // device keeps its session, the compositor only gets the new links.
        // Every disarm before any arm: an id may pass from one device to
        // another.
        let (mut disarm, mut rearm, mut ended) = (Vec::new(), Vec::new(), Vec::new());
        for (serial, (l, links)) in &wanted {
            if let Some(d) = self.devs.get_mut(serial)
                && (d.cfg != *l || d.links != *links)
            {
                // Visited through a link that is gone or moved to another
                // edge: the compositor ends that visit (and its Leave may
                // name an id another device has now), so it ends here too.
                if let Some(c) = d.ctl.as_mut().filter(|c| c.visiting()) {
                    let by = c.entered();
                    let old = d.links.iter().find(|(id, _)| *id == by).map(|(_, l)| l);
                    let new = links.iter().find(|(id, _)| *id == by).map(|(_, l)| l);
                    let stays = matches!((old, new), (Some(o), Some(n)) if o.output == n.output && o.edge == n.edge);
                    if !stays {
                        ended.push((serial.clone(), c.leave(now)));
                    }
                }
                for (id, _) in &d.links {
                    if !links.iter().any(|(n, _)| n == id) {
                        disarm.push(ToComp::Disarm { link: *id });
                    }
                }
                d.cfg = l.clone();
                d.links = links.clone();
                let sides = sides_of(&d.cfg, &d.links);
                if let Some(c) = d.ctl.as_mut() {
                    c.set_links(sides.clone());
                }
                if let Some(s) = d.starting.as_mut() {
                    s.ctl.set_links(sides);
                }
                rearm.extend(arm_of(d));
            }
        }
        for (serial, outs) in ended {
            info!(%serial, "the link of the visit changed: visit over");
            self.visit_ended(&serial, outs).await;
        }
        for m in disarm.into_iter().chain(rearm) {
            self.send_comp(m).await;
        }
        for (serial, (cfg, links)) in wanted {
            if self.devs.contains_key(&serial) {
                continue;
            }
            // Whether it is in a Sidecar session is not known yet.
            if self.sidecar_pending {
                self.deferred = true;
                continue;
            }
            let at: Vec<String> = links.iter().map(|(id, l)| format!("{id}:{}/{}", l.output, l.edge)).collect();
            let via = vias[&serial];
            let net = cfg.peer().and_then(|p| self.nets.get(p)).filter(|_| via != Via::Usb).map(|n| n.tx.clone());
            info!(%serial, links = ?at, ?via, "device linked");
            if matches!(via, Via::Wifi { touch: true, .. }) {
                self.query_layout();
            }
            self.lives += 1;
            self.devs.insert(
                serial.clone(),
                Dev {
                    life: self.lives,
                    via,
                    net,
                    typist: None,
                    links,
                    serial: serial.clone(),
                    cfg,
                    ctl: None,
                    mouse: None,
                    keyboard: None,
                    keyboard_grace: None,
                    keyboard_retry: None,
                    starting: None,
                    device_speed: None,
                    sdk: None,
                    speed_check: None,
                    asking: Asking::No,
                    question: None,
                    failed: false,
                    carry_paths: Vec::new(),
                    carry_files: Vec::new(),
                    apk: None,
                    catch: None,
                    no_overlay: None,
                    no_overlay_told: false,
                },
            );
            self.query_size(&serial);
        }
        if !self.devs.is_empty() {
            self.ensure_comp().await;
        }
        self.rest_channels();
    }

    /// The sealed channel of a device that goes by its cable needs next to no
    /// signs of life.
    fn rest_channels(&mut self) {
        for (peer, n) in &mut self.nets {
            let rest = self.devs.values().any(|d| d.via == Via::Usb && d.cfg.peer() == Some(peer));
            if rest != n.resting && n.tx.try_send(ToDevice::Rest(rest)).is_ok() {
                n.resting = rest;
            }
        }
    }

    /// Screen size (rotation applied) and pointer speed: either may change
    /// while the device is on. Read-only `adb` commands, off the main loop.
    fn query_size(&mut self, serial: &str) {
        self.query(serial, true);
    }

    /// `speed` too: not on entering, where the device has the pointer to
    /// place, and what reaches it late there it accelerates.
    fn query(&mut self, serial: &str, speed: bool) {
        // On the sealed channel the device tells it by itself.
        if let Some(d) = self.devs.get(serial)
            && d.via != Via::Usb
        {
            if let Some((s, sdk)) = d.cfg.peer().and_then(|p| self.nets.get(p)).and_then(|n| Some((n.status?, n.sdk))) {
                let _ = self.tx.try_send(Internal::Size {
                    serial: serial.to_string(),
                    life: d.life,
                    size: Some((s.width as u32, s.height as u32)),
                    speed: s.speed.map(i32::from),
                    sdk,
                });
            }
            return;
        }
        if !self.ask_adb {
            return;
        }
        let Some(d) = self.devs.get_mut(serial) else {
            return;
        };
        if d.asking != Asking::No {
            d.asking = Asking::OutAndAgain;
            return;
        }
        d.asking = Asking::Out;
        // Not linked yet, nothing else asks again: one just plugged in may be slow.
        let wait = if d.ctl.is_some() || d.starting.is_some() { adb::QUERY_WAIT } else { FIRST_QUERY_WAIT };
        let (tx, adb, serial, life) = (self.tx.clone(), self.adb.clone(), serial.to_string(), d.life);
        let task = tokio::spawn(async move {
            let size = adb::display_size(&adb, &serial, wait).await;
            // One that did not answer is not waited for twice.
            let (speed, sdk) = if speed && size.is_some() { adb::pointer_speed(&adb, &serial, wait).await } else { (None, None) };
            let _ = tx.send(Internal::Size { serial, life, size, speed, sdk }).await;
        });
        d.question = Some(task.abort_handle());
    }

    /// The person wants the device `serial` on, whatever it was told there.
    fn resume(&mut self, serial: &str, asked: Asked) {
        let peer = match self.cfg_devs.iter().find(|(s, ..)| s == serial) {
            None => Err("no such device"),
            Some((_, _, None)) => Err("the device is not paired"),
            Some((_, _, Some(p))) => Ok(p.clone()),
        };
        match peer {
            Err(why) => drop(asked.send(Err(why.into()))),
            Ok(p) => {
                self.resume.entry(p.clone()).or_insert_with(|| (Instant::now(), Vec::new())).1.push(asked);
                self.want_on(p, RESUME_WAIT);
            }
        }
    }

    /// Turned on in the configuration, a device is to be on.
    fn turned_on(&mut self, before: &[(String, crate::config::Mode, Option<String>)]) {
        use crate::config::Mode;
        let on: Vec<String> = self
            .cfg_devs
            .iter()
            .filter(|(s, m, _)| *m == Mode::Universal && before.iter().any(|(b, was, _)| b == s && *was == Mode::Off))
            .filter_map(|(.., p)| p.clone())
            .collect();
        for p in on {
            self.want_on(p, RESUME_LATER);
        }
    }

    fn want_on(&mut self, peer: String, wait: Duration) {
        let until = Instant::now() + wait;
        let e = self.resume.entry(peer.clone()).or_insert_with(|| (until, Vec::new()));
        e.0 = e.0.max(until);
        self.resume_of(&peer);
    }

    /// Asks it of a device that says it is paused; one that is not has done it.
    fn resume_of(&mut self, peer: &str) {
        let Some(n) = self.nets.get(peer) else { return };
        let (Some(s), Some((until, _))) = (n.status, self.resume.get(peer)) else { return };
        if s.inject == Inject::Paused && Instant::now() < *until {
            let _ = n.tx.try_send(ToDevice::Resume);
        } else if let Some((_, asked)) = self.resume.remove(peer)
            && s.inject != Inject::Paused
        {
            asked.into_iter().for_each(|a| drop(a.send(Ok(()))));
        }
    }

    /// The person paused it on the device, which said so on the sealed channel.
    fn paused_there(&self, cfg: &DeviceLink) -> bool {
        let net = cfg.peer().and_then(|p| self.nets.get(p));
        net.and_then(|n| n.status).is_some_and(|s| s.inject == Inject::Paused)
    }

    /// The way `cfg`'s device is reached now: the cable first.
    fn via_of(&self, cfg: &DeviceLink) -> Option<Via> {
        if self.paused_there(cfg) {
            return None;
        }
        if self.on_cable.iter().any(|c| c.serial == cfg.serial) {
            return Some(Via::Usb);
        }
        let net = self.nets.get(cfg.peer()?)?;
        let touch = match net.status?.inject {
            Inject::None | Inject::Paused => return None,
            Inject::Touch => true,
            Inject::Hid => false,
        };
        Some(Via::Wifi { id: net.id, touch })
    }

    /// Whether the way `d` uses still takes events, preferred or not.
    fn way_works(&self, d: &Dev) -> bool {
        if self.paused_there(&d.cfg) {
            return false;
        }
        match d.via {
            Via::Usb => self.on_cable.iter().any(|c| c.serial == d.serial),
            Via::Wifi { id, .. } => d
                .cfg
                .peer()
                .and_then(|p| self.nets.get(p))
                .is_some_and(|n| n.id == id && n.status.is_some_and(|s| s.inject != Inject::None)),
        }
    }

    /// The configuration, with the pairing ids found since.
    fn load_config(&self) -> std::io::Result<Config> {
        let mut cfg = Config::load(&self.opts.config)?;
        let taken: BTreeSet<String> = cfg.devices.iter().filter_map(|d| d.peer().map(str::to_string)).collect();
        for d in &mut cfg.devices {
            if d.peer().is_none() {
                d.peer = self.known.get(&d.serial).filter(|p| !taken.contains(*p)).cloned();
            }
        }
        Ok(cfg)
    }

    /// Whether that device can come without the cable at all.
    fn has_key(&self, peer: &str) -> bool {
        self.opts.net.keys.as_ref().is_some_and(|k| k.key(peer).is_some())
    }

    /// Whether some device in use has no pairing id: then who it is is asked,
    /// now and, while nobody answers, [`ASK_TIMES`] in all.
    fn look_for_peers(&mut self) {
        self.ask_wait = ASK_PEERS;
        self.ask_left = ASK_TIMES;
        self.ask_peers = (self.opts.net.keys.is_some() && !self.nameless().is_empty()).then(Instant::now);
    }

    fn nameless(&self) -> Vec<String> {
        let cfg = self.load_config().unwrap_or_default();
        let mut out: Vec<String> = cfg
            .universal_links()
            .iter()
            .filter(|(_, d, _)| d.peer().is_none())
            .map(|(_, d, _)| d.serial.clone())
            .collect();
        out.dedup();
        out
    }

    fn ask_paired(&mut self) {
        let nameless = self.nameless();
        if nameless.is_empty() {
            return;
        }
        self.ask_left = self.ask_left.saturating_sub(1);
        self.ask_peers = (self.ask_left > 0).then(|| Instant::now() + self.ask_wait);
        self.ask_wait *= 2;
        let cfg = self.load_config().unwrap_or_default();
        let taken: BTreeSet<String> = cfg.devices.iter().filter_map(|d| d.peer().map(str::to_string)).collect();
        let (cable, away): (Vec<String>, Vec<String>) =
            nameless.into_iter().partition(|s| self.on_cable.iter().any(|c| &c.serial == s));
        let (tx, lumed, ask_adb) = (self.tx.clone(), self.opts.net.lumed.clone(), self.ask_adb);
        tokio::spawn(async move {
            let mut found = peers::Known::new();
            for s in cable.iter().filter(|_| ask_adb) {
                if let Some(id) = peers::ask_app(s).await {
                    found.insert(s.clone(), id);
                }
            }
            let left = away.iter().chain(&cable).any(|s| !found.contains_key(s));
            if left {
                let all = peers::ask_paired(&lumed, &taken).await;
                found.extend(all.into_iter().filter(|(s, _)| away.contains(s) || cable.contains(s)));
            }
            if !found.is_empty() {
                let _ = tx.send(Internal::Peers(found)).await;
            }
        });
    }

    fn peers_found(&mut self, found: peers::Known) {
        info!(?found, "paired devices matched to their serials");
        self.known.extend(found);
        let path = peers::path_beside(&self.opts.config);
        if let Err(e) = peers::save(&path, &self.known) {
            warn!(error = %e, "cannot keep who the devices are");
        }
        if self.nameless().is_empty() {
            self.ask_peers = None;
        }
        self.reload_peers();
        self.state_dirty = true;
        self.reroute = true;
    }

    /// Who to listen for: the paired devices that sit beyond some edge.
    fn reload_peers(&self) {
        let cfg = self.load_config().unwrap_or_default();
        let peers: BTreeSet<String> = cfg
            .universal_links()
            .iter()
            .filter_map(|(_, d, _)| d.peer().map(str::to_string))
            .collect();
        self.peers.send_if_modified(|p| {
            let changed = *p != peers;
            *p = peers;
            changed
        });
    }

    /// The layout may have changed since the last visit: read off the main loop.
    fn query_layout(&self) {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.blocking_send(Internal::Layout(typist::session_layout()));
        });
    }

    async fn net_event(&mut self, ev: net::Event) {
        self.state_dirty = true;
        match ev {
            net::Event::Up { peer, id, tx } => {
                // A newer connection of the same device replaces the older.
                self.nets.insert(peer, NetDev { id, tx, status: None, sdk: None, resting: false });
            }
            net::Event::Status { peer, id, status } => {
                let Some(n) = self.nets.get_mut(&peer).filter(|n| n.id == id) else {
                    return;
                };
                n.status = Some(status);
                self.resume_of(&peer);
                self.query_sizes_over(&peer, id);
            }
            net::Event::Android { peer, id, sdk } => {
                let Some(n) = self.nets.get_mut(&peer).filter(|n| n.id == id) else {
                    return;
                };
                n.sdk = Some(sdk);
                self.query_sizes_over(&peer, id);
            }
            net::Event::HidGone { peer, id, which } => {
                let hit = self
                    .devs
                    .values_mut()
                    .find(|d| d.cfg.peer() == Some(&peer) && matches!(d.via, Via::Wifi { id: i, .. } if i == id));
                let Some(d) = hit else {
                    return;
                };
                match which {
                    Which::Keyboard => {
                        d.keyboard = None;
                        if let Some(c) = d.ctl.as_mut() {
                            c.keyboard_gone();
                        }
                    }
                    Which::Mouse => {
                        // Still settling: `exited` says it. In use: the device
                        // is unlinked, and says so itself by its next status.
                        if let Some(Starting { proc: Hid::Net { gone, .. }, .. }) = d.starting.as_mut() {
                            *gone = true;
                        } else {
                            let serial = d.serial.clone();
                            self.unlink_broken(&serial).await;
                        }
                    }
                }
                return;
            }
            net::Event::Down { peer, id } => {
                if self.nets.get(&peer).is_some_and(|n| n.id == id) {
                    self.nets.remove(&peer);
                }
            }
        }
        self.reroute = true;
    }

    /// What the devices on connection `id` said of themselves is to be looked at.
    fn query_sizes_over(&mut self, peer: &str, id: u64) {
        let serials: Vec<String> = self
            .devs
            .values()
            .filter(|d| d.cfg.peer() == Some(peer) && matches!(d.via, Via::Wifi { id: i, .. } if i == id))
            .map(|d| d.serial.clone())
            .collect();
        for s in serials {
            self.query_size(&s);
        }
    }

    /// Says something to a device on the sealed channel; `false` when it is
    /// not taking anything (the connection is then given up).
    fn tell(&mut self, serial: &str, m: ToDevice) -> bool {
        let Some(d) = self.devs.get(serial) else {
            return true;
        };
        let Some(tx) = &d.net else {
            return true;
        };
        if tx.try_send(m).is_ok() {
            return true;
        }
        warn!(%serial, "the sealed channel is stuck or gone");
        if let Some(p) = d.cfg.peer().map(str::to_string)
            && let Via::Wifi { id, .. } = d.via
            && self.nets.get(&p).is_some_and(|n| n.id == id)
        {
            self.nets.remove(&p);
        }
        self.reroute = true;
        false
    }

    async fn drop_dev(&mut self, serial: &str) {
        let Some(mut d) = self.devs.remove(serial) else {
            return;
        };
        info!(%serial, "device unlinked");
        if let Some(q) = d.question.take() {
            q.abort();
        }
        self.cable_rtt.take_if(|(s, _)| s == serial);
        self.state_dirty = true;
        if d.ctl.as_ref().is_some_and(Controller::visiting)
            && let Some(tx) = &d.net
        {
            for m in d.typist.as_mut().map(Typist::release).into_iter().flatten().chain([ToDevice::Leave]) {
                let _ = tx.try_send(m);
            }
        }
        for (link, _) in &d.links {
            self.send_comp(ToComp::Disarm { link: *link }).await;
        }
        if let Some(c) = d.catch.take() {
            c.close(self.bridge.as_ref());
        }
        if let Some(b) = &self.bridge {
            b.forget_device(serial);
        }
        if let Some(k) = d.keyboard.take() {
            k.close().await;
        }
        if let Some(m) = d.mouse.take() {
            m.close().await;
        }
        if let Some(s) = d.starting.take() {
            s.proc.close().await;
        }
    }

    async fn ensure_comp(&mut self) {
        if self.comp.is_some() {
            return;
        }
        if self.opts.comp_socket.as_os_str().is_empty() {
            warn!("XDG_RUNTIME_DIR is not set: not connecting to the compositor");
            return;
        }
        let stream = match UnixStream::connect(&self.opts.comp_socket).await {
            Ok(stream) => match check_comp_peer(&stream, &self.opts.comp_exes) {
                Ok(()) => Ok(stream),
                Err(why) => {
                    warn!(why, "refusing the compositor socket");
                    comp_refused(&mut self.comp_refused, &why, self.tell_refused);
                    Err(())
                }
            },
            Err(_) => Err(()),
        };
        match stream {
            Ok(stream) => {
                self.comp_retry = None;
                self.comp_refused = None;
                self.comp_gen += 1;
                let gen_ = self.comp_gen;
                let (mut r, w) = stream.into_split();
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::with_capacity(4096);
                    let mut chunk = [0u8; 4096];
                    loop {
                        let n = match r.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => n,
                        };
                        buf.extend_from_slice(&chunk[..n]);
                        let Ok(frames) = wire::split_frames(&mut buf) else {
                            break;
                        };
                        for (k, p) in frames {
                            if let Some(m) = FromComp::decode(k, &p)
                                && tx.send(Internal::Comp(gen_, m)).await.is_err()
                            {
                                return;
                            }
                        }
                    }
                    let _ = tx.send(Internal::CompClosed(gen_)).await;
                });
                self.comp = Some((gen_, w));
                info!("connected to the compositor");
                let arms: Vec<ToComp> = self.devs.values().flat_map(arm_of).collect();
                for a in arms {
                    self.send_comp(a).await;
                }
            }
            Err(_) => {
                self.comp_retry = Some(Instant::now() + COMP_RETRY);
            }
        }
    }

    async fn send_comp(&mut self, m: ToComp) {
        let Some((_, w)) = self.comp.as_mut() else {
            return;
        };
        let mut buf = Vec::with_capacity(32);
        m.encode(&mut buf);
        if w.write_all(&buf).await.is_err() {
            // Handled by the main loop (comp_closed sends too: no recursion).
            self.comp_lost = true;
        }
    }

    async fn comp_closed(&mut self) {
        if self.comp.take().is_none() {
            return;
        }
        warn!("compositor connection lost");
        // No app can get their list now (the compositor fails the reads
        // waiting for it): kept in Downloads once complete.
        let ids: Vec<u32> = self.brings.keys().copied().collect();
        for id in ids {
            self.bring_ended(id, BringOutcome::Nobody);
        }
        let now = self.now();
        let serials: Vec<String> = self.devs.keys().cloned().collect();
        for s in serials {
            let (visited, outs) = match self.devs.get_mut(&s).and_then(|d| d.ctl.as_mut()) {
                Some(c) => (c.visiting(), c.leave(now)),
                None => continue,
            };
            if visited {
                self.visit_ended(&s, outs).await;
            } else {
                self.apply(&s, outs).await;
            }
        }
        if !self.devs.is_empty() {
            self.comp_retry = Some(Instant::now() + COMP_RETRY);
        }
    }

    async fn internal(&mut self, ev: Internal) {
        match ev {
            Internal::Size {
                serial,
                life,
                size,
                speed,
                sdk,
            } => {
                // Asked by a linking that is over: it says nothing of this one.
                let Some(d) = self.devs.get_mut(&serial).filter(|d| d.life == life) else {
                    return;
                };
                let again = std::mem::replace(&mut d.asking, Asking::No) == Asking::OutAndAgain;
                d.sdk = sdk.or(d.sdk);
                self.size_known(&serial, size, speed).await;
                // Not at once: a visit may have just begun.
                if again && let Some(d) = self.devs.get_mut(&serial) {
                    d.speed_check.get_or_insert(Instant::now() + SPEED_CHECK);
                }
            }
            Internal::Paused { seq, map, names } => {
                if seq != self.sidecar_gen {
                    return;
                }
                self.android_names.extend(names);
                self.sidecar_pending = false;
                self.set_paused(map).await;
            }
            Internal::CompClosed(g) => {
                if self.comp.as_ref().is_some_and(|(cg, _)| *cg == g) {
                    self.comp_closed().await;
                }
            }
            Internal::Comp(g, m) => {
                if self.comp.as_ref().is_some_and(|(cg, _)| *cg == g) {
                    self.from_comp(m).await;
                }
            }
            Internal::Launched {
                serial,
                token,
                result,
            } => {
                let Some(d) = self.devs.get_mut(&serial) else {
                    return;
                };
                if d.apk.as_ref().is_none_or(|a| a.token != token) {
                    return;
                }
                match result {
                    Ok(true) => info!(%serial, "drag handed to Lume Connect on the device"),
                    Ok(false) => {
                        info!(%serial, "Lume Connect drag support not on the device: the drop goes to Download");
                        if let Some(a) = d.apk.take() {
                            a.close(self.bridge.as_ref());
                        }
                    }
                    Err(why) => {
                        warn!(%serial, why, "cannot start the drag on the device: the drop goes to Download");
                        if let Some(a) = d.apk.take() {
                            a.close(self.bridge.as_ref());
                        }
                    }
                }
            }
            Internal::CatchLaunched {
                serial,
                token,
                result,
            } => {
                let Some(d) = self.devs.get_mut(&serial) else {
                    return;
                };
                if d.catch.as_ref().is_none_or(|c| c.token != token) {
                    return;
                }
                if !matches!(result, Ok(true)) {
                    info!(%serial, ?result, "no catcher on the device: its drags stay there");
                    if let Some(c) = d.catch.take() {
                        c.close(self.bridge.as_ref());
                    }
                }
            }
            Internal::Peers(found) => self.peers_found(found),
            Internal::Layout(l) => {
                // None: no compositor to ask now; the last one known stays.
                let Some(l) = l else {
                    return;
                };
                if l != self.layout {
                    self.layout = l;
                    // Not under a visit: a key may be down on the old one.
                    for d in self.devs.values_mut() {
                        if d.ctl.as_ref().is_none_or(|c| !c.visiting()) {
                            d.typist = None;
                        }
                    }
                }
            }
            Internal::Saved { id, names } => {
                info!(id, ?names, "files from the device saved in Downloads");
                notify_saved(&names);
            }
        }
    }

    /// A drag held on the device: its catcher goes up on the facing edge.
    async fn catch_up(&mut self, serial: &str) {
        let apk = std::env::var("LUME_UNIVERSAL_APK").map_or(true, |v| v != "0");
        let Some(d) = self.devs.get(serial) else {
            return;
        };
        // Files go over the cable only, so far.
        if !apk || d.via != Via::Usb || d.no_overlay.is_some_and(|t| Instant::now() < t) {
            return;
        }
        // On the side of the link in use: the one the pointer came in by,
        // or the one a drag went over to.
        let Some(facing) = d.ctl.as_ref().map(|c| c.link().1.facing()) else {
            return;
        };
        match d.catch.as_ref() {
            Some(c) if c.facing == facing => return,
            Some(_) => self.catch_down(serial),
            None => {}
        }
        if self.bridge.is_none() {
            match Bridge::start(self.apk_tx.clone()).await {
                Ok(b) => self.bridge = Some(b),
                Err(e) => {
                    warn!(error = %e, "drag bridge not available");
                    return;
                }
            }
        }
        let Some(bridge) = self.bridge.clone() else {
            return;
        };
        let Ok((token, cmds)) = bridge.open_catch(serial) else {
            return;
        };
        if let Some(d) = self.devs.get_mut(serial) {
            d.catch = Some(CatchLink {
                token: token.clone(),
                cmds,
                facing,
            });
        }
        let (tx, serial) = (self.tx.clone(), serial.to_string());
        tokio::spawn(async move {
            let result = bridge.launch_catch(&serial, &token, facing).await;
            let _ = tx
                .send(Internal::CatchLaunched {
                    serial,
                    token,
                    result,
                })
                .await;
        });
    }

    /// The visit of `serial` is over (`outs`: its controller's leave): its
    /// drag is cancelled first (in apply), then forgotten.
    async fn visit_ended(&mut self, serial: &str, outs: Vec<Out>) {
        self.cable_rtt.take_if(|(s, _)| s == serial);
        // The device may have rotated meanwhile. What a click would ask is asked here.
        if let Some(d) = self.devs.get_mut(serial) {
            d.speed_check = None;
        }
        self.query_size(serial);
        self.apply(serial, outs).await;
        let up = self.devs.get_mut(serial).and_then(|d| d.typist.as_mut()).map(Typist::release);
        for m in up.into_iter().flatten().chain([ToDevice::Leave]) {
            self.tell(serial, m);
        }
        self.carry_reset(serial);
        self.catch_down(serial);
        // A better way may have come meanwhile.
        self.reroute = true;
    }

    /// Times a visit over the cable, when asked to.
    fn measure_cable(&mut self, serial: &str) {
        let usb = self.devs.get(serial).is_some_and(|d| d.via == Via::Usb && d.ctl.is_some());
        self.cable_rtt = (usb && std::env::var(crate::rtt::CABLE_VAR).is_ok_and(|v| v == "1"))
            .then(|| (serial.to_string(), crate::rtt::cable(adb::adb(), serial, net::VISIT_PING)));
    }

    fn catch_down(&mut self, serial: &str) {
        if let Some(c) = self.devs.get_mut(serial).and_then(|d| d.catch.take()) {
            c.close(self.bridge.as_ref());
        }
    }

    /// Events of a bring's catch session.
    async fn bring_event(&mut self, id: u32, ev: ApkEvent) {
        let Some(b) = self.brings.get_mut(&id) else {
            return;
        };
        match ev {
            ApkEvent::Offered(inbox) => {
                info!(serial = %b.serial, id, files = inbox.names.len(), "files coming from the device");
                b.inbox = Some(inbox);
            }
            ApkEvent::Complete => {
                b.complete = Some(Instant::now());
                let dir = b.inbox.as_ref().map(|i| i.dir.to_string_lossy().into_owned());
                if let Some(l) = b.link.take() {
                    l.close(self.bridge.as_ref());
                }
                match (b.ended, dir) {
                    (Some(o), _) if o != BringOutcome::Taken => self.bring_ended(id, o),
                    (_, Some(dir)) if dir.len() <= wire::MAX_BRING_DIR => {
                        info!(id, "files from the device complete");
                        self.send_comp(ToComp::BringReady { id, dir }).await;
                        if self.brings.get(&id).is_some_and(|b| b.ended == Some(BringOutcome::Taken)) {
                            self.brings.remove(&id);
                        }
                    }
                    _ => {
                        self.send_comp(ToComp::BringFailed { id }).await;
                        self.bring_ended(id, BringOutcome::Nobody);
                    }
                }
            }
            ApkEvent::Failed(why) => self.bring_failed(id, &why).await,
            ApkEvent::Gone => self.bring_failed(id, "the app went away").await,
            _ => {}
        }
    }

    /// The files of bring `id` will not come (once complete, nothing changes).
    async fn bring_failed(&mut self, id: u32, why: &str) {
        let Some(b) = self.brings.get_mut(&id) else {
            return;
        };
        if b.complete.is_some() || b.failed {
            return;
        }
        warn!(serial = %b.serial, id, why, "files from the device did not come");
        b.failed = true;
        if let Some(i) = b.inbox.take() {
            i.remove();
        }
        if let Some(l) = b.link.take() {
            l.close(self.bridge.as_ref());
        }
        let ended = b.ended.is_some();
        self.send_comp(ToComp::BringFailed { id }).await;
        if ended {
            self.brings.remove(&id);
        }
    }

    /// The desktop drag of bring `id` is over. Files nobody took go to
    /// Downloads once they are complete; a cancelled drag (a lock, a prompt)
    /// drops them now, and stops what is still coming.
    fn bring_ended(&mut self, id: u32, outcome: BringOutcome) {
        let Some(b) = self.brings.get_mut(&id) else {
            return;
        };
        b.ended = Some(outcome);
        if outcome == BringOutcome::Cancelled {
            let b = self.brings.remove(&id).expect("just seen");
            info!(serial = %b.serial, id, "files from the device dropped (drag cancelled)");
            if let Some(l) = b.link {
                l.close(self.bridge.as_ref());
            } else if let Some(br) = &self.bridge {
                br.revoke(&b.token);
            }
            if let Some(i) = b.inbox {
                i.remove();
            }
            return;
        }
        if b.failed {
            self.brings.remove(&id);
            return;
        }
        if b.complete.is_none() {
            // Decided when they are.
            return;
        }
        let b = self.brings.remove(&id).expect("just seen");
        if outcome == BringOutcome::Taken {
            return;
        }
        let Some(inbox) = b.inbox else {
            return;
        };
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let names = tokio::task::spawn_blocking(move || {
                crate::bring::downloads_dir()
                    .map(|dest| crate::bring::move_to(&inbox, &dest))
                    .unwrap_or_default()
            })
            .await
            .unwrap_or_default();
            let _ = tx.send(Internal::Saved { id, names }).await;
        });
    }

    /// The pointer carried a desktop drag: describe the files, hold the
    /// button for them, and offer them to the device app if it can take them.
    async fn carry_end(&mut self, serial: &str, button: u32) {
        let Some(d) = self.devs.get_mut(serial) else {
            return;
        };
        if d.via != Via::Usb {
            d.carry_paths.clear();
            info!(%serial, "files go over the cable only: not carried");
            let name = if d.cfg.name.is_empty() { "the device" } else { &d.cfg.name };
            notify(&format!("To drop files on {name}, connect it with the cable."));
            return;
        }
        let files = dropping::describe(&std::mem::take(&mut d.carry_paths));
        if files.is_empty() {
            return;
        }
        let Some(ctl) = d.ctl.as_mut() else {
            return;
        };
        ctl.carry(button);
        info!(%serial, files = files.len(), "carrying files to the device");
        d.carry_files = files.clone();
        // Folders cannot be dragged as content, and the app copies a drag
        // only up to a size: those go to Download.
        let apk = std::env::var("LUME_UNIVERSAL_APK").map_or(true, |v| v != "0");
        let total: u64 = files.iter().map(|f| f.size).sum();
        if !apk || files.iter().any(|f| f.dir) || total > dropping::APK_MAX_TOTAL {
            return;
        }
        if self.bridge.is_none() {
            match Bridge::start(self.apk_tx.clone()).await {
                Ok(b) => self.bridge = Some(b),
                Err(e) => {
                    warn!(error = %e, "drag bridge not available: drops go to Download");
                    return;
                }
            }
        }
        let Some(bridge) = self.bridge.clone() else {
            return;
        };
        let Ok((token, cmds)) = bridge.open(serial, files) else {
            return;
        };
        if let Some(d) = self.devs.get_mut(serial) {
            let old = d.apk.replace(ApkLink {
                token: token.clone(),
                cmds,
                pressed: false,
                dragging: false,
                pending: None,
            });
            // Letting go of a link does not close it (see `Ended`): an
            // older one not over yet is closed here.
            if let Some(old) = old {
                old.close(Some(&bridge));
            }
        }
        let (tx, serial) = (self.tx.clone(), serial.to_string());
        tokio::spawn(async move {
            let result = bridge.launch(&serial, &token).await;
            let _ = tx
                .send(Internal::Launched {
                    serial,
                    token,
                    result,
                })
                .await;
        });
    }

    /// Forgets the carried drag of `serial`, closing the app's side of it.
    fn carry_reset(&mut self, serial: &str) {
        if let Some(d) = self.devs.get_mut(serial) {
            d.carry_paths.clear();
            d.carry_files.clear();
            if let Some(mut a) = d.apk.take() {
                // A drop still waiting for the app's word is not lost.
                if let Some((_, files)) = a.pending.take() {
                    save_in_download(serial, files);
                }
                a.close(self.bridge.as_ref());
            }
        }
    }

    async fn apk_event(&mut self, serial: &str, token: &str, ev: ApkEvent) {
        let now = self.now();
        let bring = self.brings.iter().find(|(_, b)| b.token == token).map(|(id, _)| *id);
        if let Some(id) = bring {
            self.bring_event(id, ev).await;
            return;
        }
        let Some(d) = self.devs.get_mut(serial) else {
            return;
        };
        if d.catch.as_ref().is_some_and(|c| c.token == token) {
            match ev {
                ApkEvent::Over(over) => {
                    if let Some(c) = d.ctl.as_mut() {
                        c.bring_over(over);
                    }
                }
                ApkEvent::Failed(why) => {
                    warn!(%serial, why, "the catcher failed");
                    if why.contains("overlay") {
                        // The user's to allow, in Lume Connect: dragging to the
                        // desktop stays off meanwhile, said once here.
                        d.no_overlay = Some(Instant::now() + NO_OVERLAY_RETRY);
                        if !std::mem::replace(&mut d.no_overlay_told, true) {
                            let name = if d.cfg.name.is_empty() { serial.to_string() } else { d.cfg.name.clone() };
                            notify_no_overlay(&name);
                        }
                    }
                    self.catch_down(serial);
                }
                ApkEvent::Gone => d.catch = None,
                _ => {}
            }
            return;
        }
        let Some(a) = d.apk.as_mut().filter(|a| a.token == token) else {
            return;
        };
        match ev {
            ApkEvent::Ready => {
                let carrying = d.ctl.as_ref().is_some_and(|c| c.carrying());
                if !carrying {
                    let _ = a.cmds.send(Cmd::Close);
                    return;
                }
                info!(%serial, "the device app is ready: the button goes down there");
                a.pressed = true;
                let outs = d.ctl.as_mut().map(|c| c.carry_press(now)).unwrap_or_default();
                self.apply(serial, outs).await;
            }
            ApkEvent::Dragging => {
                a.dragging = true;
                // Dropped meanwhile: the release reaches its drag, which takes it.
                a.pending = None;
                info!(%serial, "the device is dragging the files");
            }
            ApkEvent::Failed(why) => {
                // The app is gone (it closes on a failure): the drop goes to
                // Download, now if it already happened, or when it does.
                warn!(%serial, why, "the device could not drag the files");
                if let Some(mut a) = d.apk.take() {
                    if let Some((_, files)) = a.pending.take() {
                        save_in_download(serial, files);
                    }
                    a.close(self.bridge.as_ref());
                }
            }
            ApkEvent::Ended { accepted } => {
                info!(%serial, accepted, "drag ended on the device");
                // Let go without a close: the app still copies the files for
                // the app that took them (or for Downloads) and closes its
                // link when done; the bridge ends the token then.
                d.apk = None;
            }
            ApkEvent::Gone => {
                if let Some((_, files)) = d.apk.take().and_then(|mut a| a.pending.take()) {
                    save_in_download(serial, files);
                }
            }
            // Only catch sessions say these.
            ApkEvent::Over(_) | ApkEvent::Offered(_) | ApkEvent::Complete => {}
        }
    }

    async fn size_known(&mut self, serial: &str, size: Option<(u32, u32)>, speed: Option<i32>) {
        let now = self.now();
        let Some(d) = self.devs.get_mut(serial) else {
            return;
        };
        d.device_speed = speed.or(d.device_speed);
        let accel = d.cfg.accel(d.device_speed, d.sdk);
        if let Some(c) = d.ctl.as_mut() {
            c.set_accel(accel);
        } else if let Some(s) = d.starting.as_mut() {
            s.ctl.set_accel(accel);
        }
        let Some((w, h)) = size else {
            if d.ctl.is_some() || d.starting.is_some() {
                warn!(%serial, "screen size not read: the last one stays");
            } else {
                warn!(%serial, "screen size unknown: device not linked");
            }
            return;
        };
        if let Some(c) = d.ctl.as_mut() {
            let outs = c.resize(w, h, now);
            self.apply(serial, outs).await;
            return;
        }
        if let Some(s) = d.starting.as_mut() {
            s.ctl.resize(w, h, now);
            return;
        }
        if d.failed {
            return;
        }
        let links = sides_of(&d.cfg, &d.links);
        if links.is_empty() {
            return;
        }
        let exact = matches!(d.via, Via::Wifi { touch: true, .. });
        let ctl = Controller::new(LinkParams {
            links,
            width: w,
            height: h,
            push: d.cfg.push_rule(),
            accel,
            exact,
        });
        if exact {
            // Nothing to start on the device: its app is ready, or it would
            // not have said so.
            info!(%serial, w, h, "pointer ready");
            d.ctl = Some(ctl);
            self.state_dirty = true;
            for a in arm_of(d) {
                self.send_comp(a).await;
            }
            return;
        }
        let path = d.net.clone().map_or(Path::Adb, Path::Net);
        match Hid::open(&path, serial, Which::Mouse).await {
            // Armed from tick() once it has stayed up for HID_SETTLE.
            Ok(proc) => {
                d.starting = Some(Starting {
                    proc,
                    ctl,
                    ready_at: Instant::now() + HID_SETTLE,
                })
            }
            Err(e) => {
                warn!(%serial, error = %e, "cannot start the mouse");
                d.failed = true;
                self.state_dirty = true;
            }
        }
    }

    /// The mouse process stayed up: park the pointer and arm the edge. One
    /// whose `hid` died on the spot is never armed: the pointer would cross
    /// into nothing and come straight back.
    async fn mouse_settled(&mut self, serial: &str) {
        let now = self.now();
        let Some(d) = self.devs.get_mut(serial) else {
            return;
        };
        let Some(Starting { mut proc, mut ctl, .. }) = d.starting.take() else {
            return;
        };
        if proc.exited() {
            warn!(%serial, "hid exited: /system/bin/hid missing or /dev/uhid refused; device not linked");
            d.failed = true;
            self.state_dirty = true;
            return;
        }
        d.mouse = Some(proc);
        info!(%serial, w = ctl.size().0, h = ctl.size().1, "mouse ready");
        let outs = ctl.connected(now);
        d.ctl = Some(ctl);
        self.state_dirty = true;
        let arm = arm_of(d);
        self.apply(serial, outs).await;
        for a in arm {
            self.send_comp(a).await;
        }
    }

    #[allow(clippy::wrong_self_convention)] // "from the compositor", not a conversion
    async fn from_comp(&mut self, m: FromComp) {
        let now = self.now();
        if let FromComp::BringEnd { id, outcome } = m {
            info!(id, ?outcome, "desktop drag of files from the device over");
            self.bring_ended(id, outcome);
            return;
        }
        // The session locked: no drag from the device goes on under it, and
        // nothing of it lands anywhere (the compositor cancels its side too).
        if let FromComp::Leave {
            reason: LeaveReason::Locked,
            ..
        } = m
        {
            let open: Vec<u32> = self
                .brings
                .iter()
                .filter(|(_, b)| b.ended.is_none())
                .map(|(id, _)| *id)
                .collect();
            for id in open {
                self.bring_ended(id, BringOutcome::Cancelled);
            }
        }
        // The carried list belongs to the device being visited.
        if let FromComp::Carry { path } = m {
            if let Some(d) = self.devs.values_mut().find(|d| d.ctl.as_ref().is_some_and(|c| c.visiting()))
                && d.carry_paths.len() < MAX_CARRY
            {
                d.carry_paths.push(path);
            }
            return;
        }
        // An enter belongs to the device of its link. The rest (a leave
        // too: its id may be another device's since a reload) belongs to
        // the device being visited, if any.
        let enter = match m {
            FromComp::Enter { link, .. } => Some(link),
            _ => None,
        };
        let serial = self
            .devs
            .values()
            .find(|d| match enter {
                Some(l) => d.links.iter().any(|(id, _)| *id == l),
                None => d.ctl.as_ref().is_some_and(|c| c.visiting()),
            })
            .map(|d| d.serial.clone());
        let Some(serial) = serial else {
            if let FromComp::Enter { link, .. } = m {
                // Not ours any more: hand control straight back.
                self.send_comp(ToComp::Return { link, frac: 0.5 }).await;
            }
            return;
        };
        if enter.is_some() {
            // One visit at a time: one the compositor ended without a word
            // that got here ends now.
            let others: Vec<String> = self
                .devs
                .values()
                .filter(|d| d.serial != serial && d.ctl.as_ref().is_some_and(|c| c.visiting()))
                .map(|d| d.serial.clone())
                .collect();
            for o in others {
                let left = self.devs.get_mut(&o).and_then(|d| d.ctl.as_mut()).map(|c| c.leave(now));
                warn!(serial = %o, "still visited at another enter: visit over");
                self.visit_ended(&o, left.unwrap_or_default()).await;
            }
        }
        if enter.is_some() {
            // Still there from the last visit: it stays for this one.
            if let Some(d) = self.devs.get_mut(&serial) {
                d.keyboard_grace = None;
            }
            self.measure_cable(&serial);
            self.tell(&serial, ToDevice::Enter);
        }
        let (typed, layout) = (matches!(m, FromComp::Key { .. }), &self.layout);
        if typed
            && let Some(d) = self.devs.get_mut(&serial)
            && matches!(d.via, Via::Wifi { touch: true, .. })
            && let FromComp::Key { code, pressed } = m
        {
            if d.typist.is_none() {
                d.typist = Typist::new(layout);
            }
            let out = d.typist.as_mut().map(|t| t.key(code, pressed, now)).unwrap_or_default();
            for m in out {
                self.tell(&serial, m);
            }
            return;
        }
        let Some(ctl) = self.devs.get_mut(&serial).and_then(|d| d.ctl.as_mut()) else {
            return;
        };
        let outs = match m {
            FromComp::Enter { link, frac } => {
                let outs = ctl.enter(link, frac, now);
                self.carry_reset(&serial);
                self.catch_down(&serial);
                // The device may have rotated since the last visit: if so the
                // pointer is placed again when the answer comes.
                self.query(&serial, false);
                if self.devs.get(&serial).is_some_and(|d| matches!(d.via, Via::Wifi { touch: true, .. })) {
                    self.query_layout();
                }
                outs
            }
            FromComp::Motion { ux, uy, .. } => ctl.motion(ux, uy, now),
            FromComp::Button { code, pressed } => {
                let outs = ctl.button(code, pressed, now);
                if !pressed && let Some(d) = self.devs.get_mut(&serial).filter(|d| d.via == Via::Usb) {
                    d.speed_check.get_or_insert(Instant::now() + SPEED_CHECK);
                }
                outs
            }
            FromComp::Axis {
                v120_x,
                v120_y,
                px_x,
                px_y,
            } => ctl.axis((v120_x, v120_y), (px_x, px_y), now),
            FromComp::Key { code, pressed } => ctl.key(code, pressed),
            FromComp::Leave { .. } => {
                let outs = ctl.leave(now);
                self.visit_ended(&serial, outs).await;
                return;
            }
            FromComp::CarryEnd { button, .. } => {
                self.carry_end(&serial, button).await;
                return;
            }
            FromComp::Carry { .. } | FromComp::BringEnd { .. } => return,
        };
        self.apply(&serial, outs).await;
    }

    async fn tick(&mut self) {
        let now = self.now();
        let mut speeds = Vec::new();
        for d in self.devs.values_mut() {
            if d.speed_check.take_if(|t| Instant::now() >= *t).is_some() {
                speeds.push(d.serial.clone());
            }
        }
        for s in speeds {
            self.query_size(&s);
        }
        // Only whether the sessions are still there: a `lume-sidecar` that
        // crashed pokes nobody.
        if self.pause_check.is_some_and(|t| Instant::now() >= t) {
            if self.sidecar_pending {
                // A check still waits for adb: starting another would drop
                // its answer (and a device that hangs adb past PAUSE_CHECK
                // would keep every answer from landing). Look again later.
                self.pause_check = Some(Instant::now() + PAUSE_CHECK);
            } else {
                self.pause_check = None;
                self.check_sidecar().await;
            }
        }
        if self.ask_peers.is_some_and(|t| Instant::now() >= t) {
            self.ask_peers = None;
            self.ask_paired();
        }
        if self.comp_retry.is_some_and(|t| Instant::now() >= t) {
            self.comp_retry = None;
            if !self.devs.is_empty() {
                self.ensure_comp().await;
            }
        }
        // Files from the device nobody answered for: Downloads.
        let unclaimed: Vec<u32> = self
            .brings
            .iter()
            .filter(|(_, b)| b.ended.is_none() && b.complete.is_some_and(|t| t.elapsed() >= BRING_UNCLAIMED))
            .map(|(id, _)| *id)
            .collect();
        for id in unclaimed {
            self.bring_ended(id, BringOutcome::Nobody);
        }
        // The app never said whether it drags: the drop goes to Download.
        for d in self.devs.values_mut() {
            let late = d
                .apk
                .as_ref()
                .and_then(|a| a.pending.as_ref())
                .is_some_and(|(t, _)| Instant::now() >= *t);
            if late && let Some(mut a) = d.apk.take() {
                warn!(serial = %d.serial, "the device app did not start its drag: the drop goes to Download");
                if let Some((_, files)) = a.pending.take() {
                    save_in_download(&d.serial, files);
                }
                a.close(self.bridge.as_ref());
            }
        }
        let serials: Vec<String> = self.devs.keys().cloned().collect();
        for s in serials {
            if self
                .devs
                .get(&s)
                .and_then(|d| d.starting.as_ref())
                .is_some_and(|st| Instant::now() >= st.ready_at)
            {
                self.mouse_settled(&s).await;
            }
            if let Some(m) = self.devs.get_mut(&s).and_then(|d| d.typist.as_mut()).and_then(|t| t.tick(now)) {
                self.tell(&s, m);
            }
            let Some(d) = self.devs.get_mut(&s) else {
                continue;
            };
            if d.keyboard_grace.is_some_and(|t| Instant::now() >= t) {
                d.keyboard_grace = None;
                if let Some(k) = d.keyboard.take() {
                    k.close().await;
                }
                if let Some(c) = d.ctl.as_mut() {
                    c.keyboard_gone();
                }
            }
            let outs = match d.ctl.as_mut() {
                Some(c) if c.deadline().is_some_and(|t| t <= now) => c.tick(now),
                _ => continue,
            };
            self.apply(&s, outs).await;
        }
    }

    async fn apply(&mut self, serial: &str, outs: Vec<Out>) {
        let mut to_comp = Vec::new();
        let mut broken = false;
        let mut points = Vec::new();
        let touch = self.devs.get(serial).is_some_and(|d| matches!(d.via, Via::Wifi { touch: true, .. }));
        let (mut catch_up, mut catch_down) = (false, false);
        // The catcher took the drop: it goes with the pointer.
        let mut bring: Option<(u32, CatchLink)> = None;
        if let Some(d) = self.devs.get_mut(serial) {
            for o in outs {
                match o {
                    // Where our own pointer is, not how far it went.
                    Out::Mouse(r) if touch => {
                        if let Some((x, y)) = d.ctl.as_ref().map(Controller::estimate) {
                            points.push(ToDevice::Pointer { x, y, buttons: r.buttons, wheel: r.wheel, pan: r.pan });
                        }
                    }
                    Out::Keyboard(_) | Out::KeyboardUp | Out::KeyboardIdle if touch => {}
                    Out::Mouse(r) => {
                        let mut lines = hid::report_line(1, &r.bytes());
                        let slams = [r.dx, r.dy].iter().filter(|v| v.unsigned_abs() == SLAM.unsigned_abs()).count();
                        match slams {
                            0 => {}
                            1 => lines.push_str(&hid::delay_line(1, EDGE_GAP_MS)),
                            _ => lines.push_str(&hid::delay_line(1, CORNER_GAP_MS)),
                        }
                        if let Some(m) = d.mouse.as_mut()
                            && m.mouse(&r, lines, slams == 0).await.is_err()
                        {
                            broken = true;
                        }
                    }
                    Out::Keyboard(r) => {
                        if let Some(k) = d.keyboard.as_mut()
                            && k.send(hid::report_line(1, &r.bytes())).await.is_err()
                        {
                            warn!(serial = %d.serial, "keyboard process gone");
                            d.keyboard = None;
                            if let Some(c) = d.ctl.as_mut() {
                                c.keyboard_gone();
                            }
                        }
                    }
                    Out::KeyboardUp => {
                        d.keyboard_grace = None;
                        let waiting = d.keyboard_retry.is_some_and(|t| Instant::now() < t);
                        if d.keyboard.is_none() && waiting {
                            // Asked again at the next key once the wait is over.
                            if let Some(c) = d.ctl.as_mut() {
                                c.keyboard_gone();
                            }
                        } else if d.keyboard.is_none() {
                            let path = d.net.clone().map_or(Path::Adb, Path::Net);
                            match Hid::open(&path, &d.serial, Which::Keyboard).await {
                                Ok(p) => {
                                    d.keyboard = Some(p);
                                    d.keyboard_retry = None;
                                }
                                Err(e) => {
                                    warn!(serial = %d.serial, error = %e, "cannot start the keyboard");
                                    d.keyboard_retry = Some(Instant::now() + KEYBOARD_RETRY);
                                    if let Some(c) = d.ctl.as_mut() {
                                        c.keyboard_gone();
                                    }
                                }
                            }
                        }
                    }
                    Out::KeyboardIdle => d.keyboard_grace = Some(Instant::now() + KEYBOARD_GRACE),
                    Out::Return { link: back, frac } => {
                        to_comp.push(ToComp::Return { link: back, frac });
                        // Through another link than the one it came in by: a
                        // compositor from before several links only honours
                        // that one (and the device would keep the pointer).
                        // A newer one is back already and ignores this.
                        if let Some(entered) = d.ctl.as_ref().map(Controller::entered)
                            && entered != back
                            && entered != 0
                        {
                            to_comp.push(ToComp::Return { link: entered, frac });
                        }
                        // Right after: a compositor that does not know it
                        // has already taken the pointer back.
                        if let Some((button, link)) = bring.take() {
                            self.next_bring = self.next_bring.wrapping_add(1).max(1);
                            let id = self.next_bring;
                            info!(serial = %d.serial, id, "a drag on the device goes to the desktop");
                            self.brings.insert(
                                id,
                                Bring {
                                    serial: d.serial.clone(),
                                    token: link.token.clone(),
                                    link: Some(link),
                                    inbox: None,
                                    complete: None,
                                    failed: false,
                                    ended: None,
                                },
                            );
                            to_comp.push(ToComp::Bring {
                                link: back,
                                id,
                                button,
                            });
                        }
                    }
                    Out::Grabbing => catch_up = true,
                    Out::GrabOver => catch_down = true,
                    Out::Bring { button } => {
                        // The release that follows is the drop: the catcher
                        // must know it is to take it before it comes.
                        let taken = match d.catch.as_ref() {
                            Some(c) => {
                                let (done, wait) = tokio::sync::oneshot::channel();
                                c.cmds.send(Cmd::Take(done)).is_ok()
                                    && matches!(tokio::time::timeout(TAKE_WAIT, wait).await, Ok(Ok(())))
                            }
                            None => false,
                        };
                        match d.catch.take() {
                            Some(c) if taken => bring = Some((button, c)),
                            other => {
                                warn!(serial = %d.serial, "the catcher did not take the drop in time");
                                if let Some(c) = other {
                                    c.close(self.bridge.as_ref());
                                }
                            }
                        }
                    }
                    Out::CancelCarry => {
                        // The button comes up right after this: the device must
                        // have ended its drag (or never start it), or the files
                        // drop under the pointer. Once the button went down on
                        // the app it may be dragging before it has said so.
                        if let Some(a) = d.apk.as_ref().filter(|a| must_cancel(Some(a))) {
                            let (done, wait) = tokio::sync::oneshot::channel();
                            if a.cmds.send(Cmd::Cancel(done)).is_ok()
                                && tokio::time::timeout(CANCEL_WAIT, wait).await.is_err()
                            {
                                warn!(serial = %d.serial, "the device did not end its drag in time");
                            }
                        }
                        if let Some(a) = d.apk.take() {
                            a.close(self.bridge.as_ref());
                        }
                        d.carry_files.clear();
                    }
                    Out::Drop { on_device } => {
                        let files = std::mem::take(&mut d.carry_files);
                        match drop_route(d.apk.as_ref(), on_device) {
                            DropRoute::App => {
                                info!(serial = %d.serial, "dropped on the device");
                            }
                            DropRoute::Wait => {
                                info!(serial = %d.serial, "dropped while the device app starts its drag: waiting for it");
                                if let Some(a) = d.apk.as_mut() {
                                    a.pending = Some((Instant::now() + PENDING_DROP_WAIT, files));
                                }
                            }
                            DropRoute::Download => {
                                if let Some(a) = d.apk.take() {
                                    a.close(self.bridge.as_ref());
                                }
                                save_in_download(&d.serial, files);
                            }
                        }
                    }
                }
            }
        }
        for p in points {
            if !self.tell(serial, p) {
                break;
            }
        }
        for m in to_comp {
            self.send_comp(m).await;
        }
        if catch_up {
            self.catch_up(serial).await;
        }
        if catch_down {
            self.catch_down(serial);
        }
        if broken {
            self.unlink_broken(serial).await;
        }
    }

    /// The mouse of `serial` takes nothing any more.
    async fn unlink_broken(&mut self, serial: &str) {
        {
            // On the sealed channel: with the connection. The app dials again.
            if self.devs.get(serial).is_some_and(|d| d.net.is_some()) {
                warn!(%serial, "mouse gone on the sealed channel");
                if let Some(p) = self.devs.get(serial).and_then(|d| d.cfg.peer()).map(str::to_string) {
                    self.nets.remove(&p);
                }
                self.reroute = true;
                return;
            }
            warn!(%serial, "mouse process gone: device unlinked until it is plugged again");
            let back = self
                .devs
                .get(serial)
                .and_then(|d| d.ctl.as_ref())
                .filter(|c| c.visiting())
                .map(|c| c.link().0);
            if let Some(link) = back {
                self.send_comp(ToComp::Return { link, frac: 0.5 }).await;
            }
            self.state_dirty = true;
            if let Some(d) = self.devs.get_mut(serial) {
                d.failed = true;
                d.ctl = None;
                d.mouse = None;
                d.keyboard = None;
                d.keyboard_grace = None;
                let links: Vec<u8> = d.links.iter().map(|(id, _)| *id).collect();
                for link in links {
                    self.send_comp(ToComp::Disarm { link }).await;
                }
            }
        }
    }
}

/// Dragging from `device` to the desktop is off until the user allows it.
fn notify_no_overlay(device: &str) {
    notify(&format!(
        "Dragging from {device} to the computer is off: in Lume on {device}, allow \"Display over other apps\" (Settings, system health)."
    ));
}

fn notify_command(text: &str) -> std::process::Command {
    let mut cmd = std::process::Command::new("notify-send");
    cmd.args(["-a", "Lume", "-i", "phone", "Lume", text])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    cmd
}

/// For [`comp_refused`]: not shown, `told` is taken back.
fn notify_refused(text: String, told: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        if !notify_command(&text).status().is_ok_and(|s| s.success()) {
            told.store(false, Ordering::Relaxed);
        }
    });
}

fn notify(text: &str) {
    let _ = notify_command(text)
        .spawn()
        .map(|mut c| std::thread::spawn(move || c.wait()));
}

/// A desktop notification for files from the device put in Downloads. No
/// file name: a notification may show over a locked screen.
fn notify_saved(names: &[String]) {
    let text = match names.len() {
        0 => return,
        1 => "A file from the device was saved in Downloads".to_string(),
        n => format!("{n} files from the device were saved in Downloads"),
    };
    notify(&text);
}

/// Whether a device changed from `old` to `new` keeps its running session:
/// only where it sits differs (its links), which the session follows.
fn same_session(new: &DeviceLink, old: &DeviceLink) -> bool {
    DeviceLink {
        output: old.output.clone(),
        edge: old.edge.clone(),
        start: old.start,
        end: old.end,
        links: old.links.clone(),
        peer: old.peer.clone(),
        rest: old.rest.clone(),
        ..new.clone()
    } == *old
}

/// The links as the session sees them: id, desktop edge and the push that
/// takes a drag back through it.
fn sides_of(cfg: &DeviceLink, links: &[(u8, EdgeLink)]) -> Vec<Side> {
    links
        .iter()
        .filter_map(|(id, l)| Some(Side::new(*id, l.edge()?, cfg.resist_px_on(l) as f32)))
        .collect()
}

/// What the compositor needs to cross into `d`: the edge, then the push.
/// `resist_px` is the deliberate push's distance, so a compositor that
/// predates `PushRule` (it ignores the frame) still asks for that much.
fn arm_of(d: &Dev) -> Vec<ToComp> {
    if d.failed || d.ctl.is_none() {
        return Vec::new();
    }
    let (px, min_ms, gap_ms) = d.cfg.push();
    // The device's links make one group: a Return may leave by any of them
    // during a visit through one (ids are unique across devices).
    let group = d.links.iter().map(|(id, _)| *id).min().unwrap_or(0);
    let mut out = Vec::new();
    for (link, l) in &d.links {
        let (Some(edge), Some(span)) = (l.edge(), l.span()) else {
            continue;
        };
        out.push(ToComp::Arm {
            link: *link,
            edge,
            resist_px: px,
            output: l.output.clone(),
            span,
        });
        out.push(ToComp::PushRule {
            link: *link,
            min_ms,
            gap_ms,
            drag_px: d.cfg.resist_px_on(l),
            group,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Edge, LeaveReason};
    use std::os::unix::fs::PermissionsExt;
    use tokio::net::UnixListener;

    async fn read_to_comp(s: &mut UnixStream, buf: &mut Vec<u8>) -> ToComp {
        loop {
            let mut frames = wire::split_frames(buf).unwrap().into_iter();
            if let Some((k, p)) = frames.next() {
                // Frames that came in the same read wait for the next call.
                let mut rest = Vec::new();
                for (k, p) in frames {
                    rest.extend_from_slice(&((p.len() + 1) as u16).to_le_bytes());
                    rest.push(k);
                    rest.extend_from_slice(&p);
                }
                rest.append(buf);
                *buf = rest;
                return ToComp::decode(k, &p).unwrap();
            }
            let mut chunk = [0u8; 256];
            let n = tokio::time::timeout(Duration::from_secs(5), s.read(&mut chunk))
                .await
                .expect("daemon answered")
                .unwrap();
            assert!(n > 0, "daemon closed the socket");
            buf.extend_from_slice(&chunk[..n]);
        }
    }

    /// `dx` of a mouse `report` line (bytes 1..3, little-endian).
    fn report_dx(line: &str) -> i16 {
        let at = line.find("\"report\":[").expect("a report") + "\"report\":[".len();
        let b: Vec<u8> = line[at..line.len() - 2]
            .split(',')
            .map(|v| v.parse().unwrap())
            .collect();
        i16::from_le_bytes([b[1], b[2]])
    }

    async fn send(s: &mut UnixStream, m: FromComp) {
        let mut b = Vec::new();
        m.encode(&mut b);
        s.write_all(&b).await.unwrap();
    }

    #[test]
    fn a_drop_goes_where_the_app_stands() {
        let link = |pressed, dragging| ApkLink {
            token: "t".into(),
            cmds: mpsc::unbounded_channel().0,
            pressed,
            dragging,
            pending: None,
        };
        // Nothing on the device, or the button never reached the app.
        assert_eq!(drop_route(None, true), DropRoute::Download);
        assert_eq!(drop_route(Some(&link(false, false)), true), DropRoute::Download);
        // The app has the button but has not said it drags: no push beside it.
        assert_eq!(drop_route(Some(&link(true, false)), true), DropRoute::Wait);
        assert_eq!(drop_route(Some(&link(true, true)), true), DropRoute::App);
        // Released on the desktop side (back with the button): never the app's.
        assert_eq!(drop_route(Some(&link(true, true)), false), DropRoute::Download);
        // A cancel reaches the app as soon as it has the button.
        assert!(!must_cancel(None));
        assert!(!must_cancel(Some(&link(false, false))));
        assert!(must_cancel(Some(&link(true, false))));
        assert!(must_cancel(Some(&link(true, true))));
    }

    #[test]
    fn only_lume_comp_is_the_compositor() {
        use std::path::Path;
        assert!(comp_exe_allowed(Path::new("/usr/local/bin/lume-comp"), &[]));
        assert!(comp_exe_allowed(Path::new("/home/u/.local/bin/lume-comp"), &[]));
        assert!(!comp_exe_allowed(Path::new("/usr/bin/python3"), &[]));
        assert!(!comp_exe_allowed(Path::new("/tmp/lume-comp-evil"), &[]));
        let bench = [PathBuf::from("/usr/bin/python3")];
        assert!(comp_exe_allowed(Path::new("/usr/bin/python3"), &bench));
        // Replaced on disk while it runs (installed for the next login).
        assert!(comp_exe_allowed(Path::new("/home/gabriel/.local/bin/lume-comp (deleted)"), &[]));
        assert!(comp_exe_allowed(Path::new("/usr/bin/python3 (deleted)"), &bench));
        // Only that exact suffix.
        assert!(!comp_exe_allowed(Path::new("/tmp/lume-comp (deleted) "), &[]));
        assert!(!comp_exe_allowed(Path::new("/tmp/lume-comp(deleted)"), &[]));
        assert!(!comp_exe_allowed(Path::new("/tmp/lume-comp (gone)"), &[]));
        assert!(!comp_exe_allowed(Path::new("/tmp/evil (deleted)"), &[]));
    }

    /// A process that is not the compositor gets nothing, not even an Arm.
    #[tokio::test]
    async fn an_impostor_socket_is_refused() {
        let (a, _b) = UnixStream::pair().unwrap();
        assert!(check_comp_peer(&a, &[]).is_err());
        assert!(check_comp_peer(&a, &[std::env::current_exe().unwrap()]).is_ok());
    }

    /// A compositor that is refused is told to the user: not the first time, once for each reason,
    /// again if the notice did not show, and anew after one was accepted.
    #[test]
    fn a_refusal_is_told_once_for_each_reason() {
        static TOLD: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
        fn shown(text: String, _: Arc<AtomicBool>) {
            TOLD.lock().unwrap().push(text);
        }
        fn not_shown(text: String, told: Arc<AtomicBool>) {
            shown(text, told.clone());
            told.store(false, Ordering::Relaxed);
        }
        let n = || TOLD.lock().unwrap().len();
        let mut last = None;
        comp_refused(&mut last, "denied", not_shown);
        assert_eq!(n(), 0);
        comp_refused(&mut last, "denied", not_shown);
        comp_refused(&mut last, "denied", shown);
        assert_eq!(n(), 2, "not shown: tried again");
        for _ in 0..50 {
            comp_refused(&mut last, "denied", shown);
        }
        assert_eq!(n(), 2);
        comp_refused(&mut last, "another", shown);
        assert_eq!(n(), 2);
        comp_refused(&mut last, "another", shown);
        assert_eq!(n(), 3);
        assert!(TOLD.lock().unwrap()[0].contains("(denied)") && TOLD.lock().unwrap()[2].contains("(another)"));
    }

    /// The same through the socket, by a program that is not `lume-comp`: this test.
    #[tokio::test]
    async fn the_daemon_tells_that_it_refuses_the_compositor() {
        static TOLD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let (mut d, path, _rx) = unit_daemon("refused", r#"{"devices":[]}"#);
        d.tell_refused = |_, _| {
            TOLD.fetch_add(1, Ordering::Relaxed);
        };
        d.opts.comp_socket = path.with_file_name("comp.sock");
        let _ = std::fs::remove_file(&d.opts.comp_socket);
        let _listener = tokio::net::UnixListener::bind(&d.opts.comp_socket).unwrap();
        for told in [0, 1, 1] {
            d.ensure_comp().await;
            assert!(d.comp.is_none() && d.comp_retry.is_some());
            assert_eq!(TOLD.load(Ordering::Relaxed), told);
        }
        d.opts.comp_exes = vec![std::env::current_exe().unwrap()];
        d.ensure_comp().await;
        assert!(d.comp.is_some() && d.comp_refused.is_none(), "accepted: what was refused is over");
    }

    /// The whole desktop path with a fake `adb` (shell script) and a fake
    /// compositor: arm, enter, place, type, push back, return, leave.
    #[tokio::test]
    async fn end_to_end_with_fake_adb_and_compositor() {
        let dir = std::env::temp_dir().join(format!("lume-universal-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // DEAD stands for a device without a usable `hid`: it must never be armed.
        let list = "R52T device usb:1-4 product:gta7lite model:SM_T735 transport_id:3\nDEAD device usb:1-5 model:X transport_id:4\n";
        std::fs::write(dir.join("track"), format!("{:04x}{list}", list.len())).unwrap();
        std::fs::write(
            dir.join("display"),
            "  mOverrideDisplayInfo=DisplayInfo{\"Built-in\", displayId 0, real 2560 x 1600, rotation 0}\n",
        )
        .unwrap();
        let fake = dir.join("adb");
        std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\nD='{}'\ncase \"$1\" in\n  track-devices) cat \"$D/track\"; exec sleep 1000;;\n  -s) S=$2; [ \"$2\" = DEAD ] && [ \"$5\" = hid ] && exit 1; shift 2; case \"$*\" in\n    'shell dumpsys display') cat \"$D/display\";;\n    'shell settings get system pointer_speed; '*) echo $S >> \"$D/speeds\"; echo 0;;\n    'shell -T hid -') exec cat > \"$D/hid-$S-$$\";;\n  esac;;\nesac\n",
                dir.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: the only test in this binary that touches the environment.
        unsafe {
            std::env::set_var("LUME_ADB", &fake);
            std::env::set_var("XDG_RUNTIME_DIR", &dir);
        }
        let cfg_path = dir.join("universal.json");
        std::fs::write(
            &cfg_path,
            r#"{"devices":[{"serial":"R52T","output":"Virtual-1","edge":"right"},{"serial":"DEAD","output":"Virtual-1","edge":"left"}]}"#,
        )
        .unwrap();
        let sock = dir.join("comp.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let opts = Options {
            comp_socket: sock,
            config: cfg_path.clone(),
            // The fake compositor is this test binary.
            comp_exes: vec![std::env::current_exe().unwrap()],
            net: net::Options::from_env(),
        };
        let daemon = tokio::spawn(run(opts));

        let (mut s, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
            .await
            .expect("daemon connected")
            .unwrap();
        let mut buf = Vec::new();
        assert_eq!(
            read_to_comp(&mut s, &mut buf).await,
            ToComp::Arm {
                link: 1,
                edge: Edge::Right,
                resist_px: 120,
                output: "Virtual-1".into(),
                span: crate::wire::Span::FULL,
            }
        );
        assert_eq!(
            read_to_comp(&mut s, &mut buf).await,
            ToComp::PushRule {
                link: 1,
                min_ms: 150,
                gap_ms: 200,
                drag_px: 24,
                group: 1,
            }
        );
        send(&mut s, FromComp::Enter { link: 1, frac: 0.5 }).await;
        tokio::time::sleep(Duration::from_millis(80)).await;
        send(&mut s, FromComp::Key { code: 30, pressed: true }).await;
        send(&mut s, FromComp::Key { code: 30, pressed: false }).await;
        // A deliberate push: 160 raw px over ~480 ms.
        for _ in 0..40 {
            send(
                &mut s,
                FromComp::Motion {
                    dx: -6.0,
                    dy: 0.0,
                    ux: -4.0,
                    uy: 0.0,
                    time_us: 0,
                },
            )
            .await;
            tokio::time::sleep(Duration::from_millis(12)).await;
        }
        match read_to_comp(&mut s, &mut buf).await {
            ToComp::Return { link: 1, frac } => assert!((frac - 0.5).abs() < 0.01, "{frac}"),
            other => panic!("expected Return, got {other:?}"),
        }
        send(
            &mut s,
            FromComp::Leave {
                link: 1,
                reason: LeaveReason::Returned,
            },
        )
        .await;
        // Slid down the edge in Settings: the same session, a new stretch.
        std::fs::write(
            &cfg_path,
            r#"{"devices":[{"serial":"R52T","output":"Virtual-1","edge":"right","start":50},{"serial":"DEAD","output":"Virtual-1","edge":"left"}]}"#,
        )
        .unwrap();
        // SAFETY: plain libc call; `run` handles SIGHUP.
        unsafe { libc::raise(libc::SIGHUP) };
        loop {
            match read_to_comp(&mut s, &mut buf).await {
                ToComp::Arm { link: 1, span, .. } => {
                    assert_eq!(span, crate::wire::Span { start: 5000, end: 10_000 });
                    break;
                }
                // DEAD (failed) gets a fresh try, and fails again.
                ToComp::Disarm { link: 2 } => {}
                other => panic!("expected the stretch re-armed, got {other:?}"),
            }
        }
        // Of this device only: the environment is of the whole process, so what
        // the other tests link writes here too. Once it is all there.
        let park = "{\"id\":1,\"command\":\"report\",\"report\":[0,1,128,1,128,0,0]}";
        // The device keeps the quiet gap after each push into a corner or an edge.
        let gap = "{\"id\":1,\"command\":\"delay\",\"duration\":80}";
        let edge_gap = "{\"id\":1,\"command\":\"delay\",\"duration\":45}";
        let (mut mouse, mut keyboard) = (String::new(), String::new());
        for _ in 0..100 {
            for e in std::fs::read_dir(&dir).unwrap() {
                let p = e.unwrap().path();
                if p.file_name().unwrap().to_string_lossy().starts_with("hid-R52T-") {
                    let text = std::fs::read_to_string(&p).unwrap();
                    if text.contains("\"pid\":19533") {
                        mouse = text;
                    } else if text.contains("\"pid\":19531") {
                        keyboard = text;
                    }
                }
            }
            if keyboard.lines().count() >= 4 && mouse.lines().count() > 5 && mouse.ends_with(&format!("{park}\n{gap}\n")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        daemon.abort();
        // The speed was read when linked (what is asked on leaving may still be out).
        let speeds = std::fs::read_to_string(dir.join("speeds")).unwrap();
        assert!(speeds.lines().filter(|l| *l == "R52T").count() >= 1, "{speeds}");
        let all: Vec<&str> = mouse.lines().collect();
        for (i, l) in all.iter().enumerate() {
            let edge = l.contains("\"report\"") && l.contains(",1,128,") && *l != park;
            assert_eq!(*l == park, all.get(i + 1) == Some(&gap), "line {i}: {mouse}");
            assert_eq!(edge, all.get(i + 1) == Some(&edge_gap), "line {i}: {mouse}");
        }
        let lines: Vec<&str> = all.into_iter().filter(|l| *l != gap && *l != edge_gap).collect();
        assert!(lines[0].contains("\"command\":\"register\""), "{mouse}");
        assert!(lines[1].contains("\"command\":\"delay\""));
        // Parked in the top-left corner, parked again on entering, then
        // placed 800 px down the left edge.
        assert_eq!(lines[2], park);
        assert_eq!(lines[3], park);
        assert_eq!(lines[4], "{\"id\":1,\"command\":\"report\",\"report\":[0,0,0,32,3,0,0]}");
        // Then leftward motion (however the scheduler bunched it: 40 × −4 px,
        // at most one report per 4 ms) with one check against the edge in
        // between, and parked again on leave. What came during the check's
        // quiet gap (55 ms: four or five reports) is dropped (R-F61 B4).
        let moves: Vec<i16> = lines[5..lines.len() - 1].iter().map(|l| report_dx(l)).collect();
        let checks = moves.iter().filter(|&&dx| dx == -32767).count();
        assert_eq!(checks, 1, "{moves:?}");
        let pushed: Vec<i16> = moves.into_iter().filter(|&dx| dx != -32767).collect();
        assert!(pushed.iter().all(|&dx| dx < 0), "{pushed:?}");
        let sum = pushed.iter().map(|&dx| dx as i32).sum::<i32>();
        assert!((-160..=-120).contains(&sum), "{sum}: {pushed:?}");
        assert!(lines.last().unwrap().ends_with("[0,1,128,1,128,0,0]}"));
        let k: Vec<&str> = keyboard.lines().collect();
        assert!(k[0].contains("\"command\":\"register\""), "{keyboard}");
        assert!(k.len() >= 4, "{keyboard}");
        assert_eq!(k[2], "{\"id\":1,\"command\":\"report\",\"report\":[0,0,4,0,0,0,0,0]}");
        assert_eq!(k[3], "{\"id\":1,\"command\":\"report\",\"report\":[0,0,0,0,0,0,0,0]}");

        // A Sidecar session of the Tab (its pairing id, over Wi-Fi: the
        // address says nothing) pauses it until it ends.
        std::fs::write(
            &cfg_path,
            r#"{"devices":[{"serial":"R52T","peer":"tab","output":"Virtual-1","edge":"right"},{"serial":"DEAD","output":"Virtual-1","edge":"left"}]}"#,
        )
        .unwrap();
        let sock = dir.join("comp2.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let daemon = tokio::spawn(run(Options {
            comp_socket: sock,
            config: cfg_path.clone(),
            comp_exes: vec![std::env::current_exe().unwrap()],
            net: net::Options::from_env(),
        }));
        let (mut s, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
            .await
            .expect("daemon connected again")
            .unwrap();
        let mut buf = Vec::new();
        assert!(matches!(read_to_comp(&mut s, &mut buf).await, ToComp::Arm { link: 1, .. }));
        let sessions = dir.join("lume-sidecar/sessions.json");
        std::fs::create_dir_all(sessions.parent().unwrap()).unwrap();
        let poke = || {
            let p = std::os::unix::net::UnixDatagram::unbound().unwrap();
            p.send_to(b"sidecar", dir.join("lume-universal/poke.sock")).unwrap();
        };
        let state = || -> serde_json::Value {
            serde_json::from_slice(&std::fs::read(dir.join("lume-universal/state.json")).unwrap()).unwrap()
        };
        std::fs::write(
            &sessions,
            format!(
                r#"{{"v":1,"pid":{},"port":4785,"sessions":[{{"id":1,"device_id":"tab","device_name":"Tab-S7-Lite","mode":"extend","origin":"wifi","addr":"192.168.0.20","since":0}}]}}"#,
                std::process::id()
            ),
        )
        .unwrap();
        poke();
        loop {
            match tokio::time::timeout(Duration::from_secs(5), read_to_comp(&mut s, &mut buf))
                .await
                .expect("the Tab disarmed")
            {
                ToComp::Disarm { link: 1 } => break,
                ToComp::PushRule { .. } | ToComp::Disarm { link: 2 } => {}
                other => panic!("expected the Tab disarmed, got {other:?}"),
            }
        }
        // DEAD is found out on its own time: nothing else comes to write it.
        let mut st = state();
        for _ in 0..100 {
            if st["devices"][0]["state"] == "paused_sidecar" && st["devices"][1]["state"] == "error" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            st = state();
        }
        assert_eq!(st["devices"][0]["serial"], "R52T");
        assert_eq!(st["devices"][0]["state"], "paused_sidecar", "{st}");
        assert_eq!(st["devices"][0]["detail"], "extend over wifi");
        assert_eq!(st["devices"][1]["state"], "error", "{st}");
        // A session of another device leaves it paused only for its own.
        std::fs::write(
            &sessions,
            format!(r#"{{"pid":{},"sessions":[{{"device_id":"phone","device_name":"S22","origin":"wifi"}}]}}"#, std::process::id()),
        )
        .unwrap();
        poke();
        let back = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let ToComp::Arm { link: 1, .. } = read_to_comp(&mut s, &mut buf).await {
                    break;
                }
            }
        })
        .await;
        assert!(back.is_ok(), "the Tab armed again once its session ended");
        for _ in 0..100 {
            if state()["devices"][0]["state"] == "active" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(state()["devices"][0]["state"], "active", "{}", state());
        daemon.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A daemon on `cfg` with no compositor and no `adb`, and the queue its
    /// background work answers on.
    fn unit_daemon(name: &str, cfg: &str) -> (Daemon, PathBuf, mpsc::Receiver<Internal>) {
        let dir = std::env::temp_dir().join(format!("lume-universal-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("universal.json");
        std::fs::write(&path, cfg).unwrap();
        let (tx, rx) = mpsc::channel(64);
        let (apk_tx, _) = mpsc::channel(4);
        let opts = Options {
            comp_socket: PathBuf::new(),
            config: path.clone(),
            comp_exes: Vec::new(),
            net: net::Options::from_env(),
        };
        let mut d = Daemon::new(opts, tx, apk_tx);
        d.ask_adb = false;
        (d, path, rx)
    }

    fn cable(serials: &[&str]) -> Vec<UsbDevice> {
        serials
            .iter()
            .map(|s| UsbDevice {
                serial: s.to_string(),
                model: String::new(),
            })
            .collect()
    }

    /// Every device gets its controller, as once its mouse is up.
    fn mice_up(d: &mut Daemon) {
        for dev in d.devs.values_mut() {
            let mut c = Controller::new(LinkParams {
                links: sides_of(&dev.cfg, &dev.links),
                width: 2560,
                height: 1600,
                push: dev.cfg.push_rule(),
                accel: dev.cfg.accel(None, None),
                exact: false,
            });
            c.connected(Duration::ZERO);
            dev.ctl = Some(c);
        }
    }

    fn visiting(d: &Daemon) -> Vec<String> {
        let mut v: Vec<String> = d
            .devs
            .values()
            .filter(|x| x.ctl.as_ref().is_some_and(Controller::visiting))
            .map(|x| x.serial.clone())
            .collect();
        v.sort();
        v
    }

    fn ids(d: &Daemon, serial: &str) -> Vec<u8> {
        d.devs[serial].links.iter().map(|(id, _)| *id).collect()
    }

    fn status(inject: Inject) -> Status {
        Status { width: 1440, height: 3088, speed: Some(0), inject }
    }

    /// Connection `id` of the paired phone comes up and says what it takes.
    async fn phone_up(d: &mut Daemon, id: u64, inject: Inject) -> mpsc::Receiver<ToDevice> {
        let (tx, rx) = mpsc::channel(64);
        d.net_event(net::Event::Up { peer: "s22".into(), id, tx }).await;
        phone_says(d, id, inject).await;
        rx
    }

    async fn phone_says(d: &mut Daemon, id: u64, inject: Inject) {
        d.net_event(net::Event::Status { peer: "s22".into(), id, status: status(inject) }).await;
        settle(d).await;
    }

    fn drain(phone: &mut mpsc::Receiver<ToDevice>) -> Vec<ToDevice> {
        std::iter::from_fn(|| phone.try_recv().ok()).collect()
    }

    /// Placed by the rule of Android 14, the pointer came in at the bottom of an Android 16.
    #[tokio::test]
    async fn the_pointer_goes_by_the_curve_of_the_android_there_is() {
        use crate::pointer::AccelParams;
        let (mut d, _path, mut rx) = unit_daemon("android", PHONE);
        d.devices_changed(cable(&["RXCT"])).await;
        mice_up(&mut d);
        d.size_known("RXCT", Some((2560, 1600)), Some(0)).await;
        let accel = |d: &Daemon| d.devs["RXCT"].ctl.as_ref().unwrap().accel();
        assert_eq!(accel(&d), AccelParams::of(34, 0), "not known: as it was");
        let life = d.devs["RXCT"].life;
        d.internal(Internal::Size { serial: "RXCT".into(), life, size: Some((2560, 1600)), speed: Some(0), sdk: Some(36) }).await;
        assert_eq!(accel(&d), AccelParams::of(36, 0));
        // Asked without it, or not answered: it is the same Android.
        d.size_known("RXCT", Some((2560, 1600)), None).await;
        assert_eq!(accel(&d), AccelParams::of(36, 0));
        rx.close();
    }

    /// The size as the device said it; the keyboard layout comes from a thread
    /// of its own, before it or after.
    async fn size_asked(rx: &mut mpsc::Receiver<Internal>) -> (String, Option<(u32, u32)>, Option<i32>) {
        loop {
            match rx.recv().await {
                Some(Internal::Size { serial, size, speed, .. }) => return (serial, size, speed),
                Some(Internal::Layout(_)) => {}
                _ => panic!("no size"),
            }
        }
    }

    /// What the main loop does after each event.
    async fn settle(d: &mut Daemon) {
        while std::mem::take(&mut d.reroute) {
            let list = std::mem::take(&mut d.on_cable);
            d.devices_changed(list).await;
        }
    }

    fn state_of(d: &mut Daemon) -> (String, String, String) {
        d.state = pause::StateFile::default();
        let rows = d.state_rows();
        (rows[0].1.into(), rows[0].2.into(), rows[0].3.clone())
    }

    const PHONE: &str = r#"{"devices":[{"serial":"RXCT","peer":"s22","output":"DP-1","edge":"right"}]}"#;

    /// Off the cable the phone is reached on its sealed channel; the cable is
    /// preferred, but never swapped in under a visit.
    #[tokio::test]
    async fn the_way_follows_the_cable_and_the_sealed_channel_but_not_under_a_visit() {
        let (mut d, _path, mut rx) = unit_daemon("vias", PHONE);
        d.devices_changed(Vec::new()).await;
        // No key shared with it: the cable is the only way there is.
        assert_eq!(state_of(&mut d), ("idle".into(), "".into(), "not on the cable".into()));
        d.opts.net.keys = Some(net::tests::Ring::new(&[("tab", 1)]));
        assert_eq!(state_of(&mut d), ("idle".into(), "".into(), "not on the cable".into()), "another's key");
        d.opts.net.keys = Some(net::tests::Ring::new(&[("s22", 1)]));
        assert_eq!(state_of(&mut d), ("idle".into(), "".into(), "not reachable".into()));
        let mut phone = phone_up(&mut d, 1, Inject::None).await;
        assert_eq!(state_of(&mut d), ("idle".into(), "wifi".into(), "not allowed in the app".into()));
        phone_says(&mut d, 1, Inject::Touch).await;
        let (serial, size, speed) = size_asked(&mut rx).await;
        d.size_known(&serial, size, speed).await;
        assert_eq!(state_of(&mut d), ("active".into(), "wifi".into(), "touch only".into()));

        d.from_comp(FromComp::Enter { link: 1, frac: 0.5 }).await;
        assert_eq!(phone.recv().await, Some(ToDevice::Enter));
        let Some(ToDevice::Pointer { x, y, buttons: 0, .. }) = phone.recv().await else { panic!("placed at once") };
        assert_eq!((x, y), (0.0, 1543.5));
        // The cable comes in the middle: the visit goes on as it is.
        d.devices_changed(cable(&["RXCT"])).await;
        assert!(matches!(d.devs["RXCT"].via, Via::Wifi { id: 1, touch: true }));
        d.from_comp(FromComp::Button { code: 0x110, pressed: true }).await;
        assert!(matches!(phone.recv().await, Some(ToDevice::Pointer { buttons: 1, .. })));
        d.from_comp(FromComp::Leave { link: 1, reason: LeaveReason::Forced }).await;
        assert!(matches!(phone.recv().await, Some(ToDevice::Pointer { buttons: 0, .. })), "the button comes up");
        assert_eq!(phone.recv().await, Some(ToDevice::Leave));
        settle(&mut d).await;
        assert_eq!(d.devs["RXCT"].via, Via::Usb);
        assert_eq!(phone.recv().await, Some(ToDevice::Rest(true)));
        // Unplugged: the sealed channel again, still up.
        d.devices_changed(Vec::new()).await;
        assert_eq!(phone.recv().await, Some(ToDevice::Rest(false)));
        assert!(matches!(d.devs["RXCT"].via, Via::Wifi { id: 1, .. }));
        d.net_event(net::Event::Down { peer: "s22".into(), id: 1 }).await;
        settle(&mut d).await;
        assert!(d.devs.is_empty());
    }

    /// Paused on the device, nothing crosses to it: not under a visit, nor by its cable.
    #[tokio::test]
    async fn paused_on_the_device_it_is_not_reached_by_the_cable_either() {
        let (mut d, path, mut rx) = unit_daemon("paused-there", PHONE);
        d.opts.net.keys = Some(net::tests::Ring::new(&[("s22", 1)]));
        d.devices_changed(Vec::new()).await;
        let mut phone = phone_up(&mut d, 1, Inject::Touch).await;
        let (serial, size, speed) = size_asked(&mut rx).await;
        d.size_known(&serial, size, speed).await;
        d.from_comp(FromComp::Enter { link: 1, frac: 0.5 }).await;
        assert_eq!(visiting(&d), ["RXCT"]);
        phone_says(&mut d, 1, Inject::Paused).await;
        assert!(visiting(&d).is_empty());
        assert_eq!(state_of(&mut d), ("idle".into(), "wifi".into(), "paused on the device".into()));
        d.devices_changed(cable(&["RXCT"])).await;
        assert!(d.devs.is_empty());
        assert_eq!(state_of(&mut d), ("idle".into(), "usb".into(), "paused on the device".into()));
        // Taken back here: answered once the device says so.
        let (tx, mut done) = oneshot::channel();
        d.resume("RXCT", tx);
        assert_eq!(drain(&mut phone).last(), Some(&ToDevice::Resume));
        assert!(done.try_recv().is_err());
        phone_says(&mut d, 1, Inject::Touch).await;
        assert_eq!(done.try_recv(), Ok(Ok(())));
        assert_eq!(d.devs["RXCT"].via, Via::Usb);
        // Paused again there, that one is not undone.
        phone_says(&mut d, 1, Inject::Paused).await;
        assert!(!drain(&mut phone).contains(&ToDevice::Resume));
        // Off and on again here: it is wanted on.
        std::fs::write(&path, PHONE.replace("\"edge\"", "\"mode\":\"off\",\"edge\"")).unwrap();
        d.reload().await;
        std::fs::write(&path, PHONE).unwrap();
        d.reload().await;
        assert!(drain(&mut phone).contains(&ToDevice::Resume));
        phone_says(&mut d, 1, Inject::Touch).await;
        let (tx, mut done) = oneshot::channel();
        d.resume("other", tx);
        assert_eq!(done.try_recv(), Ok(Err("no such device".into())));
        d.devices_changed(Vec::new()).await;
        assert!(matches!(d.devs["RXCT"].via, Via::Wifi { id: 1, .. }));
    }

    /// The pointer speed is asked again once a click over there may have
    /// changed it, not on the press, and the answer reaches the controller.
    #[tokio::test]
    async fn a_click_on_the_device_has_its_pointer_speed_read_again() {
        let (mut d, _path, _rx) = unit_daemon("speed", PHONE);
        d.devices_changed(cable(&["RXCT"])).await;
        mice_up(&mut d);
        d.size_known("RXCT", Some((2560, 1600)), Some(0)).await;
        let link = d.devs["RXCT"].links[0].0;
        d.from_comp(FromComp::Enter { link, frac: 0.5 }).await;
        d.from_comp(FromComp::Button { code: 0x110, pressed: true }).await;
        assert!(d.devs["RXCT"].speed_check.is_none());
        d.from_comp(FromComp::Button { code: 0x110, pressed: false }).await;
        let due = d.devs["RXCT"].speed_check.expect("asked for");
        assert!(d.next_deadline().is_some_and(|t| t <= due), "the loop wakes for it");
        d.from_comp(FromComp::Button { code: 0x110, pressed: true }).await;
        d.from_comp(FromComp::Button { code: 0x110, pressed: false }).await;
        assert_eq!(d.devs["RXCT"].speed_check, Some(due), "clicks in a row wait for one reading");
        d.tick().await;
        assert!(d.devs["RXCT"].speed_check.is_some(), "not yet");
        d.devs.get_mut("RXCT").unwrap().speed_check = Some(Instant::now());
        d.tick().await;
        assert!(d.devs["RXCT"].speed_check.is_none());

        d.size_known("RXCT", Some((2560, 1600)), Some(-7)).await;
        assert_eq!(d.devs["RXCT"].device_speed, Some(-7));
        let told = d.devs["RXCT"].cfg.accel(Some(-7), None);
        assert_eq!(d.devs["RXCT"].ctl.as_ref().unwrap().accel(), told);
        // The visit's end asks by itself: no second question after it.
        d.from_comp(FromComp::Button { code: 0x110, pressed: true }).await;
        d.from_comp(FromComp::Button { code: 0x110, pressed: false }).await;
        assert!(d.devs["RXCT"].speed_check.is_some());
        d.from_comp(FromComp::Leave { link, reason: LeaveReason::Returned }).await;
        assert!(d.devs["RXCT"].speed_check.is_none());
        assert_eq!(d.devs["RXCT"].ctl.as_ref().unwrap().accel(), told);
        // One that could not be read changes nothing.
        d.size_known("RXCT", Some((2560, 1600)), None).await;
        assert_eq!(d.devs["RXCT"].ctl.as_ref().unwrap().accel(), told);
    }

    /// From here on `d` asks an `adb` that never answers; the file has the pid
    /// of each one started.
    fn hung_adb(d: &mut Daemon, path: &std::path::Path) -> PathBuf {
        let (hung, pids) = (path.with_file_name("adb"), path.with_file_name("pids"));
        let _ = std::fs::remove_file(&pids);
        let script = format!("#!/bin/sh\n[ \"$1\" = ready ] && exit 0\necho $$ >> '{}'\nexec sleep 1000\n", pids.display());
        std::fs::write(&hung, script).unwrap();
        std::fs::set_permissions(&hung, std::fs::Permissions::from_mode(0o755)).unwrap();
        // A process another test starts now may still hold the file open for
        // writing, and it does not run until that is over (ETXTBSY).
        let runs = || std::process::Command::new(&hung).arg("ready").status().is_ok_and(|s| s.success());
        assert!((0..200).any(|_| runs() || { std::thread::sleep(Duration::from_millis(10)); false }), "the fake adb does not run");
        d.adb = hung.display().to_string();
        d.ask_adb = true;
        pids
    }

    /// An `adb` that never answers: one question at a time, given up and its
    /// processes ended, whatever is asked meanwhile.
    #[tokio::test]
    async fn an_adb_that_never_answers_is_not_piled_up() {
        let (mut d, path, mut rx) = unit_daemon("hung", PHONE);
        d.devices_changed(cable(&["RXCT"])).await;
        mice_up(&mut d);
        d.size_known("RXCT", Some((2560, 1600)), Some(-7)).await;
        let pids = hung_adb(&mut d, &path);
        let started = || std::fs::read_to_string(&pids).map_or(0, |t| t.lines().count());
        // What is asked while one is out makes one more of them, not one each.
        for _ in 0..10 {
            d.query_size("RXCT");
        }
        for (round, again) in [(1, true), (2, false)] {
            let answer = tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    match rx.recv().await {
                        Some(ev @ Internal::Size { .. }) => return ev,
                        Some(_) => {}
                        None => panic!("no answer"),
                    }
                }
            });
            let ev = answer.await.expect("given up");
            assert!(matches!(ev, Internal::Size { size: None, speed: None, .. }));
            assert_eq!(started(), round, "the screen, once; the speed not after it failed");
            d.internal(ev).await;
            assert_eq!(d.devs["RXCT"].asking, Asking::No);
            assert_eq!(d.devs["RXCT"].speed_check.is_some(), again);
            if again {
                tokio::time::sleep(SPEED_CHECK).await;
                d.tick().await;
                assert_eq!(d.devs["RXCT"].asking, Asking::Out);
            }
        }
        assert_eq!(d.devs["RXCT"].device_speed, Some(-7), "what was known stays");
        assert!(d.devs["RXCT"].ctl.is_some(), "and so does the link");
        for pid in std::fs::read_to_string(&pids).unwrap().lines() {
            let gone = || std::fs::read_to_string(format!("/proc/{pid}/cmdline")).map_or(true, |c| !c.contains("sleep"));
            for _ in 0..100 {
                if gone() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(gone(), "{pid} still there");
        }
    }

    /// Out of the cable and in again with a question out: the answer to the
    /// old linking neither sets the speed nor passes for the new one's.
    #[tokio::test]
    async fn an_answer_to_an_earlier_linking_is_not_this_ones() {
        let (mut d, path, mut rx) = unit_daemon("relinked", PHONE);
        let pids = hung_adb(&mut d, &path);
        d.devices_changed(cable(&["RXCT"])).await;
        let old = d.devs["RXCT"].life;
        let first = async {
            loop {
                if let Some(pid) = std::fs::read_to_string(&pids).ok().and_then(|t| t.lines().next().map(str::to_string)) {
                    return pid;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let pid = tokio::time::timeout(Duration::from_secs(10), first).await.expect("asked");

        d.devices_changed(Vec::new()).await;
        // Its question ends with it, long before the 30 s it had.
        let running = || std::fs::read_to_string(format!("/proc/{pid}/cmdline")).is_ok_and(|c| !c.is_empty());
        for _ in 0..200 {
            if !running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!running(), "the old question still runs");

        d.devices_changed(cable(&["RXCT"])).await;
        let new = d.devs["RXCT"].life;
        assert_ne!(old, new);
        mice_up(&mut d);
        d.size_known("RXCT", Some((2560, 1600)), Some(3)).await;
        let accel = d.devs["RXCT"].ctl.as_ref().unwrap().accel();
        // One that was already on its way to the loop when the cable went.
        let answer = |life, v| Internal::Size { serial: "RXCT".into(), life, size: Some((2560, 1600)), speed: Some(v), sdk: None };
        d.internal(answer(old, -7)).await;
        assert_eq!(d.devs["RXCT"].device_speed, Some(3));
        assert_eq!(d.devs["RXCT"].ctl.as_ref().unwrap().accel(), accel);
        assert_eq!(d.devs["RXCT"].asking, Asking::Out, "the new question is still out");
        d.query_size("RXCT");
        assert_eq!(d.devs["RXCT"].asking, Asking::OutAndAgain);
        d.internal(answer(old, -7)).await;
        assert_eq!(d.devs["RXCT"].asking, Asking::OutAndAgain);
        assert!(d.devs["RXCT"].speed_check.is_none());
        // The same answer, to this linking, counts.
        d.internal(answer(new, -7)).await;
        assert_eq!(d.devs["RXCT"].device_speed, Some(-7));
        assert_ne!(d.devs["RXCT"].ctl.as_ref().unwrap().accel(), accel);
        assert_eq!(d.devs["RXCT"].asking, Asking::No);
        assert!(d.devs["RXCT"].speed_check.is_some());
        while let Ok(ev) = rx.try_recv() {
            assert!(!matches!(ev, Internal::Size { .. }), "an ended question answered");
        }
    }

    /// A phone that stops taking what it is sent loses the visit, not the
    /// daemon; an older connection's end is not the newer one's.
    #[tokio::test]
    async fn a_stuck_channel_ends_the_visit_and_an_old_one_says_nothing() {
        let (mut d, _path, mut rx) = unit_daemon("stuck", PHONE);
        let _phone = phone_up(&mut d, 1, Inject::Touch).await;
        let (serial, size, speed) = size_asked(&mut rx).await;
        d.size_known(&serial, size, speed).await;
        d.from_comp(FromComp::Enter { link: 1, frac: 0.5 }).await;
        for i in 0..100 {
            d.from_comp(FromComp::Button { code: 0x110, pressed: i % 2 == 0 }).await;
        }
        settle(&mut d).await;
        assert!(d.devs.is_empty() && d.nets.is_empty());
        let _phone = phone_up(&mut d, 2, Inject::Touch).await;
        d.net_event(net::Event::Down { peer: "s22".into(), id: 1 }).await;
        settle(&mut d).await;
        assert!(matches!(d.devs["RXCT"].via, Via::Wifi { id: 2, .. }));
    }

    /// The compositor went in the middle of a visit: the phone hears that it
    /// is over (its arrow goes), not only that the button is up.
    #[tokio::test]
    async fn a_visit_ends_on_the_phone_too_when_the_compositor_goes() {
        let (mut d, _path, mut rx) = unit_daemon("compgone", PHONE);
        let mut phone = phone_up(&mut d, 1, Inject::Touch).await;
        let (serial, size, speed) = size_asked(&mut rx).await;
        d.size_known(&serial, size, speed).await;
        let (ours, _theirs) = UnixStream::pair().unwrap();
        d.comp = Some((1, ours.into_split().1));
        d.from_comp(FromComp::Enter { link: 1, frac: 0.5 }).await;
        d.from_comp(FromComp::Button { code: 0x110, pressed: true }).await;
        d.comp_closed().await;
        let mut heard = Vec::new();
        while let Ok(m) = phone.try_recv() {
            heard.push(m);
        }
        assert_eq!(heard.last(), Some(&ToDevice::Leave), "{heard:?}");
        assert!(matches!(heard[heard.len() - 2], ToDevice::Pointer { buttons: 0, .. }), "{heard:?}");
    }

    /// The same with a key held: no more of it, and it comes up.
    #[tokio::test]
    async fn a_held_key_stops_when_the_compositor_goes() {
        let (mut d, _path, mut rx) = unit_daemon("compkey", PHONE);
        let mut phone = phone_up(&mut d, 1, Inject::Touch).await;
        let (serial, size, speed) = size_asked(&mut rx).await;
        d.size_known(&serial, size, speed).await;
        let (ours, _theirs) = UnixStream::pair().unwrap();
        d.comp = Some((1, ours.into_split().1));
        d.from_comp(FromComp::Enter { link: 1, frac: 0.5 }).await;
        d.from_comp(FromComp::Key { code: 14, pressed: true }).await;
        d.comp_closed().await;
        let mut heard = Vec::new();
        while let Ok(m) = phone.try_recv() {
            heard.push(m);
        }
        let up = ToDevice::Key { code: 14, mods: 0, pressed: false };
        assert!(heard.ends_with(&[up, ToDevice::Leave]), "{heard:?}");
        d.comp_retry = None;
        assert_eq!(d.next_deadline(), None, "nothing left to repeat");
    }

    /// Nobody to say who a device is: asked a few times, then not until
    /// something changes.
    #[tokio::test]
    async fn who_a_device_is_is_not_asked_forever() {
        let cfg = r#"{"devices":[{"serial":"RXCT","output":"DP-1","edge":"right"}]}"#;
        let (mut d, _path, _rx) = unit_daemon("asking", cfg);
        d.opts.net.keys = Some(net::tests::Ring::new(&[("s22", 1)]));
        d.look_for_peers();
        let mut n = 0;
        while d.ask_peers.is_some() {
            d.ask_paired();
            n += 1;
            assert!(n <= ASK_TIMES);
        }
        assert_eq!(n, ASK_TIMES);
        d.look_for_peers();
        assert!(d.ask_peers.is_some());
    }

    /// Back within the keyboard's grace: it is this visit's now, and does not
    /// go away in the middle of it.
    #[tokio::test]
    async fn the_keyboard_of_a_visit_soon_after_another_stays() {
        let (mut d, _path, mut rx) = unit_daemon("grace", PHONE);
        let mut phone = phone_up(&mut d, 1, Inject::Hid).await;
        let (serial, size, speed) = size_asked(&mut rx).await;
        d.size_known(&serial, size, speed).await;
        d.mouse_settled("RXCT").await;
        d.from_comp(FromComp::Enter { link: 1, frac: 0.5 }).await;
        d.from_comp(FromComp::Leave { link: 1, reason: LeaveReason::Returned }).await;
        d.from_comp(FromComp::Enter { link: 1, frac: 0.5 }).await;
        if let Some(t) = &mut d.devs.get_mut("RXCT").unwrap().keyboard_grace {
            *t = Instant::now();
        }
        d.tick().await;
        while let Ok(m) = phone.try_recv() {
            assert!(!matches!(m, ToDevice::HidClose { which: Which::Keyboard }));
        }
        assert!(d.devs["RXCT"].keyboard.is_some());
        // Not back: it goes when its time is up.
        d.from_comp(FromComp::Leave { link: 1, reason: LeaveReason::Returned }).await;
        d.devs.get_mut("RXCT").unwrap().keyboard_grace = Some(Instant::now());
        d.tick().await;
        assert!(d.devs["RXCT"].keyboard.is_none());
    }

    /// Settings hears of it by itself, not with whatever happens next.
    #[tokio::test]
    async fn a_refused_mouse_is_told() {
        let (mut d, _path, mut rx) = unit_daemon("refused", PHONE);
        let _phone = phone_up(&mut d, 1, Inject::Hid).await;
        let (serial, size, speed) = size_asked(&mut rx).await;
        d.size_known(&serial, size, speed).await;
        d.net_event(net::Event::HidGone { peer: "s22".into(), id: 1, which: Which::Mouse }).await;
        d.state_dirty = false;
        d.mouse_settled("RXCT").await;
        assert!(d.state_dirty);
        assert_eq!(state_of(&mut d).0, "error");
    }

    /// With Shizuku there, the phone gets the same mouse as over the cable.
    #[tokio::test]
    async fn a_real_mouse_goes_through_the_sealed_channel_as_on_the_cable() {
        let (mut d, _path, mut rx) = unit_daemon("nethid", PHONE);
        let mut phone = phone_up(&mut d, 1, Inject::Hid).await;
        let (serial, size, speed) = size_asked(&mut rx).await;
        d.size_known(&serial, size, speed).await;
        let Some(ToDevice::HidOpen { which: Which::Mouse, lines }) = phone.recv().await else { panic!("a mouse") };
        assert!(lines.contains("\"command\":\"register\""));
        d.mouse_settled("RXCT").await;
        assert_eq!(state_of(&mut d), ("active".into(), "wifi".into(), String::new()));
        assert!(matches!(phone.recv().await, Some(ToDevice::Press { buttons: 0, .. })), "parked");
        // Its `hid` died: with the connection; the app says what is left.
        d.net_event(net::Event::HidGone { peer: "s22".into(), id: 1, which: Which::Mouse }).await;
        settle(&mut d).await;
        assert!(d.devs.is_empty());
    }

    /// A device the file names by serial alone is matched to its pairing.
    #[tokio::test]
    async fn a_device_without_a_pairing_id_is_listened_for_once_it_is_found() {
        let cfg = r#"{"devices":[{"serial":"RXCT","output":"DP-1","edge":"right"}]}"#;
        let (mut d, path, _rx) = unit_daemon("nameless", cfg);
        d.reload_peers();
        assert!(d.peers.borrow().is_empty());
        assert_eq!(d.nameless(), ["RXCT"]);
        d.peers_found(peers::Known::from([("RXCT".into(), "s22".into())]));
        assert_eq!(*d.peers.borrow(), BTreeSet::from(["s22".to_string()]));
        assert!(d.nameless().is_empty());
        // The configuration itself is Settings' to write.
        assert!(Config::load(&path).unwrap().devices[0].peer().is_none());
        let _ = std::fs::remove_file(peers::path_beside(&path));
    }

    // R-F61 B1: ids are given anew on reload. B visited through id 2; A got
    // a second link and with it id 2, B's link is id 3 now. B's visit must
    // not stay stuck, and the compositor's Leave of id 2 is not A's.
    #[tokio::test]
    async fn a_visit_whose_link_changes_id_ends_and_its_leave_is_nobody_elses() {
        let (mut d, cfg, _rx) = unit_daemon(
            "b1",
            r#"{"devices":[{"serial":"A","links":[{"output":"eDP-1","edge":"right"}]},{"serial":"B","links":[{"output":"DP-2","edge":"left"}]}]}"#,
        );
        d.devices_changed(cable(&["A", "B"])).await;
        mice_up(&mut d);
        assert_eq!((ids(&d, "A"), ids(&d, "B")), (vec![1], vec![2]));
        d.from_comp(FromComp::Enter { link: 2, frac: 0.5 }).await;
        assert_eq!(visiting(&d), ["B"]);
        std::fs::write(
            &cfg,
            r#"{"devices":[{"serial":"A","links":[{"output":"eDP-1","edge":"right"},{"output":"eDP-1","edge":"top"}]},{"serial":"B","links":[{"output":"DP-2","edge":"left"}]}]}"#,
        )
        .unwrap();
        d.devices_changed(cable(&["A", "B"])).await;
        assert_eq!((ids(&d, "A"), ids(&d, "B")), (vec![1, 2], vec![3]));
        assert!(visiting(&d).is_empty(), "B's visit through the old id 2 is over");
        // The compositor ends it too (id 2 was disarmed): nobody's leave.
        d.from_comp(FromComp::Leave {
            link: 2,
            reason: LeaveReason::Disarmed,
        })
        .await;
        assert!(visiting(&d).is_empty());
        // B through its new id; motion goes to it.
        d.from_comp(FromComp::Enter { link: 3, frac: 0.5 }).await;
        assert_eq!(visiting(&d), ["B"]);
        // Only the stretch moves (same output and edge): the visit goes on.
        std::fs::write(
            &cfg,
            r#"{"devices":[{"serial":"A","links":[{"output":"eDP-1","edge":"right"},{"output":"eDP-1","edge":"top"}]},{"serial":"B","links":[{"output":"DP-2","edge":"left","start":20}]}]}"#,
        )
        .unwrap();
        d.devices_changed(cable(&["A", "B"])).await;
        assert_eq!(visiting(&d), ["B"]);
        // An enter of another device ends a visit nobody said was over.
        d.from_comp(FromComp::Enter { link: 1, frac: 0.5 }).await;
        assert_eq!(visiting(&d), ["A"]);
        let _ = std::fs::remove_dir_all(cfg.parent().unwrap());
    }

    // R-F61 S1: a device just on the cable gets no mouse while the Sidecar
    // check waits for adb, and an older check's answer changes nothing.
    #[tokio::test]
    async fn a_device_waits_for_the_sidecar_check_and_a_stale_answer_is_dropped() {
        let (mut d, cfg, _rx) = unit_daemon(
            "s1",
            r#"{"devices":[{"serial":"A","output":"eDP-1","edge":"right"},{"serial":"B","output":"DP-2","edge":"left"},{"serial":"C","output":"DP-2","edge":"right"}]}"#,
        );
        d.sidecar_gen = 2;
        d.sidecar_pending = true;
        d.devices_changed(cable(&["A", "B"])).await;
        assert!(d.devs.is_empty() && d.deferred, "no mouse before the check answers");
        let paused = |s: &str| std::collections::BTreeMap::from([(s.to_string(), "extend over usb".to_string())]);
        d.internal(Internal::Paused {
            seq: 1,
            map: Default::default(),
            names: Vec::new(),
        })
        .await;
        assert!(d.devs.is_empty() && d.sidecar_pending, "a stale answer");
        d.internal(Internal::Paused {
            seq: 2,
            map: paused("A"),
            names: vec![("A".into(), "Tab".into())],
        })
        .await;
        assert!(!d.sidecar_pending);
        assert_eq!(d.devs.keys().collect::<Vec<_>>(), ["B"], "A is in a Sidecar session");
        assert_eq!(d.android_names.get("A").map(String::as_str), Some("Tab"));
        // C comes while a check waits; the answer leaves the pause as it
        // was, and C gets its mouse then.
        d.sidecar_gen = 3;
        d.sidecar_pending = true;
        d.devices_changed(cable(&["A", "B", "C"])).await;
        assert!(!d.devs.contains_key("C"));
        d.internal(Internal::Paused {
            seq: 3,
            map: paused("A"),
            names: Vec::new(),
        })
        .await;
        let mut have: Vec<&String> = d.devs.keys().collect();
        have.sort();
        assert_eq!(have, ["B", "C"]);
        let _ = std::fs::remove_dir_all(cfg.parent().unwrap());
    }

    // R-F61b S1b: the 5 s recheck must not start a new check over one that
    // still waits for adb: its answer would be dropped, and with a device
    // that hangs adb past 5 s no answer would ever land (the device stays
    // paused, a new one never gets its mouse).
    #[tokio::test]
    async fn the_recheck_waits_for_a_check_still_asking_adb() {
        let (mut d, cfg, _rx) = unit_daemon("s1b", r#"{"devices":[]}"#);
        d.sidecar_gen = 5;
        d.sidecar_pending = true;
        d.pause_check = Some(Instant::now() - Duration::from_millis(1));
        d.tick().await;
        assert_eq!(d.sidecar_gen, 5, "the check in flight was dropped");
        assert!(d.sidecar_pending);
        assert!(d.pause_check.is_some_and(|t| t > Instant::now()), "looked at again later");
        // Its answer still lands.
        d.internal(Internal::Paused {
            seq: 5,
            map: Default::default(),
            names: Vec::new(),
        })
        .await;
        assert!(!d.sidecar_pending);
        let _ = std::fs::remove_dir_all(cfg.parent().unwrap());
    }
}
