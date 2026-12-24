//! Connected Devices: Lume Connect (`lumed`), Cross-Device Continuity
//! (ClipSync, file receive, notification mirroring, earbuds handoff), and
//! Syncthing folder sync.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::canvas::{self, Canvas, Geometry};
use cosmic::iced::widget::text::{LineHeight, Wrapping};
use cosmic::iced::widget::{Stack, mouse_area};
use cosmic::iced::{Alignment, Background, Border, Color, Font, Length, Point, Rectangle, Shadow, Size, Subscription, Task, Vector};
use cosmic::widget;
use lume_settings_core::clipboard::Copied;
use lume_settings_core::devices::{
    self, CrossDevicePrefs, LumeConnectState, PeerDevice, Snapshot, SyncFolder, SyncthingState,
};
use lume_shell_core::buds::{self, Bluetooth, Moment};
use lume_ui::shell::focus;
use lume_ui::shell::label::{Kind as Tone, label as tag};
use lume_ui::shell::level::{Kind as Level, level};
use lume_ui::symbol::{Symbol, sym, symbol};
use lume_ui::text::Style;
use lume_ui::tokens;

use super::Ctx;
use crate::demo::Drawn;
use crate::look::{Look, mix};
use crate::widgets::{
    self, FieldEdge, RADIUS_CTL, button_class, card, card_pad, ghost_button, group, line_px, nevoa, page, plain, row,
    row_pad, said, select, small_button, stepper, styled, switch_row, text, text_button, text_field,
};

const MODAL_IN_MS: f32 = 220.0;
const MODAL_OUT_MS: f32 = 150.0;
/// What is read sooner than this is not said to be on its way.
const CHECKING_AFTER: Duration = Duration::from_millis(200);
const STATUS_TTL: Duration = Duration::from_secs(5);
/// As long as the token is on the clipboard.
const TOKEN_NOTE: Duration = Duration::from_secs(60);
const REFRESH_AFTER_ACTION: Duration = Duration::from_millis(900);

const TRANSPORTS: &[(&str, &str, &str)] = &[
    ("tailscale", "1. Tailscale Direct", "Encrypted WireGuard mesh"),
    ("relay", "2. WSS Relay", "Zero-config cloud fallback"),
    ("bt", "3. Bluetooth PAN", "Offline local peer link"),
];

const PILL_MODES: &[(&str, &str)] = &[
    ("auto", "Auto"),
    ("always", "Always"),
    ("hidden", "Hidden"),
];

const PILL_MODE_LABELS: &[&str] = &["Auto", "Always", "Hidden"];

const SYNC_DIRECTIONS: &[(&str, &str)] = &[
    ("sendreceive", "Send & Receive"),
    ("sendonly", "Send Only"),
    ("receiveonly", "Receive Only"),
];

const SYNC_DIRECTION_LABELS: &[&str] = &["Send & Receive", "Send Only", "Receive Only"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Connect,
    CrossDevice,
    Syncthing,
}

/// Whether a phone can be paired now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pairing {
    /// Not read yet.
    Unknown,
    /// There is nothing to start.
    Absent,
    Stopped,
    NoToken,
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModalKind {
    PairDevice,
    AddFolder,
}

#[derive(Debug, Clone)]
struct StatusBanner {
    text: String,
    is_error: bool,
    generation: u64,
}

pub struct Page {
    tab: Tab,
    connect: LumeConnectState,
    syncthing: SyncthingState,
    prefs: CrossDevicePrefs,
    buds: buds::State,
    /// Since when it is on screen: what the hub said before is not told.
    shown: Option<Moment>,
    now: Moment,
    /// The hub was asked where the earbuds are, once for each time that the page opens.
    asked_where: bool,
    loaded: bool,
    busy: bool,

    expanded_device: Option<String>,
    status: Option<StatusBanner>,
    status_gen: u64,
    /// How the last copy of the token went, said in its own row: the banner is at the top of the
    /// page, out of sight of the button.
    token_note: Option<String>,
    token_failed: bool,
    /// There is no Lume Connect here, as last read or as the last restart found.
    absent: bool,
    token_gen: u64,

    // Active modal state + smooth Tahoe sheet animation.
    modal: Option<ModalKind>,
    /// The window has its private title (`private_title`): until then the pairing dialog is
    /// drawn without its code.
    pub secret_allowed: bool,
    modal_born: Option<Instant>,
    modal_closing: Option<Instant>,

    // Add Folder modal form fields.
    folder_label: String,
    folder_path: String,
    folder_mode_idx: usize,
}

#[derive(Debug, Clone)]
pub enum Msg {
    SelectTab(Tab),
    Refresh,
    SnapshotLoaded(Option<Box<Snapshot>>),
    BudsState(Box<buds::State>),
    /// The line of the earbuds says how long ago.
    WhereTick,

    // Lume Connect actions
    RestartLumed,
    SelectTransport(&'static str),
    ToggleDeviceExpand(String),
    PingDevice(String),
    ScreenMirror(String),
    SendFiles(String),
    ToggleDeviceClip(String),
    ToggleDeviceNotif(String),
    ToggleDeviceRadios(String),
    CopyToken,
    TokenCopied { generation: u64, ended: Result<Copied, String> },
    TokenNoteOver(u64),

    // Shared Audio (Earbuds Handoff)
    BudsBringHere,
    BudsLocate,
    BudsNoise(i32),

    // Cross-Device preferences
    SetClipSync(bool),
    SetClipImages(bool),
    SetClipMaxMb(f32),
    SetClipPrivacy(bool),
    SendTestClip,
    SetReceiveDir(String),
    CommitReceiveDir,
    OpenReceiveDir,
    SetMirrorNotifs(bool),
    SetRemoteRadios(bool),
    SetLowBatteryPct(f32),

    // Syncthing actions & bridge preferences
    SyncthingToggleAll,
    SyncthingRescanAll,
    SyncthingOpenUi,
    SyncthingToggleFolder(String, bool),
    SyncthingRescanFolder(String),
    OpenFolder(String),
    SetAutoLinkSyncthing(bool),
    SetPauseOnMetered(bool),
    SetPillMode(usize),
    SetRateLimit(f32),

    // Modals
    OpenPairModal,
    OpenAddFolderModal,
    CloseModal,
    ModalTick,
    FolderLabelInput(String),
    FolderPathInput(String),
    FolderModePick(usize),
    SubmitAddFolder,

    // Async action feedback
    ActionDone { ok: bool, message: String, refresh: bool },
    ClearStatus(u64),
    DismissStatus,
    Noop,
}

fn empty_connect() -> LumeConnectState {
    LumeConnectState {
        daemon_running: false,
        absent: false,
        socket_exists: false,
        relay_url: String::new(),
        token_present: false,
        preferred_transport: "tailscale".to_string(),
        devices: Vec::new(),
        pairing_pin: "000000".to_string(),
        direct_port: devices::DIRECT_PORT,
    }
}

fn empty_syncthing() -> SyncthingState {
    SyncthingState {
        running: false,
        api_available: false,
        web_url: String::new(),
        connected_peers: 0,
        total_peers: 0,
        all_paused: false,
        folders: Vec::new(),
    }
}

fn read_snapshot_task(store: lume_settings_core::store::Store) -> Task<Msg> {
    Task::future(async move {
        let snap = tokio::task::spawn_blocking(move || devices::read_snapshot(&store)).await.ok();
        Msg::SnapshotLoaded(snap.map(Box::new))
    })
}

fn refresh_after(delay: Duration) -> Task<Msg> {
    Task::future(async move {
        tokio::time::sleep(delay).await;
        Msg::Refresh
    })
}

fn buds_stream() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    cosmic::iced::stream::channel(4, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let mut rx = buds::spawn();
        let initial = rx.borrow().clone();
        if out.send(Msg::BudsState(Box::new(initial))).await.is_err() {
            return;
        }
        while rx.changed().await.is_ok() {
            let state = rx.borrow().clone();
            if out.send(Msg::BudsState(Box::new(state))).await.is_err() {
                break;
            }
        }
        std::future::pending::<()>().await;
    })
}

/// Ask Devices to open with the pairing dialog up (`lume-settings devices/pair`).
static OPEN_PAIR: AtomicBool = AtomicBool::new(false);

pub fn request_pair_modal() {
    OPEN_PAIR.store(true, Ordering::Relaxed);
}

impl Page {
    fn take_pair_request(&mut self) {
        if OPEN_PAIR.swap(false, Ordering::Relaxed) {
            self.open_modal(ModalKind::PairDevice);
        }
    }

    pub fn new(ctx: &Ctx) -> (Page, Task<Msg>) {
        let prefs = CrossDevicePrefs::load(&ctx.store);
        buds::set_watching(true);
        let page = Page {
            tab: Tab::Connect,
            connect: empty_connect(),
            syncthing: empty_syncthing(),
            prefs,
            buds: buds::State::default(),
            shown: None,
            now: Moment::now(),
            asked_where: false,
            loaded: false,
            busy: false,
            expanded_device: None,
            status: None,
            status_gen: 0,
            token_note: None,
            token_failed: false,
            absent: false,
            token_gen: 0,
            modal: None,
            secret_allowed: false,
            modal_born: None,
            modal_closing: None,
            folder_label: String::new(),
            folder_path: String::new(),
            folder_mode_idx: 0,
        };
        let mut page = page;
        page.take_pair_request();
        (page, read_snapshot_task(ctx.store.clone()))
    }

    pub fn shown(&mut self, ctx: &Ctx) -> Task<Msg> {
        self.prefs = CrossDevicePrefs::load(&ctx.store);
        buds::set_watching(true);
        self.take_pair_request();
        read_snapshot_task(ctx.store.clone())
    }

    pub fn left(&mut self) {
        self.close_modal_immediately();
        buds::set_watching(false);
        (self.shown, self.asked_where) = (None, false);
    }

    pub fn wants_secret(&self) -> bool {
        self.modal == Some(ModalKind::PairDevice)
    }

    /// Whether the pairing code is drawn.
    pub(crate) fn draws_secret(&self) -> bool {
        self.secret_allowed && self.wants_secret()
    }

    pub fn modal_open(&self) -> bool {
        self.modal.is_some()
    }

    pub fn modal_overlay<'a>(&'a self, look: &'a Look) -> Option<Element<'a, Msg>> {
        match self.modal? {
            ModalKind::PairDevice => Some(self.pair_modal(look)),
            ModalKind::AddFolder => Some(self.add_folder_modal(look)),
        }
    }

    fn set_status(&mut self, message: impl Into<String>, is_error: bool) -> Task<Msg> {
        self.status_gen = self.status_gen.wrapping_add(1);
        let generation = self.status_gen;
        self.status = Some(StatusBanner { text: message.into(), is_error, generation });
        Task::future(async move {
            tokio::time::sleep(STATUS_TTL).await;
            Msg::ClearStatus(generation)
        })
    }

    fn token_caption(&self) -> &str {
        self.token_note.as_deref().unwrap_or("Shared secret used to pair and authenticate peers")
    }

    fn save_prefs(&self, ctx: &mut Ctx) {
        self.prefs.save(&mut ctx.store);
        ctx.set_in_object(
            "connected_devices",
            "preferred_transport",
            serde_json::json!(self.connect.preferred_transport),
        );
    }

    fn open_modal(&mut self, kind: ModalKind) {
        self.modal = Some(kind);
        self.modal_born = Some(Instant::now());
        self.modal_closing = None;
    }

    fn begin_modal_close(&mut self) {
        if self.modal.is_some() && self.modal_closing.is_none() {
            self.modal_closing = Some(Instant::now());
        }
    }

    fn close_modal_immediately(&mut self) {
        self.modal = None;
        self.modal_born = None;
        self.modal_closing = None;
    }

    fn modal_animating(&self) -> bool {
        if self.modal.is_none() {
            return false;
        }
        if self.modal_closing.is_some() {
            return true;
        }
        self.modal_born.is_some_and(|t| t.elapsed().as_secs_f32() * 1000.0 < MODAL_IN_MS + 16.0)
    }

    fn modal_progress(&self) -> f32 {
        if let Some(at) = self.modal_closing {
            let u = (at.elapsed().as_secs_f32() * 1000.0 / MODAL_OUT_MS).clamp(0.0, 1.0);
            return 1.0 - u * u * u;
        }
        let Some(born) = self.modal_born else {
            return 1.0;
        };
        let u = (born.elapsed().as_secs_f32() * 1000.0 / MODAL_IN_MS).clamp(0.0, 1.0);
        1.0 - (1.0 - u).powi(3)
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::SelectTab(tab) => {
                self.tab = tab;
            }
            Msg::Refresh => {
                return read_snapshot_task(ctx.store.clone());
            }
            Msg::SnapshotLoaded(Some(snap)) => {
                self.connect = snap.connect;
                self.absent = self.connect.absent;
                self.syncthing = snap.syncthing;
                self.loaded = true;
            }
            Msg::SnapshotLoaded(None) => {
                self.loaded = true;
            }
            Msg::BudsState(state) => {
                self.buds = *state;
                self.now = Moment::now();
                self.shown.get_or_insert(self.now);
                // Somebody asked already, and that answer comes now.
                self.asked_where |= self.buds.locating;
                if self.asks_where() {
                    self.asked_where = true;
                    buds::locate();
                }
            }
            Msg::WhereTick => self.now = Moment::now(),
            Msg::RestartLumed => {
                self.busy = true;
                self.absent = false;
                return Task::future(async {
                    let res = tokio::task::spawn_blocking(devices::restart_lumed)
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()));
                    match res {
                        Ok(()) => Msg::ActionDone { ok: true, message: widgets::said("lumed restarted", "Lume Connect restarted").into(), refresh: true },
                        Err(e) => {
                            log::warn!("restart of lumed: {e}");
                            Msg::ActionDone { ok: false, message: not_restarted(&e), refresh: true }
                        }
                    }
                });
            }
            Msg::SelectTransport(transport) => {
                self.connect.preferred_transport = transport.to_string();
                ctx.set_in_object("connected_devices", "preferred_transport", serde_json::json!(transport));
                let title = TRANSPORTS.iter().find(|t| t.0 == transport).map(|t| t.1).unwrap_or(transport);
                return self.set_status(format!("Preferred transport set to {title}"), false);
            }
            Msg::ToggleDeviceExpand(id) => {
                if self.expanded_device.as_deref() == Some(id.as_str()) {
                    self.expanded_device = None;
                } else {
                    self.expanded_device = Some(id);
                }
            }
            Msg::PingDevice(id) => {
                let name = self
                    .connect
                    .devices
                    .iter()
                    .find(|d| d.id == id)
                    .map(|d| d.name.clone())
                    .unwrap_or_else(|| id.clone());
                return Task::future(async move {
                    let res = tokio::task::spawn_blocking(move || devices::ping_device(&id))
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()));
                    match res {
                        Ok(reply) if !reply.trim().is_empty() => {
                            Msg::ActionDone { ok: true, message: format!("{name}: {reply}"), refresh: false }
                        }
                        Ok(_) => Msg::ActionDone { ok: true, message: format!("Pinged {name}"), refresh: false },
                        Err(e) => Msg::ActionDone { ok: false, message: format!("Ping {name} failed: {e}"), refresh: false },
                    }
                });
            }
            // It says itself how it goes, in its window.
            Msg::ScreenMirror(id) => lume_shell_core::detached::launch("lume-mirror", [id]),
            Msg::SendFiles(id) => {
                let name = self
                    .connect
                    .devices
                    .iter()
                    .find(|d| d.id == id)
                    .map(|d| d.name.clone())
                    .unwrap_or_else(|| id.clone());
                let dir = if self.prefs.receive_dir.trim().is_empty() {
                    "~/Downloads".to_string()
                } else {
                    self.prefs.receive_dir.clone()
                };
                return Task::future(async move {
                    let res = tokio::task::spawn_blocking(move || devices::open_folder(&dir))
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()));
                    match res {
                        Ok(()) => Msg::ActionDone {
                            ok: true,
                            message: format!("Opened transfer folder for {name}"),
                            refresh: false,
                        },
                        Err(e) => Msg::ActionDone {
                            ok: false,
                            message: format!("Could not open folder: {e}"),
                            refresh: false,
                        },
                    }
                });
            }
            Msg::ToggleDeviceClip(id) => {
                if let Some(dev) = self.connect.devices.iter_mut().find(|d| d.id == id) {
                    dev.clip_sync = !dev.clip_sync;
                    let state = if dev.clip_sync { "enabled" } else { "paused" };
                    let name = dev.name.clone();
                    ctx.set_in_object("lume_connect_devices", &format!("{id}.clip_sync"), serde_json::json!(dev.clip_sync));
                    return self.set_status(format!("ClipSync {state} for {name}"), false);
                }
            }
            Msg::ToggleDeviceNotif(id) => {
                if let Some(dev) = self.connect.devices.iter_mut().find(|d| d.id == id) {
                    dev.notif_mirror = !dev.notif_mirror;
                    let state = if dev.notif_mirror { "enabled" } else { "muted" };
                    let name = dev.name.clone();
                    ctx.set_in_object("lume_connect_devices", &format!("{id}.notif_mirror"), serde_json::json!(dev.notif_mirror));
                    return self.set_status(format!("Notification mirroring {state} for {name}"), false);
                }
            }
            Msg::ToggleDeviceRadios(id) => {
                if let Some(dev) = self.connect.devices.iter_mut().find(|d| d.id == id) {
                    dev.radios = !dev.radios;
                    let state = if dev.radios { "enabled" } else { "disabled" };
                    let name = dev.name.clone();
                    ctx.set_in_object("lume_connect_devices", &format!("{id}.radios"), serde_json::json!(dev.radios));
                    return self.set_status(format!("Remote radios {state} for {name}"), false);
                }
            }
            Msg::CopyToken => {
                self.token_note = None;
                self.token_gen = self.token_gen.wrapping_add(1);
                let generation = self.token_gen;
                return Task::future(async move {
                    let ended = tokio::task::spawn_blocking(devices::copy_token_to_clipboard)
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()));
                    Msg::TokenCopied { generation, ended }
                });
            }
            Msg::TokenCopied { generation, ended } => {
                if generation != self.token_gen {
                    return Task::none();
                }
                let failed = ended.is_err();
                self.token_failed = failed;
                self.token_note = Some(match ended {
                    Ok(Copied::ForAMinute) => "Copied: it leaves the clipboard in 1 minute".into(),
                    Ok(Copied::UntilTheNextCopy) => "Copied to the clipboard".into(),
                    Err(e) => format!("Not copied: {e}"),
                });
                if !failed {
                    return Task::future(async move {
                        tokio::time::sleep(TOKEN_NOTE).await;
                        Msg::TokenNoteOver(generation)
                    });
                }
            }
            Msg::TokenNoteOver(generation) => {
                if generation == self.token_gen {
                    self.token_note = None;
                }
            }
            Msg::BudsBringHere => {
                buds::bring_here();
                return self.set_status("Requesting earbuds handoff to this PC…", false);
            }
            Msg::BudsLocate => {
                buds::locate();
                return self.set_status("Locating earbuds…", false);
            }
            Msg::BudsNoise(mode) => {
                buds::set_noise(mode);
                let label = match mode {
                    1 => "ANC On",
                    2 => "Ambient",
                    _ => "Off",
                };
                return self.set_status(format!("Earbuds noise mode set to {label}"), false);
            }
            Msg::SetClipSync(on) => {
                self.prefs.clip_sync = on;
                self.save_prefs(ctx);
            }
            Msg::SetClipImages(on) => {
                self.prefs.clip_images = on;
                self.save_prefs(ctx);
            }
            Msg::SetClipMaxMb(val) => {
                self.prefs.clip_max_mb = (val.round() as u32).clamp(2, 50);
                self.save_prefs(ctx);
            }
            Msg::SetClipPrivacy(on) => {
                self.prefs.clip_privacy_guard = on;
                self.save_prefs(ctx);
            }
            Msg::SendTestClip => {
                return Task::future(async {
                    let res = tokio::task::spawn_blocking(devices::send_test_clip)
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()));
                    match res {
                        Ok(m) if !m.trim().is_empty() => Msg::ActionDone { ok: true, message: m, refresh: false },
                        Ok(_) => Msg::ActionDone { ok: true, message: "Sent test clipboard item".into(), refresh: false },
                        Err(e) => Msg::ActionDone { ok: false, message: format!("Test clip failed: {e}"), refresh: false },
                    }
                });
            }
            Msg::SetReceiveDir(dir) => {
                self.prefs.receive_dir = dir;
            }
            Msg::CommitReceiveDir => {
                self.save_prefs(ctx);
                return self.set_status("Receive folder saved", false);
            }
            Msg::OpenReceiveDir => {
                let dir = self.prefs.receive_dir.clone();
                return Task::future(async move {
                    let res = tokio::task::spawn_blocking(move || devices::open_folder(&dir))
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()));
                    match res {
                        Ok(()) => Msg::ActionDone { ok: true, message: "Opened receive folder".into(), refresh: false },
                        Err(e) => Msg::ActionDone { ok: false, message: format!("Open folder failed: {e}"), refresh: false },
                    }
                });
            }
            Msg::SetMirrorNotifs(on) => {
                self.prefs.mirror_notifications = on;
                self.save_prefs(ctx);
            }
            Msg::SetRemoteRadios(on) => {
                self.prefs.remote_radios = on;
                self.save_prefs(ctx);
            }
            Msg::SetLowBatteryPct(val) => {
                self.prefs.low_battery_pct = (val.round() as u32).clamp(5, 40);
                self.save_prefs(ctx);
            }
            Msg::SyncthingToggleAll => {
                let next_paused = !self.syncthing.all_paused;
                self.syncthing.all_paused = next_paused;
                return Task::future(async move {
                    let res = tokio::task::spawn_blocking(move || devices::syncthing_set_all_paused(next_paused))
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()));
                    let verb = if next_paused { "Paused all Syncthing folders" } else { "Resumed all Syncthing folders" };
                    match res {
                        Ok(()) => Msg::ActionDone { ok: true, message: verb.into(), refresh: true },
                        Err(e) => Msg::ActionDone { ok: false, message: format!("Syncthing error: {e}"), refresh: true },
                    }
                });
            }
            Msg::SyncthingRescanAll => {
                return Task::future(async {
                    let res = tokio::task::spawn_blocking(|| devices::syncthing_rescan(None))
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()));
                    match res {
                        Ok(()) => Msg::ActionDone { ok: true, message: "Rescanning all folders…".into(), refresh: true },
                        Err(e) => Msg::ActionDone { ok: false, message: format!("Rescan failed: {e}"), refresh: false },
                    }
                });
            }
            Msg::SyncthingOpenUi => {
                return Task::future(async {
                    let res = tokio::task::spawn_blocking(devices::open_syncthing_ui)
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()));
                    match res {
                        Ok(()) => Msg::ActionDone { ok: true, message: "Opened Syncthing Web UI".into(), refresh: false },
                        Err(e) => Msg::ActionDone { ok: false, message: format!("Could not open Web UI: {e}"), refresh: false },
                    }
                });
            }
            Msg::SyncthingToggleFolder(id, pause) => {
                if let Some(f) = self.syncthing.folders.iter_mut().find(|f| f.id == id) {
                    f.paused = pause;
                }
                return Task::future(async move {
                    let res = tokio::task::spawn_blocking(move || devices::syncthing_set_folder_paused(&id, pause))
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()));
                    let msg = if pause { "Folder paused" } else { "Folder resumed" };
                    match res {
                        Ok(()) => Msg::ActionDone { ok: true, message: msg.into(), refresh: true },
                        Err(e) => Msg::ActionDone { ok: false, message: format!("Syncthing error: {e}"), refresh: true },
                    }
                });
            }
            Msg::SyncthingRescanFolder(id) => {
                return Task::future(async move {
                    let res = tokio::task::spawn_blocking(move || devices::syncthing_rescan(Some(&id)))
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()));
                    match res {
                        Ok(()) => Msg::ActionDone { ok: true, message: "Rescanning folder…".into(), refresh: true },
                        Err(e) => Msg::ActionDone { ok: false, message: format!("Rescan failed: {e}"), refresh: false },
                    }
                });
            }
            Msg::OpenFolder(path) => {
                return Task::future(async move {
                    let res = tokio::task::spawn_blocking(move || devices::open_folder(&path))
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()));
                    match res {
                        Ok(()) => Msg::ActionDone { ok: true, message: "Opened folder".into(), refresh: false },
                        Err(e) => Msg::ActionDone { ok: false, message: format!("Open folder failed: {e}"), refresh: false },
                    }
                });
            }
            Msg::SetAutoLinkSyncthing(on) => {
                self.prefs.auto_link_syncthing = on;
                self.save_prefs(ctx);
            }
            Msg::SetPauseOnMetered(on) => {
                self.prefs.pause_on_metered = on;
                self.save_prefs(ctx);
            }
            Msg::SetPillMode(idx) => {
                if let Some(&(mode, _)) = PILL_MODES.get(idx) {
                    self.prefs.syncthing_pill_mode = mode.to_string();
                    self.save_prefs(ctx);
                }
            }
            Msg::SetRateLimit(val) => {
                self.prefs.syncthing_limit_mb = (val.round() as u32).clamp(0, 100);
                self.save_prefs(ctx);
            }
            Msg::OpenPairModal => {
                self.open_modal(ModalKind::PairDevice);
            }
            Msg::OpenAddFolderModal => {
                self.folder_label.clear();
                self.folder_path.clear();
                self.folder_mode_idx = 0;
                self.open_modal(ModalKind::AddFolder);
            }
            Msg::CloseModal => {
                self.begin_modal_close();
            }
            Msg::ModalTick => {
                if let Some(at) = self.modal_closing
                    && at.elapsed().as_secs_f32() * 1000.0 >= MODAL_OUT_MS
                {
                    self.close_modal_immediately();
                }
            }
            Msg::FolderLabelInput(s) => self.folder_label = s,
            Msg::FolderPathInput(s) => self.folder_path = s,
            Msg::FolderModePick(idx) => self.folder_mode_idx = idx.min(SYNC_DIRECTIONS.len() - 1),
            Msg::SubmitAddFolder => {
                let label_val = self.folder_label.trim().to_string();
                let path_val = self.folder_path.trim().to_string();
                if label_val.is_empty() || path_val.is_empty() {
                    return Task::none();
                }
                let mode = SYNC_DIRECTIONS[self.folder_mode_idx].0.to_string();
                self.begin_modal_close();
                return Task::future(async move {
                    let label_copy = label_val.clone();
                    let res = tokio::task::spawn_blocking(move || {
                        devices::syncthing_add_folder(&label_val, &path_val, &mode)
                    })
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()));
                    match res {
                        Ok(()) => Msg::ActionDone {
                            ok: true,
                            message: format!("Added synced folder \"{label_copy}\""),
                            refresh: true,
                        },
                        Err(e) => Msg::ActionDone {
                            ok: false,
                            message: format!("Add folder failed: {e}"),
                            refresh: false,
                        },
                    }
                });
            }
            Msg::ActionDone { ok, message, refresh } => {
                self.busy = false;
                self.absent |= !ok && message == NOT_INSTALLED;
                let status_task = self.set_status(message, !ok);
                if refresh {
                    return Task::batch([
                        status_task,
                        read_snapshot_task(ctx.store.clone()),
                        refresh_after(REFRESH_AFTER_ACTION),
                    ]);
                }
                return status_task;
            }
            Msg::ClearStatus(generation) => {
                if self.status.as_ref().is_some_and(|s| s.generation == generation) {
                    self.status = None;
                }
            }
            Msg::DismissStatus => {
                self.status = None;
            }
            Msg::Noop => {}
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let mut blocks: Vec<Element<'a, Msg>> = Vec::with_capacity(6);

        blocks.push(self.top_bar(look));

        if let Some(banner) = &self.status {
            blocks.push(status_banner(banner, look));
        }

        match self.tab {
            Tab::Connect => self.view_connect(&mut blocks, look),
            Tab::CrossDevice => self.view_cross_device(&mut blocks, look),
            Tab::Syncthing => self.view_syncthing(&mut blocks, look),
        }

        blocks.push(widget::Space::new().height(Length::Fixed(8.0)).into());
        page(blocks)
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        let mut subs = vec![Subscription::run(buds_stream)];
        if self.whereabouts().is_some() {
            subs.push(cosmic::iced::time::every(Duration::from_secs(10)).map(|_| Msg::WhereTick));
        }
        if self.modal_animating() {
            // One step per frame drawn, none when the window is not.
            subs.push(cosmic::iced::window::frames().map(|_| Msg::ModalTick));
        }
        Subscription::batch(subs)
    }

    fn top_bar<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let tabs = widgets::segmented_control(
            &[
                (Tab::Connect, "Lume Connect"),
                (Tab::CrossDevice, "Cross-Device"),
                (Tab::Syncthing, "Syncthing"),
            ],
            self.tab,
            Msg::SelectTab,
            false,
            look,
        );

        let pair_btn = widgets::toolbar_button("+ Pair Device")
            .filled()
            .view(self.may_pair().then_some(Msg::OpenPairModal), look);

        widget::row::with_children(vec![
            tabs,
            widget::Space::new().width(Length::Fill).into(),
            pair_btn,
        ])
        .spacing(10)
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .into()
    }

    // ─── Tab 1: Lume Connect ─────────────────────────────────────────────────

    fn view_connect<'a>(&'a self, blocks: &mut Vec<Element<'a, Msg>>, look: &Look) {
        // Desktop Hub status + Transport priority card
        let online_count = self.connect.devices.iter().filter(|d| d.online).count();
        let total_count = self.connect.devices.len();
        let missing = self.missing();
        let unread = nevoa() && !self.loaded;
        let dot_color = if missing || unread {
            look.fg_subtle
        } else if self.connect.daemon_running {
            look.palette.success
        } else {
            look.palette.danger
        };
        let hub_status = if !self.loaded {
            widgets::said(CHECKING_TODAY, CHECKING).to_string()
        } else if self.connect.daemon_running {
            let sock = match (nevoa(), self.connect.socket_exists) {
                (true, true) => "",
                (true, false) => " · Can't reach the service",
                (false, true) => " · Socket ready",
                (false, false) => " · Socket missing",
            };
            format!("Running{sock} · {online_count} of {total_count} online")
        } else if missing {
            "Not installed on this computer".to_string()
        } else {
            widgets::said(
                "Daemon stopped · Start or restart lumed to accept peer connections",
                "Not running · Press Restart to connect your devices",
            )
            .to_string()
        };

        let mut hub_header = widget::row::with_children(vec![
            status_dot(dot_color, 9.0),
            widget::column::with_children(vec![
                name(widgets::said("Desktop Hub (lumed)", "Desktop Hub"), 14.0, look),
                about(hub_status, look),
            ])
            .spacing(2)
            .width(Length::Fill)
            .into(),
            small_button("Refresh", Some(Msg::Refresh), look),
        ])
        .spacing(10)
        .align_y(Alignment::Center)
        .width(Length::Fill);
        if !missing && !unread {
            // Of what is not there it would start nothing.
            hub_header = hub_header.push(small_button(if self.busy { "Restarting…" } else { "Restart" }, (!self.busy).then_some(Msg::RestartLumed), look));
        }

        // 3-card transport priority selector
        let transport_cards: Vec<Element<'a, Msg>> = TRANSPORTS
            .iter()
            .map(|&(key, title, sub)| {
                let selected = self.connect.preferred_transport.eq_ignore_ascii_case(key);
                transport_card(title, sub, selected, Msg::SelectTransport(key), look)
            })
            .collect();

        let transport_section = widget::column::with_children(vec![
            text::<Msg>("Transport Priority", 12.0, look.fg_subtle, Weight::Medium).into(),
            widget::row::with_children(transport_cards).spacing(8).width(Length::Fill).into(),
        ])
        .spacing(8)
        .width(Length::Fill);

        let hub_card = parts(hub_header, padded(transport_section, if nevoa() { 5.0 } else { 0.0 }), look);
        blocks.push(group("Desktop Hub", hub_card, look));

        // Paired Devices list
        if self.connect.devices.is_empty() {
            let empty_card = invite(
                sym::LAPTOPCOMPUTER_AND_IPHONE,
                "devices",
                sign(look),
                "No paired devices yet",
                if missing {
                    "Install Lume Connect to pair your devices."
                } else {
                    "Pair your phone, tablet, or laptop with Lume Connect to sync clipboards, mirror notifications, and transfer files."
                },
                vec![text_button("+ Pair Device").filled().view(self.may_pair().then_some(Msg::OpenPairModal), look)],
                Invite::Page,
                look,
            );
            blocks.push(group("Paired Devices", empty_card, look));
        } else {
            let mut dev_col = widget::column::with_capacity(self.connect.devices.len()).spacing(10).width(Length::Fill);
            for dev in &self.connect.devices {
                let expanded = self.expanded_device.as_deref() == Some(dev.id.as_str());
                dev_col = dev_col.push(device_card(dev, expanded, look));
            }
            blocks.push(group("Paired Devices", dev_col.into(), look));
        }

        // Shared Audio (Earbuds Handoff)
        blocks.push(group("Shared Audio", self.earbuds_card(look), look));

        // Relay & Security
        let relay_display = if self.connect.relay_url.is_empty() {
            "Not configured".to_string()
        } else {
            self.connect.relay_url.clone()
        };
        let token_badge = if self.connect.token_present {
            pill_badge("Token Present", Tone::Good, look)
        } else {
            pill_badge("No Token", Tone::Neutral, look)
        };
        let relay_rows = vec![
            row(
                "Relay URL",
                Some("WSS fallback endpoint for remote peers".into()),
                address(relay_display, look),
                look,
            ),
            row(
                "Authentication Token",
                Some(self.token_caption().into()),
                widget::row::with_children(vec![
                    token_badge,
                    small_button("Copy Token", self.connect.token_present.then_some(Msg::CopyToken), look),
                ])
                .spacing(8)
                .align_y(Alignment::Center),
                look,
            ),
        ];
        blocks.push(group("Relay & Security", card(relay_rows, look), look));
    }

    /// Whether the new look says that there is no Lume Connect here: today's says that it is stopped.
    fn missing(&self) -> bool {
        nevoa() && self.loaded && self.absent
    }

    /// Whether the new look says that this computer knows no earbuds: there is nothing to find or to bring.
    fn no_buds(&self) -> bool {
        nevoa() && self.buds.bluetooth == Bluetooth::On && !self.buds.connected && self.buds.mac.is_empty()
    }

    /// Whether they may be looked for and brought: not before it is known that there are some.
    fn buds_known(&self) -> bool {
        !nevoa() || self.buds.bluetooth == Bluetooth::On && !self.no_buds()
    }

    /// Whether the hub is asked now where they are, in the new look. Its helper may take long, so nobody asks by the clock.
    fn asks_where(&self) -> bool {
        nevoa() && !self.asked_where && self.buds_known() && !self.buds.connected && !self.buds.locating
    }

    /// With which device the hub found them since the page opened, and how long ago, in the new look.
    fn whereabouts(&self) -> Option<String> {
        let found = self.buds.found.as_ref().filter(|_| nevoa() && !self.buds.connected)?;
        self.shown?.before(found.at)?;
        let minutes = found.at.before(self.now)?.as_secs() / 60;
        let with = shortened(&found.with, 20);
        let battery = if found.battery >= 0 { format!(" · {}%", found.battery) } else { String::new() };
        Some(match minutes {
            0 => format!("Connected on {with}{battery}"),
            1..60 => format!("Last seen on {with}, {minutes} min ago"),
            _ => format!("Last seen on {with}, {} h ago", minutes / 60),
        })
    }

    /// `button`, which needs Bluetooth, with a tip that says why it is off. One that is `busy` says so by itself.
    fn why_off<'a>(&self, button: Element<'a, Msg>, busy: bool, look: &Look) -> Element<'a, Msg> {
        match self.no_bluetooth().filter(|_| !busy) {
            Some(why) => focus::tip(button, why, look.palette),
            None => button,
        }
    }

    /// Why no earbuds can be on this computer, in the new look.
    fn no_bluetooth(&self) -> Option<&'static str> {
        match self.buds.bluetooth {
            _ if !nevoa() => None,
            Bluetooth::Silent | Bluetooth::NoAdapter => Some("Bluetooth is not available"),
            Bluetooth::Off => Some("Bluetooth is off"),
            Bluetooth::Unread | Bluetooth::On => None,
        }
    }

    fn may_pair(&self) -> bool {
        !self.missing()
    }

    fn earbuds_card<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let title = if self.buds.name.is_empty() {
            said("Earbuds Handoff", "Earbuds Switching").to_string()
        } else {
            self.buds.name.clone()
        };
        let subtitle = if self.buds.connected {
            let mut parts: Vec<String> = vec![said("Connected to this PC", "Connected to this computer").into()];
            if self.buds.left >= 0 {
                let chg = if self.buds.charging_left { "⚡" } else { "" };
                parts.push(format!("L {}%{chg}", self.buds.left));
            }
            if self.buds.right >= 0 {
                let chg = if self.buds.charging_right { "⚡" } else { "" };
                parts.push(format!("R {}%{chg}", self.buds.right));
            }
            if self.buds.case_level >= 0 {
                parts.push(format!("Case {}%", self.buds.case_level));
            }
            parts.join(" · ")
        } else if let Some(there) = self.whereabouts() {
            there
        } else if let Some(why) = self.no_bluetooth() {
            why.to_string()
        } else if !nevoa() && !self.buds.where_at.is_empty() && self.buds.where_at != "none" {
            let bat = if self.buds.where_battery >= 0 {
                format!(" · {}%", self.buds.where_battery)
            } else {
                String::new()
            };
            format!("Connected on {}{bat}", self.buds.where_at)
        } else if nevoa() && self.buds.bluetooth == Bluetooth::Unread {
            "Checking…".to_string()
        } else if self.no_buds() {
            "No Galaxy Buds paired with this computer".to_string()
        } else {
            said("Ready to hand off between phone, tablet, and desktop", "Not connected to this computer").to_string()
        };

        let status_dot_c = if self.buds.connected { look.palette.success } else { look.fg_subtle };
        let bring_label = if self.buds.bringing { "Bringing…" } else { "Bring Earbuds Here" };
        let locate_label = if self.buds.locating { "Locating…" } else { "Locate" };

        let header = widget::row::with_children(vec![
            mark(sym::AIRPODSPRO, "airpods", 20.0, if self.buds.connected { sign(look) } else { look.fg_subtle }),
            widget::column::with_children(vec![
                widget::row::with_children(vec![
                    name(title, 13.5, look),
                    status_dot(status_dot_c, 7.0),
                ])
                .spacing(6)
                .align_y(Alignment::Center)
                .into(),
                about(subtitle, look),
            ])
            .spacing(2)
            .width(Length::Fill)
            .into(),
            self.why_off(small_button(locate_label, (!self.buds.locating && self.buds_known()).then_some(Msg::BudsLocate), look), self.buds.locating, look),
            self.why_off(
                text_button(bring_label).filled().view((!self.buds.bringing && self.buds_known()).then_some(Msg::BudsBringHere), look),
                self.buds.bringing,
                look,
            ),
        ])
        .spacing(8)
        .align_y(Alignment::Center)
        .width(Length::Fill);

        // It is sent to the earbuds from here, so they must be connected here.
        let anc_seg = widgets::segmented_control_enabled(
            &[(1_i32, "ANC On"), (2_i32, "Ambient"), (0_i32, "Off")],
            if self.buds.noise_mode >= 0 { self.buds.noise_mode } else { 0 },
            Msg::BudsNoise,
            false,
            !nevoa() || self.buds.connected,
            look,
        );
        let anc_row = row(
            "Noise Control",
            Some("Switch active noise cancellation or ambient pass-through".into()),
            anc_seg,
            look,
        );

        parts(header, anc_row, look)
    }

    // ─── Tab 2: Cross-Device ─────────────────────────────────────────────────

    fn view_cross_device<'a>(&'a self, blocks: &mut Vec<Element<'a, Msg>>, look: &Look) {
        let clip_rows = vec![
            switch_row(
                "Enable Universal Clipboard (ClipSync)",
                Some("Share copied text and links seamlessly across paired devices".into()),
                self.prefs.clip_sync,
                Msg::SetClipSync,
                look,
            ),
            switch_row(
                "Sync Images",
                Some("Include screenshots and copied images in clipboard sync".into()),
                self.prefs.clip_images,
                Msg::SetClipImages,
                look,
            ),
            row(
                "Maximum Image Size",
                Some("Skip images larger than this threshold to save bandwidth".into()),
                stepper(self.prefs.clip_max_mb as f32, 2.0..=50.0, 2.0, Msg::SetClipMaxMb, look)
                    .enabled(self.prefs.clip_sync && self.prefs.clip_images)
                    .suffix(" MB")
                    .view(),
                look,
            ),
            switch_row(
                "Privacy Guard",
                Some("Automatically ignore password manager and concealed clipboard items".into()),
                self.prefs.clip_privacy_guard,
                Msg::SetClipPrivacy,
                look,
            ),
            row(
                "Verify Sync Pipeline",
                Some("Send a harmless test snippet to all online paired devices".into()),
                small_button("Send Test Clip", Some(Msg::SendTestClip), look),
                look,
            ),
        ];
        blocks.push(group("Universal Clipboard (ClipSync)", card(clip_rows, look), look));

        let dir_input = text_field(
            widget::text_input("~/Downloads", &self.prefs.receive_dir)
                .on_input(Msg::SetReceiveDir)
                .on_submit(|_| Msg::CommitReceiveDir)
                .width(Length::Fixed(190.0)),
            12.5,
            FieldEdge::Filled,
            look,
        );
        let dir_ctl = widget::row::with_children(vec![
            dir_input.into(),
            small_button("Save", Some(Msg::CommitReceiveDir), look),
            small_button("Open", Some(Msg::OpenReceiveDir), look),
        ])
        .spacing(6)
        .align_y(Alignment::Center);

        let continuity_rows = vec![
            row(
                "Receive Folder",
                Some("Destination directory for incoming files from paired devices".into()),
                dir_ctl,
                look,
            ),
            switch_row(
                "Mirror Notifications",
                Some("Display incoming phone notifications on this desktop".into()),
                self.prefs.mirror_notifications,
                Msg::SetMirrorNotifs,
                look,
            ),
            switch_row(
                "Remote Radio Controls",
                Some("Allow quick Wi-Fi, Bluetooth, and DND toggles for paired phones".into()),
                self.prefs.remote_radios,
                Msg::SetRemoteRadios,
                look,
            ),
            row(
                "Low Battery Alert",
                Some("Notify when a paired device drops below this battery percentage".into()),
                stepper(self.prefs.low_battery_pct as f32, 5.0..=40.0, 5.0, Msg::SetLowBatteryPct, look)
                    .suffix("%")
                    .view(),
                look,
            ),
        ];
        blocks.push(group("Files, Screen & Notifications", card(continuity_rows, look), look));
    }

    // ─── Tab 3: Syncthing ────────────────────────────────────────────────────

    fn view_syncthing<'a>(&'a self, blocks: &mut Vec<Element<'a, Msg>>, look: &Look) {
        let dot_color = if self.syncthing.running { look.palette.success } else { look.palette.danger };
        let sub = if !self.loaded {
            "Checking Syncthing service…".to_string()
        } else if self.syncthing.running {
            let api = if self.syncthing.api_available { "API connected" } else { "API unreachable" };
            let paused = if self.syncthing.all_paused { " · All paused" } else { "" };
            format!(
                "Running · {api} · {}/{} peers connected{paused}",
                self.syncthing.connected_peers, self.syncthing.total_peers
            )
        } else {
            "Syncthing daemon is stopped".to_string()
        };

        let pause_label = if self.syncthing.all_paused { "Resume All" } else { "Pause All" };
        let banner = widget::row::with_children(vec![
            status_dot(dot_color, 9.0),
            widget::column::with_children(vec![
                name("Syncthing", 14.0, look),
                about(sub, look),
            ])
            .spacing(2)
            .width(Length::Fill)
            .into(),
            small_button(pause_label, self.syncthing.running.then_some(Msg::SyncthingToggleAll), look),
            small_button("Rescan", self.syncthing.running.then_some(Msg::SyncthingRescanAll), look),
            web_ui(look),
        ])
        .spacing(8)
        .align_y(Alignment::Center)
        .width(Length::Fill);
        let banner = if nevoa() { card(vec![tall(banner)], look) } else { card_pad(banner, 14.0, look) };
        blocks.push(group("Syncthing Status", banner, look));

        // Synced Folders header with + Add Folder button
        let folders_head = widget::row::with_children(vec![
            widget::container(text::<Msg>(crate::widgets::said("SYNCED FOLDERS", "Synced Folders"), 11.0, look.fg_subtle, Weight::Semibold))
                .padding(cosmic::iced::Padding { left: 6.0, ..cosmic::iced::Padding::ZERO })
                .width(Length::Fill)
                .into(),
            text_button("+ Add Folder")
                .compact()
                .filled()
                .view(Some(Msg::OpenAddFolderModal), look),
        ])
        .align_y(Alignment::Center)
        .width(Length::Fill);

        let folders_body: Element<'a, Msg> = if !self.syncthing.running {
            invite(
                sym::FOLDER,
                "folder_open",
                look.fg_subtle,
                "Syncthing is not running",
                "Start the syncthing user service to view and manage synced folders across your devices.",
                vec![
                    small_button("Refresh", Some(Msg::Refresh), look),
                    web_ui(look),
                ],
                Invite::Part,
                look,
            )
        } else if self.syncthing.folders.is_empty() {
            invite(
                sym::FOLDER_BADGE_PLUS,
                "folder_open",
                sign(look),
                "No synced folders yet",
                "Add a local folder to start syncing files automatically between your paired devices.",
                vec![text_button("+ Add Folder").filled().view(Some(Msg::OpenAddFolderModal), look)],
                Invite::Part,
                look,
            )
        } else if nevoa() {
            card(self.syncthing.folders.iter().map(|folder| folder_row(folder, look)).collect(), look)
        } else {
            let mut rows_col = widget::column::with_capacity(self.syncthing.folders.len() * 2).spacing(0).width(Length::Fill);
            for (i, folder) in self.syncthing.folders.iter().enumerate() {
                if i > 0 {
                    rows_col = rows_col.push(widgets::fill(look.row_divider, Length::Fill, 1));
                }
                rows_col = rows_col.push(folder_row(folder, look));
            }
            card_pad(rows_col, 14.0, look)
        };

        blocks.push(
            widget::column::with_children(vec![folders_head.into(), folders_body])
                .spacing(6)
                .width(Length::Fill)
                .into(),
        );

        // Lume Connect ↔ Syncthing Bridge card
        let pill_idx = PILL_MODES
            .iter()
            .position(|p| p.0.eq_ignore_ascii_case(&self.prefs.syncthing_pill_mode))
            .unwrap_or(0);

        let bridge_rows = vec![
            switch_row(
                "Auto-link Syncthing IDs via Lume Connect",
                Some("Automatically exchange Syncthing device IDs when pairing a new device".into()),
                self.prefs.auto_link_syncthing,
                Msg::SetAutoLinkSyncthing,
                look,
            ),
            switch_row(
                "Pause sync on metered connections",
                Some("Suspend background folder sync while tethered or on cellular hotspots".into()),
                self.prefs.pause_on_metered,
                Msg::SetPauseOnMetered,
                look,
            ),
            row(
                "Top bar pill",
                Some("When to display the Syncthing activity pill in the status bar".into()),
                select(PILL_MODE_LABELS, Some(pill_idx), Msg::SetPillMode, look),
                look,
            ),
            row(
                "Rate limit",
                Some("Cap Syncthing transfer throughput (0 = unlimited)".into()),
                stepper(self.prefs.syncthing_limit_mb as f32, 0.0..=100.0, 5.0, Msg::SetRateLimit, look)
                    .suffix(" MB/s")
                    .special_text("Unlimited")
                    .view(),
                look,
            ),
        ];
        blocks.push(group("Lume Connect ↔ Syncthing Bridge", card(bridge_rows, look), look));
    }

    // ─── Modals ──────────────────────────────────────────────────────────────

    /// A sheet of the page as it is asked for, for a picture of it.
    #[cfg(test)]
    pub(crate) fn stage(&mut self, which: &str) {
        self.modal = match which {
            "pasta" => Some(ModalKind::AddFolder),
            w if w.starts_with("parear") => Some(ModalKind::PairDevice),
            _ => None,
        };
        self.connect.pairing_pin = "123 456".into();
        self.secret_allowed = true;
        // Of no computer: there is no token here, only that there would be one.
        self.loaded = which != "parear-lendo";
        self.connect.daemon_running = !matches!(which, "parear-parado" | "parear-reiniciando" | "parear-falhou" | "parear-ausente");
        self.absent = which == "parear-ausente";
        self.connect.token_present = which != "parear-sem-token";
        self.connect.relay_url = if which == "parear-sem-relay" { String::new() } else { "wss://relay.example.net".into() };
        self.busy = which == "parear-reiniciando";
        self.token_note = (which == "parear-copiado").then(|| "Copied: it leaves the clipboard in 1 minute".into());
        self.token_failed = false;
        self.status = (which == "parear-falhou")
            .then(|| StatusBanner { text: not_restarted("Job for lumed.service failed."), is_error: true, generation: 0 });
    }

    fn relay_hint(&self) -> String {
        if self.connect.relay_url.is_empty() {
            "Local network / Tailscale discovery active".to_string()
        } else {
            format!("Relay: {}", self.connect.relay_url)
        }
    }

    fn pair_modal<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        if nevoa() {
            return self.pair_sheet(look);
        }
        let pin = if self.connect.pairing_pin.trim().is_empty() {
            "482910"
        } else {
            self.connect.pairing_pin.trim()
        };
        let formatted_pin = if self.draws_secret() { format_pin(pin) } else { "••• •••".into() };
        let code: Element<'a, Msg> = if self.draws_secret() {
            let seed_payload = format!("{}|{}", pin, self.connect.relay_url);
            Canvas::new(QrMatrixProgram::new(&seed_payload)).width(156.0).height(156.0).into()
        } else {
            widget::Space::new().width(156.0).height(156.0).into()
        };

        let qr_plate = widget::container(code)
        .padding(12)
        .class(cosmic::style::Container::Custom(Box::new(|_| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(Color::WHITE)),
                border: Border {
                    radius: 14.0.into(),
                    width: 1.0,
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.08),
                },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.14),
                    offset: Vector::new(0.0, 4.0),
                    blur_radius: 14.0,
                },
                ..Default::default()
            }
        })));

        let pin_bg = if look.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.07)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.06)
        };
        let pin_edge = look.card_edge;
        let pin_box = widget::container(
            widget::text(formatted_pin)
                .size(20.0)
                .font(Font { weight: Weight::Bold, ..Font::MONOSPACE })
                .class(cosmic::style::Text::Color(look.fg)),
        )
        .padding([8, 20])
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(pin_bg)),
                border: Border { radius: 10.0.into(), width: 1.0, color: pin_edge },
                ..Default::default()
            }
        })));

        let relay_hint = self.relay_hint();

        let col = widget::column::with_children(vec![
            text::<Msg>("Pair New Device", 16.0, look.fg, Weight::Bold)
                .align_x(cosmic::iced::alignment::Horizontal::Center)
                .into(),
            text::<Msg>(
                "Scan this QR code in Lume Connect on your phone or enter the 6-digit PIN.",
                12.0,
                look.fg_subtle,
                Weight::Normal,
            )
            .align_x(cosmic::iced::alignment::Horizontal::Center)
            .into(),
            widget::Space::new().height(8).into(),
            qr_plate.into(),
            widget::Space::new().height(8).into(),
            pin_box.into(),
            text::<Msg>(relay_hint, 11.0, look.fg_subtle, Weight::Normal)
                .align_x(cosmic::iced::alignment::Horizontal::Center)
                .into(),
            widget::Space::new().height(4).into(),
            text::<Msg>(
                "1. Open Lume Connect on your peer device\n2. Tap Pair Device and scan the code or type the PIN",
                11.5,
                look.fg_subtle,
                Weight::Normal,
            )
            .align_x(cosmic::iced::alignment::Horizontal::Center)
            .into(),
            widget::Space::new().height(10).into(),
            modal_sheet_btn("Done", true, Some(Msg::CloseModal), look),
        ])
        .spacing(6)
        .align_x(Alignment::Center)
        .width(Length::Fill);

        dialog_frame(col.into(), 364.0, Msg::CloseModal, self.modal_progress(), look)
    }

    fn add_folder_modal<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let can_submit = !self.folder_label.trim().is_empty() && !self.folder_path.trim().is_empty();

        let label_field = text_field(
            widget::text_input("e.g. Documents", &self.folder_label)
                .on_input(Msg::FolderLabelInput)
                .width(Length::Fill),
            13.0,
            FieldEdge::Filled,
            look,
        );
        let path_field = text_field(
            widget::text_input("e.g. ~/Documents/Shared", &self.folder_path)
                .on_input(Msg::FolderPathInput)
                .on_submit(|_| Msg::SubmitAddFolder)
                .width(Length::Fill),
            13.0,
            FieldEdge::Filled,
            look,
        );

        if widgets::nevoa() {
            return self.folder_sheet(label_field.into(), path_field.into(), can_submit, look);
        }

        let form = widget::column::with_children(vec![
            widget::column::with_children(vec![
                text::<Msg>("Label", 12.0, look.fg_subtle, Weight::Medium).into(),
                label_field.into(),
            ])
            .spacing(4)
            .width(Length::Fill)
            .into(),
            widget::column::with_children(vec![
                text::<Msg>("Local Path", 12.0, look.fg_subtle, Weight::Medium).into(),
                path_field.into(),
            ])
            .spacing(4)
            .width(Length::Fill)
            .into(),
            widget::row::with_children(vec![
                text::<Msg>("Sync Direction", 12.5, look.fg, Weight::Medium).width(Length::Fill).into(),
                select(SYNC_DIRECTION_LABELS, Some(self.folder_mode_idx), Msg::FolderModePick, look),
            ])
            .spacing(10)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .into(),
        ])
        .spacing(12)
        .width(Length::Fill);

        let buttons = widget::row::with_children(vec![
            modal_sheet_btn("Cancel", false, Some(Msg::CloseModal), look),
            modal_sheet_btn("Add & Share", true, can_submit.then_some(Msg::SubmitAddFolder), look),
        ])
        .spacing(8)
        .width(Length::Fill);

        let col = widget::column::with_children(vec![
            text::<Msg>("Add Synced Folder", 16.0, look.fg, Weight::Bold)
                .align_x(cosmic::iced::alignment::Horizontal::Center)
                .into(),
            text::<Msg>(
                "Register a local directory in Syncthing and share it with connected peers.",
                12.0,
                look.fg_subtle,
                Weight::Normal,
            )
            .align_x(cosmic::iced::alignment::Horizontal::Center)
            .into(),
            widget::Space::new().height(8).into(),
            form.into(),
            widget::Space::new().height(12).into(),
            buttons.into(),
        ])
        .spacing(6)
        .align_x(Alignment::Center)
        .width(Length::Fill);

        dialog_frame(col.into(), 384.0, Msg::CloseModal, self.modal_progress(), look)
    }
}

impl Page {
    /// How a phone is paired, in the new look: with the token, copied here and
    /// pasted there. The token itself is never on the screen.
    fn pair_sheet<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        use lume_ui::shell::button::Kind;
        let mut body = widget::column::with_capacity(4).spacing(14).width(Length::Fill);
        let state = self.pairing();
        match (&state, &self.token_note, &self.status) {
            (Pairing::Ready, Some(note), _) => body = body.push(band(note, self.token_failed, None, look)),
            (Pairing::Stopped, _, Some(said)) if said.is_error => body = body.push(band(&said.text, true, None, look)),
            _ => {}
        }
        body = match state {
            // As tall as what most often comes after it, and said only when it takes a while.
            Pairing::Unknown => {
                let room = widget::motion(self.pairing_steps(false, look)).opacity(0.0);
                let words = self.modal_born.is_none_or(|t| t.elapsed() >= CHECKING_AFTER);
                let words = widgets::sheet_says(if words { CHECKING } else { "" }, look);
                body.push(Stack::with_children(vec![room.into(), words]))
            }
            // Trying again is of no use.
            Pairing::Absent => body.push(styled::<Msg>(NOT_INSTALLED, Style::Body, false, look.fg)),
            Pairing::Stopped => {
                let label = if self.busy { "Restarting…" } else { "Restart" };
                let line = widget::row::with_children(vec![
                    status_dot(look.palette.danger, 8.0),
                    styled::<Msg>("Lume Connect is not running.", Style::Body, false, look.fg).width(Length::Fill).into(),
                    small_button(label, (!self.busy).then_some(Msg::RestartLumed), look),
                ]);
                body.push(line.spacing(10).align_y(Alignment::Center))
            }
            Pairing::NoToken => body.push(
                widget::column::with_children(vec![
                    styled::<Msg>("No pairing token on this computer yet.", Style::Body, false, look.fg).into(),
                    widgets::sheet_says("Create it as the Lume Connect README explains.", look),
                ])
                .spacing(4),
            ),
            Pairing::Ready => body.push(self.pairing_steps(true, look)),
        };
        let ask = widgets::question(crate::sections::Section::Devices, "Pair New Device", body, look)
            .width(440.0)
            .action(widgets::sheet_button("Done", Kind::Primary, Some(Msg::CloseModal), look));
        widgets::sheet(ask, Some(Msg::CloseModal), self.modal_progress(), look)
    }

    /// What is done to pair, and where; `live`: its button answers.
    fn pairing_steps<'a>(&'a self, live: bool, look: &Look) -> Element<'a, Msg> {
        const COPY: &str = "Copy Token";
        let ways = self.addresses().into_iter().map(|(name, at)| address_row(name, at, look)).collect();
        let copy = if live {
            small_button(COPY, Some(Msg::CopyToken), look)
        } else {
            // The button's room alone: one that is off takes the keyboard all the same.
            let m = lume_ui::shell::button::Size::Normal.measures(tokens::now());
            let label = text::<Msg>(COPY, m.text, look.fg, Weight::Medium).wrapping(Wrapping::None);
            widget::container(label).padding([0.0, m.pad_x]).height(m.height).into()
        };
        widget::column::with_children(vec![
            step("1.", "Copy the token on this computer.", Some(copy), look),
            step(
                "2.",
                "On your phone, open the settings of Lume Connect, go to connection and identity, and paste it as the pairing token. \
                 Fill in one of the addresses below, then save and reconnect.",
                None,
                look,
            ),
            card(ways, look),
        ])
        .spacing(14)
        .width(Length::Fill)
        .into()
    }

    fn pairing(&self) -> Pairing {
        if !self.loaded {
            Pairing::Unknown
        } else if self.absent {
            Pairing::Absent
        } else if !self.connect.daemon_running {
            Pairing::Stopped
        } else if !self.connect.token_present {
            Pairing::NoToken
        } else {
            Pairing::Ready
        }
    }

    /// Where the phone finds this computer, each named as its field there, in English.
    fn addresses(&self) -> Vec<(&'static str, String)> {
        let mut ways = Vec::with_capacity(2);
        if !self.connect.relay_url.is_empty() {
            ways.push(("Internet address (WSS)", self.connect.relay_url.clone()));
        }
        ways.push(("Tailscale address", format!("ws://<this computer's Tailscale name>:{}/ws", self.connect.direct_port)));
        ways
    }

    fn folder_sheet<'a>(&'a self, label: Element<'a, Msg>, path: Element<'a, Msg>, can_add: bool, look: &Look) -> Element<'a, Msg> {
        use lume_ui::shell::button::Kind;
        let direction = widget::row::with_children(vec![
            widgets::styled::<Msg>("Sync Direction", lume_ui::text::Style::Body, false, look.fg).width(Length::Fill).into(),
            select(SYNC_DIRECTION_LABELS, Some(self.folder_mode_idx), Msg::FolderModePick, look),
        ])
        .spacing(10)
        .align_y(Alignment::Center);
        let form = widget::column::with_children(vec![
            widgets::sheet_says("Register a local directory in Syncthing and share it with connected peers.", look),
            widgets::sheet_field("Label", label, look),
            widgets::sheet_field("Local Path", path, look),
            direction.into(),
        ])
        .spacing(12);
        let ask = widgets::question(crate::sections::Section::Devices, "Add Synced Folder", form, look)
            .action(widgets::sheet_button("Cancel", Kind::Neutral, Some(Msg::CloseModal), look))
            .action(widgets::sheet_button("Add & Share", Kind::Primary, can_add.then_some(Msg::SubmitAddFolder), look));
        widgets::sheet(ask, Some(Msg::CloseModal), self.modal_progress(), look)
    }
}

// ─── Helper widgets ──────────────────────────────────────────────────────────

/// How a device is, in the line under its name.
fn state_of(dev: &PeerDevice) -> String {
    if nevoa() && !dev.online {
        return "Disconnected".into();
    }
    let mut parts: Vec<String> = Vec::new();
    if let Some(bat) = dev.battery {
        let bolt = if dev.charging { " ⚡" } else { "" };
        parts.push(format!("Battery {bat}%{bolt}"));
    }
    if !dev.signal.is_empty() {
        parts.push(dev.signal.clone());
    }
    if parts.is_empty() {
        parts.push(if dev.online { "Connected".into() } else { "Last seen offline".into() });
    }
    parts.join(" · ")
}

fn device_card<'a>(dev: &'a PeerDevice, expanded: bool, look: &Look) -> Element<'a, Msg> {
    let dot_c = if dev.online { look.palette.success } else { look.fg_subtle };
    let badge = if dev.online {
        Some(pill_badge(if dev.transport.is_empty() { "Online" } else { dev.transport.as_str() }, Tone::Accent, look))
    } else {
        // In the new look the line under the name says it.
        (!nevoa()).then(|| pill_badge("Offline", Tone::Neutral, look))
    };

    let head = widget::row::with_children(vec![
        device_mark(&dev.kind, 20.0, if dev.online { sign(look) } else { look.fg_subtle }),
        widget::column::with_children(vec![
            widget::row::with_children(vec![
                name_text(dev.name.as_str(), 13.5, look).wrapping(Wrapping::None).into(),
                status_dot(dot_c, 7.0),
            ])
            .push_maybe(badge)
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
            about(state_of(dev), look),
        ])
        .spacing(2)
        .width(Length::Fill)
        .into(),
        small_button(if expanded { "Done" } else { "Configure" }, Some(Msg::ToggleDeviceExpand(dev.id.clone())), look),
    ])
    .spacing(10)
    .align_y(Alignment::Center)
    .width(Length::Fill);

    let clip_label = if dev.clip_sync { "ClipSync: On" } else { "ClipSync: Paused" };
    let actions = widget::row::with_children(vec![
        text_button("Screen Mirror")
            .compact()
            .view(dev.online.then(|| Msg::ScreenMirror(dev.id.clone())), look),
        text_button("Send Files")
            .compact()
            .view(Some(Msg::SendFiles(dev.id.clone())), look),
        text_button("Ping")
            .compact()
            .view(Some(Msg::PingDevice(dev.id.clone())), look),
        text_button(clip_label)
            .compact()
            .view(Some(Msg::ToggleDeviceClip(dev.id.clone())), look),
    ])
    .spacing(6)
    .align_y(Alignment::Center);

    let settings = || {
        let (id_clip, id_notif, id_radios) = (dev.id.clone(), dev.id.clone(), dev.id.clone());
        vec![
            switch_row(
                "Clipboard Sync (ClipSync)",
                Some("Share clipboard entries with this device".into()),
                dev.clip_sync,
                move |_| Msg::ToggleDeviceClip(id_clip.clone()),
                look,
            ),
            switch_row(
                "Notification Mirroring",
                Some("Forward notifications from this device to the desktop".into()),
                dev.notif_mirror,
                move |_| Msg::ToggleDeviceNotif(id_notif.clone()),
                look,
            ),
            switch_row(
                "Remote Radios",
                Some("Allow toggling Wi-Fi, Bluetooth, and Do Not Disturb remotely".into()),
                dev.radios,
                move |_| Msg::ToggleDeviceRadios(id_radios.clone()),
                look,
            ),
        ]
    };

    let mut col = widget::column::with_capacity(4).spacing(10).width(Length::Fill).push(head).push(actions);
    if nevoa() {
        let mut rows = vec![padded(col, 6.0)];
        if expanded {
            rows.extend(settings());
        }
        return card(rows, look);
    }
    if expanded {
        let mut drawer = widget::column::with_capacity(5).spacing(8).width(Length::Fill);
        for (i, r) in settings().into_iter().enumerate() {
            if i > 0 {
                drawer = drawer.push(widgets::fill(look.row_divider, Length::Fill, 1));
            }
            drawer = drawer.push(r);
        }
        col = col.push(widgets::fill(look.row_divider, Length::Fill, 1)).push(drawer);
    }

    card_pad(col, 14.0, look)
}

fn folder_row<'a>(folder: &'a SyncFolder, look: &Look) -> Element<'a, Msg> {
    let (badge_label, badge_tone) = if folder.paused {
        ("Paused".to_string(), Tone::Neutral)
    } else if folder.pct < 100 {
        (format!("Syncing {}%", folder.pct), Tone::Accent)
    } else if !folder.state.is_empty()
        && !folder.state.eq_ignore_ascii_case("idle")
        && !folder.state.eq_ignore_ascii_case("up to date")
    {
        (folder.state.clone(), Tone::Accent)
    } else {
        ("Up to date".to_string(), Tone::Good)
    };

    let pause_btn_label = if folder.paused { "Resume" } else { "Pause" };
    let top = widget::row::with_children(vec![
        mark(sym::FOLDER, "folder_fill", 16.0, if folder.paused { look.fg_subtle } else { sign(look) }),
        name_text(folder.label.as_str(), 13.5, look).wrapping(Wrapping::None).into(),
        pill_badge(badge_label, badge_tone, look),
        widget::Space::new().width(Length::Fill).into(),
        text_button(pause_btn_label)
            .compact()
            .view(Some(Msg::SyncthingToggleFolder(folder.id.clone(), !folder.paused)), look),
        text_button("Rescan")
            .compact()
            .view((!folder.paused).then(|| Msg::SyncthingRescanFolder(folder.id.clone())), look),
        text_button("Open")
            .compact()
            .view(Some(Msg::OpenFolder(folder.path.clone())), look),
    ])
    .spacing(6)
    .align_y(Alignment::Center)
    .width(Length::Fill);

    let mut sub_parts: Vec<&str> = Vec::new();
    if !folder.path.is_empty() {
        sub_parts.push(folder.path.as_str());
    }
    if !folder.mode.is_empty() {
        sub_parts.push(folder.mode.as_str());
    }
    if !folder.summary.is_empty() {
        sub_parts.push(folder.summary.as_str());
    }

    let mut col = widget::column::with_capacity(4)
        .spacing(6)
        .width(Length::Fill)
        .push(top)
        .push(about(sub_parts.join(" · "), look));

    if folder.pct < 100 && !folder.paused {
        col = col.push(progress_bar(folder.pct, look));
    }

    if !folder.peers.is_empty() {
        let chips: Vec<Element<'a, Msg>> = folder
            .peers
            .iter()
            .map(|peer| peer_chip(peer.as_str(), look))
            .collect();
        col = col.push(widget::row::with_children(chips).spacing(6).align_y(Alignment::Center));
    }

    padded(col, if nevoa() { 5.0 } else { 10.0 })
}

fn progress_bar<'a>(pct: u8, look: &Look) -> Element<'a, Msg> {
    if nevoa() {
        return level(f32::from(pct) / 100.0, Level::Accent, look.palette);
    }
    let filled = pct.min(100) as u16;
    let empty = 100_u16.saturating_sub(filled);
    let mut parts: Vec<Element<'a, Msg>> = Vec::with_capacity(2);
    if filled > 0 {
        parts.push(
            plain(
                widget::Space::new(),
                look.accent,
                Border { radius: 3.0.into(), ..Default::default() },
            )
            .width(Length::FillPortion(filled))
            .height(5.0)
            .into(),
        );
    }
    if empty > 0 {
        parts.push(widget::Space::new().width(Length::FillPortion(empty)).height(5.0).into());
    }
    plain(
        widget::row::with_children(parts).width(Length::Fill).height(5.0),
        look.control_bg,
        Border { radius: 3.0.into(), ..Default::default() },
    )
    .width(Length::Fill)
    .height(5.0)
    .into()
}

fn peer_chip<'a>(peer: &'a str, look: &Look) -> Element<'a, Msg> {
    if nevoa() {
        return tag(peer, Tone::Neutral, look.palette).into();
    }
    plain(
        text::<Msg>(peer, 10.5, look.fg_subtle, Weight::Medium).wrapping(Wrapping::None),
        look.control_bg,
        Border { radius: 999.0.into(), width: 1.0, color: look.card_edge },
    )
    .padding([2, 8])
    .into()
}

fn transport_card<'a>(
    title: &'a str,
    subtitle: &'a str,
    selected: bool,
    on_press: Msg,
    look: &Look,
) -> Element<'a, Msg> {
    if nevoa() {
        return way(title, subtitle, selected, on_press, look);
    }
    let accent = look.accent;
    let bg_rest = if selected {
        if look.dark {
            Color { a: 0.16, ..accent }
        } else {
            mix(accent, Color::WHITE, 0.10)
        }
    } else {
        look.control_bg
    };
    let bg_hover = if selected {
        if look.dark {
            Color { a: 0.22, ..accent }
        } else {
            mix(accent, Color::WHITE, 0.15)
        }
    } else {
        look.control_hover
    };
    let border_col = if selected { accent } else { look.card_edge };
    let border_w = if selected { 1.25 } else { 1.0 };

    let mk = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 10.0.into();
        s.border_width = border_w;
        s.border_color = border_col;
        s
    };

    let content = widget::column::with_children(vec![
        text::<Msg>(title, 12.0, if selected { accent } else { look.fg }, Weight::Semibold).into(),
        text::<Msg>(subtitle, 10.5, look.fg_subtle, Weight::Normal).into(),
    ])
    .spacing(3)
    .width(Length::Fill);

    widget::button::custom(widget::container(content).padding([9, 10]).width(Length::Fill))
        .padding(0)
        .width(Length::FillPortion(1))
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| mk(bg_rest)),
            disabled: Box::new(move |_| mk(bg_rest)),
            hovered: Box::new(move |_, _| mk(bg_hover)),
            pressed: Box::new(move |_, _| mk(bg_hover)),
        })
        .on_press(on_press)
        .into()
}

/// The ink of a sign in the accent: in the new look one that is seen, whatever the user picked.
fn sign(look: &Look) -> Color {
    if nevoa() { widgets::chosen_ink(look) } else { look.accent }
}

/// Opens Syncthing's own page, in the browser: the arrow out is after its name.
fn web_ui<'a>(look: &Look) -> Element<'a, Msg> {
    const ARROW: &str = "arrow_up_right_square";
    if nevoa() {
        return lume_ui::shell::button::button("Web UI", look.palette)
            .trailing(crate::icons::glyph_handle(ARROW))
            .on_press(Msg::SyncthingOpenUi)
            .into();
    }
    text_button("Web UI").glyph(ARROW).view(Some(Msg::SyncthingOpenUi), look)
}

/// A way of transport, in the new look: the preferred one is on the soft accent.
fn way<'a>(title: &'a str, subtitle: &'a str, selected: bool, on_press: Msg, look: &Look) -> Element<'a, Msg> {
    let (p, t) = (look.palette, &tokens::now().control);
    let c = p.control;
    let (rest, lit) = if selected { (c.chosen, c.chosen) } else { (c.fill, c.fill_2) };
    let plate = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = t.radius.into();
        s
    };
    let ink = if selected { p.on_soft(p.accent, rest) } else { p.fg };
    let content = widget::column::with_children(vec![
        styled::<Msg>(title, Style::Callout, true, ink).into(),
        styled::<Msg>(subtitle, Style::Footnote, false, p.subtle_on(rest)).into(),
    ])
    .spacing(3);
    let button = widget::button::custom(widget::container(content).padding([9, 10]).width(Length::Fill))
        .padding(0)
        .width(Length::FillPortion(1))
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| plate(rest)),
            disabled: Box::new(move |_| plate(rest)),
            hovered: Box::new(move |_, _| plate(lit)),
            pressed: Box::new(move |_, _| plate(lit)),
        })
        .on_press(on_press);
    focus::ring(button, t.radius, &p).into()
}

/// Something said in a line of its own, over what it is about.
fn band<'a>(words: &'a str, failed: bool, on_close: Option<Msg>, look: &Look) -> Element<'a, Msg> {
    let (p, c) = (look.palette, look.palette.control);
    let (tone, plate) = if failed { (p.danger, c.danger_soft) } else { (p.success, c.success_soft) };
    let close = on_close.map(|m| ghost_button(crate::icons::glyph("xmark", 11.0, look.fg_subtle), 26.0, "Dismiss", Some(m), look));
    let words = text::<Msg>(words, Style::Callout.token(tokens::now()).size, look.fg, Weight::Medium);
    let line = widget::row::with_capacity(3)
        .push(status_dot(tone, 8.0))
        .push(widget::container(words).center_y(Length::Shrink).width(Length::Fill))
        .push_maybe(close)
        .spacing(8)
        .align_y(Alignment::Center);
    plain(line, plate, Border { radius: tokens::now().group.radius.into(), ..Default::default() })
        .padding(cosmic::iced::Padding { top: 6.0, right: 8.0, bottom: 6.0, left: tokens::now().group.row_pad[1] })
        .width(Length::Fill)
        .into()
}

/// A step of the pairing, its number before it and what does it at its end.
fn step<'a>(number: &'static str, words: &'static str, does: Option<Element<'a, Msg>>, look: &Look) -> Element<'a, Msg> {
    widget::row::with_capacity(3)
        .push(styled::<Msg>(number, Style::Callout, true, look.fg).width(14.0))
        .push(styled::<Msg>(words, Style::Body, false, look.fg).width(Length::Fill))
        .push_maybe(does)
        .spacing(12)
        .align_y(if number == "1." { Alignment::Center } else { Alignment::Start })
        .into()
}

fn address_row<'a>(name: &'static str, at: String, look: &Look) -> Element<'a, Msg> {
    let at = lume_ui::text::code(at, Style::Callout, false).wrapping(Wrapping::WordOrGlyph);
    let lines = widget::column::with_children(vec![
        styled::<Msg>(name, Style::Subheadline, false, look.fg_subtle).into(),
        at.class(cosmic::style::Text::Color(look.fg)).into(),
    ]);
    crate::widgets::words(lines.spacing(3).width(Length::Fill))
}

fn status_banner<'a>(banner: &'a StatusBanner, look: &Look) -> Element<'a, Msg> {
    let tone = if banner.is_error { look.palette.danger } else { look.palette.success };
    if nevoa() {
        return band(&banner.text, banner.is_error, Some(Msg::DismissStatus), look);
    }
    let bg = if look.dark {
        Color { a: 0.16, ..tone }
    } else {
        mix(tone, Color::WHITE, 0.12)
    };
    let edge = Color { a: 0.35, ..tone };

    let dismiss = widget::button::custom(
        symbol(sym::XMARK, 11.0, Weight::Medium).class(cosmic::style::Text::Color(look.fg_subtle)),
    )
    .padding([2, 6])
    .class(button_class(look, RADIUS_CTL))
    .on_press(Msg::DismissStatus);

    plain(
        widget::row::with_children(vec![
            status_dot(tone, 8.0),
            text::<Msg>(banner.text.as_str(), 12.5, look.fg, Weight::Medium)
                .width(Length::Fill)
                .into(),
            dismiss.into(),
        ])
        .spacing(8)
        .align_y(Alignment::Center)
        .width(Length::Fill),
        bg,
        Border { radius: 10.0.into(), width: 1.0, color: edge },
    )
    .padding([8, 12])
    .width(Length::Fill)
    .into()
}

fn status_dot<'a>(color: Color, size: f32) -> Element<'a, Msg> {
    let size = if nevoa() { 8.0 } else { size };
    plain(
        widget::Space::new(),
        color,
        Border { radius: (size / 2.0).into(), ..Default::default() },
    )
    .width(size)
    .height(size)
    .into()
}

fn pill_badge<'a>(caption: impl Into<std::borrow::Cow<'a, str>>, tone: Tone, look: &Look) -> Element<'a, Msg> {
    let caption = caption.into();
    if nevoa() {
        return tag(caption, tone, look.palette).strong().into();
    }
    let tone = match tone {
        Tone::Good => look.palette.success,
        Tone::Accent => look.accent,
        _ => look.fg_subtle,
    };
    let bg = if look.dark {
        Color { a: 0.20, ..tone }
    } else {
        mix(tone, Color::WHITE, 0.12)
    };
    plain(
        widget::container(text::<Msg>(caption, 10.5, tone, Weight::Semibold).wrapping(Wrapping::None)).center_y(18.0),
        bg,
        Border { radius: 9.0.into(), ..Default::default() },
    )
    .padding([0.0, 7.0])
    .height(18.0)
    .into()
}

fn mono_label<'a>(value: String, size: f32, color: Color) -> Element<'a, Msg> {
    widget::text(value)
        .size(size)
        .line_height(LineHeight::Absolute(line_px(size).into()))
        .font(Font::MONOSPACE)
        .class(cosmic::style::Text::Color(color))
        .wrapping(Wrapping::None)
        .into()
}

/// The name a part of the page goes by, `px` today.
fn name_text<'a>(s: impl Into<std::borrow::Cow<'a, str>> + 'a, px: f32, look: &Look) -> widget::Text<'a, cosmic::Theme> {
    if nevoa() { styled::<Msg>(s, Style::Headline, false, look.fg) } else { text::<Msg>(s, px, look.fg, Weight::Semibold) }
}

fn name<'a>(s: impl Into<std::borrow::Cow<'a, str>> + 'a, px: f32, look: &Look) -> Element<'a, Msg> {
    name_text(s, px, look).into()
}

/// What is said under it.
/// `name` in no more than `most` letters. What comes after it in the line is never what is cut.
fn shortened(name: &str, most: usize) -> String {
    if name.chars().count() <= most {
        return name.into();
    }
    let kept: String = name.chars().take(most - 1).collect();
    format!("{}…", kept.trim_end())
}

fn about<'a>(s: String, look: &Look) -> Element<'a, Msg> {
    if nevoa() {
        return styled::<Msg>(s, Style::Subheadline, false, look.fg_subtle).into();
    }
    text::<Msg>(s, 11.5, look.fg_subtle, Weight::Normal).into()
}

/// An address, in the letters one tells apart.
fn address<'a>(s: String, look: &Look) -> Element<'a, Msg> {
    if nevoa() {
        let words = lume_ui::text::mono(s, Style::Callout).wrapping(Wrapping::None);
        return words.class(cosmic::style::Text::Color(look.fg)).into();
    }
    mono_label(s, 12.0, look.fg)
}

/// A symbol: today the font's, and in the new look the program's own `glyph`.
fn mark<'a>(today: Symbol, glyph: &str, size: f32, color: Color) -> Element<'a, Msg> {
    if nevoa() {
        return crate::icons::glyph(glyph, size, color);
    }
    symbol(today, size, Weight::Normal).class(cosmic::style::Text::Color(color)).into()
}

fn device_mark<'a>(kind: &str, size: f32, color: Color) -> Element<'a, Msg> {
    let today = device_symbol(kind);
    let glyph = match today {
        s if s == sym::IPHONE => "device_phone_portrait",
        s if s == sym::IPAD => "device_tablet_portrait",
        s if s == sym::LAPTOPCOMPUTER => "laptop",
        _ => "computer",
    };
    mark(today, glyph, size, color)
}

/// `content`, with `pad` over and under it.
fn padded<'a>(content: impl Into<Element<'a, Msg>>, pad: f32) -> Element<'a, Msg> {
    widget::container(content).padding([pad, 0.0]).width(Length::Fill).into()
}

const NOT_INSTALLED: &str = "Lume Connect is not installed on this computer.";
const CHECKING: &str = "Checking Lume Connect…";
const CHECKING_TODAY: &str = "Checking lumed daemon…";

/// Why Lume Connect is not back, in the new look in words of the user's; the
/// whole of what systemd said goes to the log.
fn not_restarted(why: &str) -> String {
    if !nevoa() {
        return format!("Restart failed: {why}");
    }
    if why.contains("lumed.service not found") { NOT_INSTALLED } else { "Lume Connect didn't start. Try again." }.into()
}

/// The first row of a part, a little taller than the others, and as tall as its
/// words in a large letter.
fn tall<'a>(content: impl Into<Element<'a, Msg>>) -> Element<'a, Msg> {
    let strut = widget::Space::new().width(Length::Shrink).height(54.0 - 2.0 * row_pad());
    let content = widget::container(widgets::words(content)).width(Length::Fill);
    widget::row::with_children(vec![strut.into(), content.into()]).align_y(Alignment::Center).width(Length::Fill).into()
}

/// A card of what a part is, and what is chosen of it.
fn parts<'a>(head: impl Into<Element<'a, Msg>>, rest: impl Into<Element<'a, Msg>>, look: &Look) -> Element<'a, Msg> {
    if nevoa() {
        return card(vec![tall(head), rest.into()], look);
    }
    let col = widget::column::with_children(vec![head.into(), widgets::fill(look.row_divider, Length::Fill, 1), rest.into()]);
    card_pad(col.spacing(12).width(Length::Fill), 14.0, look)
}

/// How large an [`invite`] is today: a page's first, or a part's.
#[derive(Clone, Copy, PartialEq)]
enum Invite {
    Page,
    Part,
}

/// The card where there is nothing yet: what it would be, and how to start.
#[allow(clippy::too_many_arguments)]
fn invite<'a>(
    today: Symbol,
    glyph: &str,
    tint: Color,
    title: &'static str,
    body: &'static str,
    buttons: Vec<Element<'a, Msg>>,
    size: Invite,
    look: &Look,
) -> Element<'a, Msg> {
    let new = nevoa();
    let (icon, px, pad) = if size == Invite::Page { (28.0, 14.0, 20.0) } else { (24.0, 13.5, 18.0) };
    let (icon, pad) = if new { (28.0, 20.0) } else { (icon, pad) };
    let words = if new { styled::<Msg>(body, Style::Callout, false, look.fg_subtle) } else { text::<Msg>(body, 12.0, look.fg_subtle, Weight::Normal) };
    let words = words.align_x(cosmic::iced::alignment::Horizontal::Center);
    let words: Element<'a, Msg> = if new { widget::container(words).max_width(440.0).into() } else { words.into() };
    let col = widget::column::with_children(vec![
        mark(today, glyph, icon, tint),
        name(title, px, look),
        words,
        // Of no height, and not zero: the column leaves that one out, and its gap too.
        widget::Space::new().height(if new { Length::Shrink } else { Length::Fixed(4.0) }).into(),
        widget::row::with_children(buttons).spacing(8).into(),
    ]);
    card_pad(col.spacing(6).align_x(Alignment::Center).width(Length::Fill), pad, look)
}

fn device_symbol(kind: &str) -> Symbol {
    match kind.to_lowercase().as_str() {
        "phone" | "mobile" | "android" | "ios" | "iphone" => sym::IPHONE,
        "tablet" | "ipad" => sym::IPAD,
        "laptop" | "notebook" => sym::LAPTOPCOMPUTER,
        _ => sym::DESKTOPCOMPUTER,
    }
}

fn format_pin(pin: &str) -> String {
    let clean: String = pin.chars().filter(|c| !c.is_whitespace()).collect();
    if clean.len() == 6 {
        format!("{} {}", &clean[..3], &clean[3..])
    } else if clean.is_empty() {
        "— — —".to_string()
    } else {
        clean
    }
}

fn modal_sheet_btn<'a>(
    label_text: &'a str,
    primary: bool,
    on_press: Option<Msg>,
    look: &Look,
) -> Element<'a, Msg> {
    let enabled = on_press.is_some();
    let (rest, hover, pressed, fg) = if primary {
        let base = look.accent;
        (base, mix(Color::WHITE, base, 0.08), mix(Color::BLACK, base, 0.12), Color::WHITE)
    } else if look.dark {
        (
            Color::from_rgba(1.0, 1.0, 1.0, 0.10),
            Color::from_rgba(1.0, 1.0, 1.0, 0.17),
            Color::from_rgba(1.0, 1.0, 1.0, 0.22),
            look.fg,
        )
    } else {
        (
            Color::from_rgba(0.059, 0.090, 0.165, 0.075),
            Color::from_rgba(0.059, 0.090, 0.165, 0.13),
            Color::from_rgba(0.059, 0.090, 0.165, 0.18),
            look.fg,
        )
    };
    let alpha = if enabled { 1.0 } else { 0.45 };
    let style = move |bg: Color, a: f32| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(Color { a: bg.a * a, ..bg }));
        s.border_radius = 999.0.into();
        s.text_color = Some(Color { a: fg.a * a, ..fg });
        s
    };
    let weight = if primary { Weight::Semibold } else { Weight::Medium };
    let content = widget::container(text::<Msg>(label_text, 13.0, Color { a: fg.a * alpha, ..fg }, weight))
        .width(Length::Fill)
        .height(32)
        .center(Length::Fill);
    widget::button::custom(content)
        .width(Length::Fill)
        .height(32)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(rest, alpha)),
            disabled: Box::new(move |_| style(rest, 0.45)),
            hovered: Box::new(move |_, _| style(hover, alpha)),
            pressed: Box::new(move |_, _| style(pressed, alpha)),
        })
        .on_press_maybe(on_press)
        .into()
}

fn dialog_frame<'a>(
    inner: Element<'a, Msg>,
    width: f32,
    on_dismiss: Msg,
    progress: f32,
    look: &Look,
) -> Element<'a, Msg> {
    let t = progress.clamp(0.0, 1.0);
    let dark = look.dark;
    let card_bg = if dark {
        Color::from_rgb8(0x26, 0x29, 0x32)
    } else {
        Color::from_rgb8(0xFB, 0xFC, 0xFD)
    };
    let card_edge = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.14)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.11)
    };
    let card_shadow = Color::from_rgba(0.0, 0.0, 0.0, if dark { 0.56 } else { 0.24 });

    let card_box = widget::container(inner)
        .padding([22, 20, 18, 20])
        .width(width)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(card_bg)),
                border: Border { radius: 20.0.into(), width: 1.0, color: card_edge },
                shadow: Shadow { color: card_shadow, offset: Vector::new(0.0, 16.0), blur_radius: 40.0 },
                ..Default::default()
            }
        })));

    let card_shield: Element<'a, Msg> = mouse_area(card_box).on_press(Msg::Noop).into();
    let animated_card: Element<'a, Msg> = if t < 0.999 {
        let scale = 0.91 + 0.09 * t;
        let offset_y = (1.0 - t) * 8.0;
        widget::motion(card_shield)
            .opacity(t)
            .scale(scale)
            .offset(Vector::new(0.0, offset_y))
            .into()
    } else {
        card_shield
    };

    let scrim_alpha = (if dark { 0.44 } else { 0.22 }) * t;
    let scrim_bg = Color::from_rgba(0.0, 0.0, 0.0, scrim_alpha);
    let scrim = mouse_area(
        widget::container(widget::Space::new())
            .width(Length::Fill)
            .height(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(scrim_bg)),
                    ..Default::default()
                }
            }))),
    )
    .on_press(on_dismiss);

    Stack::new()
        .push(scrim)
        .push(
            widget::container(animated_card)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding([24, 24])
                .center(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

// ─── Stylized deterministic QR matrix Canvas ─────────────────────────────────

struct QrMatrixProgram {
    seed: u64,
}

impl QrMatrixProgram {
    fn new(payload: &str) -> Self {
        // FNV-1a 64-bit hash for deterministic visual QR matrix from pairing PIN + relay URL.
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in payload.as_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        Self { seed: h }
    }

    fn module_dark(&self, r: usize, c: usize, n: usize) -> bool {
        // 3 corner finder patterns (7x7) + 1-cell quiet separator.
        let in_finder = |dr: usize, dc: usize| -> Option<bool> {
            if dr < 7 && dc < 7 {
                let outer = dr == 0 || dr == 6 || dc == 0 || dc == 6;
                let center = (2..=4).contains(&dr) && (2..=4).contains(&dc);
                return Some(outer || center);
            }
            if dr < 8 && dc < 8 {
                return Some(false);
            }
            None
        };
        if let Some(v) = in_finder(r, c) {
            return v;
        }
        if c >= n - 8
            && let Some(v) = in_finder(r, (n - 1) - c)
        {
            return v;
        }
        if r >= n - 8
            && let Some(v) = in_finder((n - 1) - r, c)
        {
            return v;
        }
        // Timing patterns along row 6 and col 6.
        if r == 6 {
            return c % 2 == 0;
        }
        if c == 6 {
            return r % 2 == 0;
        }
        // Deterministic pseudo-random data modules.
        let mut x = self.seed ^ ((r as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)) ^ ((c as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9));
        x ^= x >> 30;
        x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x ^= x >> 27;
        x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^= x >> 31;
        (x & 1) == 1
    }
}

/// The code, drawn once per pairing payload.
#[derive(Default)]
struct QrState {
    drawn: Drawn<u64>,
}

impl canvas::Program<Msg, cosmic::Theme, cosmic::Renderer> for QrMatrixProgram {
    type State = QrState;

    fn draw(
        &self,
        state: &Self::State,
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        _cursor: cosmic::iced::mouse::Cursor,
    ) -> Vec<Geometry<cosmic::Renderer>> {
        const GRID: usize = 21;
        vec![state.drawn.draw(renderer, bounds.size(), self.seed, |frame| {
            frame.fill_rectangle(Point::ORIGIN, bounds.size(), Color::WHITE);

            let side = bounds.width.min(bounds.height);
            let cell = side / (GRID as f32);
            let ox = (bounds.width - side) * 0.5;
            let oy = (bounds.height - side) * 0.5;
            let ink = Color::from_rgb8(0x11, 0x14, 0x1B);

            for r in 0..GRID {
                for c in 0..GRID {
                    if self.module_dark(r, c, GRID) {
                        frame.fill_rectangle(
                            Point::new(ox + c as f32 * cell, oy + r as f32 * cell),
                            Size::new(cell + 0.35, cell + 0.35),
                            ink,
                        );
                    }
                }
            }
        })]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_restart_is_said_in_one_line() {
        let long = "Job for lumed.service failed because the control process exited with error code.\nSee \"systemctl --user status lumed.service\".";
        let (failed, missing) = (not_restarted(long), not_restarted("Failed to restart lumed.service: Unit lumed.service not found."));
        if nevoa() {
            assert_eq!(failed, "Lume Connect didn't start. Try again.");
            assert_eq!(missing, NOT_INSTALLED);
        } else {
            assert_eq!(failed, format!("Restart failed: {long}"));
        }
    }

    #[test]
    fn a_phone_is_paired_with_the_token_and_an_address_and_never_with_a_made_up_code() {
        let dir = std::env::temp_dir().join(format!("lume-devices-pair-{}", std::process::id()));
        let mut ctx = Ctx {
            store: lume_settings_core::store::Store::open(dir.join("settings.json")),
            look: Look::new(true, Color::WHITE),
            goto: None,
            page_scroll: Default::default(),
        };
        let (mut page, _reads) = Page::new(&ctx);
        assert_eq!(page.pairing(), Pairing::Unknown, "nothing is said of what was not read");
        for (which, state, ways) in [
            ("parear", Pairing::Ready, 2),
            ("parear-lendo", Pairing::Unknown, 2),
            ("parear-copiado", Pairing::Ready, 2),
            ("parear-sem-relay", Pairing::Ready, 1),
            ("parear-sem-token", Pairing::NoToken, 2),
            ("parear-parado", Pairing::Stopped, 2),
            ("parear-reiniciando", Pairing::Stopped, 2),
            ("parear-falhou", Pairing::Stopped, 2),
            ("parear-ausente", Pairing::Absent, 2),
        ] {
            page.stage(which);
            assert_eq!((page.pairing(), page.addresses().len()), (state, ways), "{which}");
        }
        // It is there again once it runs, or once it is asked to.
        page.stage("parear-ausente");
        let done = |message: &str| Msg::ActionDone { ok: false, message: message.into(), refresh: false };
        let _ = page.update(Msg::RestartLumed, &mut ctx);
        assert_eq!(page.pairing(), Pairing::Stopped);
        let _ = page.update(done("another thing failed"), &mut ctx);
        assert_eq!(page.pairing(), Pairing::Stopped);
        let _ = page.update(done(NOT_INSTALLED), &mut ctx);
        assert_eq!(page.pairing(), Pairing::Absent);
        page.stage("parear");
        page.connect.direct_port = 5000;
        assert!(page.addresses().last().unwrap().1.ends_with(":5000/ws"));
    }

    #[test]
    fn a_device_out_of_reach_is_disconnected_and_nothing_else_is_said_of_it() {
        let mut dev = PeerDevice {
            id: "a".into(),
            name: "Pixel 9".into(),
            kind: "phone".into(),
            online: true,
            transport: String::new(),
            battery: Some(64),
            charging: true,
            signal: "5G".into(),
            clip_sync: true,
            notif_mirror: true,
            radios: false,
        };
        assert_eq!(state_of(&dev), "Battery 64% ⚡ · 5G");
        dev.online = false;
        assert_eq!(state_of(&dev), said("Battery 64% ⚡ · 5G", "Disconnected"));
        (dev.battery, dev.signal) = (None, String::new());
        assert_eq!(state_of(&dev), said("Last seen offline", "Disconnected"));
        dev.online = true;
        assert_eq!(state_of(&dev), "Connected");
    }

    #[test]
    fn where_there_is_no_lume_connect_nothing_is_paired_and_it_is_seen_again_once_there_is() {
        let dir = std::env::temp_dir().join(format!("lume-devices-absent-{}", std::process::id()));
        let mut ctx = Ctx {
            store: lume_settings_core::store::Store::open(dir.join("settings.json")),
            look: Look::new(true, Color::WHITE),
            goto: None,
            page_scroll: Default::default(),
        };
        let (mut page, _reads) = Page::new(&ctx);
        assert!(!page.missing() && page.may_pair(), "nothing is said of what was not read");
        let read = |daemon_running, absent| {
            let connect = LumeConnectState { daemon_running, absent, ..empty_connect() };
            Msg::SnapshotLoaded(Some(Box::new(Snapshot { connect, syncthing: empty_syncthing() })))
        };
        for (runs, absent) in [(false, true), (false, false), (false, true), (true, false)] {
            let _ = page.update(read(runs, absent), &mut ctx);
            assert_eq!(page.missing(), nevoa() && absent, "{runs} {absent}");
            assert_eq!(page.may_pair(), !(nevoa() && absent), "{runs} {absent}");
            assert_eq!(page.pairing() == Pairing::Absent, absent, "{runs} {absent}");
        }
    }

    #[test]
    fn earbuds_are_looked_for_only_when_this_computer_knows_some() {
        let dir = std::env::temp_dir().join(format!("lume-devices-buds-{}", std::process::id()));
        let ctx = Ctx {
            store: lume_settings_core::store::Store::open(dir.join("settings.json")),
            look: Look::new(true, Color::WHITE),
            goto: None,
            page_scroll: Default::default(),
        };
        let (mut page, _reads) = Page::new(&ctx);
        let mac = "AA:BB:CC:DD:EE:FF";
        for (bluetooth, mac, connected, none, known, why) in [
            (Bluetooth::Unread, "", false, false, false, None),
            (Bluetooth::Silent, "", false, false, false, Some("Bluetooth is not available")),
            (Bluetooth::NoAdapter, "", false, false, false, Some("Bluetooth is not available")),
            (Bluetooth::Off, "", false, false, false, Some("Bluetooth is off")),
            (Bluetooth::Off, mac, false, false, false, Some("Bluetooth is off")),
            (Bluetooth::On, "", false, true, false, None),
            (Bluetooth::On, mac, false, false, true, None),
            (Bluetooth::On, mac, true, false, true, None),
        ] {
            page.buds = buds::State { bluetooth, mac: mac.into(), connected, ..Default::default() };
            assert_eq!(page.no_buds(), nevoa() && none, "{bluetooth:?} {mac:?} {connected}");
            assert_eq!(page.buds_known(), !nevoa() || known, "{bluetooth:?} {mac:?} {connected}");
            assert_eq!(page.no_bluetooth(), why.filter(|_| nevoa()), "{bluetooth:?} {mac:?} {connected}");
        }
    }

    #[test]
    fn where_the_earbuds_are_is_told_with_its_age_and_only_since_the_page_opened() {
        let dir = std::env::temp_dir().join(format!("lume-devices-where-{}", std::process::id()));
        let ctx = Ctx {
            store: lume_settings_core::store::Store::open(dir.join("settings.json")),
            look: Look::new(true, Color::WHITE),
            goto: None,
            page_scroll: Default::default(),
        };
        let (mut page, _reads) = Page::new(&ctx);
        let at = |secs| Moment { boot: Duration::from_secs(secs), awake: Duration::from_secs(secs) };
        let found = |with: &str, secs| Some(buds::Found { with: with.into(), battery: -1, at: at(secs) });
        page.shown = Some(at(1000));
        for bluetooth in [Bluetooth::Off, Bluetooth::NoAdapter, Bluetooth::Silent, Bluetooth::On] {
            page.buds = buds::State { bluetooth, mac: "AA:BB:CC:DD:EE:FF".into(), found: found("phone", 1010), ..Default::default() };
            for (now, says) in [
                (1010, Some("Connected on phone")),
                (1069, Some("Connected on phone")),
                (1070, Some("Last seen on phone, 1 min ago")),
                (1010 + 59 * 60, Some("Last seen on phone, 59 min ago")),
                (1010 + 60 * 60, Some("Last seen on phone, 1 h ago")),
            ] {
                page.now = at(now);
                assert_eq!(page.whereabouts().as_deref(), says.filter(|_| nevoa()), "{bluetooth:?} {now}");
            }
        }
        page.now = at(1020);
        // the hub says that it does not know
        page.buds.found = None;
        assert_eq!(page.whereabouts(), None);
        // from before the page opened, from before a sleep, and with nobody looking
        page.buds.found = found("phone", 990);
        assert_eq!(page.whereabouts(), None);
        page.buds.found = found("phone", 1010);
        page.now.boot += Duration::from_secs(600);
        assert_eq!(page.whereabouts(), None);
        page.now = at(1020);
        page.left();
        assert_eq!(page.whereabouts(), None);
        // a long name gives way, and its age does not
        page.shown = Some(at(1000));
        page.buds.found = found("Galaxy S22 Ultra of the living room", 1010);
        page.now = at(1200);
        assert_eq!(page.whereabouts().as_deref(), Some("Last seen on Galaxy S22 Ultra of…, 3 min ago").filter(|_| nevoa()));
    }

    /// Whether something opens over `of` once the pointer has rested on it.
    fn opens_a_tip(mut of: Element<'_, Msg>) -> bool {
        use cosmic::iced::advanced::{Layout, Shell, clipboard, layout, renderer::Headless, widget::Tree};
        use cosmic::iced::{Event, mouse, window};
        let _letters = crate::harness::letters();
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("a renderer");
        let room = Size::new(400.0, 200.0);
        let view = Rectangle::with_size(room);
        let mut tree = Tree::new(&of);
        let node = of.as_widget_mut().layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, room));
        let at = Rectangle::with_size(node.size()).center();
        let mut messages = Vec::new();
        let waits = Duration::from_millis(u64::from(tokens::now().tip.delay_ms) + 50);
        let moved = Event::Mouse(mouse::Event::CursorMoved { position: at });
        for later in [false, true] {
            if later {
                std::thread::sleep(waits);
            }
            let event = if later { Event::Window(window::Event::RedrawRequested(Instant::now())) } else { moved.clone() };
            let mut shell = Shell::new(&mut messages);
            let cursor = mouse::Cursor::Available(at);
            of.as_widget_mut().update(&mut tree, &event, Layout::new(&node), cursor, &renderer, &mut clipboard::Null, &mut shell, &view);
        }
        of.as_widget_mut().overlay(&mut tree, Layout::new(&node), &renderer, &view, Vector::new(0.0, 0.0)).is_some()
    }

    #[test]
    fn a_button_that_is_off_for_bluetooth_says_why_under_the_pointer() {
        let dir = std::env::temp_dir().join(format!("lume-devices-why-{}", std::process::id()));
        let ctx = Ctx {
            store: lume_settings_core::store::Store::open(dir.join("settings.json")),
            look: Look::new(true, Color::WHITE),
            goto: None,
            page_scroll: Default::default(),
        };
        let (mut page, _reads) = Page::new(&ctx);
        for (bluetooth, busy, tip) in [
            (Bluetooth::Off, false, true),
            (Bluetooth::NoAdapter, false, true),
            (Bluetooth::Silent, false, true),
            (Bluetooth::Off, true, false),
            (Bluetooth::On, false, false),
            (Bluetooth::Unread, false, false),
        ] {
            page.buds = buds::State { bluetooth, ..Default::default() };
            let locate = small_button("Locate", None, &ctx.look);
            let bring = text_button("Bring Earbuds Here").filled().view(None, &ctx.look);
            for (name, button) in [("Locate", locate), ("Bring", bring)] {
                assert_eq!(opens_a_tip(page.why_off(button, busy, &ctx.look)), tip && nevoa(), "{name}, {bluetooth:?}, {busy}");
            }
        }
    }

    #[test]
    fn the_hub_is_asked_once_for_each_time_that_the_page_opens() {
        let dir = std::env::temp_dir().join(format!("lume-devices-asks-{}", std::process::id()));
        let ctx = Ctx {
            store: lume_settings_core::store::Store::open(dir.join("settings.json")),
            look: Look::new(true, Color::WHITE),
            goto: None,
            page_scroll: Default::default(),
        };
        let (mut page, _reads) = Page::new(&ctx);
        let known = buds::State { bluetooth: Bluetooth::On, mac: "AA:BB:CC:DD:EE:FF".into(), ..Default::default() };
        for (buds, asks) in [
            (buds::State::default(), false),
            (buds::State { bluetooth: Bluetooth::Off, ..known.clone() }, false),
            (buds::State { bluetooth: Bluetooth::On, ..Default::default() }, false),
            (buds::State { connected: true, ..known.clone() }, false),
            (buds::State { locating: true, ..known.clone() }, false),
            (known, true),
        ] {
            page.buds = buds;
            assert_eq!(page.asks_where(), asks && nevoa(), "{:?}", page.buds);
        }
        page.asked_where = true;
        assert!(!page.asks_where());
        page.left();
        assert_eq!(page.asks_where(), nevoa(), "it opens again");
    }

    #[test]
    fn the_row_of_the_token_says_how_its_copy_went() {
        let dir = std::env::temp_dir().join(format!("lume-devices-token-{}", std::process::id()));
        let mut ctx = Ctx {
            store: lume_settings_core::store::Store::open(dir.join("settings.json")),
            look: Look::new(true, Color::WHITE),
            goto: None,
            page_scroll: Default::default(),
        };
        // What it would read of this machine is not run.
        let (mut page, _reads) = Page::new(&ctx);
        let quiet = page.token_caption().to_string();
        let _ = page.update(Msg::TokenCopied { generation: 0, ended: Err("wl-copy is not installed".into()) }, &mut ctx);
        assert_eq!(page.token_caption(), "Not copied: wl-copy is not installed");
        let _over = page.update(Msg::TokenCopied { generation: 0, ended: Ok(Copied::ForAMinute) }, &mut ctx);
        assert!(page.token_caption().contains("1 minute"));
        // The end of an older copy is not this one's.
        let _ = page.update(Msg::TokenNoteOver(9), &mut ctx);
        assert!(page.token_caption().contains("1 minute"));
        let _ = page.update(Msg::TokenNoteOver(0), &mut ctx);
        assert_eq!(page.token_caption(), quiet);
    }
}
