//! The Devices island (`DevicesIsland.qml`): a macOS Batteries ring strip across
//! phone, tablet, Galaxy Buds 3 Pro, and any other connected Bluetooth device
//! reporting a battery, above the selected device's view (`PhoneView`, `BudsView`,
//! or a compact generic Bluetooth card).

pub(super) mod buds;
mod look;
mod phone;
mod rings;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Length, Padding, Subscription};
use cosmic::widget::{self, container, text};
use lume_shell_core::phones::{Switch, Which};
use lume_shell_core::{audio, bluetooth, buds as buds_svc, phones, shell};
use lume_ui::shell::row;

use crate::Look;
use crate::surfaces::kit::{self, PAD};
use crate::surfaces::{Cx, Shared, Surface, run};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabId {
    Phone,
    Tablet,
    Buds,
    Bt(String),
}

#[derive(Debug, Clone)]
pub struct TabInfo {
    pub id: TabId,
    pub icon: &'static str,
    pub live: bool,
    /// 0..=100, -1 when unknown.
    pub level: i32,
    pub charging: bool,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Select(TabId),
    ServiceChanged,
    AgeTick,
    SpinnerTick,
    FlipSwitch(Which, Switch, bool),
    ConfirmAccept,
    ConfirmReject,
    AirplaneHover(bool),
    AirplaneTipReady(u64),
    MoveBt(Which, String, bool),
    Mirror(Which),
    PickSend(Which),
    /// `lume-bar msg phone|tablet send <path>…`: files to the device (the
    /// Nautilus script, shell.qml's `phone send`).
    SendFiles(Which, Vec<String>),
    /// `lume-bar msg phone|tablet status`: logs ready, sending, unreachable
    /// or disabled.
    SendStatus(Which),
    RefreshPhone(Which),
    SetBudsNoise(i32),
    BudsSinkVolume(Option<(f32, bool)>),
    BudsMute(String),
    BudsVolumeDrag(String, f32),
    BudsVolumeRelease,
    SetDefaultSink(String),
    ToggleBudsOthers,
    BringBudsHere,
    DisconnectBt(String),
    OpenBluetoothSettings,
    Noop,
}

/// Snapshot of layout-affecting counts so we only remeasure the layer input zone
/// when the card's height can actually change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct LayoutSig {
    tab_count: usize,
    current: Option<TabId>,
    /// "Checking…" is one line, and why it is not reached takes another.
    phone_known: bool,
    phone_live: bool,
    phone_bt_shown: bool,
    phone_bt_len: usize,
    phone_bt_tall: usize,
    phone_bt_err: bool,
    phone_can_send: bool,
    tablet_known: bool,
    tablet_live: bool,
    tablet_bt_shown: bool,
    tablet_bt_len: usize,
    tablet_bt_tall: usize,
    tablet_bt_err: bool,
    tablet_can_send: bool,
    buds_connected: bool,
    /// Without a reading of the case its caption takes two lines, and an error as many as it needs.
    /// It takes another line when the letters are large.
    buds_case: String,
    buds_error: String,
    buds_has_sink: bool,
    buds_expanded: bool,
    buds_others: usize,
}

#[derive(Default)]
pub struct Devices {
    selected: Option<TabId>,
    open: bool,
    now_ms: i64,
    spinner_phase: u8,
    spinner_active: bool,
    confirm_pending: Option<(Which, Switch)>,
    airplane_tip: bool,
    airplane_hover_seq: u64,
    buds_expanded: bool,
    buds_volume_drag: Option<f32>,
    buds_sink_vol: Option<(f32, bool)>,
    last_sig: LayoutSig,
}

impl Surface for Devices {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_devices_island";
    const WIDTH: f32 = 300.0;
    const PLACEMENT: super::Placement = super::Placement::UnderPill;
    const SERVICES: &'static [&'static str] = &["audio", "bt", "buds", "phones"];

    fn on_open(&mut self, shared: &Shared, _: &super::Screen) -> Task<Msg> {
        self.open = true;
        self.now_ms = now_ms();
        self.confirm_pending = None;
        self.airplane_tip = false;
        self.airplane_hover_seq = self.airplane_hover_seq.wrapping_add(1);
        self.buds_volume_drag = None;
        self.buds_sink_vol = None;
        self.buds_expanded = false;

        let tabs = build_tabs(shared);
        let cur = current_tab(self.selected.as_ref(), &tabs);
        self.sync_watching(shared, cur.as_ref());
        self.spinner_active = spinner_visible(shared, cur.as_ref());
        self.last_sig = self.layout_sig(shared, &tabs, cur.as_ref());

        if cur == Some(TabId::Buds) {
            if !shared.sv.buds.connected && !shared.sv.buds.mac.is_empty() {
                buds_svc::locate();
            }
            return self.fetch_buds_sink_vol(shared);
        }
        Task::none()
    }

    fn on_close(&mut self) {
        self.open = false;
        self.spinner_active = false;
        self.confirm_pending = None;
        self.airplane_tip = false;
        self.airplane_hover_seq = self.airplane_hover_seq.wrapping_add(1);
        self.buds_volume_drag = None;
        phones::set_watching(Which::Phone, false);
        phones::set_watching(Which::Tablet, false);
        buds_svc::set_watching(false);
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        match msg {
            Msg::Select(id) => {
                self.selected = Some(id);
                self.confirm_pending = None;
                self.airplane_tip = false;
                self.airplane_hover_seq = self.airplane_hover_seq.wrapping_add(1);
                self.buds_volume_drag = None;
                let tabs = build_tabs(cx.shared);
                let cur = current_tab(self.selected.as_ref(), &tabs);
                self.sync_watching(cx.shared, cur.as_ref());
                self.spinner_active = spinner_visible(cx.shared, cur.as_ref());
                self.last_sig = self.layout_sig(cx.shared, &tabs, cur.as_ref());
                cx.remeasure();
                if cur == Some(TabId::Buds) {
                    if !cx.shared.sv.buds.connected && !cx.shared.sv.buds.mac.is_empty() {
                        buds_svc::locate();
                    }
                    return self.fetch_buds_sink_vol(cx.shared);
                }
            }
            Msg::ServiceChanged => {
                if !self.open {
                    return Task::none();
                }
                self.now_ms = now_ms();
                let tabs = build_tabs(cx.shared);
                let cur = current_tab(self.selected.as_ref(), &tabs);
                self.sync_watching(cx.shared, cur.as_ref());
                self.spinner_active = spinner_visible(cx.shared, cur.as_ref());

                // Dismiss link-drop dialog if the device disconnected while open.
                if let Some((w, _)) = self.confirm_pending
                    && !cx.shared.sv.phones.get(w).reachable
                {
                    self.confirm_pending = None;
                }

                let sig = self.layout_sig(cx.shared, &tabs, cur.as_ref());
                if sig != self.last_sig {
                    self.last_sig = sig;
                    cx.remeasure();
                }
            }
            Msg::AgeTick => {
                self.now_ms = now_ms();
                if self.open {
                    let tabs = build_tabs(cx.shared);
                    let cur = current_tab(self.selected.as_ref(), &tabs);
                    self.sync_watching(cx.shared, cur.as_ref());
                    let sig = self.layout_sig(cx.shared, &tabs, cur.as_ref());
                    if sig != self.last_sig {
                        self.last_sig = sig;
                        cx.remeasure();
                    }
                }
            }
            Msg::SpinnerTick => {
                self.spinner_phase = self.spinner_phase.wrapping_add(1) % 8;
            }
            Msg::FlipSwitch(which, sw, on) => {
                let dev = cx.shared.sv.phones.get(which);
                if phone::switch_cuts_link(dev, sw, on) {
                    self.confirm_pending = Some((which, sw));
                } else {
                    phones::set(which, sw, on);
                }
            }
            Msg::ConfirmAccept => {
                if let Some((which, sw)) = self.confirm_pending.take() {
                    phones::set(which, sw, sw == Switch::Airplane);
                }
            }
            Msg::ConfirmReject => {
                self.confirm_pending = None;
            }
            Msg::AirplaneHover(entered) => {
                self.airplane_hover_seq = self.airplane_hover_seq.wrapping_add(1);
                if entered {
                    let seq = self.airplane_hover_seq;
                    return cosmic::task::future(async move {
                        tokio::time::sleep(Duration::from_millis(450)).await;
                        Msg::AirplaneTipReady(seq)
                    });
                } else {
                    self.airplane_tip = false;
                }
            }
            Msg::AirplaneTipReady(seq) => {
                if self.open && seq == self.airplane_hover_seq {
                    self.airplane_tip = true;
                }
            }
            Msg::MoveBt(which, mac, to_pc) => {
                phones::move_bt(which, mac, to_pc);
            }
            Msg::Mirror(which) => {
                phones::mirror(which);
            }
            Msg::PickSend(which) => {
                cx.close();
                phones::request_pick(which);
            }
            Msg::SendFiles(which, paths) => {
                phones::send(which, paths);
            }
            Msg::SendStatus(which) => {
                let d = cx.shared.sv.phones.get(which);
                let status = if !d.enabled {
                    "disabled".to_string()
                } else if d.sending {
                    if d.send_queued > 0 { format!("sending +{}", d.send_queued) } else { "sending".to_string() }
                } else if d.can_send() {
                    "ready".to_string()
                } else {
                    "unreachable".to_string()
                };
                log::info!("{}: status {status}", d.noun_title().to_lowercase());
            }
            Msg::RefreshPhone(which) => {
                phones::refresh(which);
                phones::refresh_bt(which);
            }
            Msg::SetBudsNoise(mode) => {
                buds_svc::set_noise(mode);
            }
            Msg::BudsSinkVolume(vol) => {
                self.buds_sink_vol = vol;
            }
            Msg::BudsMute(sink) => {
                if let Some((v, muted)) = self.buds_sink_vol {
                    self.buds_sink_vol = Some((v, !muted));
                }
                return run(buds_svc::toggle_sink_mute(sink));
            }
            Msg::BudsVolumeDrag(sink, v) => {
                self.buds_volume_drag = Some(v);
                self.buds_sink_vol = Some((v, false));
                return run(buds_svc::set_sink_volume(sink, v));
            }
            Msg::BudsVolumeRelease => {
                self.buds_volume_drag = None;
            }
            Msg::SetDefaultSink(sink) => {
                return run(async move { audio::set_default(&sink).await });
            }
            Msg::ToggleBudsOthers => {
                self.buds_expanded = !self.buds_expanded;
                cx.remeasure();
            }
            Msg::BringBudsHere => {
                buds_svc::bring_here();
            }
            Msg::DisconnectBt(mac) => {
                return run(async move {
                    if let Err(e) = lume_shell_core::bluetooth::disconnect(&mac).await {
                        log::warn!("lume-bar: disconnect {mac}: {e}");
                    }
                });
            }
            Msg::OpenBluetoothSettings => {
                cx.close();
                shell::open_settings("bluetooth");
            }
            Msg::Noop => {}
        }
        Task::none()
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let tabs = build_tabs(shared);
        if tabs.is_empty() {
            return container(
                text("No devices connected")
                    .size(lume_ui::text::px(12.0))
                    .class(cosmic::style::Text::Color(look.fg_subtle)),
            )
            .width(Length::Fill)
            .height(64)
            .center_x(Length::Fill)
            .center_y(64)
            .into();
        }

        let current = current_tab(self.selected.as_ref(), &tabs);
        let mut col: Vec<Element<'a, Msg>> = Vec::with_capacity(2);
        if tabs.len() > 1 {
            col.push(if kit::nevoa() {
                rings::level_strip(look, &tabs, current.as_ref(), Self::WIDTH)
            } else {
                rings::ring_strip(look, &tabs, current.as_ref(), Self::WIDTH)
            });
        }

        let now = if self.now_ms > 0 { self.now_ms } else { now_ms() };
        match current {
            Some(TabId::Phone) => col.push(phone::phone_view(
                shared,
                Which::Phone,
                &shared.sv.phones.phone,
                now,
                self.spinner_phase,
                self.confirm_pending,
                self.airplane_tip,
            )),
            Some(TabId::Tablet) => col.push(phone::phone_view(
                shared,
                Which::Tablet,
                &shared.sv.phones.tablet,
                now,
                self.spinner_phase,
                self.confirm_pending,
                self.airplane_tip,
            )),
            Some(TabId::Buds) => col.push(buds::buds_view(
                shared,
                now,
                self.buds_expanded,
                self.buds_volume_drag,
                self.buds_sink_vol,
                false,
            )),
            Some(TabId::Bt(mac)) => {
                if let Some(dev) = shared
                    .sv
                    .bt
                    .connected
                    .iter()
                    .find(|d| d.mac.eq_ignore_ascii_case(&mac))
                {
                    col.push(generic_bt_view(look, dev));
                }
            }
            None => {}
        }

        widget::column::with_children(col).width(Length::Fill).into()
    }

    /// shell.qml's `phone` and `tablet` IPC: `lume-bar msg phone send <path>…`
    /// (absolute paths, tab-separated on the line), `pick` (the file portal),
    /// `status`.
    fn ipc(&self, verb: &str, arg: &str) -> Option<Msg> {
        let which = match verb {
            "phone" => Which::Phone,
            "tablet" => Which::Tablet,
            _ => return None,
        };
        let mut parts = arg.split('\t');
        match parts.next().map(str::trim)? {
            "pick" => Some(Msg::PickSend(which)),
            "status" => Some(Msg::SendStatus(which)),
            "send" => {
                let paths: Vec<String> =
                    parts.filter(|p| p.starts_with('/')).map(str::to_string).collect();
                (!paths.is_empty()).then_some(Msg::SendFiles(which, paths))
            }
            _ => None,
        }
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if !open {
            return Subscription::none();
        }
        let mut subs = vec![
            Subscription::run(service_change_stream),
            Subscription::run(age_tick_stream),
        ];
        if self.spinner_active {
            subs.push(Subscription::run(spinner_tick_stream));
        }
        Subscription::batch(subs)
    }
}

impl Devices {
    fn sync_watching(&self, shared: &Shared, current: Option<&TabId>) {
        phones::set_watching(Which::Phone, self.open && current == Some(&TabId::Phone));
        phones::set_watching(Which::Tablet, self.open && current == Some(&TabId::Tablet));
        // Keep Buds watched while the island is open and connected so their ring stays fresh.
        buds_svc::set_watching(self.open && shared.sv.buds.connected);
    }

    fn fetch_buds_sink_vol(&self, shared: &Shared) -> Task<Msg> {
        let Some(sink_name) = buds_sink_name(shared) else {
            return Task::none();
        };
        if sink_name == shared.sv.audio.default {
            return Task::none();
        }
        let name = sink_name.to_string();
        cosmic::task::future(async move { Msg::BudsSinkVolume(buds_svc::read_sink_volume(name).await) })
    }

    fn layout_sig(&self, shared: &Shared, tabs: &[TabInfo], current: Option<&TabId>) -> LayoutSig {
        let p = &shared.sv.phones.phone;
        let t = &shared.sv.phones.tablet;
        let b = &shared.sv.buds;
        let buds_others = shared
            .sv
            .bt
            .connected
            .iter()
            .filter(|d| !d.mac.eq_ignore_ascii_case(&b.mac))
            .count();
        LayoutSig {
            tab_count: tabs.len(),
            current: current.cloned(),
            phone_known: p.known,
            phone_live: p.reachable,
            phone_bt_shown: p.bt_known || p.bt_loading || !p.bt_error.is_empty(),
            phone_bt_len: p.bt.iter().filter(|d| d.kind == "audio" || d.kind == "watch").count(),
            phone_bt_tall: phone::tall_rows(p),
            phone_bt_err: !p.bt_error.is_empty(),
            phone_can_send: p.can_send(),
            tablet_known: t.known,
            tablet_live: t.reachable,
            tablet_bt_shown: t.bt_known || t.bt_loading || !t.bt_error.is_empty(),
            tablet_bt_len: t.bt.iter().filter(|d| d.kind == "audio" || d.kind == "watch").count(),
            tablet_bt_tall: phone::tall_rows(t),
            tablet_bt_err: !t.bt_error.is_empty(),
            tablet_can_send: t.can_send(),
            buds_connected: b.connected,
            buds_case: buds::case_says(b.case_level, b.case_at, self.now_ms),
            buds_error: b.bring_error.clone(),
            buds_has_sink: buds_sink_name(shared).is_some(),
            buds_expanded: self.buds_expanded,
            buds_others,
        }
    }
}

/// Number of currently connected devices shown in the island (`DevicesIsland.liveCount`).
#[allow(dead_code)]
pub fn live_count(shared: &Shared) -> usize {
    build_tabs(shared).iter().filter(|t| t.live).count()
}

/// Icon name for a BlueZ device (`Bluetooth.qml` `iconFor`).
pub fn bt_icon(icon: &str) -> &'static str {
    if icon.contains("keyboard") {
        "keyboard"
    } else if icon.contains("mouse") {
        "mouse"
    } else if icon.contains("headset") || icon.contains("headphone") {
        "airpods"
    } else if icon.contains("audio") {
        "speaker"
    } else if icon.contains("phone") {
        "device_phone_portrait"
    } else if icon.contains("computer") || icon.contains("laptop") {
        "device_laptop"
    } else {
        "bluetooth"
    }
}

/// PipeWire sink name for the connected Buds (`bluez_output.AA_BB_CC_DD_EE_FF.1`).
pub fn buds_sink_name<'a>(shared: &'a Shared<'a>) -> Option<&'a str> {
    if !shared.sv.buds.connected || shared.sv.buds.mac.is_empty() {
        return None;
    }
    let id = shared.sv.buds.mac.replace(':', "_");
    shared
        .sv
        .audio
        .sinks
        .iter()
        .find(|s| s.name.contains(&id))
        .map(|s| s.name.as_str())
}

pub fn ago(from_ms: i64, now: i64) -> String {
    if from_ms <= 0 {
        return String::new();
    }
    let s = ((now - from_ms) as f64 / 1000.0).round().max(0.0) as i64;
    if s < 60 {
        return format!("{s} s ago");
    }
    let m = s / 60;
    if m < 60 {
        return format!("{m} min ago");
    }
    let h = m / 60;
    if h < 48 {
        return format!("{h} h ago");
    }
    format!("{} d ago", h / 24)
}

fn build_tabs(shared: &Shared) -> Vec<TabInfo> {
    let mut tabs = Vec::new();
    let p = &shared.sv.phones.phone;
    if p.enabled {
        tabs.push(TabInfo {
            id: TabId::Phone,
            icon: "device_phone_portrait",
            live: p.reachable,
            level: if p.reachable { p.battery } else { -1 },
            charging: p.reachable && p.charging,
        });
    }
    let t = &shared.sv.phones.tablet;
    if t.enabled {
        tabs.push(TabInfo {
            id: TabId::Tablet,
            icon: "device_tablet_portrait",
            live: t.reachable,
            level: if t.reachable { t.battery } else { -1 },
            charging: t.reachable && t.charging,
        });
    }
    let b = &shared.sv.buds;
    if !b.mac.is_empty() {
        let level = if !b.connected {
            -1
        } else {
            [b.left, b.right]
                .into_iter()
                .filter(|&v| v >= 0)
                .min()
                .unwrap_or(-1)
        };
        tabs.push(TabInfo {
            id: TabId::Buds,
            icon: "airpods",
            live: b.connected,
            level,
            charging: b.connected && (b.charging_left || b.charging_right),
        });
    }
    for d in &shared.sv.bt.connected {
        let Some(bat) = d.battery else { continue };
        if !b.mac.is_empty() && d.mac.eq_ignore_ascii_case(&b.mac) {
            continue;
        }
        tabs.push(TabInfo {
            id: TabId::Bt(d.mac.clone()),
            icon: bt_icon(&d.icon),
            live: true,
            level: bat as i32,
            charging: false,
        });
    }
    tabs
}

fn current_tab(selected: Option<&TabId>, tabs: &[TabInfo]) -> Option<TabId> {
    if let Some(sel) = selected
        && tabs.iter().any(|t| &t.id == sel)
    {
        return Some(sel.clone());
    }
    tabs.iter()
        .find(|t| t.live)
        .or_else(|| tabs.first())
        .map(|t| t.id.clone())
}

fn spinner_visible(shared: &Shared, current: Option<&TabId>) -> bool {
    match current {
        Some(TabId::Phone) => phone::has_visible_spinner(&shared.sv.phones.phone),
        Some(TabId::Tablet) => phone::has_visible_spinner(&shared.sv.phones.tablet),
        _ => false,
    }
}

/// Generic view for other connected Bluetooth devices with a battery (`DevicesIsland.qml` `btComp`).
fn generic_bt_view<'a>(look: &Look, d: &bluetooth::Device) -> Element<'a, Msg> {
    let pct = d.battery.map(|b| format!("{b}%")).unwrap_or_default();
    if kit::nevoa() {
        return look::view(vec![
            look::head(look, &d.name, &pct),
            look::state("Connected · Bluetooth".into(), look.fg_subtle),
            kit::rule(look),
            kit::line_row(look, "Disconnect".into()).on_press_maybe(Some(Msg::DisconnectBt(d.mac.clone()))).view(),
            kit::line_row(look, "Bluetooth Settings…".into()).on_press_maybe(Some(Msg::OpenBluetoothSettings)).view(),
        ]);
    }
    let col: Vec<Element<'a, Msg>> = vec![
        container(
            widget::row::with_children(vec![
                text(d.name.clone())
                    .size(lume_ui::text::px(13.0))
                    .font(cosmic::font::bold())
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(look.fg))
                    .width(Length::Fill)
                    .into(),
                text(pct)
                    .size(lume_ui::text::px(12.0))
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(look.fg_subtle))
                    .into(),
            ])
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([0, PAD as u16])
        .height(20)
        .into(),
        container(
            text("Connected · Bluetooth")
                .size(lume_ui::text::px(12.0))
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg_subtle)),
        )
        .padding(Padding { top: 4.0, right: PAD, bottom: 0.0, left: PAD })
        .height(22)
        .into(),
        kit::gap(8.0),
        kit::divider(look),
        kit::gap(2.0),
        row::row("Disconnect", *look)
            .footer(true)
            .on_press(Msg::DisconnectBt(d.mac.clone()))
            .view(),
        row::row("Bluetooth Settings…", *look)
            .footer(true)
            .on_press(Msg::OpenBluetoothSettings)
            .view(),
        kit::gap(6.0),
    ];

    container(widget::column::with_children(col))
        .padding(Padding { top: PAD, right: 0.0, bottom: 0.0, left: 0.0 })
        .width(Length::Fill)
        .into()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn service_change_stream() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    cosmic::iced::stream::channel(4, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let mut p_rx = phones::subscribe();
        let mut b_rx = buds_svc::subscribe();
        p_rx.borrow_and_update();
        b_rx.borrow_and_update();
        loop {
            tokio::select! {
                res = p_rx.changed() => if res.is_err() { return; },
                res = b_rx.changed() => if res.is_err() { return; },
            }
            if out.send(Msg::ServiceChanged).await.is_err() {
                return;
            }
        }
    })
}

fn age_tick_stream() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    cosmic::iced::stream::channel(1, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            if out.send(Msg::AgeTick).await.is_err() {
                return;
            }
        }
    })
}

fn spinner_tick_stream() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    cosmic::iced::stream::channel(1, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        loop {
            tokio::time::sleep(Duration::from_millis(80)).await;
            if out.send(Msg::SpinnerTick).await.is_err() {
                return;
            }
        }
    })
}
