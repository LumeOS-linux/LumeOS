// SPDX-License-Identifier: GPL-3.0-or-later
//! The VPN island (`VpnIsland.qml` + `VpnView.qml` + `TailscaleSection.qml`):
//! NetworkManager VPN/WireGuard connections with per-row switches, plus the
//! collapsible Tailscale manager (connection, MagicDNS, SSH, exit node, peers).

use std::collections::HashMap;
use std::time::Duration;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Border, Color, Length, Padding, Subscription};
use cosmic::widget::{self, container, mouse_area, text};
use lume_shell_core::{tailscale, vpn};
use lume_ui::palette;
use lume_ui::shell::{edge_fade, fast_wheel, row, switch};

use lume_ui::text::{Style as TextStyle, styled};

use super::bluetooth::quiet_button;
use super::kit::{self, PAD};
use super::{Cx, Screen, Shared, Surface, run};
use crate::Look;

/// Maximum height of the VPN connection list before scrolling (`VpnView.qml`: `maxListH`).
const MAX_LIST_H: f32 = 240.0;
const VPN_ROW_H: f32 = 40.0;
const TS_ROW_H: f32 = 32.0;
const MAX_DEVICES: usize = 10;
const COPIED_RESET: Duration = Duration::from_millis(1200);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    Up,
    Down,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Vpns(Vec<vpn::Conn>),
    RefreshHover(bool),
    ToggleVpn(String),
    VpnActionDone {
        uuid: String,
        seq: u64,
        result: Result<(), String>,
        conns: Vec<vpn::Conn>,
    },
    VpnScroll(fast_wheel::Viewport),
    Refresh,
    Tailscale(tailscale::Status),
    TailscaleDevices(Option<tailscale::Devices>),
    TsSetUp(bool),
    TsSetMagicDns(bool),
    TsSetSsh(bool),
    TsSetExitNode(Option<String>),
    TsActionDone(Result<(), String>),
    ToggleExitOpen,
    ToggleDevicesOpen,
    CopyNode {
        id: String,
        value: String,
    },
    ClearCopied(u64),
}

#[derive(Default)]
pub struct Vpn {
    refresh_hover: bool,
    conns: Vec<vpn::Conn>,
    /// Optimistic action state per connection UUID while `nmcli` is running.
    pending: HashMap<String, Pending>,
    pending_seq: HashMap<String, u64>,
    seq: u64,
    vpn_error: String,
    vpn_scroll: Option<fast_wheel::Viewport>,

    /// `None` when Tailscale is not installed or has not answered yet.
    tailscale: Option<tailscale::Status>,
    ts_busy: bool,
    ts_error: String,
    exit_open: bool,
    devices_open: bool,
    copied_id: String,
    copied_seq: u64,
}

impl Vpn {
    fn next_seq(&mut self) -> u64 {
        self.seq = self.seq.wrapping_add(1);
        self.seq
    }
}

fn vpn_stream() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    use cosmic::iced::futures::StreamExt;
    vpn::watch().map(Msg::Vpns)
}

fn tailscale_stream() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    use cosmic::iced::futures::StreamExt;
    tailscale::watch().map(Msg::Tailscale)
}

impl Surface for Vpn {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_vpn_island";
    const WIDTH: f32 = 300.0;
    const SERVICES: &'static [&'static str] = &[];

    fn max_height(&self, screen: &Screen) -> f32 {
        (screen.height - 100.0).clamp(300.0, 960.0)
    }

    fn on_warm(&mut self, _: &Shared) -> Task<Msg> {
        // One-shot initial snapshot of NetworkManager VPNs + Tailscale; both streams drop immediately.
        let vpns = cosmic::iced::Task::future(async {
            use cosmic::iced::futures::StreamExt;
            let mut s = std::pin::pin!(vpn::watch());
            tokio::time::timeout(Duration::from_secs(5), s.next()).await.ok().flatten()
        })
        .then(|opt| match opt {
            Some(list) => Task::done(cosmic::Action::App(Msg::Vpns(list))),
            None => Task::none(),
        });
        let ts = cosmic::iced::Task::future(async {
            use cosmic::iced::futures::StreamExt;
            let mut s = std::pin::pin!(tailscale::watch());
            tokio::time::timeout(Duration::from_secs(5), s.next()).await.ok().flatten()
        })
        .then(|opt| match opt {
            Some(st) => Task::done(cosmic::Action::App(Msg::Tailscale(st))),
            None => Task::none(),
        });
        Task::batch([vpns, ts])
    }

    fn on_open(&mut self, _: &Shared, _: &Screen) -> Task<Msg> {
        self.vpn_error.clear();
        self.ts_error.clear();
        self.copied_id.clear();
        // The Exit Node and Devices folds keep their state between opens,
        // as TailscaleSection.qml's do (the view outlives the popup).
        self.vpn_scroll = None;
        Task::none()
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if !open {
            return Subscription::none();
        }
        Subscription::batch([Subscription::run(vpn_stream), Subscription::run(tailscale_stream)])
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx) -> Task<Msg> {
        match msg {
            Msg::Vpns(list) => {
                if self.conns != list {
                    self.conns = list;
                    cx.remeasure();
                }
            }
            Msg::ToggleVpn(uuid) => {
                // Reverse what was asked when clicked again mid-action, not the stale read.
                let pending = self.pending.get(&uuid).copied();
                let conn = self.conns.iter().find(|c| c.uuid == uuid);
                let want_on = match pending {
                    Some(Pending::Up) => true,
                    Some(Pending::Down) => false,
                    None => conn.is_some_and(|c| c.active || c.activating),
                };
                let next = if want_on { Pending::Down } else { Pending::Up };
                if !self.vpn_error.is_empty() {
                    self.vpn_error.clear();
                    cx.remeasure();
                }
                self.pending.insert(uuid.clone(), next);
                let seq = self.next_seq();
                self.pending_seq.insert(uuid.clone(), seq);
                return cosmic::task::future(async move {
                    let result = match next {
                        Pending::Up => vpn::up(&uuid).await,
                        Pending::Down => vpn::down(&uuid).await,
                    };
                    let conns = vpn::list().await;
                    Msg::VpnActionDone { uuid, seq, result, conns }
                });
            }
            Msg::VpnActionDone { uuid, seq, result, conns } => {
                self.conns = conns;
                if let Err(err) = result {
                    self.vpn_error = err;
                }
                if self.pending_seq.get(&uuid) == Some(&seq) {
                    self.pending.remove(&uuid);
                    self.pending_seq.remove(&uuid);
                }
                cx.remeasure();
            }
            Msg::VpnScroll(vp) => {
                self.vpn_scroll = Some(vp);
            }
            Msg::RefreshHover(on) => self.refresh_hover = on,
            Msg::Refresh => {
                let refresh_vpns = cosmic::task::future(async { Msg::Vpns(vpn::list().await) });
                if self.tailscale.is_some() {
                    let refresh_ts = cosmic::task::future(async { Msg::TailscaleDevices(tailscale::devices().await) });
                    return Task::batch([refresh_vpns, refresh_ts]);
                }
                return refresh_vpns;
            }
            Msg::Tailscale(status) => {
                let changed = self.tailscale.as_ref() != Some(&status);
                if changed {
                    self.tailscale = Some(status);
                    cx.remeasure();
                }
            }
            Msg::TailscaleDevices(Some(d)) => {
                if let Some(ts) = &mut self.tailscale {
                    ts.self_id = d.self_id;
                    ts.self_name = d.self_name;
                    ts.self_ip = d.self_ip;
                    ts.peers = d.peers;
                    cx.remeasure();
                }
            }
            Msg::TailscaleDevices(None) => {}
            Msg::TsSetUp(up) => {
                if self.ts_busy {
                    return Task::none();
                }
                self.ts_busy = true;
                if !self.ts_error.is_empty() {
                    self.ts_error.clear();
                    cx.remeasure();
                }
                return cosmic::task::future(async move { Msg::TsActionDone(tailscale::set_up(up).await) });
            }
            Msg::TsSetMagicDns(on) => {
                if self.ts_busy {
                    return Task::none();
                }
                self.ts_busy = true;
                if !self.ts_error.is_empty() {
                    self.ts_error.clear();
                    cx.remeasure();
                }
                return cosmic::task::future(async move { Msg::TsActionDone(tailscale::set_magic_dns(on).await) });
            }
            Msg::TsSetSsh(on) => {
                if self.ts_busy {
                    return Task::none();
                }
                self.ts_busy = true;
                if !self.ts_error.is_empty() {
                    self.ts_error.clear();
                    cx.remeasure();
                }
                return cosmic::task::future(async move { Msg::TsActionDone(tailscale::set_ssh(on).await) });
            }
            Msg::TsSetExitNode(ip) => {
                if self.ts_busy {
                    return Task::none();
                }
                self.ts_busy = true;
                if !self.ts_error.is_empty() {
                    self.ts_error.clear();
                    cx.remeasure();
                }
                return cosmic::task::future(async move { Msg::TsActionDone(tailscale::set_exit_node(ip).await) });
            }
            Msg::TsActionDone(result) => {
                self.ts_busy = false;
                if let Err(err) = result {
                    self.ts_error = err;
                    cx.remeasure();
                }
                return cosmic::task::future(async { Msg::TailscaleDevices(tailscale::devices().await) });
            }
            Msg::ToggleExitOpen => {
                self.exit_open = !self.exit_open;
                cx.remeasure();
            }
            Msg::ToggleDevicesOpen => {
                self.devices_open = !self.devices_open;
                cx.remeasure();
            }
            Msg::CopyNode { id, value } => {
                if value.is_empty() {
                    return Task::none();
                }
                self.copied_id = id;
                self.copied_seq = self.copied_seq.wrapping_add(1);
                let seq = self.copied_seq;
                let copy = run(tailscale::copy_address(value));
                let reset = cosmic::task::future(async move {
                    tokio::time::sleep(COPIED_RESET).await;
                    Msg::ClearCopied(seq)
                });
                return Task::batch([copy, reset]);
            }
            Msg::ClearCopied(seq) => {
                if self.copied_seq == seq {
                    self.copied_id.clear();
                }
            }
        }
        Task::none()
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        if kit::nevoa() {
            return self.panel(look, shared.animations);
        }
        let mut col: Vec<Element<'static, Msg>> = Vec::new();

        // --- header: title + manual refresh ---
        // VpnView.qml: a 14 px `refresh` glyph, fg_subtle, fg on hover.
        let refresh_btn = mouse_area(
            container(kit::icon("arrow_clockwise", 14.0, if self.refresh_hover { look.fg } else { look.fg_subtle }))
                .padding(6),
        )
        .on_enter(Msg::RefreshHover(true))
        .on_exit(Msg::RefreshHover(false))
        .on_press(Msg::Refresh);
        col.push(
            container(
                widget::row::with_children(vec![
                    container(kit::title("VPN", look.fg)).width(Length::Fill).into(),
                    refresh_btn.into(),
                ])
                .align_y(Alignment::Center),
            )
            .padding([0, PAD as u16])
            .height(20)
            .align_y(Alignment::Center)
            .into(),
        );
        col.push(kit::gap(4.0));
        col.push(
            container(
                text(self.status_line())
                    .size(lume_ui::text::px(12.0))
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(look.fg_subtle)),
            )
            .padding([0, PAD as u16])
            .height(18)
            .align_y(Alignment::Center)
            .into(),
        );
        col.push(kit::gap(12.0));
        col.push(section_divider(look));

        // --- VPN connections list ---
        if self.conns.is_empty() {
            let quiet = palette::over(look.card.bg, look.fg_subtle, 0.8);
            col.push(
                container(text("No VPN connections").size(lume_ui::text::px(11.0)).wrapping(Wrapping::None).class(cosmic::style::Text::Color(quiet)))
                    .padding([0, PAD as u16])
                    .height(28)
                    .align_y(Alignment::Center)
                    .into(),
            );
        } else {
            let rows = self.conns.iter().map(|c| self.vpn_row(look, shared.animations, c)).collect();
            col.push(self.list(look, shared.animations, rows));
        }

        // --- Tailscale section (hidden when not installed / daemon absent) ---
        if let Some(ts) = &self.tailscale {
            col.push(section_divider(look));
            self.push_tailscale(&mut col, look, shared.animations, ts);
        }

        // --- last VPN action error ---
        if !self.vpn_error.is_empty() {
            col.push(error_line(look, &self.vpn_error));
        }

        kit::column(col)
    }
}

/// How far each of its connections is.
struct Going {
    connecting: bool,
    disconnecting: bool,
    /// Where its switch is.
    wanted: bool,
}

impl Vpn {
    /// The approved panel: the connections, and Tailscale when there is one.
    fn panel(&self, look: &Look, animations: bool) -> Element<'static, Msg> {
        let line = styled(self.status_line(), TextStyle::Callout, false)
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(look.fg_subtle));
        let mut col = vec![
            kit::head(look, "VPN", Some(quiet_button(look, "arrow_clockwise", 14.0, 26.0, Msg::Refresh))),
            container(line).padding(Padding { top: 2.0, right: PAD, bottom: 8.0, left: PAD }).into(),
            kit::rule(look),
        ];
        if self.conns.is_empty() {
            col.push(kit::note(look, "No VPN connections".into()));
        } else {
            col.push(self.list(look, animations, self.conns.iter().map(|c| self.connection(look, animations, c)).collect()));
        }
        if let Some(ts) = &self.tailscale {
            col.push(kit::rule(look));
            self.push_tailscale(&mut col, look, animations, ts);
        }
        if !self.vpn_error.is_empty() {
            col.push(error_line(look, &self.vpn_error));
        }
        col.push(kit::gap(4.0));
        kit::column(col)
    }

    /// The connections, in a scroll when there are many.
    fn list(&self, look: &Look, animations: bool, rows: Vec<Element<'static, Msg>>) -> Element<'static, Msg> {
        let list = widget::column::with_children(rows).width(Length::Fill);
        if self.conns.len() as f32 * VPN_ROW_H <= MAX_LIST_H {
            return row::hover_gate(list);
        }
        let (above, below) = self.vpn_scroll.map_or((0.0, 1.0), |vp| (vp.above(20.0), vp.below(20.0)));
        let scroller = fast_wheel::fast_wheel(list)
            .width(Length::Fill)
            .height(MAX_LIST_H)
            .step(80.0)
            .animations(animations)
            .on_scroll(Msg::VpnScroll);
        row::hover_gate(edge_fade::edge_fade_strength(scroller, look.card.bg, above, below, 20.0))
    }

    fn going(&self, c: &vpn::Conn) -> Going {
        let pending = self.pending.get(&c.uuid).copied();
        let disconnecting = pending == Some(Pending::Down);
        Going {
            connecting: !disconnecting && (c.activating || (pending == Some(Pending::Up) && !c.active)),
            disconnecting,
            wanted: match pending {
                Some(Pending::Up) => true,
                Some(Pending::Down) => false,
                None => c.active || c.activating,
            },
        }
    }

    fn connection(&self, look: &Look, animations: bool, c: &vpn::Conn) -> Element<'static, Msg> {
        let going = self.going(c);
        let toggle = c.uuid.clone();
        let on = switch::switch(going.wanted, move |_| Msg::ToggleVpn(toggle.clone()), *look).animated(animations).view();
        let row = kit::disc_row(look, kit::icon(kind_icon(c), 14.0, kit::disc_ink(look, c.active)), c.name.clone())
            .plain()
            .height(VPN_ROW_H)
            .disc(26.0)
            .trailing(on)
            .on_press_maybe(Some(Msg::ToggleVpn(c.uuid.clone())));
        // Lit by its disc alone: several may be on.
        let row = row.lit(c.active);
        let working = |row: kit::DiscRow<'static, Msg>, words: &str| row.detail(words).detail_mark(kit::icon("asterisk", 10.0, look.fg_subtle));
        match () {
            () if going.disconnecting => working(row, "Disconnecting…").view(),
            () if going.connecting => working(row, "Connecting…").view(),
            () if c.active && !c.device.is_empty() => row.detail(c.device.clone()).view(),
            () => row.view(),
        }
    }

    fn status_line(&self) -> String {
        let active_count = self.conns.iter().filter(|c| c.active).count();
        if let Some(active) = self.conns.iter().find(|c| c.active) {
            let mut s = String::from("Connected");
            if !active.device.is_empty() {
                s.push_str(" · ");
                s.push_str(&active.device);
            }
            if active_count > 1 {
                s.push_str(&format!(" +{}", active_count - 1));
            }
            return s;
        }
        let any_connecting = self.conns.iter().any(|c| {
            let p = self.pending.get(&c.uuid).copied();
            p == Some(Pending::Up) || (c.activating && p != Some(Pending::Down))
        });
        if any_connecting { "Connecting…".into() } else { "Not connected".into() }
    }

    fn vpn_row(&self, look: &Look, animations: bool, c: &vpn::Conn) -> Element<'static, Msg> {
        let on = c.active;
        let Going { connecting, disconnecting, wanted: want_on } = self.going(c);
        let disc = icon_disc(look, on, kind_icon(c));

        let mut text_col: Vec<Element<'static, Msg>> = vec![
            text(c.name.clone())
                .size(lume_ui::text::px(13.0))
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg))
                .into(),
        ];
        if connecting || disconnecting || (on && !c.device.is_empty()) {
            let mut sub: Vec<Element<'static, Msg>> = Vec::new();
            if connecting || disconnecting {
                // Static 10 px activity glyph (`Spinner.qml` defaults to static).
                sub.push(kit::icon("asterisk", 10.0, look.fg_subtle));
            }
            let sub_text = if disconnecting {
                "Disconnecting…".to_string()
            } else if connecting {
                "Connecting…".to_string()
            } else {
                c.device.clone()
            };
            sub.push(
                text(sub_text)
                    .size(lume_ui::text::px(11.0))
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(look.fg_subtle))
                    .into(),
            );
            text_col.push(widget::row::with_children(sub).spacing(5).align_y(Alignment::Center).into());
        }

        let uuid_row = c.uuid.clone();
        let uuid_sw = c.uuid.clone();
        let sw = switch::switch(want_on, move |_| Msg::ToggleVpn(uuid_sw.clone()), *look)
            .compact()
            .animated(animations)
            .view();

        let content = widget::row::with_children(vec![
            disc,
            container(widget::column::with_children(text_col).spacing(0)).width(Length::Fill).into(),
            sw,
        ])
        .spacing(10)
        .align_y(Alignment::Center);

        let button = widget::button::custom(container(content).padding([0, 8]).height(VPN_ROW_H).align_y(Alignment::Center))
            .width(Length::Fill)
            .padding(0)
            .class(kit::bare_button(look.fg, 10.0))
            .on_press(Msg::ToggleVpn(uuid_row));
        container(kit::row_veil(look, button, 10.0)).padding([0, 6]).into()
    }

    fn push_tailscale(&self, col: &mut Vec<Element<'static, Msg>>, look: &Look, animations: bool, ts: &tailscale::Status) {
        // --- title row: Tailscale + this machine + connection switch ---
        let sub_text = if self.ts_busy {
            "Working…".to_string()
        } else if !ts.running {
            "Disconnected".to_string()
        } else {
            let copied = !ts.self_id.is_empty() && self.copied_id == ts.self_id;
            let right = if copied { "Copied" } else { ts.self_ip.as_str() };
            format!("{} · {}", ts.self_name, right)
        };
        let sub_label: Element<'static, Msg> = text(sub_text)
            .size(lume_ui::text::px(11.0))
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(look.fg_subtle))
            .into();
        let sub_el: Element<'static, Msg> = if ts.running && (!ts.self_ip.is_empty() || !ts.self_name.is_empty()) {
            let value = if !ts.self_ip.is_empty() { ts.self_ip.clone() } else { ts.self_name.clone() };
            mouse_area(sub_label)
                .interaction(cosmic::iced::mouse::Interaction::Pointer)
                .on_press(Msg::CopyNode { id: ts.self_id.clone(), value })
                .into()
        } else {
            sub_label
        };

        let mut conn_sw = sized(switch::switch(ts.running, Msg::TsSetUp, *look)).animated(animations);
        if self.ts_busy {
            conn_sw = conn_sw.disabled();
        }
        col.push(
            container(
                widget::row::with_children(vec![
                    icon_disc(look, ts.running, "hub"),
                    container(
                        widget::column::with_children(vec![
                            text("Tailscale")
                                .size(lume_ui::text::px(13.0))
                                .wrapping(Wrapping::None)
                                .class(cosmic::style::Text::Color(look.fg))
                                .into(),
                            sub_el,
                        ])
                        .spacing(0),
                    )
                    .width(Length::Fill)
                    .into(),
                    conn_sw.view(),
                ])
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding([0, PAD as u16])
            .height(44)
            .align_y(Alignment::Center)
            .into(),
        );

        // --- MagicDNS & Tailscale SSH ---
        col.push(ts_switch_row(look, animations, "dns", "MagicDNS", ts.magic_dns, !self.ts_busy, Msg::TsSetMagicDns));
        col.push(ts_switch_row(
            look,
            animations,
            "chevron_left_slash_chevron_right",
            "Tailscale SSH",
            ts.ssh,
            !self.ts_busy,
            Msg::TsSetSsh,
        ));

        // --- Exit Node (collapsible) ---
        let exit_options: Vec<&tailscale::Peer> = ts.peers.iter().filter(|p| p.exit_node_option).collect();
        let exit_detail = match ts.exit_node.as_deref() {
            None => "None".to_string(),
            Some(id) => exit_options.iter().find(|p| p.id == id).map(|p| p.name.clone()).unwrap_or_else(|| "On".to_string()),
        };
        let mut menu_rows: Vec<Element<'static, Msg>> = Vec::new();
        menu_rows.push(ts_menu_row(
            look,
            TsLead::Icon("globe"),
            0.0,
            "Exit Node".into(),
            exit_detail,
            Some((if self.exit_open { "chevron_up" } else { "chevron_down" }, look.fg_subtle)),
            false,
            Some(Msg::ToggleExitOpen),
        ));

        if self.exit_open {
            let none_selected = ts.exit_node.is_none();
            menu_rows.push(ts_menu_row(
                look,
                TsLead::Icon("nosign"),
                24.0,
                "None".into(),
                String::new(),
                none_selected.then_some(("checkmark_alt", kit::check_ink(look, false))),
                false,
                (!self.ts_busy && !none_selected).then_some(Msg::TsSetExitNode(None)),
            ));
            for node in &exit_options {
                let selected = ts.exit_node.as_deref() == Some(node.id.as_str());
                let enabled = !self.ts_busy && node.online && !selected;
                let detail = if !node.online { "offline".to_string() } else { String::new() };
                menu_rows.push(ts_menu_row(
                    look,
                    TsLead::Icon("lock_shield_fill"),
                    24.0,
                    node.name.clone(),
                    detail,
                    selected.then_some(("checkmark_alt", kit::check_ink(look, false))),
                    !node.online || self.ts_busy,
                    enabled.then(|| Msg::TsSetExitNode(Some(node.ip.clone()))),
                ));
            }
            if exit_options.is_empty() {
                menu_rows.push(quiet_sub_line(look, "No device offers an exit node"));
            }
        }

        // --- Devices (collapsible) ---
        let online_count = ts.peers.iter().filter(|p| p.online).count();
        let devices_detail = format!("{online_count} of {} online", ts.peers.len());
        menu_rows.push(ts_menu_row(
            look,
            TsLead::Icon("devices"),
            0.0,
            "Devices".into(),
            devices_detail,
            Some((if self.devices_open { "chevron_up" } else { "chevron_down" }, look.fg_subtle)),
            false,
            Some(Msg::ToggleDevicesOpen),
        ));

        if self.devices_open {
            if ts.peers.is_empty() {
                let msg = if ts.running { "No other devices" } else { "Not connected" };
                menu_rows.push(quiet_sub_line(look, msg));
            } else {
                for node in ts.peers.iter().take(MAX_DEVICES) {
                    let dot = if node.online { kit::check_ink(look, false) } else { look.fg_subtle };
                    let copied = !node.id.is_empty() && self.copied_id == node.id;
                    let detail = if copied { "Copied".to_string() } else { node.ip.clone() };
                    let copy_val = if !node.ip.is_empty() {
                        node.ip.clone()
                    } else if !node.dns_name.is_empty() {
                        node.dns_name.clone()
                    } else {
                        node.name.clone()
                    };
                    menu_rows.push(ts_menu_row(
                        look,
                        TsLead::Dot(dot),
                        24.0,
                        node.name.clone(),
                        detail,
                        None,
                        !node.online,
                        Some(Msg::CopyNode { id: node.id.clone(), value: copy_val }),
                    ));
                }
            }
        }

        col.push(row::hover_gate(widget::column::with_children(menu_rows).width(Length::Fill)));

        if !self.ts_error.is_empty() {
            col.push(error_line(look, &self.ts_error));
        }
    }
}

fn kind_icon(c: &vpn::Conn) -> &'static str {
    if c.kind == "wireguard" { "key" } else { "lock_shield_fill" }
}

/// A row's switch: whole in the new look, small in today's.
fn sized(s: switch::Switch<'static, Msg>) -> switch::Switch<'static, Msg> {
    if kit::nevoa() { s } else { s.compact() }
}

/// 9 px vertical slot holding a centred 1 px hairline divider (`VpnView.qml`).
fn section_divider(look: &Look) -> Element<'static, Msg> {
    container(kit::divider(look)).height(9).align_y(Alignment::Center).into()
}

/// 26 × 26 circular icon plate (`MenuIconDisc.qml`).
fn icon_disc(look: &Look, on: bool, icon_name: &'static str) -> Element<'static, Msg> {
    if kit::nevoa() {
        let mark = container(kit::icon(icon_name, 14.0, kit::disc_ink(look, on))).center(26);
        return kit::disc(look, 13.0, on.then_some(look.accent), mark);
    }
    let fill = if on {
        look.accent
    } else {
        palette::over(look.card.bg, look.fg, if look.dark { 0.14 } else { 0.10 })
    };
    let fg = if on { look.fg_on_accent } else { look.fg };
    container(kit::icon(icon_name, 14.0, fg))
        .width(26)
        .height(26)
        .center_x(26)
        .center_y(26)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(fill.into()),
            border: Border { radius: 13.0.into(), ..Default::default() },
            ..Default::default()
        })))
        .into()
}

/// Tailscale toggle row (`TailscaleSection.qml` `SwitchRow`).
fn ts_switch_row(
    look: &Look,
    animations: bool,
    icon_name: &'static str,
    label: &'static str,
    checked: bool,
    enabled: bool,
    on_toggle: fn(bool) -> Msg,
) -> Element<'static, Msg> {
    let mut sw = sized(switch::switch(checked, on_toggle, *look)).animated(animations);
    if !enabled {
        sw = sw.disabled();
    }
    container(
        widget::row::with_children(vec![
            container(kit::icon(icon_name, 15.0, look.fg)).width(15).height(15).center_x(15).center_y(15).into(),
            text(label)
                .size(lume_ui::text::px(13.0))
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg))
                .width(Length::Fill)
                .into(),
            sw.view(),
        ])
        .spacing(15)
        .align_y(Alignment::Center),
    )
    .padding(Padding { top: 0.0, right: PAD, bottom: 0.0, left: PAD + 6.0 })
    .height(TS_ROW_H)
    .align_y(Alignment::Center)
    .into()
}

enum TsLead {
    Icon(&'static str),
    Dot(Color),
}

/// Collapsible/selectable Tailscale row (`TailscaleSection.qml` `MenuRow`).
#[allow(clippy::too_many_arguments)]
fn ts_menu_row(
    look: &Look,
    lead: TsLead,
    indent: f32,
    label: String,
    detail: String,
    trailing: Option<(&'static str, Color)>,
    dim: bool,
    on_press: Option<Msg>,
) -> Element<'static, Msg> {
    let fg = if dim { palette::over(look.card.bg, look.fg, 0.5) } else { look.fg };
    let subtle = if dim { palette::over(look.card.bg, look.fg_subtle, 0.5) } else { look.fg_subtle };

    let lead_el: Element<'static, Msg> = match lead {
        TsLead::Icon(name) => container(kit::icon(name, 15.0, fg)).width(15).height(15).center_x(15).center_y(15).into(),
        TsLead::Dot(color) => {
            let dot_color = if dim { palette::over(look.card.bg, color, 0.5) } else { color };
            container(
                container(widget::Space::new())
                    .width(8)
                    .height(8)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(dot_color.into()),
                        border: Border { radius: 4.0.into(), ..Default::default() },
                        ..Default::default()
                    }))),
            )
            .width(15)
            .height(15)
            .center_x(15)
            .center_y(15)
            .into()
        }
    };

    let mut tail_items: Vec<Element<'static, Msg>> = Vec::new();
    if !detail.is_empty() {
        tail_items.push(text(detail).size(lume_ui::text::px(12.0)).wrapping(Wrapping::None).class(cosmic::style::Text::Color(subtle)).into());
    }
    if let Some((icon_name, color)) = trailing {
        let c = if dim { palette::over(look.card.bg, color, 0.5) } else { color };
        tail_items.push(kit::icon(icon_name, if kit::nevoa() { 13.0 } else { 15.0 }, c));
    }

    let mut row_items: Vec<Element<'static, Msg>> = vec![
        lead_el,
        widget::Space::new().width(15).into(),
        text(label)
            .size(lume_ui::text::px(13.0))
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(fg))
            .width(Length::Fill)
            .into(),
    ];
    if !tail_items.is_empty() {
        row_items.push(widget::Space::new().width(8).into());
        row_items.push(widget::row::with_children(tail_items).spacing(6).align_y(Alignment::Center).into());
    }

    // Outer container adds 6 px side margins; inner padding aligns icon at PAD + 6 + indent.
    let inner = container(widget::row::with_children(row_items).align_y(Alignment::Center))
        .padding(Padding { top: 0.0, right: PAD - 6.0, bottom: 0.0, left: PAD + indent })
        .height(TS_ROW_H)
        .align_y(Alignment::Center);

    let enabled = on_press.is_some();
    let radius = if kit::nevoa() { lume_ui::tokens::now().control.radius } else { 8.0 };
    let button = widget::button::custom(inner)
        .width(Length::Fill)
        .padding(0)
        .class(kit::bare_button(fg, radius))
        .on_press_maybe(on_press);
    container(kit::row_veil(look, button, radius).enabled(enabled)).padding([0, 6]).into()
}

fn quiet_sub_line(look: &Look, msg: &'static str) -> Element<'static, Msg> {
    container(text(msg).size(lume_ui::text::px(11.0)).wrapping(Wrapping::None).class(cosmic::style::Text::Color(look.fg_subtle)))
        .padding(Padding { top: 0.0, right: PAD, bottom: 0.0, left: PAD + 34.0 })
        .height(26)
        .align_y(Alignment::Center)
        .into()
}

fn error_line(look: &Look, msg: &str) -> Element<'static, Msg> {
    container(text(msg.to_string()).size(lume_ui::text::px(11.0)).class(cosmic::style::Text::Color(look.danger)))
        .padding(Padding { top: 4.0, right: PAD, bottom: 2.0, left: PAD })
        .width(Length::Fill)
        .into()
}
