//! The Uplink island (UplinkIsland.qml): shows which path carries the internet
//! default route (Wi-Fi, wired NIC, or USB phone tethering) and switches
//! between them via `scripts/net-via.sh`.

use std::time::Duration;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Color, Length, Padding, Subscription};
use cosmic::widget::{self, container, svg, text};
use lume_shell_core::net;
use lume_shell_core::uplink::{self, Kind, Route};
use lume_ui::palette;
use lume_ui::shell::row::{hover_gate, row};

use lume_ui::text::{Style as TextStyle, styled};

use super::kit::{self, PAD};
use super::{Cx, Screen, Shared, Surface};
use crate::Look;

/// Activity spinner step (Spinner.qml: 8 spokes × 80 ms).
const SPINNER_TICK: Duration = Duration::from_millis(80);
const SPINNER_SPOKES: u8 = 8;

#[derive(Debug, Clone)]
pub enum Msg {
    Status(uplink::Status),
    Use(&'static str),
    SwitchDone(u64, Result<(), String>),
    SpinnerTick,
}

#[derive(Default)]
pub struct Uplink {
    status: uplink::Status,
    /// True while `uplink::use_path` is in flight.
    busy: bool,
    /// Monotonic counter so a stale completion cannot clear a newer switch.
    switch_epoch: u64,
    last_error: Option<String>,
    spinner_phase: u8,
    animations: bool,
}

impl Uplink {
    /// The approved panel: the paths there are, or the best of them.
    fn panel(&self, look: &Look, net_state: &net::State) -> Element<'static, Msg> {
        let subtle = cosmic::style::Text::Color(look.fg_subtle);
        let path = styled(active_label(self.status.current), TextStyle::Body, true).class(subtle);
        let line = styled(self.status_line(net_state), TextStyle::Callout, false).wrapping(Wrapping::None).class(subtle);
        let line = container(line).padding(Padding { top: 2.0, right: PAD, bottom: 8.0, left: PAD }).width(Length::Fill).clip(true);
        let mut rows = Vec::new();
        for route in &self.status.routes {
            // Those that cannot be used stay, with why.
            let on_press = (route.usable && !self.busy).then(|| Msg::Use(route.kind.mode()));
            let row = kit::line_row(look, route_label(route.kind).into()).symbol(route_icon(route.kind));
            rows.push(row.detail(route.detail.clone()).checked(route.active).on_press_maybe(on_press).view());
        }
        rows.extend([kit::gap(2.0), kit::rule(look)]);
        let auto = kit::line_row(look, "Automatic".into()).symbol("arrow_2_circlepath").detail("best available path");
        rows.push(auto.on_press_maybe((!self.busy).then_some(Msg::Use("auto"))).view());
        let mut col = vec![
            kit::head(look, "Internet", Some(path.into())),
            line.into(),
            kit::rule(look),
            kit::heading(look, "Connect via".into(), None),
            hover_gate(widget::column::with_children(rows)),
        ];
        col.extend(self.footer(look));
        col.push(kit::gap(4.0));
        kit::column(col)
    }

    /// Whether it is switching, could not, or two paths are tied.
    fn footer(&self, look: &Look) -> Option<Element<'static, Msg>> {
        let (mark, words, color) = if self.busy {
            (spinner_svg(13.0, look.fg_subtle, self.spinner_phase), "Switching…".to_string(), look.fg_subtle)
        } else if let Some(err) = &self.last_error {
            (kit::icon("exclamationmark_circle_fill", 13.0, look.danger), err.clone(), look.danger)
        } else if self.status.tie {
            let mark = kit::icon("exclamationmark_triangle_fill", 13.0, look.fg_subtle);
            (mark, "Routes tied on the same metric".to_string(), look.fg_subtle)
        } else {
            return None;
        };
        Some(footer_row(mark, words, color))
    }

    fn has_footer(&self) -> bool {
        self.busy || self.last_error.is_some() || self.status.tie
    }

    fn status_line(&self, net_state: &net::State) -> String {
        match self.status.current {
            net::Path::Wifi => {
                if !net_state.ssid.is_empty() {
                    format!("Connected to {}", net_state.ssid)
                } else if let Some(ssid) = self
                    .status
                    .route(Kind::Wifi)
                    .map(|r| r.detail.as_str())
                    .filter(|d| !d.is_empty() && *d != "not connected" && *d != "radio off")
                {
                    format!("Connected to {ssid}")
                } else {
                    "Connected to Wi-Fi".to_string()
                }
            }
            net::Path::Lan => {
                let iface = self.status.route(Kind::Lan).map(|r| r.iface.as_str()).unwrap_or("");
                if iface.is_empty() {
                    "Connected via Wired".to_string()
                } else {
                    format!("Connected via {iface}")
                }
            }
            net::Path::Tether => {
                let iface = self.status.route(Kind::Tether).map(|r| r.iface.as_str()).unwrap_or("");
                if iface.is_empty() {
                    "Connected via Phone".to_string()
                } else {
                    format!("Connected via {iface}")
                }
            }
            // A VPN that takes it all is not what it is connected by.
            net::Path::Other | net::Path::None => {
                net_state.link_name().map_or_else(|| "Not connected".to_string(), |name| format!("Connected via {name}"))
            }
        }
    }
}

impl Surface for Uplink {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_uplink_island";
    const WIDTH: f32 = 280.0;
    const SERVICES: &'static [&'static str] = &["net"];

    fn on_open(&mut self, shared: &Shared, _: &Screen) -> Task<Msg> {
        self.animations = shared.animations;
        if !self.busy {
            self.last_error = None;
        }
        // Seed the three rows from the always-on net service so frame 0 has the
        // real card height before `uplink::watch` yields its first D-Bus read.
        if self.status.routes.is_empty() {
            self.status = seed_from_net(&shared.sv.net);
        }
        Task::none()
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx) -> Task<Msg> {
        match msg {
            Msg::Status(next) => {
                let prev_footer = self.has_footer();
                let prev_len = self.status.routes.len();
                self.status = next;
                if self.has_footer() != prev_footer || self.status.routes.len() != prev_len {
                    cx.remeasure();
                }
            }
            Msg::Use(mode) => {
                if self.busy {
                    return Task::none();
                }
                let prev_footer = self.has_footer();
                let had_error = self.last_error.take().is_some();
                self.busy = true;
                self.spinner_phase = 0;
                self.switch_epoch += 1;
                let epoch = self.switch_epoch;
                if self.has_footer() != prev_footer || had_error {
                    cx.remeasure();
                }
                return cosmic::task::future(async move {
                    let res = uplink::use_path(mode).await;
                    Msg::SwitchDone(epoch, res)
                });
            }
            Msg::SwitchDone(epoch, res) => {
                if epoch != self.switch_epoch {
                    return Task::none();
                }
                let prev_footer = self.has_footer();
                self.busy = false;
                match res {
                    Ok(()) => self.last_error = None,
                    Err(err) => self.last_error = Some(err),
                }
                if self.has_footer() != prev_footer || self.last_error.is_some() {
                    cx.remeasure();
                }
                // Confirming read after the script exits (Uplink.qml `onExited: root.refresh()`).
                return cosmic::task::future(async { Msg::Status(uplink::read().await) });
            }
            Msg::SpinnerTick => {
                self.spinner_phase = (self.spinner_phase + 1) % SPINNER_SPOKES;
            }
        }
        Task::none()
    }

    fn ipc(&self, verb: &str, arg: &str) -> Option<Msg> {
        if verb != "uplink" {
            return None;
        }
        match arg {
            "wifi" => Some(Msg::Use("wifi")),
            "lan" => Some(Msg::Use("lan")),
            "cel" => Some(Msg::Use("cel")),
            "auto" => Some(Msg::Use("auto")),
            _ => None,
        }
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        if kit::nevoa() {
            return self.panel(look, &shared.sv.net);
        }
        let disabled_fg = palette::over(look.card.bg, look.fg, 0.4);
        let mut col: Vec<Element<'static, Msg>> = Vec::new();

        // --- Header: title + active path + status line ---
        col.push(
            container(
                widget::row::with_children(vec![
                    container(kit::title("Internet", look.fg)).width(Length::Fill).into(),
                    text(active_label(self.status.current))
                        .size(lume_ui::text::px(13.0))
                        .font(cosmic::font::semibold())
                        .class(cosmic::style::Text::Color(look.fg_subtle))
                        .into(),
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
                text(self.status_line(&shared.sv.net))
                    .size(lume_ui::text::px(12.0))
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(look.fg_subtle)),
            )
            .padding([0, PAD as u16])
            .width(Length::Fill)
            .height(18)
            .clip(true)
            .into(),
        );
        col.push(kit::gap(12.0));

        // --- Path picker ---
        col.push(kit::divider(look));
        col.push(kit::gap(8.0));
        col.push(
            container(
                text("Connect via")
                    .size(lume_ui::text::px(11.0))
                    .font(cosmic::font::semibold())
                    .class(cosmic::style::Text::Color(look.fg_subtle)),
            )
            .padding([0, PAD as u16])
            .height(18)
            .align_y(Alignment::Center)
            .into(),
        );

        let mut rows: Vec<Element<'static, Msg>> = Vec::with_capacity(self.status.routes.len() + 4);
        for route in &self.status.routes {
            // Unusable paths stay visible and dimmed so the user sees why they
            // cannot be picked ("no cable", "no gateway", "tethering off").
            let enabled = route.usable && !self.busy;
            let icon_color = if enabled { look.fg } else { disabled_fg };
            let mut item = row(route_label(route.kind), *look)
                .icon(kit::icon(route_icon(route.kind), 16.0, icon_color))
                .checked(route.active)
                .on_press_maybe(enabled.then(|| Msg::Use(route.kind.mode())));
            if !route.detail.is_empty() {
                item = item.detail(route.detail.clone());
            }
            rows.push(item.view());
        }

        rows.push(kit::gap(6.0));
        rows.push(kit::divider(look));
        rows.push(kit::gap(4.0));

        let auto_enabled = !self.busy;
        let auto_icon_color = if auto_enabled { look.fg } else { disabled_fg };
        // `autorenew` / `arrow_2_circlepath` is not bundled in assets/icons; `globe` is the closest available symbol.
        rows.push(
            row("Automatic", *look)
                .icon(kit::icon("arrow_2_circlepath", 16.0, auto_icon_color))
                .detail("best available path")
                .on_press_maybe(auto_enabled.then_some(Msg::Use("auto")))
                .view(),
        );

        col.push(hover_gate(widget::column::with_children(rows)));

        // --- Footer: switching spinner, last error, or tied-metric warning ---
        col.extend(self.footer(look));

        kit::column(col)
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if !open {
            return Subscription::none();
        }
        let watch = Subscription::run(watch_stream);
        if self.animations && self.busy {
            Subscription::batch([watch, Subscription::run(spinner_stream)])
        } else {
            watch
        }
    }
}

fn watch_stream() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    use cosmic::iced::futures::StreamExt;
    uplink::watch().map(Msg::Status)
}

fn spinner_stream() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    cosmic::iced::stream::channel(2, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        loop {
            tokio::time::sleep(SPINNER_TICK).await;
            if out.send(Msg::SpinnerTick).await.is_err() {
                return;
            }
        }
    })
}

fn active_label(path: net::Path) -> &'static str {
    match path {
        net::Path::Wifi => "Wi-Fi",
        net::Path::Lan => "Wired",
        net::Path::Tether => "Phone",
        net::Path::Other | net::Path::None => "",
    }
}

fn route_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Wifi => "Wi-Fi",
        Kind::Lan => "Wired",
        Kind::Tether => "Phone (USB)",
    }
}

fn route_icon(kind: Kind) -> &'static str {
    match kind {
        Kind::Wifi => "wifi",
        Kind::Lan => "lan",
        Kind::Tether => "device_phone_portrait",
    }
}

fn footer_row(leading: Element<'static, Msg>, label: String, color: Color) -> Element<'static, Msg> {
    container(
        widget::row::with_children(vec![
            leading,
            text(label)
                .size(lume_ui::text::px(11.0))
                .class(cosmic::style::Text::Color(color))
                .width(Length::Fill)
                .into(),
        ])
        .spacing(6)
        .align_y(Alignment::Center),
    )
    .padding(Padding { top: 4.0, right: PAD, bottom: 0.0, left: PAD })
    .width(Length::Fill)
    .into()
}

fn seed_from_net(n: &net::State) -> uplink::Status {
    let wifi_detail = if !n.wifi_enabled {
        "radio off".to_string()
    } else if !n.ssid.is_empty() {
        n.ssid.clone()
    } else {
        "not connected".to_string()
    };
    let lan_usable = n.lan_present && n.lan_state >= 30;
    let lan_detail = if !n.lan_present {
        "no port".to_string()
    } else if lan_usable {
        String::new()
    } else {
        "no cable".to_string()
    };
    let tether_detail = if !n.tether_present { "tethering off".to_string() } else { String::new() };
    uplink::Status {
        routes: vec![
            Route {
                kind: Kind::Wifi,
                present: true,
                usable: true,
                active: n.path == net::Path::Wifi,
                iface: String::new(),
                detail: wifi_detail,
            },
            Route {
                kind: Kind::Lan,
                present: n.lan_present,
                usable: lan_usable,
                active: n.path == net::Path::Lan,
                iface: String::new(),
                detail: lan_detail,
            },
            Route {
                kind: Kind::Tether,
                present: n.tether_present,
                usable: n.tether_present,
                active: n.path == net::Path::Tether,
                iface: String::new(),
                detail: tether_detail,
            },
        ],
        tie: n.tie,
        current: n.path,
    }
}

/// 8-spoke macOS-style activity indicator (Spinner.qml).
fn spinner_svg<'a, M: 'a>(size: f32, color: Color, phase: u8) -> Element<'a, M> {
    let [r, g, b, _] = color.into_rgba8();
    let hex = format!("#{r:02x}{g:02x}{b:02x}");
    let w = (size * 0.15).max(1.8);
    let h = size * 0.31;
    let rx = w / 2.0;
    let x = (size - w) / 2.0;
    let y = size * 0.02;
    let cx = size / 2.0;
    let cy = size / 2.0;
    let mut body = String::new();
    for i in 0..SPINNER_SPOKES {
        let angle = f32::from(i) * 360.0 / f32::from(SPINNER_SPOKES);
        let lag = (i32::from(phase) - i32::from(i)).rem_euclid(i32::from(SPINNER_SPOKES)) as f32;
        let opacity = color.a * (1.0 - lag * (0.8 / f32::from(SPINNER_SPOKES - 1)));
        body.push_str(&format!(
            r#"<rect x="{x:.2}" y="{y:.2}" width="{w:.2}" height="{h:.2}" rx="{rx:.2}" fill="{hex}" fill-opacity="{opacity:.3}" transform="rotate({angle:.1} {cx:.2} {cy:.2})"/>"#
        ));
    }
    let doc = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" viewBox="0 0 {size} {size}">{body}</svg>"#
    );
    svg(svg::Handle::from_memory(doc.into_bytes())).width(size).height(size).into()
}
