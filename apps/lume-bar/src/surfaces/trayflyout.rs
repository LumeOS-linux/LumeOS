//! Overflow grid popover for the system tray (`SysTray.qml` `flyout`).
//!
//! Opens centered under the tray chevron whenever the tray is collapsed
//! (either automatically due to bar overflow or manually by the user). Renders
//! up to 4 columns of pre-resolved icon handles passed from the bar — never
//! resolves icons in `view` — and forwards left, middle, and right clicks back
//! to the bar over a passive channel.

use std::rc::Rc;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::core::widget::Id as WidgetId;
use cosmic::iced::{
    Alignment, Background, Border, ContentFit, Event as IcedEvent, Length, Subscription, event, keyboard, mouse,
};
use cosmic::widget::{self, container, image, mouse_area, svg};
use lume_ui::palette::over;
use lume_ui::tokens::RADIUS_CTL;

use super::kit;
use super::{Cx, Event, Request, Screen, Shared, Surface, SurfaceMsg};
use crate::{Look, Message, right};

/// Maximum grid columns (`SysTray.qml` `flyout.cols`).
const MAX_COLS: usize = 4;
/// Square cell dimension (`SysTray.qml` `flyout.cell`).
const CELL: f32 = 34.0;
/// Inner card padding (`SysTray.qml` `flyout.pad`).
const PAD: f32 = 8.0;
/// Card width for a 4-column grid: `4 * 34 + 2 * 8 = 152` px.
const CARD_W: f32 = MAX_COLS as f32 * CELL + 2.0 * PAD;

/// A tray icon handle already resolved by the bar (never resolved in `view`).
#[derive(Debug, Clone)]
pub enum TrayIcon {
    Svg { handle: svg::Handle, size: f32, monochrome: bool },
    Raster(image::Handle),
    Fallback,
}

/// One cell in the tray flyout (Mouseless or an SNI item).
#[derive(Debug, Clone)]
pub struct Entry {
    /// Index in `sv.tray.items`, or [`right::MOUSELESS_SEG`] for Mouseless.
    pub index: usize,
    pub icon: TrayIcon,
}

/// Click action emitted from the flyout to the topbar.
#[derive(Debug, Clone, Copy)]
pub enum Action {
    /// Left click: activate/raise the app (or open its menu if `only_menu`).
    Activate(usize),
    /// Middle click: SNI `SecondaryActivate`.
    Middle(usize),
    /// Right click: open `trayquit` anchored under the chevron.
    Quit(usize),
}

/// Hands a click to the topbar's own tray logic (sent after the update).
fn emit_action(cx: &mut Cx, action: Action) {
    cx.send(Message::Topbar(crate::topbar::Msg::TrayFlyoutAction(action)));
}

#[derive(Debug, Clone)]
pub enum Msg {
    /// Replaces the displayed tray entries with pre-resolved bar handles.
    SetItems(Vec<Entry>),
    /// Pointer entered a grid cell (`Some(slot)`) or left (`None`).
    Hover(Option<usize>),
    /// Pointer left a specific grid cell.
    HoverExit(usize),
    /// Left click on a tray entry.
    Activate(usize),
    /// Middle click on a tray entry.
    Middle(usize),
    /// Right click on a tray entry.
    Quit(usize),
    /// Dismisses the flyout (Escape).
    Close,
}

#[derive(Default)]
pub struct TrayFlyout {
    entries: Vec<Entry>,
    hovered: Option<usize>,
}

impl Surface for TrayFlyout {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_tray_flyout";
    const WIDTH: f32 = CARD_W;
    const MAX_HEIGHT: f32 = 400.0;

    fn on_open(&mut self, _shared: &Shared, _screen: &Screen) -> Task<Msg> {
        self.hovered = None;
        Task::none()
    }

    fn on_close(&mut self) {
        self.hovered = None;
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx) -> Task<Msg> {
        match msg {
            Msg::SetItems(entries) => {
                self.entries = entries;
                if self.hovered.is_some_and(|i| i >= self.entries.len()) {
                    self.hovered = None;
                }
                if self.entries.is_empty() {
                    cx.close();
                } else {
                    cx.remeasure();
                }
            }
            Msg::Hover(slot) => self.hovered = slot,
            Msg::HoverExit(slot) => {
                if self.hovered == Some(slot) {
                    self.hovered = None;
                }
            }
            Msg::Activate(index) => {
                cx.close();
                emit_action(cx, Action::Activate(index));
            }
            Msg::Middle(index) => {
                cx.close();
                emit_action(cx, Action::Middle(index));
            }
            Msg::Quit(index) => {
                cx.close();
                emit_action(cx, Action::Quit(index));
            }
            Msg::Close => cx.close(),
        }
        Task::none()
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        if self.entries.is_empty() {
            return container(widget::Space::new().width(CELL).height(CELL))
                .padding(PAD)
                .width(Length::Fill)
                .center_x(Length::Fill)
                .into();
        }

        let single_short_row = self.entries.len() < MAX_COLS;
        let mut rows: Vec<Element<'a, Msg>> = Vec::with_capacity(self.entries.len().div_ceil(MAX_COLS));
        for (row_idx, chunk) in self.entries.chunks(MAX_COLS).enumerate() {
            let cells: Vec<Element<'a, Msg>> = chunk
                .iter()
                .enumerate()
                .map(|(col_idx, entry)| {
                    let slot = row_idx * MAX_COLS + col_idx;
                    cell_view(look, entry, slot, self.hovered == Some(slot))
                })
                .collect();
            let line = widget::row::with_children(cells).align_y(Alignment::Center);
            if single_short_row {
                rows.push(container(line).width(Length::Fill).center_x(Length::Fill).into());
            } else {
                rows.push(line.into());
            }
        }

        widget::column::with_children(rows)
            .padding(PAD)
            .width(Length::Fill)
            .into()
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if !open {
            return Subscription::none();
        }
        event::listen_with(|ev, _, _| match ev {
            IcedEvent::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Named(keyboard::key::Named::Escape),
                ..
            }) => Some(Msg::Close),
            _ => None,
        })
    }
}

/// Updates the flyout's pre-resolved entries and toggles it under `anchor`.
pub fn toggle_task(entries: Vec<Entry>, anchor: WidgetId) -> Task<Message> {
    if entries.is_empty() {
        return close_task();
    }
    sync_task(entries).chain(Task::done(cosmic::Action::App(Message::Surfaces(Event::Request(
        Request::Toggle("trayflyout", Some(anchor)),
    )))))
}

/// Pushes updated pre-resolved entries into the flyout without opening it.
pub fn sync_task(entries: Vec<Entry>) -> Task<Message> {
    Task::done(cosmic::Action::App(Message::Surfaces(Event::Msg(SurfaceMsg::trayflyout(
        Msg::SetItems(entries),
    )))))
}

/// Closes the flyout if open.
pub fn close_task() -> Task<Message> {
    Task::done(cosmic::Action::App(Message::Surfaces(Event::Request(Request::Close("trayflyout")))))
}

fn cell_view<'a>(look: &Look, entry: &'a Entry, slot: usize, hovered: bool) -> Element<'a, Msg> {
    let hover_bg = over(look.card.bg, look.fg, 0.08);
    let icon = render_icon(&entry.icon, look);
    let inner = container(icon)
        .width(CELL - 2.0)
        .height(CELL - 2.0)
        .center_x(CELL - 2.0)
        .center_y(CELL - 2.0)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: hovered.then_some(Background::Color(hover_bg)),
            border: Border { radius: RADIUS_CTL.into(), ..Default::default() },
            ..Default::default()
        })));
    let cell = container(inner)
        .width(CELL)
        .height(CELL)
        .center_x(CELL)
        .center_y(CELL);

    let mut area = mouse_area(cell)
        .interaction(mouse::Interaction::Pointer)
        .on_enter(Msg::Hover(Some(slot)))
        .on_exit(Msg::HoverExit(slot))
        // On release, never on press: the flyout closes on these, and a
        // surface going with a button held leaves Hyprland's pointer stuck.
        .on_release(Msg::Activate(entry.index))
        .on_right_release(Msg::Quit(entry.index));
    if entry.index != right::MOUSELESS_SEG {
        area = area.on_middle_release(Msg::Middle(entry.index));
    }
    area.into()
}

fn render_icon<'a>(icon: &'a TrayIcon, look: &Look) -> Element<'a, Msg> {
    match icon {
        TrayIcon::Svg { handle, size, monochrome: true } => {
            let fg = look.fg;
            svg(handle.clone())
                .width(*size)
                .height(*size)
                .content_fit(ContentFit::Contain)
                .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(fg) })))
                .into()
        }
        TrayIcon::Svg { handle, size, monochrome: false } => {
            svg(handle.clone()).width(*size).height(*size).content_fit(ContentFit::Contain).into()
        }
        TrayIcon::Raster(handle) => {
            image(handle.clone()).width(18).height(18).content_fit(ContentFit::Contain).into()
        }
        TrayIcon::Fallback => kit::icon("xmark", 12.0, look.fg_subtle),
    }
}
