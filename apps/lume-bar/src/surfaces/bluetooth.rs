//! The Bluetooth island (BluetoothIsland.qml / BluetoothView.qml /
//! BluetoothDeviceRow.qml): power toggle, paired and discovered devices with
//! battery/state, scan control, in-card forget confirmation, and settings link.

use std::time::Duration;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::widget::{Stack, container, mouse_area, svg, text};
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding, Shadow, Subscription, Vector, mouse};
use cosmic::widget;
use lume_shell_core::bluetooth::{self, Known};
use lume_shell_core::shell;
use lume_ui::palette;
use lume_ui::shell::button::{Button, Kind, Size, button};
use lume_ui::shell::fast_wheel::{Viewport, fast_wheel};
use lume_ui::shell::row::hover_gate;
use lume_ui::shell::switch::switch;
use lume_ui::text::Style as TextStyle;

use super::kit::{self, PAD};
use super::{Cx, Screen, Shared, Surface, run};
use crate::Look;

/// Maximum viewport height for the scrollable device list (BluetoothView.qml `maxListH`).
const MAX_LIST_H: f32 = 300.0;
/// Minimum card height while the forget modal is open: the Wi-Fi password's, and enough for the
/// longest name it says ([`ForgetTarget::shown`]).
const MODAL_MIN_H: f32 = 240.0;
/// Device row height (LumeOS two-line `.pop-row` height).
const ROW_H: f32 = 44.0;
/// Smooth scroll distance per wheel notch (~2 rows, BluetoothView.qml `FastWheel.step: 80`).
const WHEEL_STEP: f32 = 80.0;
/// Upper bound waiting for BlueZ properties to reflect a completed action (Bluetooth.qml `settleWatchdog`).
const SETTLE_TIMEOUT: Duration = Duration::from_secs(6);
/// Duration a row keeps its "Failed" label visible (Bluetooth.qml `errorClearTimer`).
const ERROR_CLEAR: Duration = Duration::from_secs(6);
/// Discovery timeout mirrored from the backend (Bluetooth.qml `--timeout 120`).
const SCAN_TIMEOUT: Duration = Duration::from_secs(120);
/// Activity spinner step (Spinner.qml: 8 spokes × 80 ms).
pub(super) const SPINNER_TICK: Duration = Duration::from_millis(80);
pub(super) const SPINNER_SPOKES: u8 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    Connect,
    Disconnect,
    Pair,
    Forget,
}

impl ActionKind {
    fn label(self) -> &'static str {
        match self {
            ActionKind::Connect => "Connecting…",
            ActionKind::Disconnect => "Disconnecting…",
            ActionKind::Pair => "Pairing…",
            ActionKind::Forget => "Removing…",
        }
    }
}

#[derive(Debug, Clone)]
pub enum Msg {
    Devices(Vec<Known>),
    TogglePower(bool),
    PowerDone,
    ToggleScan,
    ScanStarted(u64, Result<(), String>),
    ScanExpired(u64),
    RowClicked(String),
    ActionDone { epoch: u64, mac: String, kind: ActionKind, result: Result<(), String> },
    SettleTimeout(u64),
    ClearError(u64),
    Hover(Option<String>),
    AskForget { mac: String, name: String },
    ConfirmForget,
    CancelForget,
    Scrolled(Viewport),
    SpinnerTick,
    OpenSettings,
    Noop,
}

struct Busy {
    epoch: u64,
    mac: String,
    kind: ActionKind,
    settling: bool,
}

struct RowError {
    epoch: u64,
    mac: String,
}

struct ForgetTarget {
    mac: String,
    name: String,
}

impl ForgetTarget {
    /// The name as the question says it: BlueZ takes 248 bytes, and one that
    /// long would leave no room for the buttons.
    fn shown(&self) -> std::borrow::Cow<'_, str> {
        const MOST: usize = 48;
        match self.name.char_indices().nth(MOST) {
            None => self.name.as_str().into(),
            Some(_) => format!("{}…", self.name.chars().take(MOST - 1).collect::<String>().trim_end()).into(),
        }
    }
}

#[derive(Default)]
pub struct Bluetooth {
    devices: Vec<Known>,
    power_pending: Option<bool>,
    scanning: bool,
    scan_epoch: u64,
    busy: Option<Busy>,
    action_epoch: u64,
    error: Option<RowError>,
    hovered: Option<String>,
    forget_target: Option<ForgetTarget>,
    viewport: Option<Viewport>,
    spinner_phase: u8,
    animations: bool,
}

impl Bluetooth {
    fn powered(&self, shared: &Shared) -> bool {
        self.power_pending.unwrap_or(shared.sv.bt.powered)
    }

    fn reached_target(&self, mac: &str, kind: ActionKind) -> bool {
        let dev = self.devices.iter().find(|d| d.mac == mac);
        match kind {
            ActionKind::Connect => dev.is_some_and(|d| d.connected),
            ActionKind::Disconnect => dev.is_none_or(|d| !d.connected),
            ActionKind::Pair => dev.is_some_and(|d| d.paired),
            ActionKind::Forget => dev.is_none(),
        }
    }

    fn start_action(&mut self, mac: String, kind: ActionKind) -> Task<Msg> {
        self.action_epoch += 1;
        let epoch = self.action_epoch;
        self.busy = Some(Busy { epoch, mac: mac.clone(), kind, settling: false });
        if self.error.as_ref().is_some_and(|e| e.mac == mac) {
            self.error = None;
        }
        cosmic::task::future(async move {
            let result = match kind {
                ActionKind::Connect => bluetooth::connect(&mac).await,
                ActionKind::Disconnect => bluetooth::disconnect(&mac).await,
                ActionKind::Pair => bluetooth::pair(&mac).await,
                ActionKind::Forget => bluetooth::forget(&mac).await,
            };
            Msg::ActionDone { epoch, mac, kind, result }
        })
    }

    fn section_counts(devices: &[Known]) -> (usize, usize) {
        let paired = devices.iter().filter(|d| d.paired).count();
        (paired, devices.len() - paired)
    }

    fn device_row<'a>(&'a self, look: &Look, dev: &'a Known) -> Element<'a, Msg> {
        let busy_kind = self.busy.as_ref().filter(|b| b.mac == dev.mac).map(|b| b.kind);
        let is_busy = busy_kind.is_some();
        let has_error = !is_busy && self.error.as_ref().is_some_and(|e| e.mac == dev.mac);
        let hovered = self.hovered.as_deref() == Some(dev.mac.as_str());
        let mac = dev.mac.clone();

        // LumeOS circular icon well (`.pop-well`): accent when connected, subtle neutral when off.
        let disc_bg = if dev.connected {
            look.accent
        } else if look.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.11)
        } else {
            Color::from_rgba(0.0, 0.0, 0.0, 0.08)
        };
        let icon_color = if dev.connected { Color::WHITE } else { look.fg };
        let disc = container(kit::icon(device_icon(&dev.icon), 14.5, icon_color))
            .width(28)
            .height(28)
            .center_x(28)
            .center_y(28)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(disc_bg.into()),
                border: Border { radius: 14.0.into(), ..Default::default() },
                ..Default::default()
            })));

        // Two-line LumeOS `.pop-row-main` matching `htmlBluetooth` (name + status underneath).
        let (sub_text, sub_color) = if let Some(kind) = busy_kind {
            (Some(kind.label()), look.fg_subtle)
        } else if has_error {
            (Some("Failed"), look.danger)
        } else if dev.connected {
            (Some("Connected"), look.fg_subtle)
        } else if dev.paired {
            (Some("Not Connected"), look.fg_subtle)
        } else {
            (Some("Available"), look.fg_subtle)
        };
        let mut label_lines: Vec<Element<'a, Msg>> = vec![
            text(dev.name.clone())
                .size(lume_ui::text::px(13.0))
                .font(cosmic::font::Font { weight: cosmic::iced::font::Weight::Medium, ..cosmic::font::default() })
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg))
                .into(),
        ];
        if let Some(sub) = sub_text {
            label_lines.push(
                text(sub)
                    .size(lume_ui::text::px(11.0))
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(sub_color))
                    .into(),
            );
        }
        let name = container(widget::column::with_children(label_lines).spacing(1))
            .width(Length::Fill)
            .clip(true);

        let mut trail: Vec<Element<'a, Msg>> = Vec::new();
        if busy_kind.is_some() {
            trail.push(spinner_svg(13.0, look.fg_subtle, self.spinner_phase));
        } else if dev.paired && hovered {
            // Hover-only forget button; rendered outside the main click area below.
        } else if dev.connected
            && let Some(bat) = dev.battery
        {
            let low = bat <= 15 && !dev.charging;
            let color = if low { look.danger } else { look.fg_subtle };
            trail.push(
                text(format!("{bat}%"))
                    .size(lume_ui::text::px(12.0))
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(color))
                    .into(),
            );
        }

        let mut main_items: Vec<Element<'a, Msg>> = vec![disc.into(), name.into()];
        if !trail.is_empty() {
            main_items.push(widget::row::with_children(trail).spacing(6).align_y(Alignment::Center).into());
        }

        let main_click = mouse_area(
            container(widget::row::with_children(main_items).spacing(10).align_y(Alignment::Center))
                .width(Length::Fill)
                .height(ROW_H)
                .align_y(Alignment::Center),
        )
        .interaction(mouse::Interaction::Pointer)
        .on_press(Msg::RowClicked(mac.clone()));

        let mut row_items: Vec<Element<'a, Msg>> = vec![main_click.into()];
        if dev.paired && hovered && !is_busy {
            let fg_subtle = look.fg_subtle;
            let fg = look.fg;
            let row_hover = look.card.row_hover;
            let row_pressed = look.card.row_pressed;
            let forget_btn = widget::button::custom(
                container(kit::icon("xmark", 12.0, fg_subtle))
                    .width(24)
                    .height(24)
                    .center_x(24)
                    .center_y(24),
            )
            .padding(0)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| icon_btn_style(None, fg_subtle)),
                disabled: Box::new(move |_| icon_btn_style(None, fg_subtle)),
                hovered: Box::new(move |_, _| icon_btn_style(Some(row_hover), fg)),
                pressed: Box::new(move |_, _| icon_btn_style(Some(row_pressed), fg)),
            })
            .on_press(Msg::AskForget { mac: dev.mac.clone(), name: dev.name.clone() });
            row_items.push(forget_btn.into());
        }

        let inner = container(widget::row::with_children(row_items).spacing(4).align_y(Alignment::Center))
            .width(Length::Fill)
            .height(ROW_H)
            .padding([0, 8])
            .align_y(Alignment::Center);

        // The veil is the row's own; the message is for the Forget button,
        // there only under the pointer.
        container(
            mouse_area(crate::hover::veil(inner, look.card.row_hover, 10.0))
                .on_enter(Msg::Hover(Some(mac)))
                .on_exit(Msg::Hover(None)),
        )
        .padding([0, 6])
        .into()
    }

    /// The approved panel: what is paired, what is found, and the settings.
    fn panel<'a>(&'a self, shared: &Shared<'a>, powered: bool) -> Element<'a, Msg> {
        let look = &shared.look;
        let power = switch(powered, Msg::TogglePower, *look).animated(shared.animations).view();
        let mut col = vec![kit::head(look, "Bluetooth", Some(power))];
        if powered {
            col.push(kit::rule(look));
            let (mine, others): (Vec<&Known>, Vec<&Known>) = self.devices.iter().partition(|d| d.paired);
            let mut list = vec![kit::heading(look, "My Devices".into(), None)];
            if mine.is_empty() {
                list.push(kit::note(look, "No paired devices".into()));
            }
            list.extend(mine.into_iter().map(|d| self.device(look, d)));
            list.push(kit::gap(6.0));
            let scan = button(if self.scanning { "Stop" } else { "Scan" }, *look).size(Size::Tiny).on_press(Msg::ToggleScan);
            let mut end: Vec<Element<'a, Msg>> = Vec::new();
            if self.scanning {
                end.push(spinner_svg(11.0, look.fg_subtle, self.spinner_phase));
            }
            end.push(scan.view());
            let end = widget::row::with_children(end).spacing(4).align_y(Alignment::Center);
            list.push(kit::heading(look, "Other Devices".into(), Some(end.into())));
            if others.is_empty() {
                let words = if self.scanning { "Searching…" } else { "Scan to find nearby devices" };
                list.push(kit::note(look, words.into()));
            }
            list.extend(others.into_iter().map(|d| self.device(look, d)));
            let scroller = fast_wheel(hover_gate(widget::column::with_children(list).width(Length::Fill)))
                .width(Length::Fill)
                .height(Length::Shrink)
                .step(WHEEL_STEP)
                .animations(shared.animations)
                .on_scroll(Msg::Scrolled);
            col.push(container(scroller).width(Length::Fill).max_height(MAX_LIST_H).into());
        }
        col.push(kit::rule(look));
        col.push(kit::row_item(look, None, "Bluetooth Settings…".into(), false, true, Msg::OpenSettings));
        let Some(target) = &self.forget_target else { return panel_column(col) };

        let name = target.shown();
        let words = format!("\"{name}\" will be unpaired. You'll have to pair it again to use it.");
        let ask = widget::column::with_children(vec![
            lume_ui::text::styled("Forget this device?", TextStyle::Body, true).class(cosmic::style::Text::Color(look.fg)).into(),
            lume_ui::text::styled(words, TextStyle::Subheadline, false).class(cosmic::style::Text::Color(look.fg_subtle)).into(),
            kit::gap(4.0),
            answers(
                8.0,
                button("Cancel", *look).strong().width(78).on_press(Msg::CancelForget),
                button("Forget", *look).strong().kind(Kind::Danger).width(78).on_press(Msg::ConfirmForget),
            ),
        ])
        .spacing(8);
        let ask = kit::ask(look, Self::WIDTH - 32.0, ask, Msg::CancelForget);
        asking(panel_column(col), MODAL_MIN_H, ask)
    }

    fn device<'a>(&'a self, look: &Look, dev: &'a Known) -> Element<'a, Msg> {
        let busy = self.busy.as_ref().filter(|b| b.mac == dev.mac).map(|b| b.kind);
        let failed = busy.is_none() && self.error.as_ref().is_some_and(|e| e.mac == dev.mac);
        let hovered = self.hovered.as_deref() == Some(dev.mac.as_str());
        let mark = kit::icon(device_icon(&dev.icon), 14.5, kit::disc_ink(look, dev.connected));
        let row = kit::disc_row(look, mark, dev.name.clone()).on(dev.connected).on_press_maybe(Some(Msg::RowClicked(dev.mac.clone())));
        let row = match busy {
            Some(kind) => row.detail(kind.label()),
            None if failed => row.wrong("Failed"),
            None if dev.connected => row.detail("Connected"),
            None if dev.paired => row.detail("Not Connected"),
            None => row.detail("Available"),
        };
        let row = if busy.is_some() {
            row.trailing(spinner_svg(13.0, look.fg_subtle, self.spinner_phase))
        } else if dev.paired && hovered {
            let ask = Msg::AskForget { mac: dev.mac.clone(), name: dev.name.clone() };
            row.trailing(quiet_button(look, "xmark", 12.0, 24.0, ask))
        } else if let Some(charge) = dev.battery.filter(|_| dev.connected) {
            let low = charge <= 15 && !dev.charging;
            let color = kit::row_ink(look, if low { look.danger } else { look.fg_subtle }, true);
            row.trailing(figures(format!("{charge}%"), TextStyle::Callout, false, color))
        } else {
            row
        };
        // The message is for the button that forgets it, there only under the pointer.
        mouse_area(row.view()).on_enter(Msg::Hover(Some(dev.mac.clone()))).on_exit(Msg::Hover(None)).into()
    }

    fn forget_modal<'a>(&'a self, look: &Look, target: &'a ForgetTarget) -> Element<'a, Msg> {
        let dialog_bg = Color { a: 1.0, ..look.card.bg };
        let dialog_edge = look.card.edge;
        let dialog_shadow = look.card.shadow;
        let fg = look.fg;
        let danger = look.danger;
        let on_danger = look.fg_on_accent;
        let cancel_bg = palette::over(dialog_bg, fg, if look.dark { 0.12 } else { 0.08 });
        let cancel_hover = palette::over(dialog_bg, fg, if look.dark { 0.18 } else { 0.13 });
        let cancel_pressed = palette::over(dialog_bg, fg, if look.dark { 0.24 } else { 0.18 });
        let danger_hover = palette::over(danger, on_danger, 0.08);
        // A press darkens the red in both modes.
        let danger_pressed = palette::over(danger, Color::BLACK, 0.14);

        let cancel_btn = widget::button::custom(
            container(
                text("Cancel")
                    .size(lume_ui::text::px(12.0))
                    .font(cosmic::font::semibold())
                    .class(cosmic::style::Text::Color(fg)),
            )
            .width(78)
            .height(30)
            .center_x(78)
            .center_y(30),
        )
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| modal_btn_style(cancel_bg, fg)),
            disabled: Box::new(move |_| modal_btn_style(cancel_bg, fg)),
            hovered: Box::new(move |_, _| modal_btn_style(cancel_hover, fg)),
            pressed: Box::new(move |_, _| modal_btn_style(cancel_pressed, fg)),
        })
        .on_press(Msg::CancelForget);

        let forget_btn = widget::button::custom(
            container(
                text("Forget")
                    .size(lume_ui::text::px(12.0))
                    .font(cosmic::font::semibold())
                    .class(cosmic::style::Text::Color(on_danger)),
            )
            .width(78)
            .height(30)
            .center_x(78)
            .center_y(30),
        )
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| modal_btn_style(danger, on_danger)),
            disabled: Box::new(move |_| modal_btn_style(danger, on_danger)),
            hovered: Box::new(move |_, _| modal_btn_style(danger_hover, on_danger)),
            pressed: Box::new(move |_, _| modal_btn_style(danger_pressed, on_danger)),
        })
        .on_press(Msg::ConfirmForget);

        let msg = format!("\"{}\" will be unpaired. You'll have to pair it again to use it.", target.shown());
        let body = widget::column::with_children(vec![
            text("Forget this device?")
                .size(lume_ui::text::px(13.0))
                .font(cosmic::font::semibold())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(fg))
                .into(),
            text(msg)
                .size(lume_ui::text::px(11.0))
                .class(cosmic::style::Text::Color(look.fg_subtle))
                .into(),
            kit::gap(4.0),
            container(
                widget::row::with_children(vec![cancel_btn.into(), forget_btn.into()])
                    .spacing(8)
                    .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .align_x(Alignment::End)
            .into(),
        ])
        .spacing(8);

        let dialog = mouse_area(
            container(body)
                .width(Self::WIDTH - 32.0)
                .padding(14)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(dialog_bg.into()),
                    border: Border {
                        radius: lume_ui::tokens::RADIUS_DIALOG.into(),
                        width: 1.0,
                        color: dialog_edge,
                    },
                    shadow: Shadow { color: dialog_shadow, offset: Vector::new(0.0, 11.0), blur_radius: 30.0 },
                    ..Default::default()
                }))),
        )
        .on_press(Msg::Noop);

        // Unpainted click-outside catcher (ConfirmDialog.qml does not dim behind the modal).
        mouse_area(
            container(dialog)
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        )
        .on_press(Msg::CancelForget)
        .into()
    }
}

impl Surface for Bluetooth {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_bluetooth_island";
    const WIDTH: f32 = 300.0;
    const SERVICES: &'static [&'static str] = &["bt"];

    fn on_warm(&mut self, _: &Shared) -> Task<Msg> {
        // One-shot initial snapshot of paired/known BlueZ devices; stream drops immediately (0% idle CPU).
        cosmic::iced::Task::future(async {
            use cosmic::iced::futures::StreamExt;
            let mut s = std::pin::pin!(bluetooth::watch_devices());
            tokio::time::timeout(std::time::Duration::from_secs(5), s.next())
                .await
                .ok()
                .flatten()
        })
        .then(|opt| match opt {
            Some(list) => Task::done(cosmic::Action::App(Msg::Devices(list))),
            None => Task::none(),
        })
    }

    fn on_open(&mut self, shared: &Shared, _: &Screen) -> Task<Msg> {
        self.hovered = None;
        self.forget_target = None;
        self.viewport = None;
        self.power_pending = None;
        self.animations = shared.animations;
        Task::none()
    }

    fn on_close(&mut self) {
        self.hovered = None;
        self.forget_target = None;
        if self.scanning {
            self.scanning = false;
            self.scan_epoch += 1;
        }
        bluetooth::cancel_discovery();
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx) -> Task<Msg> {
        match msg {
            Msg::Devices(list) => {
                let prev_counts = Self::section_counts(&self.devices);
                let next_counts = Self::section_counts(&list);
                self.devices = list;
                if prev_counts != next_counts {
                    cx.remeasure();
                }
                if let Some(ref hovered) = self.hovered
                    && !self.devices.iter().any(|d| d.mac == *hovered)
                {
                    self.hovered = None;
                }
                if let Some(ref b) = self.busy
                    && b.settling
                    && self.reached_target(&b.mac, b.kind)
                {
                    self.busy = None;
                }
            }
            Msg::TogglePower(on) => {
                self.power_pending = Some(on);
                if !on {
                    self.forget_target = None;
                    if self.scanning {
                        self.scanning = false;
                        self.scan_epoch += 1;
                    }
                }
                cx.remeasure();
                return cosmic::task::future(async move {
                    bluetooth::set_powered(on).await;
                    Msg::PowerDone
                });
            }
            Msg::PowerDone => {
                self.power_pending = None;
                cx.remeasure();
            }
            Msg::ToggleScan => {
                if self.scanning {
                    self.scanning = false;
                    self.scan_epoch += 1;
                    return run(bluetooth::stop_discovery());
                }
                if !self.powered(cx.shared) {
                    return Task::none();
                }
                self.scanning = true;
                self.scan_epoch += 1;
                let epoch = self.scan_epoch;
                return Task::batch([
                    cosmic::task::future(async move { Msg::ScanStarted(epoch, bluetooth::start_discovery().await) }),
                    cosmic::task::future(async move {
                        tokio::time::sleep(SCAN_TIMEOUT).await;
                        Msg::ScanExpired(epoch)
                    }),
                ]);
            }
            Msg::ScanStarted(epoch, result) => {
                if epoch == self.scan_epoch
                    && let Err(err) = result
                {
                    log::warn!("bluetooth scan failed: {err}");
                    self.scanning = false;
                }
            }
            Msg::ScanExpired(epoch) => {
                if epoch == self.scan_epoch && self.scanning {
                    self.scanning = false;
                    return run(bluetooth::stop_discovery());
                }
            }
            Msg::RowClicked(mac) => {
                if self.busy.as_ref().is_some_and(|b| b.mac == mac) {
                    let prev = self.busy.take();
                    self.action_epoch += 1;
                    if self.error.as_ref().is_some_and(|e| e.mac == mac) {
                        self.error = None;
                    }
                    if prev.is_some_and(|b| b.kind == ActionKind::Pair) {
                        return run(async move { bluetooth::cancel_pairing(&mac).await });
                    }
                    return Task::none();
                }
                if self.busy.is_some() {
                    return Task::none();
                }
                let Some(dev) = self.devices.iter().find(|d| d.mac == mac) else {
                    return Task::none();
                };
                let kind = if dev.connected {
                    ActionKind::Disconnect
                } else if dev.paired {
                    ActionKind::Connect
                } else {
                    ActionKind::Pair
                };
                return self.start_action(mac, kind);
            }
            Msg::ActionDone { epoch, mac, kind, result } => {
                if self.busy.as_ref().is_none_or(|b| b.epoch != epoch) {
                    return Task::none();
                }
                match result {
                    Err(err) => {
                        log::warn!("bluetooth {kind:?} ({mac}) failed: {err}");
                        self.busy = None;
                        self.error = Some(RowError { epoch, mac });
                        return cosmic::task::future(async move {
                            tokio::time::sleep(ERROR_CLEAR).await;
                            Msg::ClearError(epoch)
                        });
                    }
                    Ok(()) => {
                        if self.reached_target(&mac, kind) {
                            self.busy = None;
                        } else if let Some(b) = &mut self.busy {
                            b.settling = true;
                            return cosmic::task::future(async move {
                                tokio::time::sleep(SETTLE_TIMEOUT).await;
                                Msg::SettleTimeout(epoch)
                            });
                        }
                    }
                }
            }
            Msg::SettleTimeout(epoch) => {
                if self.busy.as_ref().is_some_and(|b| b.epoch == epoch && b.settling) {
                    self.busy = None;
                }
            }
            Msg::ClearError(epoch) => {
                if self.error.as_ref().is_some_and(|e| e.epoch == epoch) {
                    self.error = None;
                }
            }
            Msg::Hover(mac) => {
                self.hovered = mac;
            }
            Msg::AskForget { mac, name } => {
                if self.busy.is_some() {
                    return Task::none();
                }
                self.forget_target = Some(ForgetTarget { mac, name });
                self.hovered = None;
                cx.remeasure();
            }
            Msg::ConfirmForget => {
                if let Some(target) = self.forget_target.take() {
                    cx.remeasure();
                    return self.start_action(target.mac, ActionKind::Forget);
                }
            }
            Msg::CancelForget => {
                self.forget_target = None;
                cx.remeasure();
            }
            Msg::Scrolled(vp) => {
                self.viewport = Some(vp);
            }
            Msg::SpinnerTick => {
                self.spinner_phase = (self.spinner_phase + 1) % SPINNER_SPOKES;
            }
            Msg::OpenSettings => {
                self.scanning = false;
                self.scan_epoch += 1;
                self.forget_target = None;
                cx.close();
                shell::open_settings("bluetooth");
                return run(bluetooth::stop_discovery());
            }
            Msg::Noop => {}
        }
        Task::none()
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let powered = self.powered(shared);
        if kit::nevoa() {
            return self.panel(shared, powered);
        }
        let subtle_dim = palette::over(look.card.bg, look.fg_subtle, 0.8);

        let mut col: Vec<Element<'a, Msg>> = Vec::new();
        col.push(
            container(
                widget::row::with_children(vec![
                    container(kit::title("Bluetooth", look.fg)).width(Length::Fill).into(),
                    switch(powered, Msg::TogglePower, *look)
                        .compact()
                        .animated(shared.animations)
                        .view(),
                ])
                .align_y(Alignment::Center),
            )
            .padding([0, PAD as u16])
            .height(24)
            .align_y(Alignment::Center)
            .into(),
        );
        col.push(kit::gap(8.0));

        if powered {
            col.push(kit::divider(look));
            col.push(kit::gap(4.0));

            let paired: Vec<&Known> = self.devices.iter().filter(|d| d.paired).collect();
            let other: Vec<&Known> = self.devices.iter().filter(|d| !d.paired).collect();

            let mut list: Vec<Element<'a, Msg>> = Vec::new();
            list.push(
                container(
                    text("My Devices")
                        .size(lume_ui::text::px(11.0))
                        .font(cosmic::font::semibold())
                        .class(cosmic::style::Text::Color(look.fg_subtle)),
                )
                .padding([0, PAD as u16])
                .height(22)
                .align_y(Alignment::Center)
                .into(),
            );
            if paired.is_empty() {
                list.push(
                    container(text("No paired devices").size(lume_ui::text::px(11.0)).class(cosmic::style::Text::Color(subtle_dim)))
                        .padding([0, PAD as u16])
                        .height(24)
                        .align_y(Alignment::Center)
                        .into(),
                );
            } else {
                for dev in paired {
                    list.push(self.device_row(look, dev));
                }
            }

            list.push(kit::gap(6.0));

            // "Other Devices" header with live scan spinner + Scan/Stop toggle.
            let mut scan_ctrl: Vec<Element<'a, Msg>> = Vec::new();
            if self.scanning {
                scan_ctrl.push(spinner_svg(11.0, look.fg_subtle, self.spinner_phase));
            }
            scan_ctrl.push(
                mouse_area(
                    container(
                        text(if self.scanning { "Stop" } else { "Scan" })
                            .size(lume_ui::text::px(11.0))
                            .font(cosmic::font::semibold())
                            .class(cosmic::style::Text::Color(look.accent_text())),
                    )
                    .padding([2, 4]),
                )
                .interaction(mouse::Interaction::Pointer)
                .on_press(Msg::ToggleScan)
                .into(),
            );

            list.push(
                container(
                    widget::row::with_children(vec![
                        container(
                            text("Other Devices")
                                .size(lume_ui::text::px(11.0))
                                .font(cosmic::font::semibold())
                                .class(cosmic::style::Text::Color(look.fg_subtle)),
                        )
                        .width(Length::Fill)
                        .into(),
                        widget::row::with_children(scan_ctrl).spacing(4).align_y(Alignment::Center).into(),
                    ])
                    .align_y(Alignment::Center),
                )
                .padding([0, PAD as u16])
                .height(22)
                .align_y(Alignment::Center)
                .into(),
            );

            if other.is_empty() {
                let empty_label = if self.scanning { "Searching…" } else { "Scan to find nearby devices" };
                list.push(
                    container(text(empty_label).size(lume_ui::text::px(11.0)).class(cosmic::style::Text::Color(subtle_dim)))
                        .padding([0, PAD as u16])
                        .height(24)
                        .align_y(Alignment::Center)
                        .into(),
                );
            } else {
                for dev in other {
                    list.push(self.device_row(look, dev));
                }
            }

            let list_col = hover_gate(widget::column::with_children(list).width(Length::Fill));
            let scroller = fast_wheel(list_col)
                .width(Length::Fill)
                .height(Length::Shrink)
                .step(WHEEL_STEP)
                .animations(shared.animations)
                .on_scroll(Msg::Scrolled);
            col.push(container(scroller).width(Length::Fill).max_height(MAX_LIST_H).into());
        }

        col.push(kit::gap(4.0));
        col.push(kit::divider(look));
        col.push(kit::gap(4.0));
        col.push(kit::row_item(look, None, "Bluetooth Settings…".into(), false, true, Msg::OpenSettings));
        col.push(kit::gap(8.0));

        let base = container(
            widget::column::with_children(col).padding(Padding { top: PAD, bottom: 0.0, left: 0.0, right: 0.0 }),
        )
        .width(Length::Fill);

        if let Some(ref target) = self.forget_target {
            Stack::with_children(vec![at_least(MODAL_MIN_H, base.into()), self.forget_modal(look, target)])
                .width(Length::Fill)
                .into()
        } else {
            base.into()
        }
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if !open {
            return Subscription::none();
        }
        let watch = Subscription::run(watch_stream);
        if self.animations && (self.scanning || self.busy.is_some()) {
            Subscription::batch([watch, Subscription::run(spinner_stream)])
        } else {
            watch
        }
    }
}

fn watch_stream() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    use cosmic::iced::futures::StreamExt;
    bluetooth::watch_devices().map(Msg::Devices)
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

/// Maps a BlueZ `Icon` string to a bundled symbol in `assets/icons` (Bluetooth.qml `iconFor`).
fn device_icon(icon: &str) -> &'static str {
    let i = icon.to_ascii_lowercase();
    // Bluetooth.qml iconFor, in its order, drawn as SymbolicIcon.qml does
    // with macIcons on: its _macMap names in the SF-style set, Material else.
    if i.contains("keyboard") {
        "keyboard"
    } else if i.contains("mouse") {
        "mouse"
    } else if bluetooth::is_headset_icon(&i) {
        "airpods"
    } else if i.contains("audio") {
        "speaker"
    } else if i.contains("phone") {
        "device_phone_portrait"
    } else if i.contains("computer") || i.contains("laptop") {
        "laptop"
    } else {
        "bluetooth"
    }
}

/// A panel of the new look around its parts, as [`kit::column`] for what
/// borrows from its surface.
pub(super) fn panel_column<'a, M: 'a>(parts: Vec<Element<'a, M>>) -> Element<'a, M> {
    widget::column::with_children(parts)
        .padding(Padding { top: PAD, bottom: 6.0, left: 0.0, right: 0.0 })
        .width(Length::Fill)
        .into()
}

/// `panel` under what it asks ([`kit::ask`]), at least `room` tall.
pub(super) fn asking<'a, M: 'a>(panel: Element<'a, M>, room: f32, ask: Element<'a, M>) -> Element<'a, M> {
    Stack::with_children(vec![at_least(room, panel), ask]).width(Length::Fill).into()
}

/// `panel`, at least `height` tall at the usual letter, and more with a bigger one.
/// `Row::push` drops a child with no width, and the strut is one: `from_vec` keeps it.
pub(super) fn at_least<'a, M: 'a>(height: f32, panel: Element<'a, M>) -> Element<'a, M> {
    let strut = widget::Space::new().width(0).height(lume_ui::text::px(height).max(height));
    cosmic::iced::widget::Row::from_vec(vec![strut.into(), panel]).width(Length::Fill).into()
}

/// The two buttons of what a panel asks, at its right.
pub(super) fn answers<'a, M: Clone + 'static>(gap: f32, no: Button<'a, M>, yes: Button<'a, M>) -> Element<'a, M> {
    let row = widget::row::with_children(vec![no.view(), yes.view()]).spacing(gap);
    container(row).width(Length::Fill).align_x(Alignment::End).into()
}

/// A symbol that is pressed, `side` across, with a plate only under the pointer.
pub(super) fn quiet_button<'a, M: Clone + 'static>(look: &Look, name: &'static str, size: f32, side: f32, on_press: M) -> Element<'a, M> {
    let radius = lume_ui::tokens::now().control.radius_small;
    let button = widget::button::custom(container(kit::icon(name, size, look.fg_subtle)).center(side))
        .padding(0)
        .class(kit::bare_button(look.fg_subtle, radius))
        .on_press(on_press);
    crate::hover::veil(button, look.control.hover, radius).pressed(look.control.pressed).into()
}

/// A number that changes, in figures of one width.
pub(super) fn figures<'a, M: 'a>(s: String, style: TextStyle, strong: bool, color: Color) -> Element<'a, M> {
    let font = if strong { style.font_emphasized() } else { style.font() };
    lume_ui::text::styled(s, style, strong)
        .font(lume_ui::text::tabular(font))
        .wrapping(Wrapping::None)
        .class(cosmic::style::Text::Color(color))
        .into()
}

/// 8-spoke macOS-style activity indicator (Spinner.qml).
pub(super) fn spinner_svg<'a, M: 'a>(size: f32, color: Color, phase: u8) -> Element<'a, M> {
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
    let doc = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" viewBox="0 0 {size} {size}">{body}</svg>"#);
    svg(svg::Handle::from_memory(doc.into_bytes())).width(size).height(size).into()
}

fn icon_btn_style(bg: Option<Color>, color: Color) -> widget::button::Style {
    let mut s = widget::button::Style::new();
    s.background = bg.map(Background::Color);
    s.border_radius = 6.0.into();
    s.text_color = Some(color);
    s.icon_color = Some(color);
    s
}

fn modal_btn_style(bg: Color, fg: Color) -> widget::button::Style {
    let mut s = widget::button::Style::new();
    s.background = Some(Background::Color(bg));
    s.border_radius = lume_ui::tokens::RADIUS_CTL.into();
    s.text_color = Some(fg);
    s.icon_color = Some(fg);
    s
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// The height of the open `surface`, and that of what it asks over its panel.
    pub(crate) fn heights<S: Surface>(surface: &S) -> (f32, f32) {
        use cosmic::iced::Size;
        use cosmic::iced::core::{layout, renderer::Headless, widget::Tree};
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer");
        let (sv, media) = (super::super::Services::default(), Default::default());
        let shared = Shared { look: Look::current(), animations: false, config: Default::default(), sv: &sv, media: &media };
        let mut drawn = surface.view(&shared);
        let mut tree = Tree::new(&drawn);
        let node = drawn.as_widget_mut().layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, Size::new(S::WIDTH, S::MAX_HEIGHT)));
        let asked = node.children().get(1).and_then(|ask| ask.children().first()).map_or(0.0, |sheet| sheet.size().height);
        (node.size().height, asked)
    }

    #[test]
    fn a_long_name_is_cut_where_a_letter_ends() {
        let shown = |name: &str| ForgetTarget { mac: String::new(), name: name.into() }.shown().into_owned();
        assert_eq!(shown("Desk Keyboard"), "Desk Keyboard");
        assert_eq!(shown(&"é".repeat(48)), "é".repeat(48));
        assert_eq!(shown(&"é".repeat(49)), "é".repeat(47) + "…");
    }

    /// With the longest name BlueZ takes, and with the letter at 18 too. The scale is the
    /// whole process's: that one runs in its own.
    #[test]
    fn forgetting_a_device_has_its_room_over_a_short_list() {
        const BIG: &str = "LUME_TEST_LETTER_18";
        let big = std::env::var_os(BIG).is_some();
        if big {
            lume_ui::text::set_scale(18.0 / 13.0);
        }
        for name in ["Desk Keyboard".to_owned(), "Harbor ".repeat(35), "W".repeat(248)] {
            let target = ForgetTarget { mac: "02:00:00:00:00:02".into(), name };
            let bt = Bluetooth { power_pending: Some(true), forget_target: Some(target), ..Bluetooth::default() };
            let (panel, asked) = heights(&bt);
            assert!((panel - lume_ui::text::px(MODAL_MIN_H)).abs() < 1.0, "{panel}");
            assert!(asked > 100.0 && asked < panel, "{asked} in {panel}");
        }
        if !big {
            let module = module_path!().split_once("::").expect("the crate's name first").1;
            let here = format!("{module}::forgetting_a_device_has_its_room_over_a_short_list");
            let child = std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", &here]).env(BIG, "1").output().unwrap();
            let said = String::from_utf8_lossy(&child.stdout);
            assert!(child.status.success() && said.contains("1 passed"), "{said}");
        }
    }
}
