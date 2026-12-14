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
use cosmic::iced::{Alignment, Background, Border, Color, Font, Length, Subscription, Task};
use cosmic::widget;

use super::Ctx;
use crate::look::{Look, mix};
use crate::widgets::{RADIUS_CTL, button_class, card_pad, card_raw, group, label, line_px, list_row, page, sized_button, small_button, switch, text, value_row};
use lume_settings_core::wifi::{self, ActiveConnection, SavedNetwork, WifiNetwork, WifiSnapshot};

const NM_BUS: &str = "org.freedesktop.NetworkManager";
const AUTO_SCAN_COOLDOWN: Duration = Duration::from_secs(20);
const RESCAN_WATCHDOG: Duration = Duration::from_secs(20);
const SCAN_WAIT_TIMEOUT: Duration = Duration::from_secs(12);
const SCAN_WAIT_RETRY: Duration = Duration::from_secs(2);
const POST_ACTION_REFRESH: Duration = Duration::from_millis(1500);
const COPY_FLASH: Duration = Duration::from_millis(1200);
const COLLAPSED_NETS: usize = 5;

static PASSWORD_INPUT_ID: LazyLock<widget::Id> = LazyLock::new(|| widget::Id::new("wifi-password-input"));

/// Wrapper around a sensitive string whose `Debug` impl never leaks its content.
#[derive(Clone, Default)]
struct Secret(String);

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
    connecting_ssid: Option<String>,
    connect_error: bool,
    busy: bool,
    connect_gen: u64,

    /// Saved-network password dialog state.
    details_name: Option<String>,
    details_password: Secret,
    details_loading: bool,
    details_has_pw: bool,
    details_show_pw: bool,
    details_copied: bool,
    copy_gen: u64,
}

#[derive(Clone)]
pub enum Msg {
    Snapshot(Box<WifiSnapshot>),
    NmChanged,
    Refresh,
    Rescan,
    RescanDone(Option<Vec<WifiNetwork>>),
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
        ok: bool,
    },
    Disconnect,
    Forget(String),
    ActionDone,
    ShowPassword(String),
    PasswordLoaded(String, Option<String>),
    ToggleRevealPassword,
    CopyPassword,
    CopyFlashDone(u64),
    CloseDetails,
}

impl fmt::Debug for Msg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Msg::Snapshot(_) => f.write_str("Snapshot(..)"),
            Msg::NmChanged => f.write_str("NmChanged"),
            Msg::Refresh => f.write_str("Refresh"),
            Msg::Rescan => f.write_str("Rescan"),
            Msg::RescanDone(v) => f.debug_tuple("RescanDone").field(&v.as_ref().map(Vec::len)).finish(),
            Msg::ToggleWifi(on) => f.debug_tuple("ToggleWifi").field(on).finish(),
            Msg::RadioToggled => f.write_str("RadioToggled"),
            Msg::ScanWaitRetry(g) => f.debug_tuple("ScanWaitRetry").field(g).finish(),
            Msg::ScanWaitTimeout(g) => f.debug_tuple("ScanWaitTimeout").field(g).finish(),
            Msg::ToggleShowAll => f.write_str("ToggleShowAll"),
            Msg::Connect(s) => f.debug_tuple("Connect").field(s).finish(),
            Msg::PasswordInput(_) => f.write_str("PasswordInput(<redacted>)"),
            Msg::SubmitPassword => f.write_str("SubmitPassword"),
            Msg::CancelPassword => f.write_str("CancelPassword"),
            Msg::ConnectDone { generation, ssid, used_password, ok } => f
                .debug_struct("ConnectDone")
                .field("generation", generation)
                .field("ssid", ssid)
                .field("used_password", used_password)
                .field("ok", ok)
                .finish(),
            Msg::Disconnect => f.write_str("Disconnect"),
            Msg::Forget(n) => f.debug_tuple("Forget").field(n).finish(),
            Msg::ActionDone => f.write_str("ActionDone"),
            Msg::ShowPassword(n) => f.debug_tuple("ShowPassword").field(n).finish(),
            Msg::PasswordLoaded(n, r) => f.debug_tuple("PasswordLoaded").field(n).field(&r.as_ref().map(|_| "<redacted>")).finish(),
            Msg::ToggleRevealPassword => f.write_str("ToggleRevealPassword"),
            Msg::CopyPassword => f.write_str("CopyPassword"),
            Msg::CopyFlashDone(g) => f.debug_tuple("CopyFlashDone").field(g).finish(),
            Msg::CloseDetails => f.write_str("CloseDetails"),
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
            last_scan: None,
            scan_wait: false,
            scan_wait_gen: 0,
            refresh_in_flight: false,
            refresh_queued: false,
            pending_ssid: None,
            password_input: Secret::default(),
            connecting_ssid: None,
            connect_error: false,
            busy: false,
            connect_gen: 0,
            details_name: None,
            details_password: Secret::default(),
            details_loading: false,
            details_has_pw: false,
            details_show_pw: false,
            details_copied: false,
            copy_gen: 0,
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
                self.connect_error = false;
                self.connect_gen = self.connect_gen.wrapping_add(1);
                let generation = self.connect_gen;
                return Task::future(async move {
                    let ssid_run = ssid.clone();
                    let ok = tokio::task::spawn_blocking(move || wifi::connect(&ssid_run)).await.unwrap_or(false);
                    Msg::ConnectDone { generation, ssid, used_password: false, ok }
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
                self.connect_error = false;
                self.connect_gen = self.connect_gen.wrapping_add(1);
                let generation = self.connect_gen;
                return Task::future(async move {
                    let ssid_run = ssid.clone();
                    let ok = tokio::task::spawn_blocking(move || wifi::connect_with_password(&ssid_run, pw.as_str()))
                        .await
                        .unwrap_or(false);
                    Msg::ConnectDone { generation, ssid, used_password: true, ok }
                });
            }
            Msg::CancelPassword => self.cancel_password(),
            Msg::ConnectDone { generation, ssid, used_password, ok } => {
                if generation != self.connect_gen {
                    if ok {
                        return self.trigger_refresh();
                    }
                    return Task::none();
                }
                self.busy = false;
                self.connecting_ssid = None;
                if ok {
                    self.pending_ssid = None;
                    self.connect_error = false;
                    self.password_input.clear();
                    return Task::batch([self.trigger_refresh(), refresh_after(POST_ACTION_REFRESH)]);
                } else {
                    let opening_fresh = self.pending_ssid.as_deref() != Some(ssid.as_str());
                    if opening_fresh {
                        self.password_input.clear();
                        self.pending_ssid = Some(ssid);
                        self.connect_error = used_password;
                        return widget::text_input::focus(PASSWORD_INPUT_ID.clone());
                    }
                    self.connect_error = used_password || !self.password_input.is_empty();
                }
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
                self.details_copied = false;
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
                self.details_copied = true;
                self.copy_gen = self.copy_gen.wrapping_add(1);
                let generation = self.copy_gen;
                // Write directly to the Wayland clipboard instead of spawning
                // `wl-copy <password>`, keeping the PSK out of process argv.
                let copy = cosmic::iced::clipboard::write(self.details_password.as_str().to_string());
                let clear = Task::future(async move {
                    tokio::time::sleep(COPY_FLASH).await;
                    Msg::CopyFlashDone(generation)
                });
                return Task::batch([copy, clear]);
            }
            Msg::CopyFlashDone(generation) => {
                if generation == self.copy_gen {
                    self.details_copied = false;
                }
            }
            Msg::CloseDetails => self.close_details(),
        }
        Task::none()
    }

    fn cancel_password(&mut self) {
        self.connect_gen = self.connect_gen.wrapping_add(1);
        self.pending_ssid = None;
        self.connecting_ssid = None;
        self.connect_error = false;
        self.busy = false;
        self.password_input.clear();
    }

    fn close_details(&mut self) {
        self.details_name = None;
        self.details_password.clear();
        self.details_has_pw = false;
        self.details_loading = false;
        self.details_show_pw = false;
        self.details_copied = false;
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

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        if let Some(ssid) = self.pending_ssid.as_deref() {
            return self.password_dialog(ssid, &ctx.look);
        }
        if let Some(name) = self.details_name.as_deref() {
            return self.details_dialog(name, &ctx.look);
        }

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
        let can_scan = self.wifi_enabled && !self.rescanning;
        let icon_path = if self.rescanning {
            "status/symbolic/content-loading-symbolic.svg"
        } else {
            "actions/symbolic/edit-find-symbolic.svg"
        };
        let icon_color = if self.wifi_enabled { look.fg } else { Color { a: 0.5, ..look.fg } };
        // Compact crisp LumeOS square-rounded icon button (no Tahoe circle shadow).
        let scan_btn = widget::button::custom(widget::container(symbolic_icon(icon_path, 15, icon_color)).center(28))
            .width(28)
            .height(28)
            .padding(0)
            .class(button_class(look, RADIUS_CTL))
            .on_press_maybe(can_scan.then_some(Msg::Rescan));

        // An Item 38 px tall, 2 px under the page top, the controls
        // centred on its right.
        widget::container(
            widget::row::with_children(vec![
                widget::Space::new().width(Length::Fill).into(),
                scan_btn.into(),
                switch(self.wifi_enabled, Msg::ToggleWifi, look),
            ])
            .spacing(8)
            .align_y(Alignment::Center)
            .width(Length::Fill),
        )
        .padding(cosmic::iced::Padding { top: 2.0, ..cosmic::iced::Padding::ZERO })
        .height(40)
        .center_y(40)
        .into()
    }

    fn active_card<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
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

    fn available_card<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let avail: Vec<&WifiNetwork> = self.available.iter().filter(|n| !n.in_use).collect();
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
                .padding([14, 0])
                .into()
            } else {
                widget::container(label("No networks available", 12.0, look.fg_subtle))
                    .center_x(Length::Fill)
                    .padding([8, 0])
                    .into()
            };
            return card_pad(empty, 2.0, look);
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

        let row = widget::row::with_children(vec![
            symbolic_icon(signal_icon_path(net.signal), 18, look.fg),
            widget::container(text::<Msg>(net.ssid.as_str(), 13.0, look.fg, Weight::Normal).wrapping(Wrapping::None))
                .width(Length::Fill)
                .clip(true)
                .into(),
            right.into(),
        ])
        .spacing(10)
        .align_y(Alignment::Center);

        let content = widget::container(row).height(48).center_y(48).padding([0, 10]).width(Length::Fill).into();
        list_row(row_button(content, (!self.busy).then(|| Msg::Connect(net.ssid.clone())), look), 48.0, first, look)
    }

    fn saved_card<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let mut col = widget::column::with_capacity(self.saved.len());
        for (i, net) in self.saved.iter().enumerate() {
            col = col.push(list_row(saved_row(net, look), 46.0, i == 0, look));
        }
        card_pad(col, 2.0, look)
    }

    fn password_dialog<'a>(&'a self, ssid: &'a str, look: &Look) -> Element<'a, Msg> {
        let can_connect = !self.password_input.is_empty() && !self.busy;
        let input = widget::text_input("Password", self.password_input.as_str())
            .id(PASSWORD_INPUT_ID.clone())
            .password()
            .on_input(Msg::PasswordInput)
            .on_submit(|_| Msg::SubmitPassword)
            .width(Length::Fill);

        let mut col = widget::column::with_capacity(5)
            .spacing(8)
            .push(label("Connect to", 11.0, look.fg_subtle))
            .push(text::<Msg>(ssid, 14.0, look.fg, Weight::Semibold))
            .push(crate::widgets::text_field(input, 12.0, crate::widgets::FieldEdge::Filled, look));

        if self.connect_error {
            col = col.push(text::<Msg>(
                "Wrong password or connection failed.",
                11.0,
                look.palette.danger,
                Weight::Normal,
            ));
        }

        let connect_label = if self.busy { "…" } else { "Connect" };
        let buttons = widget::row::with_children(vec![
            widget::Space::new().width(Length::Fill).into(),
            small_button("Cancel", Some(Msg::CancelPassword), look),
            accent_button(connect_label, can_connect.then_some(Msg::SubmitPassword), look),
        ])
        .spacing(8)
        .align_y(Alignment::Center);

        col = col.push(widget::container(buttons).padding([4, 0, 0, 0]));
        dialog_frame(col.into(), look)
    }

    fn details_dialog<'a>(&'a self, name: &'a str, look: &Look) -> Element<'a, Msg> {
        let mut col = widget::column::with_capacity(5)
            .spacing(8)
            .push(label("Saved password", 11.0, look.fg_subtle))
            .push(text::<Msg>(name, 13.0, look.fg, Weight::Semibold));

        if self.details_loading {
            col = col.push(label("Loading…", 12.0, look.fg_subtle));
        } else if !self.details_has_pw {
            col = col.push(text::<Msg>(
                "This network has no saved password (open network).",
                12.0,
                look.fg_subtle,
                Weight::Normal,
            ));
        } else {
            let shown_pw = if self.details_show_pw {
                self.details_password.as_str().to_string()
            } else {
                self.details_password.masked_bullets()
            };
            let reveal_icon = if self.details_show_pw {
                "actions/symbolic/view-conceal-symbolic.svg"
            } else {
                "actions/symbolic/view-reveal-symbolic.svg"
            };
            let (copy_icon, copy_color) = if self.details_copied {
                ("actions/symbolic/object-select-symbolic.svg", look.accent)
            } else {
                ("actions/symbolic/edit-copy-symbolic.svg", look.fg_subtle)
            };

            let pw_text = widget::container(
                widget::text(shown_pw)
                    .size(13.0)
                    .font(Font::MONOSPACE)
                    .class(cosmic::style::Text::Color(look.fg))
                    .wrapping(Wrapping::None),
            )
            .width(Length::Fill)
            .clip(true);

            let reveal_btn = icon_button(reveal_icon, 14, look.fg_subtle, 28, Some(Msg::ToggleRevealPassword), look);
            let copy_btn = icon_button(copy_icon, 14, copy_color, 28, Some(Msg::CopyPassword), look);

            let pw_row = widget::row::with_children(vec![pw_text.into(), reveal_btn, copy_btn])
                .spacing(6)
                .align_y(Alignment::Center);

            let (bg, edge) = (look.control_bg, look.card_edge);
            let pw_box = widget::container(pw_row)
                .padding([4, 6, 4, 10])
                .width(Length::Fill)
                .class(cosmic::style::Container::Custom(Box::new(move |_| {
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(bg)),
                        border: Border { radius: RADIUS_CTL.into(), width: 1.0, color: edge },
                        ..Default::default()
                    }
                })));
            col = col.push(pw_box);
        }

        let buttons = widget::row::with_children(vec![
            widget::Space::new().width(Length::Fill).into(),
            small_button("Close", Some(Msg::CloseDetails), look),
        ])
        .align_y(Alignment::Center);

        col = col.push(widget::container(buttons).padding([4, 0, 0, 0]));
        dialog_frame(col.into(), look)
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::run(nm_changes)
    }
}

fn dialog_frame<'a>(inner: Element<'a, Msg>, look: &Look) -> Element<'a, Msg> {
    let dialog = widget::container(card_raw(widget::container(inner).padding([13, 0]), look)).max_width(360.0).width(Length::Fill);
    page(vec![widget::container(dialog).center_x(Length::Fill).padding([24, 0]).into()])
}

fn symbolic_icon<'a>(path: &'static str, size: u16, color: Color) -> Element<'a, Msg> {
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
    widget::row::with_children(vec![
        text::<Msg>(title, 12.0, look.fg_subtle, Weight::Normal).wrapping(Wrapping::None).into(),
        widget::container(
            widget::text(value)
                .size(12.0)
                .line_height(cosmic::iced::widget::text::LineHeight::Absolute(line_px(12.0).into()))
                .font(Font::MONOSPACE)
                .class(cosmic::style::Text::Color(look.fg))
                .align_x(cosmic::iced::alignment::Horizontal::Right),
        )
        .align_right(Length::Fill)
        .into(),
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
        .push(text::<Msg>(net.name.as_str(), 13.0, look.fg, Weight::Normal).wrapping(Wrapping::None));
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
}
