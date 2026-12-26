//! Wi-Fi (WifiPage.qml): radio toggle and manual rescan, active connection
//! card (IP, gateway, DNS, security, disconnect), available networks with
//! connect / password prompt, and saved profiles with view-password / forget.
//!
//! Reads and writes NetworkManager through `lume_settings_core::wifi` (`nmcli`).
//! Live updates while on screen come from NetworkManager D-Bus signals via
//! `lume_shell_core::dbus::Changes` (no periodic polling timer).

use std::fmt;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::widget::{Stack, mouse_area};
use cosmic::iced::{Alignment, Background, Border, Color, Font, Length, Shadow, Subscription, Task, Vector};
use cosmic::widget;

use super::Ctx;
use crate::look::{Look, mix};
use crate::sections::Section;
use crate::widgets::{self, RADIUS_CTL, button_class, card_pad, group, label, line_px, list_row, page, sized_button, switch, text, value_row};
use lume_settings_core::clipboard::{self, Copied, CopyError};
use lume_settings_core::wifi_connect::{self, Failure, Why};
use lume_ui::shell::button::Kind;
use lume_ui::text::Style;
use lume_settings_core::wifi::{self, ActiveConnection, SavedNetwork, WifiNetwork, WifiSnapshot};

const NM_BUS: &str = "org.freedesktop.NetworkManager";
const AUTO_SCAN_COOLDOWN: Duration = Duration::from_secs(20);
const RESCAN_WATCHDOG: Duration = Duration::from_secs(20);
const SCAN_WAIT_TIMEOUT: Duration = Duration::from_secs(12);
const SCAN_WAIT_RETRY: Duration = Duration::from_secs(2);
const POST_ACTION_REFRESH: Duration = Duration::from_millis(1500);
const COPY_FLASH: Duration = Duration::from_millis(1400);
/// What is left of the minute a copied password has, once the flash is over.
const COPY_REST: Duration = Duration::from_millis(60_000 - 1400);
const MODAL_IN_MS: f32 = 220.0;
const MODAL_OUT_MS: f32 = 150.0;
const COLLAPSED_NETS: usize = 5;
/// The new look's: the line of the switch, the network in use's own and its
/// facts', which are read as a list and stay close, and what a signal's number
/// has.
const TOP_H: f32 = 34.0;
const ACTIVE_H: f32 = 50.0;
const FACT_H: f32 = 36.0;
const SIGNAL_W: f32 = 30.0;

static PASSWORD_INPUT_ID: LazyLock<widget::Id> = LazyLock::new(|| widget::Id::new("wifi-password-input"));

/// Wrapper around a sensitive string whose `Debug` impl never leaks its content.
#[derive(Clone, Default)]
pub struct Secret(String);

impl Secret {
    fn new(s: String) -> Self {
        Self(s)
    }

    fn as_str(&self) -> &str {
        &self.0
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn clear(&mut self) {
        self.0.clear();
    }

    fn masked_bullets(&self) -> String {
        "•".repeat(self.0.chars().count().min(24))
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

pub struct Page {
    wifi_enabled: bool,
    available: Vec<WifiNetwork>,
    saved: Vec<SavedNetwork>,
    active: ActiveConnection,
    show_all: bool,

    rescanning: bool,
    spin_step: u8,
    last_scan: Option<Instant>,
    /// True after toggling the radio on until the first scan yields networks or
    /// `SCAN_WAIT_TIMEOUT` elapses, avoiding a false "No networks available".
    scan_wait: bool,
    scan_wait_gen: u64,
    refresh_in_flight: bool,
    refresh_queued: bool,

    /// Password connect dialog state.
    pending_ssid: Option<String>,
    password_input: Secret,
    connect_show_pw: bool,
    connecting_ssid: Option<String>,
    connect_error: Option<Why>,
    /// The network that did not connect and that no password would help, and why: its row says it
    /// until the next attempt.
    failed: Option<(String, Why)>,
    busy: bool,
    connect_gen: u64,

    /// Saved-network password dialog state.
    details_name: Option<String>,
    details_password: Secret,
    details_loading: bool,
    details_has_pw: bool,
    details_show_pw: bool,
    details_copied: bool,
    /// How the last copy went, of either dialog, said under its password until the next.
    copy_ended: Option<Result<Copied, CopyError>>,
    copy_gen: u64,
    /// What puts the password on the clipboard; the tests put their own.
    copy_secret: fn(&str) -> Result<Copied, CopyError>,

    /// The window has its private title (`private_title`): until then what is asked to be shown
    /// stays hidden.
    pub secret_allowed: bool,

    /// Smooth spring-scale + fade open/close animation state for the Tahoe sheet.
    modal_born: Option<Instant>,
    modal_closing: Option<Instant>,
}

#[derive(Clone)]
pub enum Msg {
    Snapshot(Box<WifiSnapshot>),
    NmChanged,
    Refresh,
    Rescan,
    RescanDone(Option<Vec<WifiNetwork>>),
    SpinTick,
    ToggleWifi(bool),
    RadioToggled,
    ScanWaitRetry(u64),
    ScanWaitTimeout(u64),
    ToggleShowAll,
    Connect(String),
    PasswordInput(String),
    SubmitPassword,
    CancelPassword,
    ConnectDone {
        generation: u64,
        ssid: String,
        used_password: bool,
        /// Without a reason it was not tried: it has to be asked for a password first.
        ended: Result<(), Option<Failure>>,
    },
    Disconnect,
    Forget(String),
    ActionDone,
    ShowPassword(String),
    PasswordLoaded(String, Option<String>),
    ToggleRevealPassword,
    CopyPassword,
    /// What was copied or cut in the field of the password.
    CopyTyped(Secret),
    CopyDone { generation: u64, ended: Result<Copied, CopyError> },
    CopyFlashDone(u64),
    CopyOver(u64),
    CloseDetails,
    ToggleConnectReveal,
    ModalTick,
    Noop,
}

impl fmt::Debug for Msg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Msg::Snapshot(_) => f.write_str("Snapshot(..)"),
            Msg::NmChanged => f.write_str("NmChanged"),
            Msg::Refresh => f.write_str("Refresh"),
            Msg::Rescan => f.write_str("Rescan"),
            Msg::RescanDone(v) => f.debug_tuple("RescanDone").field(&v.as_ref().map(Vec::len)).finish(),
            Msg::SpinTick => f.write_str("SpinTick"),
            Msg::ToggleWifi(on) => f.debug_tuple("ToggleWifi").field(on).finish(),
            Msg::RadioToggled => f.write_str("RadioToggled"),
            Msg::ScanWaitRetry(g) => f.debug_tuple("ScanWaitRetry").field(g).finish(),
            Msg::ScanWaitTimeout(g) => f.debug_tuple("ScanWaitTimeout").field(g).finish(),
            Msg::ToggleShowAll => f.write_str("ToggleShowAll"),
            Msg::Connect(s) => f.debug_tuple("Connect").field(s).finish(),
            Msg::PasswordInput(_) => f.write_str("PasswordInput(<redacted>)"),
            Msg::SubmitPassword => f.write_str("SubmitPassword"),
            Msg::CancelPassword => f.write_str("CancelPassword"),
            Msg::ConnectDone { generation, ssid, used_password, ended } => f
                .debug_struct("ConnectDone")
                .field("generation", generation)
                .field("ssid", ssid)
                .field("used_password", used_password)
                .field("ended", ended)
                .finish(),
            Msg::Disconnect => f.write_str("Disconnect"),
            Msg::Forget(n) => f.debug_tuple("Forget").field(n).finish(),
            Msg::ActionDone => f.write_str("ActionDone"),
            Msg::ShowPassword(n) => f.debug_tuple("ShowPassword").field(n).finish(),
            Msg::PasswordLoaded(n, r) => f.debug_tuple("PasswordLoaded").field(n).field(&r.as_ref().map(|_| "<redacted>")).finish(),
            Msg::ToggleRevealPassword => f.write_str("ToggleRevealPassword"),
            Msg::CopyPassword => f.write_str("CopyPassword"),
            Msg::CopyTyped(_) => f.write_str("CopyTyped(<redacted>)"),
            Msg::CopyDone { generation, ended } => {
                f.debug_struct("CopyDone").field("generation", generation).field("ended", ended).finish()
            }
            Msg::CopyFlashDone(g) => f.debug_tuple("CopyFlashDone").field(g).finish(),
            Msg::CopyOver(g) => f.debug_tuple("CopyOver").field(g).finish(),
            Msg::CloseDetails => f.write_str("CloseDetails"),
            Msg::ToggleConnectReveal => f.write_str("ToggleConnectReveal"),
            Msg::ModalTick => f.write_str("ModalTick"),
            Msg::Noop => f.write_str("Noop"),
        }
    }
}

fn read_snapshot_task() -> Task<Msg> {
    Task::future(async {
        let snap = tokio::task::spawn_blocking(wifi::read_snapshot).await.unwrap_or_default();
        Msg::Snapshot(Box::new(snap))
    })
}

fn rescan_task() -> Task<Msg> {
    Task::future(async {
        let res = tokio::time::timeout(RESCAN_WATCHDOG, tokio::task::spawn_blocking(|| wifi::list_networks(true))).await;
        let nets = match res {
            Ok(Ok(Some(list))) => Some(list),
            _ => None,
        };
        Msg::RescanDone(nets)
    })
}

fn refresh_after(delay: Duration) -> Task<Msg> {
    Task::future(async move {
        tokio::time::sleep(delay).await;
        Msg::Refresh
    })
}

fn nm_changes() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    cosmic::iced::stream::channel(1, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let Ok(conn) = zbus::Connection::system().await else {
            std::future::pending::<()>().await;
            return;
        };
        let Some(mut changes) = lume_shell_core::dbus::Changes::new(&conn, NM_BUS, Duration::from_millis(300)).await else {
            std::future::pending::<()>().await;
            return;
        };
        while changes.next().await.is_some() {
            if out.send(Msg::NmChanged).await.is_err() {
                break;
            }
        }
        std::future::pending::<()>().await;
    })
}

impl Page {
    pub fn new(_ctx: &Ctx) -> (Page, Task<Msg>) {
        let mut page = Page {
            wifi_enabled: true,
            available: Vec::new(),
            saved: Vec::new(),
            active: ActiveConnection::default(),
            show_all: false,
            rescanning: false,
            spin_step: 0,
            last_scan: None,
            scan_wait: false,
            scan_wait_gen: 0,
            refresh_in_flight: false,
            refresh_queued: false,
            pending_ssid: None,
            password_input: Secret::default(),
            connect_show_pw: false,
            connecting_ssid: None,
            connect_error: None,
            failed: None,
            busy: false,
            connect_gen: 0,
            details_name: None,
            details_password: Secret::default(),
            details_loading: false,
            details_has_pw: false,
            details_show_pw: false,
            details_copied: false,
            copy_ended: None,
            copy_gen: 0,
            copy_secret: clipboard::copy_secret,
            secret_allowed: false,
            modal_born: None,
            modal_closing: None,
        };
        let t1 = page.trigger_refresh();
        let t2 = page.start_rescan(false);
        (page, Task::batch([t1, t2]))
    }

    pub fn shown(&mut self, _ctx: &Ctx) -> Task<Msg> {
        let t1 = self.trigger_refresh();
        let t2 = self.start_rescan(false);
        Task::batch([t1, t2])
    }

    fn trigger_refresh(&mut self) -> Task<Msg> {
        if self.refresh_in_flight {
            self.refresh_queued = true;
            return Task::none();
        }
        self.refresh_in_flight = true;
        read_snapshot_task()
    }

    fn start_rescan(&mut self, force: bool) -> Task<Msg> {
        if self.rescanning || !self.wifi_enabled {
            return Task::none();
        }
        if !force && self.last_scan.is_some_and(|t| t.elapsed() < AUTO_SCAN_COOLDOWN) {
            return Task::none();
        }
        self.rescanning = true;
        rescan_task()
    }

    fn apply_available(&mut self, nets: Vec<WifiNetwork>) {
        let has_any = !nets.is_empty();
        self.available = nets;
        if has_any {
            self.scan_wait = false;
        }
    }

    pub fn update(&mut self, msg: Msg, _ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Snapshot(snap) => {
                self.refresh_in_flight = false;
                if let Some(enabled) = snap.radio_enabled {
                    self.wifi_enabled = enabled;
                    if !enabled {
                        self.scan_wait = false;
                    }
                }
                if let Some(avail) = snap.available {
                    self.apply_available(avail);
                }
                if let Some(saved) = snap.saved {
                    self.saved = saved;
                }
                if let Some(active) = snap.active {
                    self.active = active;
                }
                if self.refresh_queued {
                    self.refresh_queued = false;
                    return self.trigger_refresh();
                }
            }
            Msg::NmChanged | Msg::Refresh => return self.trigger_refresh(),
            Msg::Rescan => return self.start_rescan(true),
            Msg::SpinTick => self.spin_step = self.spin_step.wrapping_add(1),
            Msg::RescanDone(nets) => {
                self.rescanning = false;
                self.last_scan = Some(Instant::now());
                if let Some(list) = nets {
                    self.apply_available(list);
                }
            }
            Msg::ToggleWifi(next) => {
                self.wifi_enabled = next;
                self.scan_wait_gen = self.scan_wait_gen.wrapping_add(1);
                let generation = self.scan_wait_gen;
                let mut tasks = vec![Task::future(async move {
                    let _ = tokio::task::spawn_blocking(move || wifi::set_radio(next)).await;
                    Msg::RadioToggled
                })];
                if next {
                    self.scan_wait = true;
                    tasks.push(Task::future(async move {
                        tokio::time::sleep(SCAN_WAIT_RETRY).await;
                        Msg::ScanWaitRetry(generation)
                    }));
                    tasks.push(Task::future(async move {
                        tokio::time::sleep(SCAN_WAIT_TIMEOUT).await;
                        Msg::ScanWaitTimeout(generation)
                    }));
                } else {
                    self.scan_wait = false;
                }
                tasks.push(refresh_after(POST_ACTION_REFRESH));
                return Task::batch(tasks);
            }
            Msg::RadioToggled => return self.trigger_refresh(),
            Msg::ScanWaitRetry(generation) => {
                if generation != self.scan_wait_gen || !self.scan_wait || !self.wifi_enabled {
                    return Task::none();
                }
                let scan = self.start_rescan(true);
                let next_retry = Task::future(async move {
                    tokio::time::sleep(SCAN_WAIT_RETRY).await;
                    Msg::ScanWaitRetry(generation)
                });
                return Task::batch([scan, next_retry]);
            }
            Msg::ScanWaitTimeout(generation) => {
                if generation == self.scan_wait_gen {
                    self.scan_wait = false;
                }
            }
            Msg::ToggleShowAll => self.show_all = !self.show_all,
            Msg::Connect(ssid) => {
                if self.busy {
                    return Task::none();
                }
                self.busy = true;
                self.connecting_ssid = Some(ssid.clone());
                self.connect_error = None;
                self.failed = None;
                self.connect_gen = self.connect_gen.wrapping_add(1);
                let generation = self.connect_gen;
                return Task::future(async move {
                    if wifi_connect::needs_password(&ssid).await {
                        return Msg::ConnectDone { generation, ssid, used_password: false, ended: Err(None) };
                    }
                    if let Some(ended) = wifi_connect::connect_without_password(&ssid).await {
                        if let Err(e) = &ended {
                            log::warn!("wifi: not connected: {e}");
                        }
                        let ended = ended.map_err(Some);
                        return Msg::ConnectDone { generation, ssid, used_password: false, ended };
                    }
                    let ssid_run = ssid.clone();
                    let ok = tokio::task::spawn_blocking(move || wifi::connect(&ssid_run)).await.unwrap_or(false);
                    let ended = if ok { Ok(()) } else { Err(Some(wifi_connect::nmcli_failed(&ssid, "nmcli".into()).await)) };
                    Msg::ConnectDone { generation, ssid, used_password: false, ended }
                });
            }
            Msg::PasswordInput(s) => self.password_input = Secret::new(s),
            Msg::SubmitPassword => {
                if self.busy || self.password_input.is_empty() {
                    return Task::none();
                }
                let Some(ssid) = self.pending_ssid.clone() else { return Task::none() };
                let pw = self.password_input.clone();
                self.busy = true;
                self.connecting_ssid = Some(ssid.clone());
                self.connect_error = None;
                self.failed = None;
                self.connect_gen = self.connect_gen.wrapping_add(1);
                let generation = self.connect_gen;
                return Task::future(async move {
                    let done = wifi_connect::connect(&ssid, pw.as_str()).await;
                    if let Err(e) = &done {
                        log::warn!("wifi: not connected: {e}");
                    }
                    Msg::ConnectDone { generation, ssid, used_password: true, ended: done.map_err(Some) }
                });
            }
            Msg::CancelPassword => self.begin_modal_close(),
            Msg::ConnectDone { generation, ssid, used_password, ended } => {
                if generation != self.connect_gen {
                    if ended.is_ok() {
                        return self.trigger_refresh();
                    }
                    return Task::none();
                }
                self.busy = false;
                self.connecting_ssid = None;
                let Err(failure) = ended else {
                    self.pending_ssid = None;
                    self.connect_error = None;
                    self.connect_show_pw = false;
                    self.password_input.clear();
                    self.modal_born = None;
                    self.modal_closing = None;
                    return Task::batch([self.trigger_refresh(), refresh_after(POST_ACTION_REFRESH)]);
                };
                if let Some(failure) = failure.as_ref().filter(|failure| !used_password && !failure.asks) {
                    self.failed = Some((ssid, failure.why));
                    return Task::none();
                }
                // The saved one it is not: nobody typed it, and the question already asks for another.
                self.connect_error = failure.map(|failure| failure.why).filter(|why| used_password || *why != Why::WrongPassword);
                if self.pending_ssid.as_deref() != Some(ssid.as_str()) {
                    self.password_input.clear();
                    self.forget_copy();
                    self.connect_show_pw = false;
                    self.pending_ssid = Some(ssid);
                    self.modal_born = Some(Instant::now());
                    self.modal_closing = None;
                }
                let focus = widget::text_input::focus(PASSWORD_INPUT_ID.clone());
                if self.connect_error == Some(Why::WrongPassword) {
                    // To type over it.
                    return Task::batch([focus, widget::text_input::select_all(PASSWORD_INPUT_ID.clone())]);
                }
                return focus;
            }
            Msg::Disconnect => {
                if self.active.ssid.is_empty() {
                    return Task::none();
                }
                let name = self.active.ssid.clone();
                return Task::future(async move {
                    let _ = tokio::task::spawn_blocking(move || wifi::disconnect(&name)).await;
                    Msg::ActionDone
                });
            }
            Msg::Forget(name) => {
                return Task::future(async move {
                    let _ = tokio::task::spawn_blocking(move || wifi::forget(&name)).await;
                    Msg::ActionDone
                });
            }
            Msg::ActionDone => return self.trigger_refresh(),
            Msg::ShowPassword(name) => {
                self.details_name = Some(name.clone());
                self.details_password.clear();
                self.details_has_pw = false;
                self.details_loading = true;
                self.details_show_pw = false;
                self.forget_copy();
                self.modal_born = Some(Instant::now());
                self.modal_closing = None;
                return Task::future(async move {
                    let name_run = name.clone();
                    let pw = tokio::task::spawn_blocking(move || wifi::read_saved_password(&name_run))
                        .await
                        .ok()
                        .flatten();
                    Msg::PasswordLoaded(name, pw)
                });
            }
            Msg::PasswordLoaded(name, pw) => {
                if self.details_name.as_deref() != Some(name.as_str()) {
                    return Task::none();
                }
                self.details_loading = false;
                if let Some(secret) = pw {
                    self.details_has_pw = !secret.is_empty();
                    self.details_password = Secret::new(secret);
                }
            }
            Msg::ToggleRevealPassword => self.details_show_pw = !self.details_show_pw,
            Msg::CopyPassword => {
                if !self.details_has_pw {
                    return Task::none();
                }
                return self.copy(self.details_password.clone());
            }
            Msg::CopyTyped(text) => return self.copy(text),
            Msg::CopyDone { generation, ended } => {
                if generation != self.copy_gen {
                    return Task::none();
                }
                self.details_copied = ended.is_ok();
                self.copy_ended = Some(ended);
                if self.details_copied {
                    return Task::future(async move {
                        tokio::time::sleep(COPY_FLASH).await;
                        Msg::CopyFlashDone(generation)
                    });
                }
            }
            Msg::CopyFlashDone(generation) => {
                if generation == self.copy_gen {
                    self.details_copied = false;
                    if self.copy_ended == Some(Ok(Copied::ForAMinute)) {
                        return Task::future(async move {
                            tokio::time::sleep(COPY_REST).await;
                            Msg::CopyOver(generation)
                        });
                    }
                }
            }
            Msg::CopyOver(generation) => {
                if generation == self.copy_gen {
                    self.copy_ended = None;
                }
            }
            Msg::CloseDetails => self.begin_modal_close(),
            Msg::ToggleConnectReveal => self.connect_show_pw = !self.connect_show_pw,
            Msg::ModalTick => {
                if let Some(at) = self.modal_closing
                    && at.elapsed().as_secs_f32() * 1000.0 >= MODAL_OUT_MS
                {
                    if self.pending_ssid.is_some() {
                        self.cancel_password();
                    }
                    self.close_details();
                    self.modal_born = None;
                    self.modal_closing = None;
                }
            }
            Msg::Noop => {}
        }
        Task::none()
    }

    fn begin_modal_close(&mut self) {
        if self.modal_closing.is_none() && self.modal_open() {
            self.modal_closing = Some(Instant::now());
        }
    }

    fn modal_animating(&self) -> bool {
        if !self.modal_open() {
            return false;
        }
        if self.modal_closing.is_some() {
            return true;
        }
        self.modal_born.is_some_and(|t| t.elapsed().as_secs_f32() * 1000.0 < MODAL_IN_MS + 16.0)
    }

    /// Evaluates smooth Tahoe sheet animation progress `[0..1]`.
    fn modal_progress(&self) -> f32 {
        if let Some(at) = self.modal_closing {
            let u = (at.elapsed().as_secs_f32() * 1000.0 / MODAL_OUT_MS).clamp(0.0, 1.0);
            return 1.0 - u * u * u;
        }
        let Some(born) = self.modal_born else {
            return 1.0;
        };
        let u = (born.elapsed().as_secs_f32() * 1000.0 / MODAL_IN_MS).clamp(0.0, 1.0);
        // Smooth macOS spring-like cubic ease-out (fast launch, silky cushion settle).
        1.0 - (1.0 - u).powi(3)
    }

    /// A sheet of the page as it is asked for, for a picture of it.
    #[cfg(test)]
    pub(crate) fn stage(&mut self, which: &str) {
        self.connect_error = match which {
            "senha-erro" => Some(Why::WrongPassword),
            "senha-permissao" => Some(Why::NotAllowed),
            "senha-falha" => Some(Why::Other),
            _ => None,
        };
        self.password_input = Secret::new(if which == "senha" { String::new() } else { "not a real one".into() });
        self.pending_ssid = which.starts_with("senha").then(|| {
            if which == "senha-longa" { "CoffeeShopGuestWithoutASingleSpc".to_string() } else { "Coffee Shop Guest".to_string() }
        });
        // In the row, no sheet over it.
        self.failed = match which {
            "linha-permissao" => Some(Why::NotAllowed),
            "linha-falha" => Some(Why::Other),
            _ => None,
        }
        .map(|why| ("CoffeeShopGuestWithoutASingleSpc".to_string(), why));
        if self.failed.is_some() {
            let network = |ssid: &str, security: &str| WifiNetwork { ssid: ssid.into(), signal: 80, security: security.into(), in_use: false };
            self.wifi_enabled = true;
            self.available = vec![network("Home", "WPA2"), network("CoffeeShopGuestWithoutASingleSpc", ""), network("Library", "")];
        }
        self.details_name = which.starts_with("rede").then(|| "Coffee Shop Guest".to_string());
        self.details_password = Secret::new("not a real one".into());
        self.details_has_pw = which != "rede-aberta";
        (self.modal_born, self.modal_closing) = (None, None);
    }

    fn cancel_password(&mut self) {
        self.connect_gen = self.connect_gen.wrapping_add(1);
        self.pending_ssid = None;
        self.connecting_ssid = None;
        self.connect_error = None;
        self.connect_show_pw = false;
        self.busy = false;
        self.password_input.clear();
        self.forget_copy();
        self.modal_born = None;
        self.modal_closing = None;
    }

    fn close_details(&mut self) {
        self.details_name = None;
        self.details_password.clear();
        self.details_has_pw = false;
        self.details_loading = false;
        self.details_show_pw = false;
        self.forget_copy();
        self.modal_born = None;
        self.modal_closing = None;
    }

    /// A copy still under way is of a dialog that is gone: its end says nothing in the next.
    fn forget_copy(&mut self) {
        self.copy_gen = self.copy_gen.wrapping_add(1);
        self.details_copied = false;
        self.copy_ended = None;
    }

    /// iced's own clipboard cannot mark a secret, and unmarked it would go to the history and to
    /// the other devices.
    fn copy(&mut self, password: Secret) -> Task<Msg> {
        self.forget_copy();
        let (generation, copy) = (self.copy_gen, self.copy_secret);
        Task::future(async move {
            let ended = tokio::task::spawn_blocking(move || copy(password.as_str()))
                .await
                .unwrap_or_else(|e| Err(CopyError::Other(e.to_string())));
            if let Err(e) = &ended {
                log::warn!("wifi: password not copied: {e}");
            }
            Msg::CopyDone { generation, ended }
        })
    }

    fn copy_label(&self) -> &'static str {
        if self.details_copied {
            "Copied"
        } else if matches!(self.copy_ended, Some(Err(_))) {
            "Not Copied"
        } else {
            "Copy Password"
        }
    }

    /// What there is to know of the last copy, and whether it is bad news.
    fn copy_note(&self) -> Option<(String, bool)> {
        match self.copy_ended.as_ref()? {
            Ok(Copied::ForAMinute) => Some(("The copied password goes away in 1 minute.".into(), false)),
            Ok(Copied::UntilTheNextCopy) => None,
            Err(e) => {
                let why = match e {
                    CopyError::NoWlCopy => "wl-copy is not installed",
                    CopyError::Refused(_) => "wl-copy failed; version 2.3 or newer is needed",
                    CopyError::Other(why) => why,
                };
                Some((format!("Password not copied: {why}."), true))
            }
        }
    }

    /// Off screen: the password dialog goes as with Cancel (what was typed
    /// with it; a connect under way still ends, and the next read shows it)
    /// and a saved password shown is put away.
    pub fn left(&mut self) {
        if self.pending_ssid.is_some() {
            self.cancel_password();
        }
        self.close_details();
    }

    /// A password shown, or to be shown as it is typed.
    pub fn wants_secret(&self) -> bool {
        (self.details_name.is_some() && self.details_show_pw) || (self.pending_ssid.is_some() && self.connect_show_pw)
    }

    /// Whether the passwords are drawn as they are.
    pub(crate) fn draws_secret(&self) -> bool {
        self.secret_allowed && self.wants_secret()
    }

    pub fn modal_open(&self) -> bool {
        self.pending_ssid.is_some() || self.details_name.is_some()
    }

    pub fn modal_overlay<'a>(&'a self, look: &'a Look) -> Option<Element<'a, Msg>> {
        if let Some(ssid) = self.pending_ssid.as_deref() {
            return Some(self.password_dialog(ssid, look));
        }
        if let Some(name) = self.details_name.as_deref() {
            return Some(self.details_dialog(name, look));
        }
        None
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let mut blocks: Vec<Element<'a, Msg>> = Vec::with_capacity(5);

        // Top right controls: rescan button + Wi-Fi radio switch.
        blocks.push(self.top_controls(look));

        // Current connection card.
        if !self.active.ssid.is_empty() {
            blocks.push(self.active_card(look));
        }

        // Available networks.
        if self.wifi_enabled {
            blocks.push(group("Available Networks", self.available_card(look), look));
        }

        // Saved networks.
        if !self.saved.is_empty() {
            blocks.push(group("Saved Networks", self.saved_card(look), look));
        }

        blocks.push(widget::Space::new().height(Length::Fixed(8.0)).into());
        page(blocks)
    }

    fn top_controls<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        use lume_ui::symbol::{sym, symbol};
        let busy = self.rescanning || self.scan_wait;
        let can_scan = self.wifi_enabled && !busy;
        let new = widgets::nevoa();
        let icon_color = match self.wifi_enabled {
            true => look.fg,
            false if new => look.palette.off(look.fg, lume_ui::tokens::now().control.disabled),
            false => Color { a: 0.45, ..look.fg },
        };
        let inner: Element<'a, Msg> = if busy {
            crate::widgets::spinner(15.0, self.spin_step, look.accent)
        } else {
            symbol(sym::MAGNIFYINGGLASS, 13.0, Weight::Medium)
                .class(cosmic::style::Text::Color(icon_color))
                .into()
        };
        // Full circular LumeOS icon button (28×28, radius 14, subtle 1 px glass edge).
        // In the new look a square, as the other controls.
        let (size, radius) = match lume_ui::tokens::now().control {
            ref t if new => (t.height, t.radius),
            _ => (28.0, 14.0),
        };
        let scan_btn = widget::button::custom(widget::container(inner).center(size))
            .width(size)
            .height(size)
            .padding(0)
            .class(crate::widgets::round_button_class(look, radius))
            .on_press_maybe(can_scan.then_some(Msg::Rescan));

        let mut controls: Vec<Element<'a, Msg>> = Vec::with_capacity(4);
        controls.push(widget::Space::new().width(Length::Fill).into());
        if busy {
            controls.push(text::<Msg>("Scanning…", 11.5, look.fg_subtle, Weight::Medium).into());
        }
        controls.push(lume_ui::told::called("Scan for Networks", scan_btn));
        controls.push(lume_ui::told::of(|| "Wi-Fi".into(), switch(self.wifi_enabled, Msg::ToggleWifi, look)));

        let controls = widget::row::with_children(controls).spacing(8).align_y(Alignment::Center).width(Length::Fill);
        if new {
            return widget::container(controls).center_y(TOP_H).into();
        }
        // An Item 38 px tall, 2 px under the page top, the controls
        // centred on its right.
        widget::container(controls)
        .padding(cosmic::iced::Padding { top: 2.0, ..cosmic::iced::Padding::ZERO })
        .height(40)
        .center_y(40)
        .into()
    }

    fn active_card<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        if widgets::nevoa() {
            return self.active_card_new(look);
        }
        let header = widget::row::with_children(vec![
            symbolic_icon("status/symbolic/network-wireless-symbolic.svg", 22, look.accent),
            widget::container(
                text::<Msg>(self.active.ssid.as_str(), 16.0, look.fg, Weight::Semibold).wrapping(Wrapping::None),
            )
            .width(Length::Fill)
            .clip(true)
            .into(),
            sized_button("Disconnect", 96.0, 24.0, Some(Msg::Disconnect), look),
        ])
        // RowLayout's default spacing.
        .spacing(5)
        .align_y(Alignment::Center);

        // A GridLayout of facts, 6 px apart, no dividers; the card's
        // margins are SettingsCard's own 14.
        let facts = widget::column::with_children(vec![
            mono_value_row("IP Address", &self.active.ip, look),
            mono_value_row("Gateway", &self.active.gateway, look),
            mono_value_row("DNS", &self.active.dns, look),
            value_row("Security", wifi::display_security(&self.active.security), look),
        ])
        .spacing(6);
        card_pad(widget::column::with_children(vec![header.into(), facts.into()]).spacing(10), 14.0, look)
    }

    fn active_card_new<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let header = widget::row::with_children(vec![
            symbolic_icon("status/symbolic/network-wireless-symbolic.svg", 22, widgets::chosen_ink(look)),
            widgets::words(whole_name(&self.active.ssid, Style::Title3, true, look)),
            widgets::text_button("Disconnect").compact().view(Some(Msg::Disconnect), look),
        ])
        .spacing(lume_ui::tokens::now().group.row_gap)
        .align_y(Alignment::Center);
        let facts = [
            mono_value_row("IP Address", &self.active.ip, look),
            mono_value_row("Gateway", &self.active.gateway, look),
            mono_value_row("DNS", &self.active.dns, look),
            value_row("Security", wifi::security_name(&self.active.security), look),
        ];
        let mut lines = vec![widgets::line_least(header, ACTIVE_H)];
        lines.extend(facts.into_iter().map(|fact| widgets::line_least(fact, FACT_H)));
        widgets::card_lines(lines, look)
    }

    fn available_card_new<'a>(&'a self, avail: &[&'a WifiNetwork], look: &Look) -> Element<'a, Msg> {
        let t = &lume_ui::tokens::now().group;
        let more = avail.len() > COLLAPSED_NETS;
        let shown = if self.show_all { avail.len() } else { avail.len().min(COLLAPSED_NETS) };
        let n = shown + usize::from(more);
        let accent = look.palette.on_row(look.accent, lume_ui::palette::READS);
        let mut lines: Vec<Element<'a, Msg>> = Vec::with_capacity(n);
        for (i, net) in avail.iter().take(shown).enumerate() {
            let mut name = widget::column::with_capacity(2)
                .spacing(t.detail_gap)
                .push(whole_name(&net.ssid, Style::Row, false, look));
            if let Some((_, why)) = self.failed.as_ref().filter(|(ssid, _)| *ssid == net.ssid) {
                let ink = look.palette.on_row(look.palette.danger, lume_ui::palette::READS);
                name = name.push(text::<Msg>(why.words(), widgets::FONT_SUB, ink, widgets::WEIGHT_BODY).wrapping(Wrapping::Word));
            }
            let mut row = widget::row::with_capacity(5)
                .spacing(t.row_gap)
                .align_y(Alignment::Center)
                .push(symbolic_icon(signal_icon_path(net.signal), 18, look.fg))
                .push(widgets::words(name.width(Length::Fill)));
            if self.connecting_ssid.as_deref() == Some(net.ssid.as_str()) {
                row = row.push(label("Connecting…", widgets::FONT_SUB, accent));
            }
            if !net.security.is_empty() {
                row = row.push(symbolic_icon("status/symbolic/changes-prevent-symbolic.svg", 12, look.fg_subtle));
            }
            let signal = label(format!("{}%", net.signal), widgets::FONT_SUB, look.fg_subtle);
            row = row.push(widget::container(signal).align_right(widgets::scaled_px(SIGNAL_W).max(SIGNAL_W)));
            let press = (!self.busy).then(|| Msg::Connect(net.ssid.clone()));
            lines.push(widgets::line_button(widgets::line_least(row, t.row_min_h), widgets::line_corners(i, n), press, look));
        }
        if more {
            let (icon, says) = if self.show_all {
                ("actions/symbolic/go-up-symbolic.svg", "Show less".to_string())
            } else {
                ("actions/symbolic/go-down-symbolic.svg", format!("Show {} more", avail.len() - COLLAPSED_NETS))
            };
            let row = widget::row::with_children(vec![
                symbolic_icon(icon, 12, accent),
                widgets::words(widgets::styled::<Msg>(says, Style::Callout, true, accent).wrapping(Wrapping::None)),
            ])
            .spacing(6)
            .align_y(Alignment::Center);
            let row = widgets::line_least(widget::container(row).center_x(Length::Fill), t.row_min_h);
            lines.push(widgets::line_button(row, widgets::line_corners(n - 1, n), Some(Msg::ToggleShowAll), look));
        }
        widgets::card_lines(lines, look)
    }

    fn available_card<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let avail: Vec<&WifiNetwork> = self.available.iter().filter(|n| !n.in_use).collect();
        let new = widgets::nevoa();
        if avail.is_empty() {
            let empty: Element<'a, Msg> = if self.scan_wait {
                widget::container(
                    widget::row::with_children(vec![
                        symbolic_icon("status/symbolic/content-loading-symbolic.svg", 15, look.fg_subtle),
                        label("Searching for networks…", 12.0, look.fg_subtle),
                    ])
                    .spacing(8)
                    .align_y(Alignment::Center),
                )
                .center_x(Length::Fill)
                .padding(if new { [0, 0] } else { [14, 0] })
                .into()
            } else {
                widget::container(label("No networks available", 12.0, look.fg_subtle))
                    .center_x(Length::Fill)
                    .padding(if new { [0, 0] } else { [8, 0] })
                    .into()
            };
            return if new { widgets::card(vec![empty], look) } else { card_pad(empty, 2.0, look) };
        }
        if new {
            return self.available_card_new(&avail, look);
        }

        let visible_count = if self.show_all { avail.len() } else { avail.len().min(COLLAPSED_NETS) };
        let mut col = widget::column::with_capacity(visible_count + 1);
        for (i, net) in avail.iter().take(visible_count).enumerate() {
            col = col.push(self.available_row(net, i == 0, look));
        }

        if avail.len() > COLLAPSED_NETS {
            let more_icon = if self.show_all {
                "actions/symbolic/go-up-symbolic.svg"
            } else {
                "actions/symbolic/go-down-symbolic.svg"
            };
            let more_text = if self.show_all {
                "Show less".to_string()
            } else {
                format!("Show {} more", avail.len() - COLLAPSED_NETS)
            };
            let toggle = widget::row::with_children(vec![
                symbolic_icon(more_icon, 16, look.accent),
                text::<Msg>(more_text, 12.0, look.accent, Weight::Semibold).wrapping(Wrapping::None).into(),
            ])
            .spacing(6)
            .align_y(Alignment::Center);
            col = col.push(list_row(
                row_button(
                    widget::container(toggle).center_x(Length::Fill).center_y(36).width(Length::Fill).into(),
                    Some(Msg::ToggleShowAll),
                    look,
                ),
                36.0,
                false,
                look,
            ));
        }

        card_pad(col, 2.0, look)
    }

    fn available_row<'a>(&'a self, net: &'a WifiNetwork, first: bool, look: &Look) -> Element<'a, Msg> {
        let is_connecting = self.connecting_ssid.as_deref() == Some(net.ssid.as_str());
        let mut right = widget::row::with_capacity(3).spacing(8).align_y(Alignment::Center);
        if is_connecting {
            right = right.push(label("Connecting…", 11.0, look.accent));
        }
        if !net.security.is_empty() {
            right = right.push(symbolic_icon("status/symbolic/changes-prevent-symbolic.svg", 12, look.fg_subtle));
        }
        right = right.push(label(format!("{}%", net.signal), 11.0, look.fg_subtle));

        let failed = self.failed.as_ref().filter(|(ssid, _)| *ssid == net.ssid).map(|(_, why)| why.words());
        let name = text::<Msg>(net.ssid.as_str(), crate::widgets::FONT_ROW, look.fg, crate::widgets::WEIGHT_ROW).wrapping(Wrapping::None);
        let mut name = widget::column::with_capacity(2).spacing(2).push(name);
        if let Some(words) = failed {
            name = name.push(text::<Msg>(words, 11.0, look.palette.danger, Weight::Normal).wrapping(Wrapping::Word));
        }

        let row = widget::row::with_children(vec![
            symbolic_icon(signal_icon_path(net.signal), 18, look.fg),
            widget::container(name)
                .width(Length::Fill)
                .clip(true)
                .into(),
            right.into(),
        ])
        .spacing(10)
        .align_y(Alignment::Center);

        let on_press = (!self.busy).then(|| Msg::Connect(net.ssid.clone()));
        let content = widget::container(row).width(Length::Fill);
        if failed.is_some() {
            // As tall as the words take.
            return crate::widgets::list_row_whole(row_button(content.padding([8, 10]).into(), on_press, look), first, look);
        }
        let content = content.height(48).center_y(48).padding([0, 10]).into();
        list_row(row_button(content, on_press, look), 48.0, first, look)
    }

    fn saved_card<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        if widgets::nevoa() {
            return widgets::card(self.saved.iter().map(|net| saved_row_new(net, look)).collect(), look);
        }
        let mut col = widget::column::with_capacity(self.saved.len());
        for (i, net) in self.saved.iter().enumerate() {
            col = col.push(list_row(saved_row(net, look), 46.0, i == 0, look));
        }
        card_pad(col, 2.0, look)
    }

    /// Shown, its text can be copied: as the secret it is.
    fn password_field(&self) -> widget::TextInput<'_, Msg> {
        let input = widget::text_input("Password", self.password_input.as_str())
            .id(PASSWORD_INPUT_ID.clone())
            .on_input(Msg::PasswordInput)
            .on_submit(|_| Msg::SubmitPassword)
            .on_copy(|text| Msg::CopyTyped(Secret::new(text)))
            .width(Length::Fill);
        let input = input.secret();
        if self.draws_secret() { input } else { input.password() }
    }

    /// The question of a password, with the words of the bar's own.
    fn password_sheet<'a>(&'a self, ssid: &'a str, look: &Look) -> Element<'a, Msg> {
        let can_connect = !self.password_input.is_empty() && !self.busy;
        let field = lume_ui::shell::field::field(self.password_field(), self.connect_error == Some(Why::WrongPassword), look.palette);
        let mut col = widget::column::with_capacity(3)
            .spacing(10)
            .width(Length::Fill)
            .push(with_reveal(field.into(), self.connect_show_pw, Msg::ToggleConnectReveal, look));
        if let Some(why) = self.connect_error {
            col = col.push(widgets::styled::<Msg>(why.words(), Style::Subheadline, false, look.palette.danger));
        }
        if let Some((note, bad)) = self.copy_note() {
            let ink = if bad { look.palette.danger } else { look.fg_subtle };
            col = col.push(widgets::styled::<Msg>(note, Style::Subheadline, false, ink));
        }
        let join = if self.busy { "Joining…" } else { "Join" };
        let ask = widgets::question(Section::Wifi, ssid, col, look)
            .over("Connect to")
            .action(widgets::sheet_button("Cancel", Kind::Neutral, Some(Msg::CancelPassword), look))
            .action(widgets::sheet_button(join, Kind::Primary, can_connect.then_some(Msg::SubmitPassword), look));
        widgets::sheet(ask, Some(Msg::CancelPassword), self.modal_progress(), look)
    }

    /// A saved network, and its password.
    fn details_sheet<'a>(&'a self, name: &'a str, look: &Look) -> Element<'a, Msg> {
        let open = !self.details_loading && !self.details_has_pw;
        let says = if self.details_loading {
            "Loading the saved password…"
        } else if open {
            "Open network, with no password saved."
        } else {
            "Password saved · WPA2/WPA3 Personal"
        };
        let mut col = widget::column::with_capacity(3).spacing(10).width(Length::Fill).push(widgets::sheet_says(says, look));
        if !self.details_loading && !open {
            let shown = self.draws_secret();
            let words = if shown { self.details_password.as_str().to_string() } else { self.details_password.masked_bullets() };
            let words = lume_ui::text::code(words, Style::Body, false)
                .class(cosmic::style::Text::Color(if shown { look.fg } else { look.fg_subtle }))
                .wrapping(Wrapping::None);
            let words = widget::container(words).width(Length::Fill).clip(true).into();
            col = col.push(with_reveal(words, self.details_show_pw, Msg::ToggleRevealPassword, look));
            if let Some((note, bad)) = self.copy_note() {
                let ink = if bad { look.palette.danger } else { look.fg_subtle };
                col = col.push(widgets::styled::<Msg>(note, Style::Subheadline, false, ink));
            }
        }
        let close = widgets::sheet_button("Close", Kind::Neutral, Some(Msg::CloseDetails), look);
        let mut ask = widgets::question(Section::Wifi, name, col, look).action(close);
        if !self.details_loading && !open {
            let kind = if self.details_copied { Kind::Good } else { Kind::Primary };
            ask = ask.action(widgets::sheet_button(self.copy_label(), kind, Some(Msg::CopyPassword), look));
        }
        widgets::sheet(ask, Some(Msg::CloseDetails), self.modal_progress(), look)
    }

    fn password_dialog<'a>(&'a self, ssid: &'a str, look: &Look) -> Element<'a, Msg> {
        if widgets::nevoa() {
            return self.password_sheet(ssid, look);
        }
        let can_connect = !self.password_input.is_empty() && !self.busy;
        let input = self.password_field();
        let reveal_icon = if self.connect_show_pw {
            "actions/symbolic/view-conceal-symbolic.svg"
        } else {
            "actions/symbolic/view-reveal-symbolic.svg"
        };
        let field_row = widget::row::with_children(vec![
            crate::widgets::text_field(input, 13.0, crate::widgets::FieldEdge::Filled, look).into(),
            sheet_eye_btn(reveal_icon, look, Some(Msg::ToggleConnectReveal)),
        ])
        .spacing(6)
        .align_y(Alignment::Center)
        .width(Length::Fill);

        let mut col = widget::column::with_capacity(6)
            .align_x(Alignment::Center)
            .spacing(0)
            .push(wifi_sheet_badge(false, look))
            .push(widget::Space::new().height(13))
            .push(
                text::<Msg>(format!("Connect to \"{ssid}\""), 15.0, look.fg, Weight::Bold)
                    .align_x(cosmic::iced::alignment::Horizontal::Center),
            )
            .push(widget::Space::new().height(4))
            .push(
                text::<Msg>("This Wi-Fi network needs a password.", 12.0, look.fg_subtle, Weight::Normal)
                    .align_x(cosmic::iced::alignment::Horizontal::Center),
            )
            .push(widget::Space::new().height(15))
            .push(field_row);

        if let Some(why) = self.connect_error {
            col = col
                .push(widget::Space::new().height(8))
                .push(note_line(why.words().into(), true, look));
        }

        if let Some((note, bad)) = self.copy_note() {
            col = col.push(widget::Space::new().height(8)).push(note_line(note, bad, look));
        }

        let connect_label = if self.busy { "Joining…" } else { "Join" };
        let buttons = widget::row::with_children(vec![
            tahoe_sheet_btn("Cancel", false, false, Some(Msg::CancelPassword), look),
            tahoe_sheet_btn(connect_label, true, false, can_connect.then_some(Msg::SubmitPassword), look),
        ])
        .spacing(8)
        .width(Length::Fill)
        .align_y(Alignment::Center);

        col = col.push(widget::Space::new().height(16)).push(buttons);
        dialog_frame(col.into(), Msg::CancelPassword, self.modal_progress(), look)
    }

    fn details_dialog<'a>(&'a self, name: &'a str, look: &Look) -> Element<'a, Msg> {
        if widgets::nevoa() {
            return self.details_sheet(name, look);
        }
        let is_open_net = !self.details_loading && !self.details_has_pw;
        let subtitle = if self.details_loading {
            "Loading the saved password…"
        } else if is_open_net {
            "Open network · Not protected by a password"
        } else {
            "Password saved · WPA2/WPA3 Personal"
        };

        let mut col = widget::column::with_capacity(8)
            .align_x(Alignment::Center)
            .spacing(0)
            .push(wifi_sheet_badge(is_open_net, look))
            .push(widget::Space::new().height(13))
            .push(
                text::<Msg>(name, 15.0, look.fg, Weight::Bold)
                    .align_x(cosmic::iced::alignment::Horizontal::Center),
            )
            .push(widget::Space::new().height(4))
            .push(
                text::<Msg>(subtitle, 12.0, look.fg_subtle, Weight::Normal)
                    .align_x(cosmic::iced::alignment::Horizontal::Center),
            )
            .push(widget::Space::new().height(15));

        let buttons: Element<'a, Msg> = if self.details_loading {
            let field_bg = sheet_field_bg(look);
            let field_edge = sheet_field_edge(look);
            let loading_box = widget::container(label("Loading…", 12.0, look.fg_subtle))
                .width(Length::Fill)
                .height(38)
                .center(Length::Fill)
                .class(cosmic::style::Container::Custom(Box::new(move |_| {
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(field_bg)),
                        border: Border { radius: 10.0.into(), width: 1.0, color: field_edge },
                        ..Default::default()
                    }
                })));
            col = col.push(loading_box);
            tahoe_sheet_btn("Close", false, false, Some(Msg::CloseDetails), look)
        } else if is_open_net {
            let field_bg = sheet_field_bg(look);
            let field_edge = sheet_field_edge(look);
            let info_box = widget::container(
                widget::row::with_children(vec![
                    symbolic_icon("status/symbolic/changes-allow-symbolic.svg", 16, look.fg_subtle),
                    text::<Msg>(
                        "There is no saved password because this is an open network.",
                        12.0,
                        look.fg_subtle,
                        Weight::Normal,
                    )
                    .width(Length::Fill)
                    .into(),
                ])
                .spacing(9)
                .align_y(Alignment::Center),
            )
            .padding([10, 12])
            .width(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(field_bg)),
                    border: Border { radius: 10.0.into(), width: 1.0, color: field_edge },
                    ..Default::default()
                }
            })));
            col = col.push(info_box);
            tahoe_sheet_btn("OK", true, false, Some(Msg::CloseDetails), look)
        } else {
            let shown = self.draws_secret();
            let shown_pw = if shown {
                self.details_password.as_str().to_string()
            } else {
                self.details_password.masked_bullets()
            };
            let reveal_icon = if self.details_show_pw {
                "actions/symbolic/view-conceal-symbolic.svg"
            } else {
                "actions/symbolic/view-reveal-symbolic.svg"
            };
            let pw_color = if shown { look.fg } else { look.fg_subtle };
            let pw_text = widget::container(
                widget::text(shown_pw)
                    .size(if shown { 13.0 } else { 14.0 })
                    .font(Font::MONOSPACE)
                    .class(cosmic::style::Text::Color(pw_color))
                    .wrapping(Wrapping::None),
            )
            .width(Length::Fill)
            .clip(true);

            let pw_row = widget::row::with_children(vec![
                pw_text.into(),
                sheet_eye_btn(reveal_icon, look, Some(Msg::ToggleRevealPassword)),
            ])
            .spacing(6)
            .align_y(Alignment::Center);

            let field_bg = sheet_field_bg(look);
            let field_edge = sheet_field_edge(look);
            let pw_box = widget::container(pw_row)
                .padding([0, 6, 0, 12])
                .height(38)
                .width(Length::Fill)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| {
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(field_bg)),
                        border: Border { radius: 10.0.into(), width: 1.0, color: field_edge },
                        ..Default::default()
                    }
                })));
            col = col.push(pw_box);
            if let Some((note, bad)) = self.copy_note() {
                col = col.push(widget::Space::new().height(8)).push(note_line(note, bad, look));
            }

            widget::row::with_children(vec![
                tahoe_sheet_btn("Close", false, false, Some(Msg::CloseDetails), look),
                tahoe_sheet_btn(self.copy_label(), true, self.details_copied, Some(Msg::CopyPassword), look),
            ])
            .spacing(8)
            .width(Length::Fill)
            .align_y(Alignment::Center)
            .into()
        };

        col = col.push(widget::Space::new().height(16)).push(buttons);
        dialog_frame(col.into(), Msg::CloseDetails, self.modal_progress(), look)
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        let mut subs = vec![Subscription::run(nm_changes)];
        if self.rescanning || self.scan_wait {
            subs.push(cosmic::iced::time::every(Duration::from_millis(85)).map(|_| Msg::SpinTick));
        }
        if self.modal_animating() {
            // One step per frame drawn, none when the window is not.
            subs.push(cosmic::iced::window::frames().map(|_| Msg::ModalTick));
        }
        Subscription::batch(subs)
    }
}

/// A password, or the field of one, and the button that shows it.
fn with_reveal<'a>(password: Element<'a, Msg>, shown: bool, on_press: Msg, look: &Look) -> Element<'a, Msg> {
    // Of one width with either word: the field beside it does not move.
    let reveal = lume_ui::shell::button::button(if shown { "Hide" } else { "Show" }, look.palette).width(60.0 * lume_ui::text::scale()).on_press(on_press).view();
    widget::row::with_children(vec![password, reveal]).spacing(8).align_y(Alignment::Center).width(Length::Fill).into()
}

fn sheet_field_bg(look: &Look) -> Color {
    if look.dark {
        Color::from_rgb8(0x16, 0x18, 0x1D)
    } else {
        Color::from_rgb8(0xF1, 0xF3, 0xF6)
    }
}

fn sheet_field_edge(look: &Look) -> Color {
    if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.12)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.11)
    }
}

/// What went wrong, or something to know, under the field of a password.
fn note_line<'a>(note: String, bad: bool, look: &Look) -> Element<'a, Msg> {
    let ink = if bad { look.palette.danger } else { look.fg_subtle };
    text::<Msg>(note, 11.5, ink, Weight::Normal).width(Length::Fill).into()
}

fn wifi_sheet_badge<'a>(open_net: bool, look: &Look) -> Element<'a, Msg> {
    let fill = if open_net {
        Color::from_rgb8(0x74, 0x7C, 0x8A)
    } else {
        look.accent
    };
    let rim = Color::from_rgba(1.0, 1.0, 1.0, 0.28);
    let shadow_col = if open_net {
        Color::from_rgba(0.0, 0.0, 0.0, 0.18)
    } else {
        Color { a: 0.34, ..look.accent }
    };
    widget::container(symbolic_icon("status/symbolic/network-wireless-symbolic.svg", 24, Color::WHITE))
        .center(48)
        .width(48)
        .height(48)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(fill)),
                border: Border { radius: 13.0.into(), width: 1.0, color: rim },
                shadow: Shadow { color: shadow_col, offset: Vector::new(0.0, 6.0), blur_radius: 16.0 },
                ..Default::default()
            }
        })))
        .into()
}

fn sheet_eye_btn<'a>(icon_path: &'static str, look: &Look, on_press: Option<Msg>) -> Element<'a, Msg> {
    let hover = if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.12)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.08)
    };
    let style = move |bg: Option<Color>| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.border_radius = 7.0.into();
        s
    };
    widget::button::custom(widget::container(symbolic_icon(icon_path, 15, look.fg_subtle)).center(28))
        .width(28)
        .height(28)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(None)),
            disabled: Box::new(move |_| style(None)),
            hovered: Box::new(move |_, _| style(Some(hover))),
            pressed: Box::new(move |_, _| style(Some(hover))),
        })
        .on_press_maybe(on_press)
        .into()
}

fn tahoe_sheet_btn<'a>(
    label_text: &'a str,
    primary: bool,
    copied: bool,
    on_press: Option<Msg>,
    look: &Look,
) -> Element<'a, Msg> {
    let enabled = on_press.is_some();
    let success = Color::from_rgb8(0x34, 0xC7, 0x59);
    let (rest, hover, pressed, fg) = if copied {
        (success, success, success, Color::WHITE)
    } else if primary {
        let base = look.accent;
        let hov = mix(Color::WHITE, base, 0.08);
        let prs = mix(Color::BLACK, base, 0.12);
        (base, hov, prs, Color::WHITE)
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
    let weight = if primary || copied { Weight::Semibold } else { Weight::Medium };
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

fn dialog_frame<'a>(inner: Element<'a, Msg>, on_dismiss: Msg, progress: f32, look: &Look) -> Element<'a, Msg> {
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

    let card = widget::container(inner)
        .padding([22, 20, 18, 20])
        .width(312.0)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(card_bg)),
                border: Border { radius: 20.0.into(), width: 1.0, color: card_edge },
                shadow: Shadow { color: card_shadow, offset: Vector::new(0.0, 16.0), blur_radius: 40.0 },
                ..Default::default()
            }
        })));

    // Keep clicks inside the popup card from hitting the backdrop scrim.
    let card_shield: Element<'a, Msg> = mouse_area(card).on_press(Msg::Noop).into();
    let animated_card: Element<'a, Msg> = if t < 0.999 {
        let scale = 0.91 + 0.09 * t;
        let offset_y = (1.0 - t) * 8.0;
        widget::motion(card_shield)
            .opacity(t)
            .passing(true)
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

fn symbolic_icon<'a>(path: &'static str, size: u16, color: Color) -> Element<'a, Msg> {
    if crate::widgets::nevoa() {
        return crate::icons::glyph(crate::icons::own_glyph(path), f32::from(size), color);
    }
    widget::icon::icon(crate::icons::whitesur(path))
        .size(size)
        .class(cosmic::theme::Svg::custom(move |_| cosmic::iced::widget::svg::Style { color: Some(color) }))
        .into()
}

fn signal_icon_path(signal: u8) -> &'static str {
    match wifi::signal_bars(signal) {
        3 => "status/symbolic/network-wireless-signal-excellent-symbolic.svg",
        2 => "status/symbolic/network-wireless-signal-good-symbolic.svg",
        _ => "status/symbolic/network-wireless-signal-weak-symbolic.svg",
    }
}

fn mono_value_row<'a>(title: &'a str, value: &'a str, look: &Look) -> Element<'a, Msg> {
    let size = widgets::code_px(12.0);
    let write = |s: &'a str| {
        widget::text(s)
            .size(size)
            .line_height(cosmic::iced::widget::text::LineHeight::Absolute(line_px(size).into()))
            .font(Font::MONOSPACE)
            .class(cosmic::style::Text::Color(look.fg))
            .align_x(cosmic::iced::alignment::Horizontal::Right)
    };
    let value: Element<'a, Msg> = if widgets::nevoa() {
        // All on one line, or each on its own.
        let each = value.split(" | ").map(|s| write(s).into());
        crate::names::line_or_many(write(value).wrapping(Wrapping::None), widget::column::with_children(each).align_x(Alignment::End))
    } else {
        write(value).into()
    };
    widget::row::with_children(vec![
        text::<Msg>(title, 12.0, look.fg_subtle, Weight::Normal).wrapping(Wrapping::None).into(),
        widget::container(value).align_right(Length::Fill).into(),
    ])
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

fn saved_row<'a>(net: &'a SavedNetwork, look: &Look) -> Element<'a, Msg> {
    let mut left = widget::row::with_capacity(3)
        .spacing(10)
        .align_y(Alignment::Center)
        .push(symbolic_icon("status/symbolic/network-wireless-symbolic.svg", 14, look.fg_subtle))
        .push(text::<Msg>(net.name.as_str(), crate::widgets::FONT_ROW, look.fg, crate::widgets::WEIGHT_ROW).wrapping(Wrapping::None));
    if !net.autoconnect {
        left = left.push(label("manual", 10.0, look.fg_subtle));
    }

    // The eye 30 x 24 and Forget 70 x 24, radius 7, 6 px apart and 6 px
    // from the right; the name 10 px from the left.
    let pw_btn: Element<'a, Msg> = widget::button::custom(
        widget::container(symbolic_icon("actions/symbolic/view-reveal-symbolic.svg", 14, look.fg)).center(Length::Fill),
    )
    .width(30)
    .height(24)
    .padding(0)
    .class(button_class(look, RADIUS_CTL))
    .on_press(Msg::ShowPassword(net.name.clone()))
    .into();
    let forget_btn = sized_button("Forget", 70.0, 24.0, Some(Msg::Forget(net.name.clone())), look);

    let row = widget::row::with_children(vec![
        widget::container(left).width(Length::Fill).clip(true).into(),
        pw_btn,
        forget_btn,
    ])
    .spacing(6)
    .align_y(Alignment::Center);

    widget::container(row).padding(cosmic::iced::Padding { left: 10.0, right: 6.0, ..cosmic::iced::Padding::ZERO }).width(Length::Fill).into()
}

/// [`saved_row`] in the new look: the same, on the card's own row.
fn saved_row_new<'a>(net: &'a SavedNetwork, look: &Look) -> Element<'a, Msg> {
    let set = lume_ui::tokens::now();
    // "manual" stays whole beside a name that does not fit.
    let name = widget::container(widgets::styled::<Msg>(net.name.as_str(), Style::Row, false, look.fg).wrapping(Wrapping::None)).clip(true);
    let name: Element<'a, Msg> = if net.autoconnect {
        name.into()
    } else {
        let manual = widgets::styled::<Msg>("manual", Style::Footnote, false, look.fg_subtle).wrapping(Wrapping::None);
        widgets::head_and_tail(name, manual, 10.0)
    };
    let t = &set.control;
    let eye = symbolic_icon("actions/symbolic/view-reveal-symbolic.svg", 14, look.fg);
    let show = widget::button::custom(widget::container(eye).center(t.height_small))
        .padding(0)
        .class(button_class(look, t.radius_small))
        .on_press(Msg::ShowPassword(net.name.clone()));
    widget::row::with_children(vec![
        symbolic_icon("status/symbolic/network-wireless-symbolic.svg", 14, look.fg_subtle),
        widget::container(name).width(Length::Fill).into(),
        lume_ui::shell::focus::named(show, "Show password", t.radius_small, &look.palette).into(),
        widgets::text_button("Forget").compact().view(Some(Msg::Forget(net.name.clone())), look),
    ])
    .spacing(set.group.row_gap)
    .align_y(Alignment::Center)
    .into()
}

/// A network's name on one line, ended in `…` where the row's controls begin.
fn whole_name<'a>(ssid: &'a str, style: Style, emphasized: bool, look: &Look) -> Element<'a, Msg> {
    let name = crate::names::name(ssid, |s| widgets::styled::<Msg>(s, style, emphasized, look.fg), look);
    widget::container(name).width(Length::Fill).clip(true).into()
}

fn icon_button<'a>(
    path: &'static str,
    icon_size: u16,
    color: Color,
    size: u16,
    on_press: Option<Msg>,
    look: &Look,
) -> Element<'a, Msg> {
    widget::button::custom(widget::container(symbolic_icon(path, icon_size, color)).center(Length::Fixed(f32::from(size))))
        .width(Length::Fixed(f32::from(size)))
        .height(Length::Fixed(f32::from(size)))
        .padding(0)
        .class(button_class(look, RADIUS_CTL))
        .on_press_maybe(on_press)
        .into()
}

fn row_button<'a>(content: Element<'a, Msg>, on_press: Option<Msg>, look: &Look) -> Element<'a, Msg> {
    // Theme.rowHoverBg, rowHoverBgPressed while pressed, radiusRow.
    let hover = crate::widgets::row_hover_color(look);
    let pressed = if look.dark { Color::from_rgba(1.0, 1.0, 1.0, 0.11) } else { Color::from_rgba(0.0, 0.0, 0.0, 0.10) };
    let style = move |bg: Option<Color>| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.border_radius = crate::widgets::RADIUS_ROW.into();
        s
    };
    widget::button::custom(content)
        .width(Length::Fill)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(None)),
            disabled: Box::new(move |_| style(None)),
            hovered: Box::new(move |_, _| style(Some(hover))),
            pressed: Box::new(move |_, _| style(Some(pressed))),
        })
        .on_press_maybe(on_press)
        .into()
}

fn accent_button<'a>(label_text: &'a str, on_press: Option<Msg>, look: &Look) -> Element<'a, Msg> {
    let accent = look.accent;
    let hover = mix(Color::WHITE, accent, 0.08);
    let pressed = mix(Color::BLACK, accent, 0.12);
    let style = move |bg: Color, alpha: f32| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(Color { a: alpha, ..bg }));
        s.border_radius = RADIUS_CTL.into();
        s.text_color = Some(Color { a: alpha, ..Color::WHITE });
        s
    };
    let fg = if on_press.is_some() { Color::WHITE } else { Color { a: 0.5, ..Color::WHITE } };
    widget::button::custom(text::<Msg>(label_text, 13.0, fg, Weight::Semibold))
        .padding([5, 14])
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(accent, 1.0)),
            disabled: Box::new(move |_| style(accent, 0.5)),
            hovered: Box::new(move |_, _| style(hover, 1.0)),
            pressed: Box::new(move |_, _| style(pressed, 1.0)),
        })
        .on_press_maybe(on_press)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_redacted_in_debug() {
        let secret = Secret::new("super-secret-psk".into());
        assert!(!format!("{secret:?}").contains("super-secret-psk"));
        assert_eq!(secret.masked_bullets().chars().count(), 16);

        let long = Secret::new("a".repeat(40));
        assert_eq!(long.masked_bullets().chars().count(), 24);

        let m1 = Msg::PasswordInput("hunter2".into());
        assert!(!format!("{m1:?}").contains("hunter2"));

        let m2 = Msg::PasswordLoaded("Home".into(), Some("hunter2".into()));
        assert!(!format!("{m2:?}").contains("hunter2"));
    }

    /// A page with a saved password on show, and a clipboard that is not the session's.
    fn page_with_password(ctx: &Ctx, copy: fn(&str) -> Result<Copied, CopyError>) -> Page {
        // What it would read of this machine's Wi-Fi is not run.
        let (mut page, _reads) = Page::new(ctx);
        page.copy_secret = copy;
        page.details_name = Some("Home".into());
        page.details_password = Secret::new("hunter2".into());
        page.details_has_pw = true;
        page
    }

    fn test_ctx(tag: &str) -> Ctx {
        let dir = std::env::temp_dir().join(format!("lume-wifi-{tag}-{}", std::process::id()));
        let store = lume_settings_core::store::Store::open(dir.join("settings.json"));
        let look = Look::new(true, Color::WHITE);
        Ctx { store, look, goto: None, page_scroll: Default::default() }
    }

    #[test]
    fn each_way_of_not_connecting_is_told_as_it_is() {
        let mut ctx = test_ctx("why");
        let (mut page, _reads) = Page::new(&ctx);
        let mut done = |page: &mut Page, used_password, ended| {
            let generation = page.connect_gen;
            let _ = page.update(Msg::ConnectDone { generation, ssid: "Home".into(), used_password, ended }, &mut ctx);
        };
        let failure = |why| {
            let mut failure = Failure::from("it did not");
            failure.why = why;
            failure
        };
        // Nothing was tried, or the saved password is what fails: it asks for one and blames nobody.
        for why in [None, Some(Why::WrongPassword)] {
            done(&mut page, false, Err(why.map(failure)));
            assert_eq!((page.pending_ssid.as_deref(), page.connect_error), (Some("Home"), None), "{why:?}");
            page.cancel_password();
        }
        done(&mut page, false, Err(Some(failure(Why::Other))));
        assert_eq!((page.pending_ssid.as_deref(), page.connect_error), (Some("Home"), Some(Why::Other)));
        page.cancel_password();
        // Where no password helps, of who may not connect or of an open network, the row says it.
        for why in [Why::NotAllowed, Why::Other] {
            let mut of_no_password = failure(why);
            of_no_password.asks = false;
            done(&mut page, false, Err(Some(of_no_password)));
            assert_eq!((page.pending_ssid.as_deref(), &page.failed), (None, &Some(("Home".to_string(), why))));
        }
        // Of one typed, the sheet says each of the three and keeps what was typed.
        page.pending_ssid = Some("Home".into());
        page.password_input = Secret::new("hunter2".into());
        for why in [Why::WrongPassword, Why::NotAllowed, Why::Other] {
            done(&mut page, true, Err(Some(failure(why))));
            assert_eq!((page.pending_ssid.as_deref(), page.connect_error), (Some("Home"), Some(why)));
            assert_eq!(page.password_input.as_str(), "hunter2");
        }
    }

    fn only_hunter2(secret: &str) -> Result<Copied, CopyError> {
        if secret == "hunter2" { Ok(Copied::ForAMinute) } else { Err(CopyError::Other("not that".into())) }
    }

    /// The first thing `task` gives, which must be a message of the page's: anything else, iced's
    /// write to the clipboard too, is not how a secret is copied.
    fn first_message(task: Task<Msg>) -> Msg {
        use cosmic::iced::futures::StreamExt;
        use cosmic::iced::runtime::{Action, task::into_stream};
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let mut actions = into_stream(task).expect("a task");
        match rt.block_on(actions.next()) {
            Some(Action::Output(msg)) => msg,
            Some(_) => panic!("the password went by a way that cannot mark it"),
            None => panic!("nothing was copied"),
        }
    }

    #[test]
    fn a_saved_password_is_copied_as_a_secret() {
        let mut ctx = test_ctx("copy");
        let mut page = page_with_password(&ctx, only_hunter2);
        let done = first_message(page.update(Msg::CopyPassword, &mut ctx));
        // Not before it is so.
        assert_eq!(page.copy_label(), "Copy Password");
        let _flash = page.update(done, &mut ctx);
        assert_eq!(page.copy_label(), "Copied");
        assert_eq!(page.copy_note(), Some(("The copied password goes away in 1 minute.".into(), false)));
        let generation = page.copy_gen;
        let _over = page.update(Msg::CopyFlashDone(generation), &mut ctx);
        assert_eq!(page.copy_label(), "Copy Password");
        assert!(page.copy_note().is_some());
        let _ = page.update(Msg::CopyOver(generation), &mut ctx);
        assert_eq!(page.copy_note(), None);
    }

    #[test]
    fn a_password_that_was_not_copied_is_said_so() {
        let mut ctx = test_ctx("refused");
        let mut page = page_with_password(&ctx, |_| Err(CopyError::NoWlCopy));
        let done = first_message(page.update(Msg::CopyPassword, &mut ctx));
        let _ = page.update(done, &mut ctx);
        assert!(!page.details_copied);
        assert_eq!(page.copy_note(), Some(("Password not copied: wl-copy is not installed.".into(), true)));
        assert_eq!(page.copy_label(), "Not Copied");
    }

    #[test]
    fn the_end_of_a_copy_says_nothing_in_the_next_dialog() {
        let mut ctx = test_ctx("late");
        let mut page = page_with_password(&ctx, only_hunter2);
        let done = first_message(page.update(Msg::CopyPassword, &mut ctx));
        let _read = page.update(Msg::ShowPassword("Office".into()), &mut ctx);
        let _ = page.update(done, &mut ctx);
        assert_eq!(page.copy_label(), "Copy Password");
    }

    /// What was written on iced's clipboard, where a secret must never be.
    #[derive(Default)]
    struct Board(Vec<String>);

    impl cosmic::iced::core::Clipboard for Board {
        fn read(&self, _: cosmic::iced::core::clipboard::Kind) -> Option<String> {
            None
        }
        fn write(&mut self, _: cosmic::iced::core::clipboard::Kind, text: String) {
            self.0.push(text);
        }
    }

    /// Everything selected in the field, then Ctrl and `key`.
    fn press_in_field(page: &Page, key: char) -> (Vec<Msg>, Vec<String>) {
        use cosmic::iced::core::renderer::Headless;
        use cosmic::iced::core::widget::operation;
        use cosmic::iced::keyboard::{self, Key, Modifiers, key};
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
        use cosmic::iced::{Event, Size, mouse};
        let _letters = crate::harness::letters();
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("a renderer");
        let field = Element::from(page.password_field());
        let mut ui = UserInterface::build(field, Size::new(300.0, 40.0), Cache::default(), &mut renderer);
        ui.operate(&renderer, &mut operation::focusable::focus::<()>(PASSWORD_INPUT_ID.clone()));
        let (mut board, mut messages) = (Board::default(), Vec::new());
        for (letter, code) in [('a', key::Code::KeyA), (key, if key == 'c' { key::Code::KeyC } else { key::Code::KeyX })] {
            let pressed = Event::Keyboard(keyboard::Event::KeyPressed {
                key: Key::Character(letter.to_string().into()),
                modified_key: Key::Character(letter.to_string().into()),
                physical_key: key::Physical::Code(code),
                location: keyboard::Location::Standard,
                modifiers: Modifiers::CTRL,
                text: None,
                repeat: false,
            });
            let _ = ui.update(&[pressed], mouse::Cursor::Unavailable, &mut renderer, &mut board, &mut messages);
        }
        (messages, board.0)
    }

    #[test]
    fn a_typed_password_is_copied_as_a_secret_and_only_when_shown() {
        let mut ctx = test_ctx("typed");
        let (mut page, _reads) = Page::new(&ctx);
        page.copy_secret = only_hunter2;
        page.pending_ssid = Some("Home".into());
        page.secret_allowed = true;
        page.password_input = Secret::new("hunter2".into());

        for key in ['c', 'x'] {
            page.connect_show_pw = false;
            let (messages, written) = press_in_field(&page, key);
            assert!(messages.is_empty() && written.is_empty(), "{key}: {messages:?}");

            page.connect_show_pw = true;
            let (messages, written) = press_in_field(&page, key);
            assert!(written.is_empty(), "{key}: written as plain text");
            assert!(!format!("{messages:?}").contains("hunter2"));
            assert!(matches!(&messages[0], Msg::CopyTyped(s) if s.as_str() == "hunter2"), "{key}: {messages:?}");
            let done = first_message(page.update(messages[0].clone(), &mut ctx));
            let _flash = page.update(done, &mut ctx);
            assert_eq!(page.copy_note(), Some(("The copied password goes away in 1 minute.".into(), false)));
        }
        let _ = page.update(Msg::CopyDone { generation: 0, ended: Err(CopyError::NoWlCopy) }, &mut ctx);
        assert!(page.copy_note().is_some_and(|(_, bad)| !bad), "an old copy says nothing");
    }

    #[test]
    fn a_typed_password_waits_for_the_private_title() {
        let ctx = test_ctx("waits");
        let (mut page, _reads) = Page::new(&ctx);
        page.pending_ssid = Some("Home".into());
        page.password_input = Secret::new("hunter2".into());
        page.connect_show_pw = true;
        // The eye alone does not show it: the field is still a hidden one, with nothing to copy.
        page.secret_allowed = false;
        for key in ['c', 'x'] {
            let (messages, written) = press_in_field(&page, key);
            assert!(messages.is_empty() && written.is_empty(), "{key}: {messages:?}");
        }
    }

    #[test]
    fn the_context_menu_has_no_password_to_write() {
        use cosmic::iced::core::Widget;
        use cosmic::iced::core::widget::{Tree, text::HasSelectableText};
        fn laid(mut field: widget::TextInput<'_, Msg>) -> (widget::TextInput<'_, Msg>, Tree) {
            type W<'a> = dyn Widget<Msg, cosmic::Theme, cosmic::Renderer> + 'a;
            let mut tree = Tree::new(&field as &W<'_>);
            Widget::<Msg, cosmic::Theme, cosmic::Renderer>::diff(&mut field, &mut tree);
            (field, tree)
        }

        let ctx = test_ctx("menu");
        let (mut page, _reads) = Page::new(&ctx);
        page.pending_ssid = Some("Home".into());
        page.secret_allowed = true;
        page.password_input = Secret::new("hunter2".into());
        for shown in [false, true] {
            page.connect_show_pw = shown;
            let (field, mut tree) = laid(page.password_field());
            field.select_all(&mut tree);
            assert!(field.has_text(&tree));
            assert_eq!(field.selected_text(&tree), None);
        }
        // A field that is no secret has its text, and a hidden one of any program has none.
        for (hidden, text) in [(false, Some("hunter2".to_string())), (true, None)] {
            let field = widget::text_input::<Msg>("", "hunter2");
            let (field, mut tree) = laid(if hidden { field.password() } else { field });
            field.select_all(&mut tree);
            assert_eq!(field.selected_text(&tree), text);
        }
    }
}
