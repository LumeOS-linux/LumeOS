//! Network (NetworkPage.qml): wired devices, VPN connections (connect,
//! disconnect, import) and the system proxy mode.
//!
//! Read on every visit and after each action; while the page is on screen,
//! NetworkManager's D-Bus signals trigger a read (the QML forked nmcli and
//! gsettings every 5 s instead).

use std::time::Duration;

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Font, Length, Subscription, Task};
use cosmic::widget;

use super::Ctx;
use crate::icons::glyph;
use crate::names::in_lines;
use crate::widgets::{card, card_pad, fill, group_flush, label, list_row_full, nevoa, on_a_line, page, row, text, text_button};
use lume_settings_core::network::{self, PROXY_LABELS, PROXY_MODES, Status};

pub struct Page {
    status: Status,
    loaded: bool,
    proxy_labels: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Read(Box<Status>),
    Changed,
    Wired(String, bool),
    Vpn(String, bool),
    Import,
    Proxy(usize),
    Done,
}

fn read() -> Task<Msg> {
    Task::future(async {
        match tokio::task::spawn_blocking(network::read).await {
            Ok(s) => Msg::Read(Box::new(s)),
            Err(_) => Msg::Done,
        }
    })
}

/// Runs `f` off the UI thread, then reads again (1.5 s later, as the QML:
/// NetworkManager takes a moment to settle).
fn act(f: impl FnOnce() + Send + 'static) -> Task<Msg> {
    Task::future(async move {
        let _ = tokio::task::spawn_blocking(f).await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        Msg::Done
    })
    .chain(read())
}

/// NetworkManager's D-Bus signals, settled 300 ms (no process).
fn changes() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    cosmic::iced::stream::channel(1, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let Ok(conn) = zbus::Connection::system().await else {
            return std::future::pending().await;
        };
        let Some(mut changes) =
            lume_shell_core::dbus::Changes::new(&conn, "org.freedesktop.NetworkManager", Duration::from_millis(300)).await
        else {
            return std::future::pending().await;
        };
        while changes.next().await.is_some() {
            if out.send(Msg::Changed).await.is_err() {
                break;
            }
        }
        std::future::pending().await
    })
}

impl Page {
    pub fn new(_ctx: &Ctx) -> (Page, Task<Msg>) {
        let page = Page {
            status: Status::default(),
            loaded: false,
            proxy_labels: PROXY_LABELS.iter().map(|s| s.to_string()).collect(),
        };
        (page, read())
    }

    pub fn shown(&mut self, _ctx: &Ctx) -> Task<Msg> {
        read()
    }

    pub fn update(&mut self, msg: Msg, _ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Read(s) => {
                self.status = *s;
                self.loaded = true;
            }
            Msg::Changed => return read(),
            Msg::Wired(device, connect) => return act(move || network::set_device(&device, connect)),
            Msg::Vpn(name, up) => return act(move || network::set_vpn(&name, up)),
            Msg::Import => {
                return Task::future(async {
                    let _ = tokio::task::spawn_blocking(network::import_vpn).await;
                    Msg::Done
                })
                .chain(read());
            }
            Msg::Proxy(i) => {
                if let Some(&mode) = PROXY_MODES.get(i) {
                    self.status.proxy.mode = mode.to_string();
                    return Task::future(async move {
                        let _ = tokio::task::spawn_blocking(move || network::set_proxy_mode(mode)).await;
                        Msg::Done
                    });
                }
            }
            Msg::Done => {}
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let s = &self.status;
        let two_lines = |title: String, bold: bool, sub: String| -> Element<'a, Msg> {
            let weight = if bold { crate::widgets::WEIGHT_TITLE } else { crate::widgets::WEIGHT_ROW };
            let title_of = || text::<Msg>(title.clone(), crate::widgets::FONT_ROW, look.fg, weight);
            let sub_of = || text::<Msg>(sub.clone(), crate::widgets::FONT_SUB, look.fg_subtle, crate::widgets::WEIGHT_BODY);
            let lines = widget::column::with_children(vec![on_a_line(title_of()).into(), on_a_line(sub_of()).into()])
                .spacing(if nevoa() { lume_ui::tokens::now().group.detail_gap } else { 1.0 })
                .width(Length::Fill);
            let whole = vec![(title.clone().into(), title_of()), (sub.clone().into(), sub_of())];
            in_lines(crate::widgets::words(lines), whole, look)
        };
        let new = nevoa();
        let line = |icon: &str, first: bool, connected: bool, body: Element<'a, Msg>, toggle: Msg| -> Element<'a, Msg> {
            let ink = match connected {
                true if new => crate::widgets::chosen_ink(look),
                true => look.accent,
                false => look.fg_subtle,
            };
            let content = widget::row::with_children(vec![
                glyph(icon, 18.0, ink),
                body,
                text_button(if connected { "Disconnect" } else { "Connect" }).compact().view(Some(toggle), look),
            ])
            .spacing(if new { lume_ui::tokens::now().group.row_gap } else { 10.0 })
            .align_y(Alignment::Center);
            if new {
                return content.into();
            }
            list_row_full(content.into(), 52.0, first, look)
        };

        let wired = if s.wired.is_empty() {
            let t = if self.loaded { "No wired connection detected" } else { "Loading…" };
            vec![widget::container(label(t, 12.0, look.fg_subtle)).center_x(Length::Fill).padding(if new { [0, 0] } else { [10, 0] }).into()]
        } else {
            s.wired.iter().enumerate().map(|(i, w)| {
                let connected = w.state == "connected";
                let state = network::state_label(&w.state);
                let sub = if w.connection.is_empty() { state } else { format!("{state}  ·  {}", w.connection) };
                line(
                    "settings_ethernet",
                    i == 0,
                    connected,
                    two_lines(w.device.clone(), connected, sub),
                    Msg::Wired(w.device.clone(), !connected),
                )
            })
            .collect::<Vec<_>>()
        };

        let mut vpn = if s.vpn.is_empty() {
            vec![
                widget::container(text::<Msg>(
                    "No VPN connections configured. Use the button below to import.",
                    12.0,
                    look.fg_subtle,
                    Weight::Normal,
                ))
                .padding(if new { [0; 4] } else { [10, 0, 4, 0] })
                .into(),
            ]
        } else {
            s.vpn.iter().enumerate().map(|(i, v)| {
                let sub = format!(
                    "{}  ·  {}",
                    network::type_label(&v.kind),
                    if v.connected { "Connected" } else { "Disconnected" }
                );
                line(
                    "vpn_key",
                    i == 0,
                    v.connected,
                    two_lines(v.name.clone(), v.connected, sub),
                    Msg::Vpn(v.name.clone(), !v.connected),
                )
            })
            .collect::<Vec<_>>()
        };
        if !new && !s.vpn.is_empty() {
            vpn.push(fill(look.row_divider, Length::Fill, 1));
        }
        let import: Element<'a, Msg> = if new {
            use lume_ui::shell::button::{Size, button};
            button("Import…", look.palette)
                .size(Size::Small)
                .trailing(crate::icons::glyph_handle("file_download"))
                .on_press(Msg::Import)
                .into()
        } else {
            text_button("Import…").glyph("file_download").compact().view(Some(Msg::Import), look)
        };
        vpn.push(widget::container(import).align_right(Length::Fill).padding(if new { [0; 4] } else { [8, 0, 2, 0] }).into());
        // The new look's rows are the card's own; today they are laid here.
        let listed = |rows: Vec<Element<'a, Msg>>| {
            if new { card(rows, look) } else { card_pad(widget::column::with_children(rows), 14.0, look) }
        };

        let mode_index = PROXY_MODES.iter().position(|m| *m == s.proxy.mode).unwrap_or(0);
        let mut proxy = vec![row(
            "Mode",
            None,
            crate::widgets::select(&self.proxy_labels, Some(mode_index), Msg::Proxy, look),
            look,
        )];
        if s.proxy.mode == "manual" {
            let endpoint = |host: &str, port: i64| -> Element<'a, Msg> {
                let t = if host.is_empty() { "—".to_string() } else { format!("{host}:{port}") };
                widget::text(t)
                    .size(crate::widgets::code_px(12.0))
                    .font(Font::MONOSPACE)
                    .class(cosmic::style::Text::Color(look.fg_subtle))
                    .wrapping(Wrapping::None)
                    .into()
            };
            proxy.push(row("HTTP Proxy", None, endpoint(&s.proxy.http_host, s.proxy.http_port), look));
            proxy.push(row("HTTPS Proxy", None, endpoint(&s.proxy.https_host, s.proxy.https_port), look));
        }

        page(vec![
            group_flush("Wired", listed(wired), look),
            crate::widgets::group("VPN", listed(vpn), look),
            crate::widgets::group("Network Proxy", card(proxy, look), look),
            widget::Space::new().height(8).into(),
        ])
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::run(changes)
    }
}
