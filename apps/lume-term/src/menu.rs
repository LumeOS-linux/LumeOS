// SPDX-License-Identifier: GPL-3.0-only
//! Unified header `⋯` action menu in authentic macOS Tahoe (`NSMenu`) style:
//! compact 26 px rows with aligned symbolic SF icons, native accent blue hover,
//! shortcuts spelled out (`Ctrl+Shift+T`), recessed Appearance segmented control
//! (`Auto | Light | Dark`), inline Zoom pill (`− | 100% | +` with reset), and
//! top-right anchored macOS open/dissolve motion.

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer;
use cosmic::iced::advanced::widget::{Tree, Widget};
use cosmic::iced::advanced::{Clipboard, Shell};
use cosmic::iced::keyboard::{Event as KeyEvent, Key, Modifiers, key::Named};
use cosmic::iced::platform_specific::shell::commands::motion::{self, Look as SurfaceLook, Motion};
use cosmic::iced::{
    self, Alignment, Background, Border, Color, Event, Length, Padding, Point, Rectangle, Shadow, Size, Vector, mouse,
    touch, window,
};
use cosmic::widget::{self, icon, pane_grid};
use cosmic_term::config::AppTheme;
use cosmic_term::shortcuts::{self, KeyBindAction};

use crate::{lume, nevoa};
use crate::prefs::{self, Page, PrefsMsg};
use crate::{App, Message};

pub const OPEN_MS: u64 = 145;
pub const CLOSE_MS: u64 = 110;

/// How the menu is but in the set `nevoa`, whose own are in [`nevoa`].
const HOJE_W: f32 = 250.0;
const ROW_H: f32 = 26.0;
const ROW_RADIUS: f32 = 7.0;
const CARD_RIGHT_MARGIN: f32 = 12.0;
/// Top of the `xdg_popup` surface in main-window logical coordinates.
/// A multiple of 4 so the compositor places the popup on an exact physical
/// pixel boundary at 1.0, 1.25, 1.5 and 2.0 scale, matching the in-window
/// subpixel phase of the menu card.
const SURF_TOP: i32 = 8;

fn menu_w(shape: Shape) -> f32 {
    if nevoa::on() { nevoa::MENU_W + f32::from(shape.wider) } else { HOJE_W }
}

/// The card's top, from the window's.
fn card_top() -> f32 {
    if nevoa::on() { nevoa::menu_y() } else { lume::HEADER_UNIFIED_H + 4.0 }
}

fn shadow_pad_l() -> f32 {
    if nevoa::on() { nevoa::MENU_PAD_X } else { 38.0 }
}

/// At the card's right: up to the window's edge, and in the set `nevoa` as much
/// as at its left, so that the shadow goes on over what is beside the window.
fn shadow_pad_r() -> f32 {
    if nevoa::on() { nevoa::MENU_PAD_X } else { CARD_RIGHT_MARGIN }
}

/// How far past the window's edge the popup's surface goes.
fn past_window() -> i32 {
    (shadow_pad_r() - CARD_RIGHT_MARGIN) as i32
}

fn shadow_pad_b() -> f32 {
    if nevoa::on() { nevoa::MENU_PAD_B } else { 52.0 }
}

fn max_pad_t() -> f32 {
    (card_top() + 1.0) - SURF_TOP as f32
}

/// Transparent margin around the menu card inside its own `xdg_popup` surface
/// so the shadow (`blur_radius: 34`, `offset: (0, 14)`) and opening motion
/// never clip. Width matches `38 + 250 + 12 = 300`, a multiple of 4 so
/// physical widths are exact integers at 1.0, 1.25, 1.5 and 2.0 scale.
fn surf_w(shape: Shape) -> u32 {
    (shadow_pad_l() + menu_w(shape) + shadow_pad_r()) as u32
}

/// What is along the main window's edge, for the popup to be placed by.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Edge {
    maximized: bool,
    /// How far in the content starts: `libcosmic`'s frame, where it has one.
    inset: f32,
}

impl Edge {
    fn of(window: &cosmic::core::Window) -> Self {
        Self { maximized: window.is_maximized, inset: f32::from(window.frame_width()) }
    }
}

/// Logical thickness of the compositor's focus border on unmaximized windows
/// (`lume-comp`: `(2.0 * scale).ceil()` -> 2 logical px). Stopping the popup's
/// right edge before this strip clips the right tail of the card shadow right
/// at the focus border so the popup never darkens the focus ring.
const FOCUS_BORDER_INSET: i32 = 2;

fn focus_border_inset(maximized: bool) -> i32 {
    if maximized { 0 } else { FOCUS_BORDER_INSET }
}

/// Popup placement in main-window coordinates and the matching inner padding
/// that puts the menu card on the exact same logical coordinate and physical
/// subpixel phase as the in-window menu.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PopupPlacement {
    pub surf_right: i32,
    pub surf_top: i32,
    pub pad_l: f32,
    pub pad_r: f32,
    pub pad_t: f32,
}

pub(crate) fn popup_placement(win_size: Size, shape: Shape, edge: Edge) -> PopupPlacement {
    let inset = edge.inset;
    let right_clip = focus_border_inset(edge.maximized);
    // Keep `surf_right` (and therefore `surf_left = surf_right - surf_w()`)
    // even so `surf_left * scale` lands on an exact physical pixel at 1.5x,
    // stopping before the compositor's focus border on unmaximized windows so
    // the card's shadow never overlaps the focus ring.
    // Where the shadow goes past the window it goes over the ring too, and the
    // surface is counted from the same edge.
    let in_window = surf_w(shape) as i32 - past_window();
    let surf_left = ((win_size.width.floor() as i32 - right_clip) & !1).max(in_window) - in_window;
    let surf_right = surf_left + surf_w(shape) as i32;
    let card_left = (win_size.width - inset - CARD_RIGHT_MARGIN - menu_w(shape)).max(surf_left as f32);
    let pad_l = (card_left - surf_left as f32).clamp(0.0, surf_w(shape) as f32 - menu_w(shape));
    let pad_r = (surf_w(shape) as f32 - pad_l - menu_w(shape)).max(0.0);
    let pad_t = (card_top() + inset - SURF_TOP as f32).max(0.0);
    PopupPlacement { surf_right, surf_top: SURF_TOP, pad_l, pad_r, pad_t }
}

/// Exact logical height of the menu card for `shape`, taking the
/// active UI text scale (`Style::Subheadline`) into account.
pub(crate) fn card_height(shape: Shape) -> f32 {
    if nevoa::on() {
        return nevoa::menu_height(shape);
    }
    let sub_lh = lume_ui::text::Style::Subheadline.line_height();
    // Container padding (5 + 5 = 10) + 4 top rows (104) + divider (9) +
    // "Appearance" label (2 + 3 + sub_lh) + segmented control (30) +
    // zoom row (30) + divider (9) + 2 bottom rows (52) + 10 gaps (10)
    // = 259 + sub_lh. Multi-pane adds 2 rows (52) + 2 gaps (2) = +54.
    let base = if shape.panes { 313.0 } else { 259.0 };
    base + sub_lh
}

/// Logical `(width, height)` of the `xdg_popup` surface, both multiples of 4.
pub(crate) fn popup_surface_size(shape: Shape) -> (u32, u32) {
    let raw_h = (max_pad_t() + card_height(shape) + shadow_pad_b()).ceil() as u32;
    let h = raw_h.div_ceil(4) * 4;
    (surf_w(shape), h)
}

/// Builds the `xdg_positioner` anchoring the menu popup to the top-right of the
/// main window, stopping before the focus border when unmaximized.
pub(crate) fn popup_positioner(
    win_size: Size,
    shape: Shape,
    edge: Edge,
) -> cosmic::iced::platform_specific::runtime::wayland::popup::SctkPositioner {
    use cosmic::cctk::sctk::reexports::protocols::xdg::shell::client::xdg_positioner::{Anchor, Gravity};
    use cosmic::iced::platform_specific::runtime::wayland::popup::SctkPositioner;

    let (w, h) = popup_surface_size(shape);
    let wf = w as f32;
    let hf = h as f32;
    let place = popup_placement(win_size, shape, edge);
    // The anchor stays in the window, maximized too: the compositor looks for
    // the popup's screen at it. The rest of the way is the offset's.
    let anchor_x = (place.surf_right - past_window()).min(win_size.width.floor() as i32 - 1).max(0);
    // SlideY (2) | FlipY (8) = 10: preserve horizontal alignment in tiled
    // windows while still preventing the menu from going off-screen vertically.
    SctkPositioner {
        size: Some((w, h)),
        size_limits: iced::Limits::NONE.min_width(wf).max_width(wf).min_height(hf).max_height(hf),
        anchor_rect: Rectangle { x: anchor_x, y: place.surf_top, width: 1, height: 1 },
        anchor: Anchor::TopLeft,
        gravity: Gravity::BottomLeft,
        offset: (place.surf_right - anchor_x, 0),
        constraint_adjustment: 10,
        reactive: true,
    }
}

pub(crate) fn popup_card_zone(win_size: Size, shape: Shape, edge: Edge) -> Rectangle {
    let place = popup_placement(win_size, shape, edge);
    Rectangle::new(Point::new(place.pad_l, place.pad_t), Size::new(menu_w(shape), card_height(shape).ceil()))
}

/// Builds `SctkPopupSettings` anchoring the menu card at the exact position it
/// had in the window (`right = 12 + inset`, `top = HEADER_UNIFIED_H + 4 + inset`).
///
/// Uses `grab: false` so clicks outside / on `⋯` drive the 110 ms close
/// dissolve instead of an instant compositor dismiss, and restricts
/// `input_zone` to the card rectangle so the transparent shadow margins stay
/// click-through (never intercepting clicks on `⋯` or the window behind).
pub(crate) fn popup_settings(
    parent: window::Id,
    popup_id: window::Id,
    win_size: Size,
    shape: Shape,
    edge: Edge,
) -> cosmic::iced::platform_specific::runtime::wayland::popup::SctkPopupSettings {
    use cosmic::iced::platform_specific::runtime::wayland::popup::SctkPopupSettings;

    let positioner = popup_positioner(win_size, shape, edge);
    let card_zone = popup_card_zone(win_size, shape, edge);
    SctkPopupSettings {
        parent,
        id: popup_id,
        positioner,
        parent_size: None,
        grab: false,
        close_with_children: false,
        input_zone: Some(vec![card_zone]),
    }
}

/// Builds the `xdg_popup.reposition` task for an already-open menu popup when
/// the parent window changes size or maximize state.
pub(crate) fn reposition_popup_task(
    popup_id: window::Id,
    win_size: Size,
    shape: Shape,
    edge: Edge,
) -> Task<Message> {
    let positioner = popup_positioner(win_size, shape, edge);
    cosmic::iced::platform_specific::shell::commands::popup::reposition(popup_id, positioner)
}

/// Keyboard navigation actions inside the `⋯` menu popup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuNav {
    Next,
    Prev,
    Down,
    Up,
    Left,
    Right,
    Home,
    End,
    Activate,
}

/// What some of the menu's rows are there for, and so how tall it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Shape {
    /// There are several panes.
    pub panes: bool,
    /// The pane in use has several tabs. Only told in the set `nevoa`: the
    /// other's menu has no row for them.
    pub tabs: bool,
    /// How much wider than it is made the menu is, for its longest row in
    /// large letters: a multiple of 4 ([`nevoa::menu_wider`]).
    pub wider: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MenuItem {
    TabNew,
    TabClose,
    SplitVertical,
    SplitHorizontal,
    Find,
    PaneToggleMaximized,
    PaneClose,
    Theme(AppTheme),
    Zoom(i8),
    Prefs,
    Shortcuts,
}

impl MenuItem {
    pub(crate) fn message(self) -> Message {
        match self {
            Self::TabNew => Message::FromMenu(Box::new(Message::TabNew)),
            Self::SplitVertical => Message::FromMenu(Box::new(Message::PaneSplit(pane_grid::Axis::Vertical))),
            Self::SplitHorizontal => Message::FromMenu(Box::new(Message::PaneSplit(pane_grid::Axis::Horizontal))),
            Self::Find => Message::FromMenu(Box::new(Message::Find(true))),
            Self::PaneToggleMaximized => Message::FromMenu(Box::new(Message::PaneToggleMaximized)),
            Self::TabClose => Message::FromMenu(Box::new(Message::TabClose(None))),
            Self::PaneClose if nevoa::on() => Message::FromMenu(Box::new(Message::PaneClose)),
            Self::PaneClose => Message::FromMenu(Box::new(Message::TabClose(None))),
            Self::Theme(theme) => Message::Prefs(PrefsMsg::AppTheme(theme)),
            Self::Zoom(step) => Message::Zoom(step),
            Self::Prefs => Message::FromMenu(Box::new(Message::PrefsOpen)),
            Self::Shortcuts => Message::FromMenu(Box::new(Message::Prefs(PrefsMsg::Page(Page::Shortcuts)))),
        }
    }
}

/// Where `item`, the row the pointer is on, is of what the keyboard goes by.
fn place_of(item: Option<MenuItem>, shape: Shape) -> Option<usize> {
    item.and_then(|item| menu_items(shape).iter().position(|of| *of == item))
}

/// What Enter presses.
fn pressed(focus: Option<usize>, shape: Shape) -> Option<MenuItem> {
    focus.and_then(|at| menu_items(shape).get(at).copied())
}

fn menu_items(shape: Shape) -> Vec<MenuItem> {
    let mut items = vec![MenuItem::TabNew, MenuItem::SplitVertical, MenuItem::SplitHorizontal, MenuItem::Find];
    if shape.panes {
        items.push(MenuItem::PaneToggleMaximized);
    }
    if shape.tabs {
        items.push(MenuItem::TabClose);
    }
    if shape.panes {
        items.push(MenuItem::PaneClose);
    }
    items.extend([
        MenuItem::Theme(AppTheme::System),
        MenuItem::Theme(AppTheme::Light),
        MenuItem::Theme(AppTheme::Dark),
        MenuItem::Zoom(-1),
        MenuItem::Zoom(0),
        MenuItem::Zoom(1),
        MenuItem::Prefs,
        MenuItem::Shortcuts,
    ]);
    items
}

fn menu_row_groups(items: &[MenuItem], active_theme: AppTheme) -> Vec<(usize, usize, usize)> {
    // Each entry is `(start_idx, end_idx_exclusive, default_idx)` for one visual row.
    let mut groups = Vec::with_capacity(items.len());
    let mut i = 0;
    while i < items.len() {
        match items[i] {
            MenuItem::Theme(_) => {
                let start = i;
                while i < items.len() && matches!(items[i], MenuItem::Theme(_)) {
                    i += 1;
                }
                let def = (start..i).find(|&idx| items[idx] == MenuItem::Theme(active_theme)).unwrap_or(start);
                groups.push((start, i, def));
            }
            MenuItem::Zoom(_) => {
                let start = i;
                while i < items.len() && matches!(items[i], MenuItem::Zoom(_)) {
                    i += 1;
                }
                let def = (start..i).find(|&idx| items[idx] == MenuItem::Zoom(0)).unwrap_or(start);
                groups.push((start, i, def));
            }
            _ => {
                groups.push((i, i + 1, i));
                i += 1;
            }
        }
    }
    groups
}

/// Maps a keyboard press while the menu is open to a menu navigation action.
pub(crate) fn menu_nav_key(key: &Key, modifiers: Modifiers) -> Option<MenuNav> {
    if modifiers.control() || modifiers.alt() || modifiers.logo() {
        return None;
    }
    match key {
        Key::Named(Named::Tab) => Some(if modifiers.shift() { MenuNav::Prev } else { MenuNav::Next }),
        Key::Named(Named::ArrowDown) => Some(MenuNav::Down),
        Key::Named(Named::ArrowUp) => Some(MenuNav::Up),
        Key::Named(Named::ArrowLeft) => Some(MenuNav::Left),
        Key::Named(Named::ArrowRight) => Some(MenuNav::Right),
        Key::Named(Named::Home) => Some(MenuNav::Home),
        Key::Named(Named::End) => Some(MenuNav::End),
        Key::Named(Named::Enter) => Some(MenuNav::Activate),
        Key::Character(s) if s.as_str() == " " => Some(MenuNav::Activate),
        _ => None,
    }
}

fn step_menu_focus(current: Option<usize>, nav: MenuNav, shape: Shape, active_theme: AppTheme) -> Option<usize> {
    let items = menu_items(shape);
    let len = items.len();
    if len == 0 {
        return None;
    }
    let cur = current.filter(|&i| i < len);
    match nav {
        MenuNav::Next => Some(cur.map_or(0, |i| (i + 1) % len)),
        MenuNav::Prev => Some(cur.map_or(len - 1, |i| (i + len - 1) % len)),
        MenuNav::Home => Some(0),
        MenuNav::End => Some(len - 1),
        MenuNav::Down => {
            let groups = menu_row_groups(&items, active_theme);
            let Some(i) = cur else {
                return Some(0);
            };
            let g = groups.iter().position(|&(s, e, _)| i >= s && i < e).unwrap_or(0);
            Some(groups[(g + 1) % groups.len()].2)
        }
        MenuNav::Up => {
            let groups = menu_row_groups(&items, active_theme);
            let Some(i) = cur else {
                return Some(len - 1);
            };
            let g = groups.iter().position(|&(s, e, _)| i >= s && i < e).unwrap_or(0);
            Some(groups[(g + groups.len() - 1) % groups.len()].2)
        }
        MenuNav::Right => {
            let i = cur?;
            let groups = menu_row_groups(&items, active_theme);
            let &(s, e, _) = groups.iter().find(|&&(s, e, _)| i >= s && i < e)?;
            if e - s > 1 { Some(s + (i - s + 1) % (e - s)) } else { Some(i) }
        }
        MenuNav::Left => {
            let i = cur?;
            let groups = menu_row_groups(&items, active_theme);
            let &(s, e, _) = groups.iter().find(|&&(s, e, _)| i >= s && i < e)?;
            if e - s > 1 { Some(s + (i - s + (e - s) - 1) % (e - s)) } else { Some(i) }
        }
        MenuNav::Activate => cur,
    }
}

/// True for a plain `Escape` key press (no Ctrl/Alt/Super).
fn is_menu_escape(key: &Key, modifiers: Modifiers) -> bool {
    !modifiers.control()
        && !modifiers.alt()
        && !modifiers.logo()
        && matches!(key, Key::Named(Named::Escape))
}

struct MenuBackdrop {
    active: bool,
}

impl Widget<Message, cosmic::Theme, cosmic::Renderer> for MenuBackdrop {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, _tree: &mut Tree, _renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.max())
    }

    fn draw(
        &self,
        _tree: &Tree,
        _renderer: &mut cosmic::Renderer,
        _theme: &cosmic::Theme,
        _style: &renderer::Style,
        _layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
    }

    fn update(
        &mut self,
        _tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &cosmic::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(
                mouse::Button::Left | mouse::Button::Right | mouse::Button::Middle,
            ))
            | Event::Touch(touch::Event::FingerPressed { .. })
                if cursor.is_over(layout.bounds()) =>
            {
                shell.capture_event();
                if self.active {
                    shell.publish(Message::MenuClose);
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(
                mouse::Button::Left | mouse::Button::Right | mouse::Button::Middle,
            ))
            | Event::Touch(touch::Event::FingerLifted { .. })
                if cursor.is_over(layout.bounds()) =>
            {
                shell.capture_event();
            }
            Event::Keyboard(KeyEvent::KeyPressed { key, modifiers, .. }) => {
                if is_menu_escape(key, *modifiers) {
                    shell.capture_event();
                    if self.active {
                        shell.publish(Message::MenuClose);
                    }
                } else if let Some(nav) = menu_nav_key(key, *modifiers) {
                    shell.capture_event();
                    if self.active {
                        shell.publish(Message::MenuNav(nav));
                    }
                }
            }
            Event::Keyboard(KeyEvent::KeyReleased { key, modifiers, .. }) => {
                if is_menu_escape(key, *modifiers) || menu_nav_key(key, *modifiers).is_some() {
                    shell.capture_event();
                }
            }
            _ => {}
        }
    }
}

/// Transparent click-catcher and keyboard interceptor placed over the main
/// window in `layered` while the menu is visible (both open and during the
/// 110 ms close dissolve):
/// - While `active` (open), presses outside the popup card close the menu and
///   Tab/Arrow/Enter/Space navigate the menu popup without waking the main window.
/// - While closing (`active == false`), pointer releases and extra clicks are
///   absorbed without publishing anything so nothing leaks to controls behind.
pub(crate) fn menu_backdrop<'a>(active: bool) -> Element<'a, Message> {
    Element::new(MenuBackdrop { active })
}

fn build_menu_card<'a>(
    config: &shortcuts::ShortcutsConfig,
    theme: AppTheme,
    accent: Color,
    shape: Shape,
    is_maximized: bool,
    zoom_pct: i32,
    focused_item: Option<MenuItem>,
    card: MenuCard,
) -> Element<'a, Message> {
    // The card's polarity, and so its ink's: the terminal's theme, or the
    // shell's on the popups' material (`MenuCard::dark`).
    let is_dark = card.dark;
    let fg = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.92)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.92)
    };
    let fg_icon = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.78)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.74)
    };
    let fg_sec = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.46)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.48)
    };

    let item = |kind: MenuItem, glyph: icon::Handle, label: &'static str, action: Option<KeyBindAction>| {
        let accel = action.and_then(|a| prefs::keys(config, a).into_iter().next()).unwrap_or_default();
        mac_row(glyph, label, accel, fg, fg_icon, accent, focused_item == Some(kind), kind.message())
    };

    let mut items: Vec<Element<'a, Message>> = vec![
        item(MenuItem::TabNew, lume::icons::add(), "New Tab", Some(KeyBindAction::TabNew)),
        item(
            MenuItem::SplitVertical,
            lume::icons::split(),
            "Split Right",
            Some(KeyBindAction::PaneSplitVertical),
        ),
        item(
            MenuItem::SplitHorizontal,
            lume::icons::split_h(),
            "Split Down",
            Some(KeyBindAction::PaneSplitHorizontal),
        ),
        item(MenuItem::Find, lume::icons::find(), "Find in Pane…", Some(KeyBindAction::Find)),
    ];

    if shape.panes {
        items.push(item(
            MenuItem::PaneToggleMaximized,
            if is_maximized { lume::icons::restore() } else { lume::icons::maximize() },
            if is_maximized { "Restore Layout" } else { "Expand Pane" },
            Some(KeyBindAction::PaneToggleMaximized),
        ));
        items.push(item(
            MenuItem::PaneClose,
            lume::icons::close(),
            "Close Pane",
            // Its keys would be the tab's: Ctrl+Shift+W closes that.
            None,
        ));
    }

    let sec_label: Element<'a, Message> = widget::container(
        lume_ui::text::emphasized("Appearance", lume_ui::text::Style::Subheadline)
            .class(cosmic::style::Text::Color(fg_sec)),
    )
    .padding(Padding { top: 2.0, right: 9.0, bottom: 3.0, left: 9.0 })
    .into();

    let focused_theme = match focused_item {
        Some(MenuItem::Theme(t)) => Some(t),
        _ => None,
    };
    let focused_zoom = match focused_item {
        Some(MenuItem::Zoom(step)) => Some(step),
        _ => None,
    };
    let appearance = appearance_segmented(theme, is_dark, fg, focused_theme);
    let zoom = zoom_row(zoom_pct, is_dark, fg, fg_icon, focused_zoom);

    items.extend([
        mac_divider(is_dark),
        sec_label,
        appearance,
        zoom,
        mac_divider(is_dark),
        item(MenuItem::Prefs, lume::icons::prefs(), "Settings…", Some(KeyBindAction::Settings)),
        item(MenuItem::Shortcuts, icon_keyboard(), "Keyboard Shortcuts", None),
    ]);

    let content = widget::column::with_children(items).spacing(1);
    let MenuCard { bg, border: border_col, shadow: shadow_col, .. } = card;

    widget::container(content)
        .width(Length::Fixed(HOJE_W))
        .padding(5)
        .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
            background: Some(Background::Color(bg)),
            text_color: Some(fg),
            icon_color: Some(fg_icon),
            border: Border { radius: 13.0.into(), width: 1.0, color: border_col },
            shadow: Shadow {
                color: shadow_col,
                offset: Vector::new(0.0, 14.0),
                blur_radius: 34.0,
            },
            ..Default::default()
        })))
        .into()
}

/// The menu card's fill, hairline and shadow colours, and whether it is a
/// dark card (light ink on it).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MenuCard {
    pub(crate) bg: Color,
    pub(crate) border: Color,
    pub(crate) shadow: Color,
    pub(crate) dark: bool,
}

/// The menu's card. lume-comp's glass is behind the popup: as transparent as
/// the shell while Blur is on, opaque when it is off (zero bleed-through).
/// With the popups' material (`popup_opacity`, only where lume-comp has it),
/// lume-comp tints every popup of a LumeOS app for the material's card, so
/// the card is that one (`PopupSurface::under_material`: gray 246, or 34 in
/// the dark theme, as opaque as Popup transparency) and its shadow stays
/// under what lume-comp would take for a card. Its polarity is then the
/// shell's (`shell_dark`), not the terminal's: lume-comp tints an app's
/// xdg_popup in the shell's tone (3m1 of R-F70). Without it, as it was, in
/// the terminal's theme.
pub(crate) fn menu_card(chrome: &lume::TermChrome, alpha: f32, popup_opacity: Option<f32>, shell_dark: bool) -> MenuCard {
    let is_dark = if popup_opacity.is_some() { shell_dark } else { chrome.is_dark };
    let border = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.14)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.13)
    };
    let shadow = Color::from_rgba(0.0, 0.0, 0.0, if is_dark { 0.52 } else { 0.18 });
    match popup_opacity {
        Some(op) => {
            let surface = lume_ui::palette::PopupSurface::new(is_dark, 1.0, true).under_material(Some(op));
            let ceiling = lume_ui::palette::popup_shadow_ceiling(op);
            MenuCard { bg: surface.bg, border, shadow: Color { a: shadow.a.min(ceiling), ..shadow }, dark: is_dark }
        }
        None => MenuCard { bg: Color { a: alpha, ..chrome.popover_bg }, border, shadow, dark: is_dark },
    }
}

/// Exact opacity, scale and logical offset for the menu card at animation
/// progress `p` (0..=1), shared by compositor-driven `lume_surface_motion_v1`
/// and the in-client `widget::motion` fallback.
///
/// - Open (145 ms): top-right anchored scale `0.94 -> 1.0` + `-4 px` drop,
///   pixel-snapped, zero bounce, opacity `p^0.75`.
/// - Close (110 ms): pure dissolve (opacity `1 -> 0`, subtle `0.985` scale,
///   zero slide-up).
fn menu_motion_params(p: f32, opening: bool, shape: Shape) -> (f32, f32, Vector) {
    if opening && p >= 0.999 {
        return (1.0, 1.0, Vector::ZERO);
    }
    if opening {
        let est_h: f32 = if nevoa::on() {
            card_height(shape)
        } else if shape.panes {
            318.0
        } else {
            264.0
        };
        let s = 0.94 + 0.06 * p;
        let dx = ((1.0 - s) * (menu_w(shape) * 0.45)).round();
        let dy = (-(1.0 - s) * (est_h * 0.45) - 4.0 * (1.0 - p)).round();
        (p.powf(0.75).clamp(0.0, 1.0), s, Vector::new(dx, dy))
    } else {
        let s = 0.985 + 0.015 * p;
        (p.clamp(0.0, 1.0), s, Vector::ZERO)
    }
}

/// Minimum non-zero opacity sent on opening frames via `lume_surface_motion_v1`
/// so the compositor never treats an opening popup as `SurfacePose::Gone` and
/// `iced_winit` knows a parked popup is waking up.
const MIN_OPEN_SURFACE_OPACITY: f32 = 1.0 / 255.0;

/// Builds the `lume_surface_motion_v1` pose equivalent to `widget::motion`
/// around the menu card's center inside the popup surface.
fn menu_surface_look(anim: Option<lume_ui::Anim>, shape: Shape, place: PopupPlacement) -> SurfaceLook {
    let (p, opening) = match anim {
        Some(a) => (a.value(), a.opening()),
        None => (1.0, true),
    };
    let (opacity, scale, offset) = menu_motion_params(p, opening, shape);
    let opacity = if opening { opacity.max(MIN_OPEN_SURFACE_OPACITY) } else { opacity };
    let origin = Point::new(place.pad_l + menu_w(shape) * 0.5, place.pad_t + card_height(shape) * 0.5);
    SurfaceLook::new().opacity(opacity).scale(scale, origin).offset(offset)
}

/// Invisible resting pose for a parked `xdg_popup` surface (`opacity = 0`),
/// where `lume-comp` omits all render elements until the next open.
fn menu_parked_look(shape: Shape, place: PopupPlacement) -> SurfaceLook {
    let origin = Point::new(place.pad_l + menu_w(shape) * 0.5, place.pad_t + card_height(shape) * 0.5);
    SurfaceLook::new().opacity(0.0).scale(0.985, origin).offset(Vector::ZERO)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuCloseEnd {
    Park(window::Id),
    Destroy(window::Id),
}

/// Advances the menu's animation by one popup frame, marking only the popup
/// (or nothing, once the close finishes) as changed so the main window stays
/// asleep. Returns whether to park or destroy the popup when a close dissolve
/// finishes.
fn step_menu_frame(
    menu: &mut bool,
    menu_anim: &mut Option<lume_ui::Anim>,
    menu_popup: &mut Option<window::Id>,
    can_park: bool,
) -> Option<MenuCloseEnd> {
    if let Some(anim) = *menu_anim
        && !anim.running()
    {
        *menu_anim = None;
        if !anim.opening() {
            *menu = false;
            cosmic::iced::runtime::window::changed(None);
            return if can_park {
                (*menu_popup).map(MenuCloseEnd::Park)
            } else {
                menu_popup.take().map(MenuCloseEnd::Destroy)
            };
        }
    }
    cosmic::iced::runtime::window::changed(*menu_popup);
    None
}

/// What becomes of the menu's popup when the window it is on changes size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuMove {
    Follow(window::Id),
    Drop(window::Id),
}

/// Open, the popup follows the window. Parked, it is let go: moved, it would
/// be drawn again, and the compositor sends an invisible surface one frame a
/// second. The draw waits for it, and the whole window with it. The next
/// pointer over `⋯` makes another ([`App::menu_prewarm`]).
fn menu_popup_after_resize(menu: bool, menu_popup: &mut Option<window::Id>) -> Option<MenuMove> {
    if menu { (*menu_popup).map(MenuMove::Follow) } else { menu_popup.take().map(MenuMove::Drop) }
}

impl App {
    fn edge(&self) -> Edge {
        Edge::of(&self.core.window)
    }

    pub(crate) fn menu_shape(&self) -> Shape {
        let tabs = self.pane_model.active().map_or(0, |tabs| tabs.iter().count());
        // In a narrow window the names are cut before the menu leaves it.
        let room = (self.win_size.width - 2.0 * CARD_RIGHT_MARGIN - nevoa::MENU_W).max(0.0) as u16;
        let wider = self.menu_wider.min(room - room % 4);
        Shape { panes: self.pane_model.panes.panes.len() > 1, tabs: nevoa::on() && tabs > 1, wider }
    }

    /// Measures the menu's rows again, if the letters or the shortcuts are not
    /// those they were measured with.
    fn measure_menu(&mut self) {
        if !nevoa::on() {
            return;
        }
        let by = (lume_ui::text::scale(), lume_ui::text::Style::Row.font(), self.config.shortcuts_custom.clone());
        if self.menu_measured.as_ref() != Some(&by) {
            self.menu_wider = nevoa::menu_wider(&shortcuts::ShortcutsConfig::new(by.2.clone()));
            self.menu_measured = Some(by);
        }
    }

    pub(crate) fn menu_closing(&self) -> bool {
        self.menu_anim.is_some_and(|a| !a.opening())
    }

    /// True while the menu is open and not playing its close dissolve.
    pub(crate) fn menu_active(&self) -> bool {
        self.menu && !self.menu_closing()
    }

    fn spawn_menu_popup(&self, popup_id: window::Id, parked: bool) -> Task<Message> {
        let Some(parent) = self.core.main_window_id() else {
            return Task::none();
        };
        let shape = self.menu_shape();
        let edge = self.edge();
        let mut settings = popup_settings(parent, popup_id, self.win_size, shape, edge);
        if parked {
            settings.input_zone = Some(Vec::new());
        }
        let open = cosmic::iced::platform_specific::shell::commands::popup::get_popup(settings);
        if motion::is_supported() {
            let place = popup_placement(self.win_size, shape, edge);
            let look = if parked {
                menu_parked_look(shape, place)
            } else {
                menu_surface_look(self.menu_anim, shape, place)
            };
            return Task::batch([open, motion::surface_motion(popup_id, Motion::to(look).with_frame()).discard()]);
        }
        open
    }

    pub(crate) fn menu_prewarm(&mut self) -> Task<Message> {
        cosmic::iced::runtime::window::changed(None);
        if !motion::is_supported() || self.menu_popup.is_some() || self.core.main_window_id().is_none() {
            return Task::none();
        }
        self.measure_menu();
        let id = window::Id::unique();
        self.menu_popup = Some(id);
        self.menu_popup_shape = self.menu_shape();
        self.menu_popup_ready = false;
        self.menu_popup_maximized = self.core.window.is_maximized;
        self.spawn_menu_popup(id, true)
    }

    pub(crate) fn menu_popup_opened(&mut self, id: window::Id) -> Task<Message> {
        if self.menu_popup == Some(id) {
            self.menu_popup_ready = true;
            if self.menu_active() && self.menu_anim.is_some_and(|a| a.opening()) {
                // Start the open curve when the freshly created popup is ready
                // to present its first frame so surface creation never eats
                // the fade-in.
                self.menu_anim = Some(lume_ui::Anim::open(OPEN_MS));
                cosmic::iced::runtime::window::changed(Some(id));
                if motion::is_supported() {
                    let shape = self.menu_shape();
                    let place = popup_placement(self.win_size, self.menu_shape(), self.edge());
                    let look = menu_surface_look(self.menu_anim, shape, place);
                    return motion::surface_motion(id, Motion::to(look).with_frame()).discard();
                }
                return Task::none();
            }
        }
        cosmic::iced::runtime::window::changed(None);
        Task::none()
    }

    pub(crate) fn menu_popup_resized(&mut self) -> Task<Message> {
        match menu_popup_after_resize(self.menu, &mut self.menu_popup) {
            Some(MenuMove::Follow(id)) => {
                reposition_popup_task(id, self.win_size, self.menu_shape(), self.edge())
            }
            Some(MenuMove::Drop(id)) => {
                self.menu_popup_ready = false;
                cosmic::iced::platform_specific::shell::commands::popup::destroy_popup(id)
            }
            None => Task::none(),
        }
    }

    pub(crate) fn sync_menu_popup_layout(&mut self) -> Task<Message> {
        let shape = self.menu_shape();
        if let Some(old_id) = self.menu_popup {
            if self.menu_popup_shape != shape {
                self.menu_popup_shape = shape;
                self.menu_popup_ready = false;
                self.menu_popup_maximized = self.core.window.is_maximized;
                let close_old = cosmic::iced::platform_specific::shell::commands::popup::destroy_popup(old_id);
                let new_id = window::Id::unique();
                self.menu_popup = Some(new_id);
                let parked = !self.menu;
                return Task::batch([close_old, self.spawn_menu_popup(new_id, parked)]);
            }
            if self.menu_popup_maximized != self.core.window.is_maximized {
                self.menu_popup_maximized = self.core.window.is_maximized;
                let reposition = self.menu_popup_resized();
                if self.menu_active() {
                    let card_zone = popup_card_zone(self.win_size, shape, self.edge());
                    let zone = cosmic::iced::platform_specific::shell::commands::popup::set_input_zone(
                        old_id,
                        Some(vec![card_zone]),
                    );
                    return Task::batch([reposition, zone]);
                }
                return reposition;
            }
        }
        Task::none()
    }

    pub(crate) fn menu_nav(&mut self, nav: MenuNav) -> Task<Message> {
        if !self.menu_active() {
            cosmic::iced::runtime::window::changed(None);
            return Task::none();
        }
        let shape = self.menu_shape();
        if nav == MenuNav::Activate {
            if let Some(item) = pressed(self.menu_focus, shape) {
                return self.update_body(item.message());
            }
            cosmic::iced::runtime::window::changed(None);
            return Task::none();
        }
        self.menu_focus = step_menu_focus(self.menu_focus, nav, shape, self.config.app_theme);
        cosmic::iced::runtime::window::changed(self.menu_popup);
        Task::none()
    }

    /// The pointer went to `item`, or left the rows: the one lit is where the
    /// pointer or the keyboard went last, and it is the one Enter presses.
    pub(crate) fn menu_point(&mut self, item: Option<MenuItem>) {
        let at = place_of(item, self.menu_shape());
        let same = !self.menu_active() || at == self.menu_focus;
        if !same {
            self.menu_focus = at;
        }
        cosmic::iced::runtime::window::changed(if same { None } else { self.menu_popup });
    }

    pub(crate) fn menu_popup_view(&self, chrome: lume::TermChrome) -> Element<'_, Message> {
        let config = shortcuts::ShortcutsConfig::new(self.config.shortcuts_custom.clone());
        let shape = self.menu_shape();
        let focused_item = pressed(self.menu_focus, shape);
        let maximized = self.pane_model.panes.maximized().is_some();
        let card = if nevoa::on() {
            let more = nevoa::More {
                theme: self.config.app_theme,
                shape,
                maximized,
                zoom: self.zoom_percent(),
                focused: focused_item,
            };
            let menu = nevoa::more_menu(&config, more, self.look.popup_look(self.look.popup_tone())).view();
            widget::mouse_area(menu).on_exit(Message::MenuPoint(None)).into()
        } else {
            build_menu_card(
                &config,
                self.config.app_theme,
                self.look.accent,
                shape,
                maximized,
                self.zoom_percent(),
                focused_item,
                // The shell's menus' opacity and the popups' material, kept live by
                // `lume_ui::theme::subscription`.
                // `look.dark` is the shell's theme (lume_ui::theme), the tone
                // lume-comp tints this popup in.
                menu_card(&chrome, self.look.card.bg.a, self.look.popup_opacity, self.look.dark),
            )
        };

        // When `lume_surface_motion_v1` is available, the card stays static at
        // rest in its popup buffer so `keeps_frames` skips GPU redraws on every
        // animation step and only commits the compositor pose. Otherwise fall
        // back to `widget::motion` inside the popup surface.
        let card: Element<'_, Message> = if motion::is_supported() {
            card
        } else {
            let (p, opening) = match self.menu_anim {
                Some(a) => (a.value(), a.opening()),
                None => (1.0, true),
            };
            if opening && p >= 0.999 {
                card
            } else {
                let (opacity, scale, offset) = menu_motion_params(p, opening, shape);
                widget::motion(card).opacity(opacity).scale(scale).offset(offset).into()
            }
        };

        let place = popup_placement(self.win_size, self.menu_shape(), self.edge());
        let positioned = widget::container(card)
            .padding(Padding { top: place.pad_t, right: place.pad_r, bottom: 0.0, left: place.pad_l })
            .width(Length::Fill)
            .height(Length::Fill);

        lume_ui::pace::paced(positioned, self.menu_anim.is_some(), |_| Message::MenuFrame)
    }

    /// The active tab's zoom, as a percentage of the configured font size.
    pub(crate) fn zoom_percent(&self) -> i32 {
        let base = f32::from(self.config.font_size.max(1));
        let step = f32::from(self.config.font_size_zoom_step_mul_100) / 100.0;
        let adj = self.active_terminal().map(|t| t.lock().unwrap().zoom_adj()).unwrap_or(0);
        (100.0 * (base + f32::from(adj) * step) / base).round() as i32
    }

    pub(crate) fn menu_frame(&mut self) -> Task<Message> {
        let can_park = motion::is_supported();
        if let Some(end) = step_menu_frame(&mut self.menu, &mut self.menu_anim, &mut self.menu_popup, can_park) {
            return match end {
                MenuCloseEnd::Destroy(closed_id) => {
                    self.menu_popup_ready = false;
                    let destroy = cosmic::iced::platform_specific::shell::commands::popup::destroy_popup(closed_id);
                    Task::batch([destroy, self.focus_terminal()])
                }
                MenuCloseEnd::Park(popup_id) => {
                    let place = popup_placement(self.win_size, self.menu_shape(), self.edge());
                    let look = menu_parked_look(self.menu_shape(), place);
                    let zone = cosmic::iced::platform_specific::shell::commands::popup::set_input_zone(
                        popup_id,
                        Some(Vec::new()),
                    );
                    let park = motion::surface_motion(popup_id, Motion::to(look).with_frame()).discard();
                    Task::batch([zone, park, self.focus_terminal()])
                }
            };
        }
        if can_park && let Some(popup_id) = self.menu_popup {
            let place = popup_placement(self.win_size, self.menu_shape(), self.edge());
            let look = menu_surface_look(self.menu_anim, self.menu_shape(), place);
            return motion::surface_motion(popup_id, Motion::to(look).with_frame()).discard();
        }
        Task::none()
    }

    pub(crate) fn menu_set(&mut self, open: bool) -> Task<Message> {
        if open && !self.menu_active() {
            self.measure_menu();
            let shape = self.menu_shape();
            let maximized = self.core.window.is_maximized;
            self.menu = true;
            self.menu_focus = None;
            self.menu_anim = Some(lume_ui::Anim::open(OPEN_MS));
            self.menu_popup_maximized = maximized;
            if let Some(existing) = self.menu_popup {
                if self.menu_popup_shape == shape {
                    let card_zone = popup_card_zone(self.win_size, shape, self.edge());
                    let zone = cosmic::iced::platform_specific::shell::commands::popup::set_input_zone(
                        existing,
                        Some(vec![card_zone]),
                    );
                    if motion::is_supported() {
                        let place = popup_placement(self.win_size, self.menu_shape(), self.edge());
                        let look = menu_surface_look(self.menu_anim, shape, place);
                        let show = motion::surface_motion(existing, Motion::to(look).with_frame()).discard();
                        return Task::batch([zone, show]);
                    }
                    return zone;
                }
                let close_old = cosmic::iced::platform_specific::shell::commands::popup::destroy_popup(existing);
                let id = window::Id::unique();
                self.menu_popup = Some(id);
                self.menu_popup_shape = shape;
                self.menu_popup_ready = false;
                return Task::batch([close_old, self.spawn_menu_popup(id, false)]);
            }
            let id = window::Id::unique();
            self.menu_popup = Some(id);
            self.menu_popup_shape = shape;
            self.menu_popup_ready = false;
            return self.spawn_menu_popup(id, false);
        } else if !open && self.menu_active() {
            self.menu_focus = None;
            if let Some(popup_id) = self.menu_popup {
                self.menu_anim = Some(lume_ui::Anim::close(CLOSE_MS));
                let clear_zone = cosmic::iced::platform_specific::shell::commands::popup::set_input_zone(
                    popup_id,
                    Some(Vec::new()),
                );
                if motion::is_supported() {
                    let place = popup_placement(self.win_size, self.menu_shape(), self.edge());
                    let look = menu_surface_look(self.menu_anim, self.menu_shape(), place);
                    let step = motion::surface_motion(popup_id, Motion::to(look).with_frame()).discard();
                    return Task::batch([clear_zone, step]);
                }
                return clear_zone;
            } else {
                self.menu = false;
                self.menu_anim = None;
                return self.focus_terminal();
            }
        }
        Task::none()
    }

    pub(crate) fn menu_close_now(&mut self) -> Task<Message> {
        self.menu = false;
        self.menu_focus = None;
        self.menu_anim = None;
        if motion::is_supported() {
            if let Some(popup_id) = self.menu_popup {
                let place = popup_placement(self.win_size, self.menu_shape(), self.edge());
                let look = menu_parked_look(self.menu_shape(), place);
                let zone = cosmic::iced::platform_specific::shell::commands::popup::set_input_zone(
                    popup_id,
                    Some(Vec::new()),
                );
                let hide = motion::surface_motion(popup_id, Motion::to(look)).discard();
                return Task::batch([zone, hide]);
            }
            return Task::none();
        }
        self.menu_popup_ready = false;
        self.menu_popup
            .take()
            .map(cosmic::iced::platform_specific::shell::commands::popup::destroy_popup)
            .unwrap_or_else(Task::none)
    }
}

fn mac_divider<'a>(is_dark: bool) -> Element<'a, Message> {
    let col = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.11)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.09)
    };
    widget::container(
        widget::container(widget::Space::new())
            .width(Length::Fill)
            .height(1)
            .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                background: Some(Background::Color(col)),
                ..Default::default()
            }))),
    )
    .padding([4, 9])
    .into()
}

fn mac_row<'a>(
    glyph: icon::Handle,
    label: &'static str,
    accel: String,
    fg: Color,
    fg_icon: Color,
    accent: Color,
    focused: bool,
    on_press: Message,
) -> Element<'a, Message> {
    let mut children: Vec<Element<'a, Message>> = vec![
        widget::container(icon::icon(glyph).size(13)).width(14).center_x(14).center_y(ROW_H).into(),
        lume_ui::text::body(label).width(Length::Fill).into(),
    ];
    if !accel.is_empty() {
        let kbd_col = if focused { Color { a: 0.78, ..Color::WHITE } } else { Color { a: 0.48, ..fg } };
        children.push(
            lume_ui::text::subheadline(accel)
                .class(cosmic::style::Text::Color(kbd_col))
                .into(),
        );
    }
    let inner = widget::row::with_children(children)
        .spacing(8)
        .align_y(Alignment::Center)
        .height(ROW_H);

    let pressed_bg = Color {
        r: (accent.r * 0.86).clamp(0.0, 1.0),
        g: (accent.g * 0.86).clamp(0.0, 1.0),
        b: (accent.b * 0.86).clamp(0.0, 1.0),
        a: accent.a,
    };

    widget::button::custom(inner)
        .width(Length::Fill)
        .padding([0, 9])
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| {
                let mut s = widget::button::Style::new();
                s.border_radius = ROW_RADIUS.into();
                if focused {
                    s.background = Some(Background::Color(accent));
                    s.text_color = Some(Color::WHITE);
                    s.icon_color = Some(Color::WHITE);
                } else {
                    s.text_color = Some(fg);
                    s.icon_color = Some(fg_icon);
                }
                s
            }),
            disabled: Box::new(move |_| {
                let mut s = widget::button::Style::new();
                s.border_radius = ROW_RADIUS.into();
                s.text_color = Some(Color { a: 0.38, ..fg });
                s.icon_color = Some(Color { a: 0.38, ..fg_icon });
                s
            }),
            hovered: Box::new(move |_, _| {
                let mut s = widget::button::Style::new();
                s.background = Some(Background::Color(accent));
                s.border_radius = ROW_RADIUS.into();
                s.text_color = Some(Color::WHITE);
                s.icon_color = Some(Color::WHITE);
                s
            }),
            pressed: Box::new(move |_, _| {
                let mut s = widget::button::Style::new();
                s.background = Some(Background::Color(pressed_bg));
                s.border_radius = ROW_RADIUS.into();
                s.text_color = Some(Color::WHITE);
                s.icon_color = Some(Color::WHITE);
                s
            }),
        })
        .on_press(on_press)
        .into()
}

fn appearance_segmented<'a>(
    active: AppTheme,
    is_dark: bool,
    fg: Color,
    focused: Option<AppTheme>,
) -> Element<'a, Message> {
    let track_bg = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.07)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.065)
    };
    let on_bg = if is_dark { Color::from_rgba(1.0, 1.0, 1.0, 0.18) } else { Color::WHITE };
    let hover_bg = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.08)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.05)
    };
    let on_edge = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.14)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.10)
    };

    let seg = |label: &'static str, target: AppTheme| -> Element<'a, Message> {
        let selected = active == target;
        let is_focused = focused == Some(target);
        let lbl = if selected {
            lume_ui::text::emphasized(label, lume_ui::text::Style::Subheadline)
        } else {
            lume_ui::text::subheadline(label)
        };
        let txt_col = if selected || is_focused { fg } else { Color { a: 0.68, ..fg } };
        widget::button::custom(widget::container(lbl).center_x(Length::Fill).center_y(22))
            .width(Length::Fill)
            .padding(0)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| {
                    let mut s = widget::button::Style::new();
                    s.background = if selected {
                        Some(Background::Color(on_bg))
                    } else if is_focused {
                        Some(Background::Color(hover_bg))
                    } else {
                        None
                    };
                    s.border_radius = 6.0.into();
                    s.border_width = if selected || is_focused { 0.5 } else { 0.0 };
                    s.border_color = if selected || is_focused { on_edge } else { Color::TRANSPARENT };
                    s.text_color = Some(txt_col);
                    s
                }),
                disabled: Box::new(move |_| {
                    let mut s = widget::button::Style::new();
                    s.border_radius = 6.0.into();
                    s.text_color = Some(txt_col);
                    s
                }),
                hovered: Box::new(move |_, _| {
                    let mut s = widget::button::Style::new();
                    s.background = Some(Background::Color(if selected { on_bg } else { hover_bg }));
                    s.border_radius = 6.0.into();
                    s.border_width = if selected { 0.5 } else { 0.0 };
                    s.border_color = if selected { on_edge } else { Color::TRANSPARENT };
                    s.text_color = Some(fg);
                    s
                }),
                pressed: Box::new(move |_, _| {
                    let mut s = widget::button::Style::new();
                    s.background = Some(Background::Color(on_bg));
                    s.border_radius = 6.0.into();
                    s.border_width = 0.5;
                    s.border_color = on_edge;
                    s.text_color = Some(fg);
                    s
                }),
            })
            .on_press(Message::Prefs(PrefsMsg::AppTheme(target)))
            .into()
    };

    let track = widget::container(
        widget::row::with_children(vec![
            seg("Auto", AppTheme::System),
            seg("Light", AppTheme::Light),
            seg("Dark", AppTheme::Dark),
        ])
        .spacing(2),
    )
    .width(Length::Fill)
    .padding(2)
    .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
        background: Some(Background::Color(track_bg)),
        border: Border { radius: 8.0.into(), ..Default::default() },
        ..Default::default()
    })));

    widget::container(track).padding(Padding { top: 0.0, right: 6.0, bottom: 4.0, left: 6.0 }).into()
}

fn zoom_row<'a>(pct: i32, is_dark: bool, fg: Color, fg_icon: Color, focused: Option<i8>) -> Element<'a, Message> {
    let pill_bg = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.075)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.06)
    };
    let pill_edge = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.08)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.08)
    };
    let hover_bg = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.14)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.10)
    };
    let press_bg = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.20)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.15)
    };
    let div_col = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.09)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.08)
    };

    let cell_btn = |content: Element<'a, Message>, w: Length, step: i8| -> Element<'a, Message> {
        let is_focused = focused == Some(step);
        widget::button::custom(widget::container(content).width(w).height(22).center_x(w).center_y(22))
            .padding(0)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| {
                    let mut s = widget::button::Style::new();
                    s.background = is_focused.then_some(Background::Color(hover_bg));
                    s.text_color = Some(fg);
                    s
                }),
                disabled: Box::new(move |_| widget::button::Style::new()),
                hovered: Box::new(move |_, _| {
                    let mut s = widget::button::Style::new();
                    s.background = Some(Background::Color(hover_bg));
                    s.text_color = Some(fg);
                    s
                }),
                pressed: Box::new(move |_, _| {
                    let mut s = widget::button::Style::new();
                    s.background = Some(Background::Color(press_bg));
                    s.text_color = Some(fg);
                    s
                }),
            })
            .on_press(Message::Zoom(step))
            .into()
    };

    let vdiv = || -> Element<'a, Message> {
        widget::container(widget::Space::new())
            .width(1)
            .height(22)
            .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                background: Some(Background::Color(div_col)),
                ..Default::default()
            })))
            .into()
    };

    let pill = widget::container(
        widget::row::with_children(vec![
            cell_btn(lume_ui::text::body("−").into(), Length::Fixed(24.0), -1),
            vdiv(),
            cell_btn(
                lume_ui::text::emphasized(format!("{pct}%"), lume_ui::text::Style::Subheadline).into(),
                Length::Fixed(44.0),
                0,
            ),
            vdiv(),
            cell_btn(lume_ui::text::body("+").into(), Length::Fixed(24.0), 1),
        ])
        .align_y(Alignment::Center),
    )
    .clip(true)
    .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
        background: Some(Background::Color(pill_bg)),
        border: Border { radius: 7.0.into(), width: 0.5, color: pill_edge },
        ..Default::default()
    })));

    let left = widget::row::with_children(vec![
        widget::container(
            icon::icon(icon_zoom())
                .size(13)
                .class(cosmic::theme::Svg::custom(move |_| iced::widget::svg::Style { color: Some(fg_icon) })),
        )
        .width(14)
        .center_x(14)
        .center_y(30)
        .into(),
        lume_ui::text::body("Zoom").class(cosmic::style::Text::Color(fg)).into(),
    ])
    .spacing(8)
    .align_y(Alignment::Center);

    widget::container(
        widget::row::with_children(vec![
            left.into(),
            widget::Space::new().width(Length::Fill).into(),
            pill.into(),
        ])
        .align_y(Alignment::Center),
    )
    .height(30)
    .padding(Padding { top: 0.0, right: 6.0, bottom: 0.0, left: 9.0 })
    .into()
}

fn sym_svg(bytes: &'static [u8]) -> icon::Handle {
    let mut h = icon::from_svg_bytes(bytes);
    h.symbolic = true;
    h
}

pub(crate) fn icon_zoom() -> icon::Handle {
    sym_svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round"><circle cx="11" cy="11" r="7"/><path d="M11 8v6M8 11h6M20 20l-3.6-3.6"/></svg>"##)
}

pub(crate) fn icon_keyboard() -> icon::Handle {
    sym_svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="5" width="20" height="14" rx="2.5"/><path d="M6 9.5h.01M10 9.5h.01M14 9.5h.01M18 9.5h.01M7 14.5h10"/></svg>"##)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layered;
    use cosmic::iced::advanced::widget::tree;

    const ONE: Shape = Shape { panes: false, tabs: false, wider: 0 };
    const SPLIT: Shape = Shape { panes: true, tabs: false, wider: 0 };

    /// R-F70: with the popups' material the menu's card is the PopupSurface's
    /// (the one lume-comp tints for); without it, the card it always was.
    #[test]
    fn the_menu_card_is_the_materials_when_it_is_on() {
        for (dark, bg, fg) in [(false, Color::WHITE, Color::BLACK), (true, Color::BLACK, Color::WHITE)] {
            let chrome = lume::TermChrome::from_surface(bg, fg, 1.0, Color::from_rgb(0.0, 0.5, 1.0));
            assert_eq!(chrome.is_dark, dark);
            let on = menu_card(&chrome, 0.9, Some(0.335), dark);
            let surface = lume_ui::palette::PopupSurface::new(dark, 1.0, true).under_material(Some(0.335));
            assert_eq!(on.bg, surface.bg);
            let grey = if dark { 34.0 } else { 246.0 } / 255.0;
            assert_eq!(on.bg, Color::from_rgba(grey, grey, grey, 0.335));
            assert!(on.shadow.a <= lume_ui::palette::popup_shadow_ceiling(0.335));
            let off = menu_card(&chrome, 0.9, None, dark);
            assert_eq!(off.bg, Color { a: 0.9, ..chrome.popover_bg });
            assert_eq!(off.shadow.a, if dark { 0.52 } else { 0.18 });
        }
    }

    /// 3m1 of R-F70: on the material the card (and its ink) has the shell's
    /// polarity, the tone lume-comp tints the popup in, whatever the
    /// terminal's theme; without it, the terminal's, as it was.
    #[test]
    fn on_the_material_the_menu_card_follows_the_shell() {
        let accent = Color::from_rgb(0.0, 0.5, 1.0);
        let dark_term = lume::TermChrome::from_surface(Color::BLACK, Color::WHITE, 1.0, accent);
        let light_term = lume::TermChrome::from_surface(Color::WHITE, Color::BLACK, 1.0, accent);
        let grey = |g: f32| Color::from_rgba(g / 255.0, g / 255.0, g / 255.0, 0.335);
        // A dark terminal under a light shell: the light glass, dark ink.
        let card = menu_card(&dark_term, 0.9, Some(0.335), false);
        assert_eq!((card.bg, card.dark), (grey(246.0), false));
        // A light terminal under a dark shell: the dark glass, light ink.
        let card = menu_card(&light_term, 0.9, Some(0.335), true);
        assert_eq!((card.bg, card.dark), (grey(34.0), true));
        // Without the material, the terminal's theme whatever the shell's.
        assert!(menu_card(&dark_term, 0.9, None, false).dark);
        assert!(!menu_card(&light_term, 0.9, None, true).dark);
        assert_eq!(menu_card(&dark_term, 0.9, None, false), menu_card(&dark_term, 0.9, None, true));
    }

    /// A widget whose tree state is a number: it survives a diff only if
    /// the tree keeps the widget's place.
    struct Stateful;
    struct Mark(u32);

    impl Widget<Message, cosmic::Theme, cosmic::Renderer> for Stateful {
        fn tag(&self) -> tree::Tag {
            tree::Tag::of::<Mark>()
        }
        fn state(&self) -> tree::State {
            tree::State::new(Mark(0))
        }
        fn size(&self) -> Size<Length> {
            Size::new(Length::Fill, Length::Fill)
        }
        fn layout(&mut self, _: &mut Tree, _: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
            layout::Node::new(limits.max())
        }
        fn draw(
            &self,
            _: &Tree,
            _: &mut cosmic::Renderer,
            _: &cosmic::Theme,
            _: &renderer::Style,
            _: Layout<'_>,
            _: mouse::Cursor,
            _: &Rectangle,
        ) {
        }
    }

    /// The window's content as `view` builds it: a container over a column
    /// whose first child (the header, here) has state of its own.
    fn content<'a>() -> Element<'a, Message> {
        widget::container(widget::column::with_children(vec![
            Element::new(Stateful),
            widget::Space::new().width(Length::Fill).height(Length::Fill).into(),
        ]))
        .into()
    }

    fn marks(tree: &mut Tree, out: &mut Vec<u32>) {
        if tree.tag == tree::Tag::of::<Mark>() {
            out.push(tree.state.downcast_ref::<Mark>().0);
        }
        for child in &mut tree.children {
            marks(child, out);
        }
    }

    fn set_marks(tree: &mut Tree, value: u32) {
        if tree.tag == tree::Tag::of::<Mark>() {
            tree.state.downcast_mut::<Mark>().0 = value;
        }
        for child in &mut tree.children {
            set_marks(child, value);
        }
    }

    fn menu<'a>() -> Element<'a, Message> {
        widget::container(lume_ui::text::body("New Tab")).into()
    }

    #[test]
    fn opening_and_closing_the_menu_keeps_the_window_state() {
        let mut closed = layered(content(), None);
        let mut tree = Tree::new(closed.as_widget());
        set_marks(&mut tree, 7);

        let mut open = layered(content(), Some(menu()));
        tree.diff(open.as_widget_mut());
        let mut seen = Vec::new();
        marks(&mut tree, &mut seen);
        assert_eq!(seen, vec![7], "the content's state must survive the menu opening");

        closed = layered(content(), None);
        tree.diff(closed.as_widget_mut());
        seen.clear();
        marks(&mut tree, &mut seen);
        assert_eq!(seen, vec![7], "and the menu closing");
    }

    /// The shape `view` had: the content alone when closed, a stack of it and
    /// the menu when open. Kept to show what the test above guards against.
    #[test]
    fn swapping_the_root_for_a_stack_drops_the_window_state() {
        let closed = content();
        let mut tree = Tree::new(closed.as_widget());
        set_marks(&mut tree, 7);

        let mut open: Element<'_, Message> = iced::widget::Stack::with_children(vec![content(), menu()]).into();
        tree.diff(open.as_widget_mut());
        let mut seen = Vec::new();
        marks(&mut tree, &mut seen);
        assert_eq!(seen, vec![0], "the old shape rebuilds the content's state");
    }

    #[test]
    fn opening_and_closing_the_backdrop_keeps_the_window_state() {
        let mut closed = layered(content(), None);
        let mut tree = Tree::new(closed.as_widget());
        set_marks(&mut tree, 7);

        let mut open = layered(content(), Some(menu_backdrop(true)));
        tree.diff(open.as_widget_mut());
        let mut seen = Vec::new();
        marks(&mut tree, &mut seen);
        assert_eq!(seen, vec![7]);

        closed = layered(content(), None);
        tree.diff(closed.as_widget_mut());
        seen.clear();
        marks(&mut tree, &mut seen);
        assert_eq!(seen, vec![7]);
    }

    const FRAMED: Edge = Edge { maximized: false, inset: 1.0 };
    const EDGES: [Edge; 3] = [FRAMED, Edge { maximized: false, inset: 0.0 }, Edge { maximized: true, inset: 0.0 }];

    /// The menu is as far in as `libcosmic` puts the window's content.
    #[test]
    fn the_menu_goes_by_the_frame_the_window_has() {
        let mut window = cosmic::Core::default().window;
        for (frame, maximized, inset) in [(true, false, 1.0), (false, false, 0.0), (true, true, 0.0), (false, true, 0.0)] {
            (window.frame, window.is_maximized) = (frame, maximized);
            assert_eq!(Edge::of(&window).inset, inset, "frame {frame}, maximized {maximized}");
        }
        lume_ui::shell::window::own_frame(&mut window);
        assert_eq!(window.frame, !nevoa::on());
    }

    #[test]
    fn popup_geometry_matches_in_window_position_and_leaves_more_button_clickable() {
        let parent = window::Id::unique();
        let popup = window::Id::unique();
        for win_size in [Size::new(1024.0, 768.0), Size::new(1280.0, 762.0), Size::new(1023.0, 762.0), Size::new(420.0, 220.0)] {
            for edge in EDGES {
                let Edge { maximized, inset } = edge;
                for shape in [ONE, SPLIT] {
                    let settings = popup_settings(parent, popup, win_size, shape, edge);
                    assert!(!settings.grab, "grab must stay false so the 110 ms close dissolve runs");
                    let (w, h) = settings.positioner.size.expect("explicit popup size");
                    assert_eq!(w % 4, 0, "surface width {w} must be a multiple of 4 for fractional scales");
                    assert_eq!(h % 4, 0, "surface height {h} must be a multiple of 4 for fractional scales");

                    // Anchor::TopLeft + Gravity::BottomLeft places the surface's top-right
                    // at anchor_rect.top_left + offset.
                    let surf_right = settings.positioner.anchor_rect.x + settings.positioner.offset.0;
                    let surf_left = surf_right - w as i32;
                    let surf_top = settings.positioner.anchor_rect.y + settings.positioner.offset.1;
                    let border_clip = focus_border_inset(maximized);
                    assert!(
                        surf_right <= win_size.width as i32 - border_clip + past_window(),
                        "win={win_size:?} max={maximized}: surf_right {surf_right} must stop before the {border_clip}px focus border"
                    );
                    let anchor = settings.positioner.anchor_rect;
                    assert!(anchor.x + anchor.width <= win_size.width as i32, "the anchor {anchor:?} must stay in the window");
                    if nevoa::on() {
                        let room = w as f32 - settings.input_zone.as_ref().unwrap()[0].x - menu_w(shape);
                        assert!((room - shadow_pad_l()).abs() <= 3.0, "the shadow has {room} px at the right, {} at the left", shadow_pad_l());
                    }
                    assert_eq!(surf_left % 2, 0, "surface left {surf_left} must stay even for exact 1.5x alignment");
                    assert_eq!(surf_top % 4, 0, "surface top {surf_top} must be a multiple of 4");
                    assert!(surf_top >= 0, "popup top {surf_top} must stay inside the window");

                    let zone = settings.input_zone.as_ref().expect("input_zone restricting hits to the card");
                    assert_eq!(zone.len(), 1);
                    let z = zone[0];
                    // Card position in main-window coordinates must match the in-window menu
                    // (including libcosmic's frame, where the window has one).
                    let card_left = surf_left as f32 + z.x;
                    let card_y = surf_top as f32 + z.y;
                    let expected_left = win_size.width - inset - CARD_RIGHT_MARGIN - menu_w(shape);
                    let expected_top = card_top() + inset;
                    assert!(
                        (card_left - expected_left).abs() < 1e-4,
                        "win={win_size:?} max={maximized}: card_left {card_left} vs {expected_left}"
                    );
                    assert!(
                        (card_y - expected_top).abs() < 1e-4,
                        "win={win_size:?} max={maximized}: card_top {card_y} vs {expected_top}"
                    );
                    assert!((z.width - menu_w(shape)).abs() < 1e-4);

                    // The `⋯` button center (win_w - 49, 22.5) must lie outside the popup's input_zone.
                    let more_in_popup = Point::new((win_size.width - 49.0) - surf_left as f32, 22.5 - surf_top as f32);
                    assert!(!z.contains(more_in_popup), "popup shadow margin must not intercept clicks on ⋯");

                    // The "Split Right" row center (win_w - 137, 95) must lie inside the input_zone.
                    let split_in_popup = Point::new((win_size.width - 137.0) - surf_left as f32, 95.0 - surf_top as f32);
                    assert!(z.contains(split_in_popup), "menu row must lie inside popup input_zone");
                }
            }
        }
    }

    #[test]
    fn menu_card_layout_fits_inside_popup_input_zone_and_shadow_margins() {
        // The other set's menu is measured in `nevoa`'s tests.
        if nevoa::on() {
            return;
        }
        use cosmic::iced::core::renderer::Headless;
        let renderer = cosmic::iced::futures::executor::block_on(
            <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia")),
        )
        .expect("tiny-skia headless renderer");
        let config = shortcuts::ShortcutsConfig::new(Default::default());
        let chrome = lume::TermChrome::from_surface(Color::BLACK, Color::WHITE, 1.0, Color::from_rgb(0.0, 0.5, 1.0));

        for shape in [ONE, SPLIT] {
            let mut card = build_menu_card(&config, AppTheme::Dark, chrome.accent, shape, false, 100, None, menu_card(&chrome, 1.0, None, chrome.is_dark));
            let mut tree = Tree::new(card.as_widget());
            let limits = layout::Limits::new(Size::ZERO, Size::new(menu_w(shape), 800.0));
            let node = card.as_widget_mut().layout(&mut tree, &renderer, &limits);
            let sz = node.size();
            let est = card_height(shape);
            let (_, surf_h) = popup_surface_size(shape);
            assert!((sz.width - menu_w(shape)).abs() < 0.5, "shape={shape:?}: width {}", sz.width);
            assert!(
                (sz.height - est).abs() <= 1.0,
                "shape={shape:?}: measured height {} vs estimate {est}",
                sz.height
            );
            // Bottom shadow extends offset.y (14) + blur_radius (34) = 48 px below the card.
            assert!(
                max_pad_t() + sz.height + 48.0 <= surf_h as f32,
                "shape={shape:?}: bottom shadow clipped ({} + {} + 48 > {surf_h})",
                max_pad_t(),
                sz.height
            );
        }
    }

    #[test]
    fn menu_frame_marks_only_the_popup_window_changed() {
        let popup_id = window::Id::unique();

        // While opening: only the popup changes, never the main window (None = all).
        let mut menu = true;
        let mut anim = Some(lume_ui::Anim::open(OPEN_MS));
        let mut popup = Some(popup_id);
        let _ = cosmic::iced::runtime::window::take_changed();
        let closed = step_menu_frame(&mut menu, &mut anim, &mut popup, false);
        assert_eq!(closed, None);
        assert!(menu && popup == Some(popup_id));
        assert_eq!(cosmic::iced::runtime::window::take_changed(), Some(vec![popup_id]));

        // Opening finished: final crisp frame on the popup only.
        anim = Some(lume_ui::Anim::open(0));
        let closed = step_menu_frame(&mut menu, &mut anim, &mut popup, false);
        assert_eq!(closed, None);
        assert!(menu && anim.is_none() && popup == Some(popup_id));
        assert_eq!(cosmic::iced::runtime::window::take_changed(), Some(vec![popup_id]));

        // While closing: only the popup changes.
        anim = Some(lume_ui::Anim::close(CLOSE_MS));
        let closed = step_menu_frame(&mut menu, &mut anim, &mut popup, false);
        assert_eq!(closed, None);
        assert!(menu && anim.is_some() && popup == Some(popup_id));
        assert_eq!(cosmic::iced::runtime::window::take_changed(), Some(vec![popup_id]));

        // Closing finished without surface motion: destroys the popup and marks zero windows changed.
        anim = Some(lume_ui::Anim::close(0));
        let closed = step_menu_frame(&mut menu, &mut anim, &mut popup, false);
        assert_eq!(closed, Some(MenuCloseEnd::Destroy(popup_id)));
        assert!(!menu && anim.is_none() && popup.is_none());
        assert_eq!(cosmic::iced::runtime::window::take_changed(), Some(Vec::new()));

        // Closing finished with surface motion: parks the popup in place so the next open is instant.
        menu = true;
        popup = Some(popup_id);
        anim = Some(lume_ui::Anim::close(0));
        let parked = step_menu_frame(&mut menu, &mut anim, &mut popup, true);
        assert_eq!(parked, Some(MenuCloseEnd::Park(popup_id)));
        assert!(!menu && anim.is_none() && popup == Some(popup_id));
        assert_eq!(cosmic::iced::runtime::window::take_changed(), Some(Vec::new()));
    }

    #[test]
    fn menu_motion_params_and_surface_look_preserve_exact_curve_and_rest_pose() {
        // Opening start (p = 0): 0 opacity, 0.94 scale, top-right anchor + -4 px drop.
        let (op0, s0, off0) = menu_motion_params(0.0, true, ONE);
        assert_eq!(op0, 0.0);
        assert!((s0 - 0.94).abs() < 1e-6);
        let tall = if nevoa::on() { card_height(ONE) } else { 264.0 };
        assert_eq!(off0, Vector::new((0.06f32 * menu_w(ONE) * 0.45).round(), (-0.06f32 * tall * 0.45 - 4.0).round()));

        // Opening midpoint (p = 0.5): opacity = 0.5^0.75.
        let (op5, s5, _) = menu_motion_params(0.5, true, SPLIT);
        assert!((op5 - 0.5f32.powf(0.75)).abs() < 1e-6);
        assert!((s5 - 0.97).abs() < 1e-6);

        // Rest pose (anim = None): opacity 1.0, scale 1.0, offset 0 around card center.
        let place = popup_placement(Size::new(1024.0, 762.0), ONE, FRAMED);
        let rest = menu_surface_look(None, ONE, place);
        assert_eq!(rest.opacity, Some(1.0));
        assert_eq!(rest.offset, Some(Vector::ZERO));
        let (rs, ro) = rest.scale.expect("scale");
        assert_eq!(rs, 1.0);
        assert!((ro.x - (place.pad_l + menu_w(ONE) * 0.5)).abs() < 1e-4);
        assert!((ro.y - (place.pad_t + card_height(ONE) * 0.5)).abs() < 1e-4);

        // Close dissolve (p = 0.5): opacity = 0.5, scale = 0.9925, zero offset.
        let (cop, cs, coff) = menu_motion_params(0.5, false, ONE);
        assert!((cop - 0.5).abs() < 1e-6);
        assert!((cs - (0.985 + 0.0075)).abs() < 1e-6);
        assert_eq!(coff, Vector::ZERO);

        // Parked pose is completely hidden (opacity 0), while an opening pose
        // stays strictly > 0 so the compositor maps and paces it immediately.
        let parked = menu_parked_look(ONE, place);
        assert_eq!(parked.opacity, Some(0.0));
        let opening_start = menu_surface_look(Some(lume_ui::Anim::open(OPEN_MS)), ONE, place);
        assert!(opening_start.opacity.is_some_and(|o| o > 0.0));
    }

    #[test]
    fn a_resize_takes_the_open_menu_along_and_lets_the_parked_one_go() {
        let id = window::Id::unique();
        let mut popup = Some(id);
        assert_eq!(menu_popup_after_resize(true, &mut popup), Some(MenuMove::Follow(id)));
        assert_eq!(popup, Some(id));
        // Gone at the first size of a drag, and none left for the next ones.
        assert_eq!(menu_popup_after_resize(false, &mut popup), Some(MenuMove::Drop(id)));
        assert_eq!(popup, None, "the next pointer over the button makes another");
        assert_eq!(menu_popup_after_resize(false, &mut popup), None);
    }

    #[test]
    fn resizing_the_main_window_repositions_the_popup_instead_of_recreating_it() {
        use cosmic::iced::futures::StreamExt;
        use cosmic::iced::runtime::platform_specific::{self, wayland};
        use cosmic::iced::runtime::{Action, task};

        let popup_id = window::Id::unique();
        for (size, maximized, expected_right) in [
            (Size::new(1280.0, 762.0), true, 1280),
            (Size::new(1024.0, 762.0), false, 1022),
        ] {
            let task = reposition_popup_task(popup_id, size, ONE, Edge { maximized, ..FRAMED });
            let actions: Vec<_> = cosmic::iced::futures::executor::block_on(async {
                task::into_stream(task).expect("reposition task stream").collect().await
            });

            assert_eq!(actions.len(), 1);
            match &actions[0] {
                Action::PlatformSpecific(platform_specific::Action::Wayland(wayland::Action::Popup(
                    wayland::popup::Action::Reposition { id, positioner },
                ))) => {
                    assert_eq!(*id, popup_id);
                    let surf_right = positioner.anchor_rect.x + positioner.offset.0;
                    assert_eq!(
                        surf_right,
                        expected_right + past_window(),
                        "size={size:?} max={maximized}: repositioned popup right edge"
                    );
                }
                _ => panic!("expected popup Reposition action, never get_popup with an existing id"),
            }
        }
    }

    #[test]
    fn tab_tab_enter_and_arrows_navigate_every_menu_control() {
        // Tab, Tab, Enter matches F20: New Tab (0) -> Split Right (1) -> PaneSplit(Vertical).
        for shape in [ONE, SPLIT] {
            let items = menu_items(shape);
            let f1 = step_menu_focus(None, MenuNav::Next, shape, AppTheme::Dark);
            assert_eq!(f1.map(|i| items[i]), Some(MenuItem::TabNew));
            let f2 = step_menu_focus(f1, MenuNav::Next, shape, AppTheme::Dark);
            assert_eq!(f2.map(|i| items[i]), Some(MenuItem::SplitVertical));
            assert!(matches!(
                items[f2.unwrap()].message(),
                Message::FromMenu(inner) if matches!(*inner, Message::PaneSplit(pane_grid::Axis::Vertical))
            ));

            // Shift+Tab wraps backwards to the last item ("Keyboard Shortcuts").
            let back = step_menu_focus(None, MenuNav::Prev, shape, AppTheme::Dark);
            assert_eq!(back.map(|i| items[i]), Some(MenuItem::Shortcuts));

            // ArrowDown enters the Appearance row on the active theme, then Zoom on 100%,
            // and ArrowLeft/ArrowRight cycle horizontally inside those rows.
            let mut f = None;
            let down_steps = if shape.panes { 7 } else { 5 };
            for _ in 0..down_steps {
                f = step_menu_focus(f, MenuNav::Down, shape, AppTheme::Dark);
            }
            assert_eq!(f.map(|i| items[i]), Some(MenuItem::Theme(AppTheme::Dark)));
            let f_left = step_menu_focus(f, MenuNav::Left, shape, AppTheme::Dark);
            assert_eq!(f_left.map(|i| items[i]), Some(MenuItem::Theme(AppTheme::Light)));
            let f_zoom = step_menu_focus(f_left, MenuNav::Down, shape, AppTheme::Dark);
            assert_eq!(f_zoom.map(|i| items[i]), Some(MenuItem::Zoom(0)));
            let f_plus = step_menu_focus(f_zoom, MenuNav::Right, shape, AppTheme::Dark);
            assert_eq!(f_plus.map(|i| items[i]), Some(MenuItem::Zoom(1)));
            assert!(matches!(items[f_plus.unwrap()].message(), Message::Zoom(1)));
        }
    }

    /// The measures the menu always had, by hand: what `nevoa` brought in is
    /// not to move them.
    /// Enter presses the row the pointer is on, and none once it is on the zoom.
    #[test]
    fn enter_presses_what_the_pointer_is_on_and_not_where_it_was() {
        for shape in [ONE, SPLIT] {
            for item in menu_items(shape) {
                assert_eq!(pressed(place_of(Some(item), shape), shape), Some(item));
            }
            assert_eq!(pressed(place_of(None, shape), shape), None);
        }
        assert_eq!(place_of(Some(MenuItem::PaneClose), ONE), None, "of a menu that does not have it");
    }

    #[test]
    fn in_hoje_the_menu_measures_what_it_did() {
        if nevoa::on() {
            return;
        }
        let line = lume_ui::text::Style::Subheadline.line_height();
        assert_eq!((menu_w(ONE), surf_w(ONE), card_top()), (250.0, 300, 50.0));
        assert_eq!((card_height(ONE), card_height(SPLIT)), (259.0 + line, 313.0 + line));
        let place = popup_placement(Size::new(1024.0, 762.0), ONE, FRAMED);
        assert_eq!((place.surf_right, place.surf_top, place.pad_l, place.pad_r, place.pad_t), (1022, 8, 39.0, 11.0, 43.0));
    }

    #[test]
    fn the_tab_s_row_is_there_with_several_tabs_only() {
        let items = |panes, tabs| menu_items(Shape { panes, tabs, wider: 0 });
        assert!(!items(false, false).contains(&MenuItem::TabClose) && !items(true, false).contains(&MenuItem::TabClose));
        assert!(items(false, true).contains(&MenuItem::TabClose) && !items(false, true).contains(&MenuItem::PaneClose));
        assert!(items(true, true).contains(&MenuItem::TabClose) && items(true, true).contains(&MenuItem::PaneClose));
        // The row says the pane, and in `nevoa` it is the pane.
        let Message::FromMenu(message) = MenuItem::PaneClose.message() else { panic!() };
        assert_eq!(matches!(*message, Message::PaneClose), nevoa::on());
        assert_eq!(matches!(*message, Message::TabClose(None)), !nevoa::on());
    }

    #[test]
    fn menu_backdrop_captures_navigation_keys_before_background_controls() {
        use cosmic::iced::core::renderer::Headless;
        use cosmic::iced::core::widget::operation::{self, Operation, Outcome};
        use cosmic::iced::keyboard::{Location, key::Code};

        let mut renderer = cosmic::iced::futures::executor::block_on(
            <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia")),
        )
        .expect("tiny-skia headless renderer");
        let bg_btn: Element<'_, Message> = widget::button::custom(lume_ui::text::body("Behind"))
            .on_press(Message::TabClose(None))
            .into();
        let mut ui = cosmic::iced::runtime::user_interface::UserInterface::build(
            layered(bg_btn, Some(menu_backdrop(true))),
            Size::new(200.0, 100.0),
            Default::default(),
            &mut renderer,
        );
        // Focus the button behind the backdrop, then send Tab and Enter.
        let mut op: Box<dyn Operation<()>> = Box::new(operation::focusable::focus_next());
        loop {
            ui.operate(&renderer, op.as_mut());
            match op.finish() {
                Outcome::Chain(next) => op = next,
                Outcome::None | Outcome::Some(()) => break,
            }
        }
        let press = |named: Named, code: Code| {
            Event::Keyboard(KeyEvent::KeyPressed {
                key: Key::Named(named),
                modified_key: Key::Named(named),
                physical_key: cosmic::iced::keyboard::key::Physical::Code(code),
                location: Location::Standard,
                modifiers: Modifiers::empty(),
                text: None,
                repeat: false,
            })
        };
        let mut messages = Vec::new();
        let (_, statuses) = ui.update(
            &[
                press(Named::Tab, Code::Tab),
                press(Named::Enter, Code::Enter),
                press(Named::Escape, Code::Escape),
            ],
            mouse::Cursor::Unavailable,
            &mut renderer,
            &mut cosmic::iced::core::clipboard::Null,
            &mut messages,
        );
        assert_eq!(
            statuses,
            vec![
                iced::event::Status::Captured,
                iced::event::Status::Captured,
                iced::event::Status::Captured,
            ]
        );
        assert!(matches!(
            messages.as_slice(),
            [Message::MenuNav(MenuNav::Next), Message::MenuNav(MenuNav::Activate), Message::MenuClose]
        ));
    }

    #[test]
    fn closing_backdrop_absorbs_release_and_clicks_without_leaking_behind() {
        use cosmic::iced::core::renderer::Headless;
        use cosmic::iced::keyboard::{Location, key::Code};

        let mut renderer = cosmic::iced::futures::executor::block_on(
            <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia")),
        )
        .expect("tiny-skia headless renderer");
        let bg_btn: Element<'_, Message> = widget::button::custom(lume_ui::text::body("Behind"))
            .width(Length::Fill)
            .height(Length::Fill)
            .on_press(Message::TabClose(None))
            .into();
        let mut ui = cosmic::iced::runtime::user_interface::UserInterface::build(
            layered(bg_btn, Some(menu_backdrop(false))),
            Size::new(200.0, 100.0),
            Default::default(),
            &mut renderer,
        );
        let over = mouse::Cursor::Available(Point::new(50.0, 50.0));
        let key_press = |named: Named, code: Code| {
            Event::Keyboard(KeyEvent::KeyPressed {
                key: Key::Named(named),
                modified_key: Key::Named(named),
                physical_key: cosmic::iced::keyboard::key::Physical::Code(code),
                location: Location::Standard,
                modifiers: Modifiers::empty(),
                text: None,
                repeat: false,
            })
        };
        let mut messages = Vec::new();
        let (_, statuses) = ui.update(
            &[
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
                key_press(Named::Escape, Code::Escape),
                key_press(Named::Tab, Code::Tab),
            ],
            over,
            &mut renderer,
            &mut cosmic::iced::core::clipboard::Null,
            &mut messages,
        );
        assert_eq!(statuses, vec![iced::event::Status::Captured; 5]);
        assert!(messages.is_empty(), "closing backdrop must absorb clicks and menu keys silently: {messages:?}");
    }
}
