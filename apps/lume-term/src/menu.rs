// SPDX-License-Identifier: GPL-3.0-only
//! Unified header `⋯` action menu in authentic macOS Tahoe (`NSMenu`) style:
//! compact 26 px rows with aligned symbolic SF icons, native accent blue hover,
//! compact symbolic shortcuts (`⌃⇧T`), recessed Appearance segmented control
//! (`Auto | Claro | Escuro`), inline Zoom pill (`− | 100% | +` with reset), and
//! top-right anchored macOS open/dissolve motion.

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::platform_specific::shell::commands::motion::{self, Look as SurfaceLook, Motion};
use cosmic::iced::{self, Alignment, Background, Border, Color, Length, Padding, Point, Rectangle, Shadow, Size, Vector, window};
use cosmic::widget::{self, icon, pane_grid};
use cosmic_term::config::AppTheme;
use cosmic_term::shortcuts::{self, KeyBindAction};

use crate::lume;
use crate::prefs::{self, Page, PrefsMsg};
use crate::{App, Message};

pub const OPEN_MS: u64 = 145;
pub const CLOSE_MS: u64 = 110;

const MENU_W: f32 = 250.0;
const ROW_H: f32 = 26.0;
const ROW_RADIUS: f32 = 7.0;
const CARD_RIGHT_MARGIN: f32 = 12.0;
const CARD_TOP: f32 = lume::HEADER_UNIFIED_H + 4.0;
/// Top of the `xdg_popup` surface in main-window logical coordinates.
/// A multiple of 4 so the compositor places the popup on an exact physical
/// pixel boundary at 1.0, 1.25, 1.5 and 2.0 scale, matching the in-window
/// subpixel phase of the menu card.
const SURF_TOP: i32 = 8;
/// Transparent margin around the menu card inside its own `xdg_popup` surface
/// so the shadow (`blur_radius: 34`, `offset: (0, 14)`) and opening motion
/// never clip. Width matches `38 + 250 + 12 = 300`, a multiple of 4 so
/// physical widths are exact integers at 1.0, 1.25, 1.5 and 2.0 scale.
const SHADOW_PAD_L: f32 = 38.0;
const SHADOW_PAD_R: f32 = CARD_RIGHT_MARGIN;
const MAX_PAD_T: f32 = (CARD_TOP + 1.0) - SURF_TOP as f32;
const SHADOW_PAD_B: f32 = 52.0;
const SURF_W: u32 = (SHADOW_PAD_L + MENU_W + SHADOW_PAD_R) as u32;

/// `libcosmic`'s `ApplicationExt::view_main` wraps the window content in a
/// 1 px border container when unmaximized and 0 px when maximized.
pub(crate) fn window_frame_inset(maximized: bool) -> f32 {
    if maximized { 0.0 } else { 1.0 }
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

pub(crate) fn popup_placement(win_size: Size, maximized: bool) -> PopupPlacement {
    let inset = window_frame_inset(maximized);
    // Keep `surf_right` (and therefore `surf_left = surf_right - SURF_W`)
    // even so `surf_left * scale` lands on an exact physical pixel at 1.5x
    // without overflowing past the window's right edge.
    let surf_right = ((win_size.width.floor() as i32) & !1).max(SURF_W as i32);
    let surf_left = surf_right - SURF_W as i32;
    let card_left = (win_size.width - inset - CARD_RIGHT_MARGIN - MENU_W).max(surf_left as f32);
    let pad_l = (card_left - surf_left as f32).clamp(0.0, SURF_W as f32 - MENU_W);
    let pad_r = (SURF_W as f32 - pad_l - MENU_W).max(0.0);
    let pad_t = (CARD_TOP + inset - SURF_TOP as f32).max(0.0);
    PopupPlacement { surf_right, surf_top: SURF_TOP, pad_l, pad_r, pad_t }
}

/// Exact logical height of the menu card for `pane_count` panes, taking the
/// active UI text scale (`Style::Subheadline`) into account.
pub(crate) fn card_height(pane_count: usize) -> f32 {
    let sub_lh = lume_ui::text::Style::Subheadline.line_height();
    // Container padding (5 + 5 = 10) + 4 top rows (104) + divider (9) +
    // "Aparência" label (2 + 3 + sub_lh) + segmented control (30) +
    // zoom row (30) + divider (9) + 2 bottom rows (52) + 10 gaps (10)
    // = 259 + sub_lh. Multi-pane adds 2 rows (52) + 2 gaps (2) = +54.
    let base = if pane_count > 1 { 313.0 } else { 259.0 };
    base + sub_lh
}

/// Logical `(width, height)` of the `xdg_popup` surface, both multiples of 4.
pub(crate) fn popup_surface_size(pane_count: usize) -> (u32, u32) {
    let raw_h = (MAX_PAD_T + card_height(pane_count) + SHADOW_PAD_B).ceil() as u32;
    let h = raw_h.div_ceil(4) * 4;
    (SURF_W, h)
}

/// Builds the `xdg_positioner` anchoring the menu popup to the top-right of the
/// main window without overflowing past its right edge.
pub(crate) fn popup_positioner(
    win_size: Size,
    pane_count: usize,
) -> cosmic::iced::platform_specific::runtime::wayland::popup::SctkPositioner {
    use cosmic::cctk::sctk::reexports::protocols::xdg::shell::client::xdg_positioner::{Anchor, Gravity};
    use cosmic::iced::platform_specific::runtime::wayland::popup::SctkPositioner;

    let (w, h) = popup_surface_size(pane_count);
    let wf = w as f32;
    let hf = h as f32;
    let place = popup_placement(win_size, false);
    // SlideY (2) | FlipY (8) = 10: preserve horizontal alignment in tiled
    // windows while still preventing the menu from going off-screen vertically.
    SctkPositioner {
        size: Some((w, h)),
        size_limits: iced::Limits::NONE.min_width(wf).max_width(wf).min_height(hf).max_height(hf),
        anchor_rect: Rectangle { x: place.surf_right, y: place.surf_top, width: 1, height: 1 },
        anchor: Anchor::TopLeft,
        gravity: Gravity::BottomLeft,
        offset: (0, 0),
        constraint_adjustment: 10,
        reactive: true,
    }
}

pub(crate) fn popup_card_zone(win_size: Size, pane_count: usize, maximized: bool) -> Rectangle {
    let place = popup_placement(win_size, maximized);
    Rectangle::new(Point::new(place.pad_l, place.pad_t), Size::new(MENU_W, card_height(pane_count).ceil()))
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
    pane_count: usize,
    maximized: bool,
) -> cosmic::iced::platform_specific::runtime::wayland::popup::SctkPopupSettings {
    use cosmic::iced::platform_specific::runtime::wayland::popup::SctkPopupSettings;

    let positioner = popup_positioner(win_size, pane_count);
    let card_zone = popup_card_zone(win_size, pane_count, maximized);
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
/// the parent window changes size (maximize, restore, tile, or drag resize).
pub(crate) fn reposition_popup_task(popup_id: window::Id, win_size: Size, pane_count: usize) -> Task<Message> {
    let positioner = popup_positioner(win_size, pane_count);
    cosmic::iced::platform_specific::shell::commands::popup::reposition(popup_id, positioner)
}

/// Transparent click-catcher placed over the main window in `layered` while
/// the menu is open (not while closing), closing the menu on any press outside
/// the popup card without redrawing anything during the menu's animation.
pub(crate) fn menu_backdrop<'a>() -> Element<'a, Message> {
    widget::mouse_area(widget::Space::new().width(Length::Fill).height(Length::Fill))
        .on_press(Message::MenuClose)
        .on_right_press(Message::MenuClose)
        .on_middle_press(Message::MenuClose)
        .into()
}

fn build_menu_card<'a>(
    config: &shortcuts::ShortcutsConfig,
    theme: AppTheme,
    accent: Color,
    chrome: lume::TermChrome,
    pane_count: usize,
    is_maximized: bool,
    zoom_pct: i32,
) -> Element<'a, Message> {
    let is_dark = chrome.is_dark;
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

    let item = |glyph: icon::Handle, label: &'static str, action: Option<KeyBindAction>, msg: Message| {
        let raw = action.map(|a| prefs::accel(config, a)).unwrap_or_default();
        let first = raw.split(", ").next().unwrap_or("");
        let accel = compact_accel(first);
        mac_row(glyph, label, accel, fg, fg_icon, accent, Message::FromMenu(Box::new(msg)))
    };

    let mut items: Vec<Element<'a, Message>> = vec![
        item(lume::icons::add(), "Nova aba", Some(KeyBindAction::TabNew), Message::TabNew),
        item(
            lume::icons::split(),
            "Dividir à direita",
            Some(KeyBindAction::PaneSplitVertical),
            Message::PaneSplit(pane_grid::Axis::Vertical),
        ),
        item(
            lume::icons::split_h(),
            "Dividir abaixo",
            Some(KeyBindAction::PaneSplitHorizontal),
            Message::PaneSplit(pane_grid::Axis::Horizontal),
        ),
        item(lume::icons::find(), "Buscar no painel…", Some(KeyBindAction::Find), Message::Find(true)),
    ];

    if pane_count > 1 {
        items.push(item(
            if is_maximized { lume::icons::restore() } else { lume::icons::maximize() },
            if is_maximized { "Restaurar layout" } else { "Expandir painel" },
            Some(KeyBindAction::PaneToggleMaximized),
            Message::PaneToggleMaximized,
        ));
        items.push(item(
            lume::icons::close(),
            "Fechar painel",
            Some(KeyBindAction::TabClose),
            Message::TabClose(None),
        ));
    }

    let sec_label: Element<'a, Message> = widget::container(
        lume_ui::text::emphasized("Aparência", lume_ui::text::Style::Subheadline)
            .class(cosmic::style::Text::Color(fg_sec)),
    )
    .padding(Padding { top: 2.0, right: 9.0, bottom: 3.0, left: 9.0 })
    .into();

    let appearance = appearance_segmented(theme, is_dark, fg);
    let zoom = zoom_row(zoom_pct, is_dark, fg, fg_icon);

    items.extend([
        mac_divider(is_dark),
        sec_label,
        appearance,
        zoom,
        mac_divider(is_dark),
        item(lume::icons::prefs(), "Configurações…", Some(KeyBindAction::Settings), Message::PrefsOpen),
        item(
            icon_keyboard(),
            "Atalhos de teclado",
            None,
            Message::Prefs(PrefsMsg::Page(Page::Shortcuts)),
        ),
    ]);

    let content = widget::column::with_children(items).spacing(1);
    // 100% solid opaque surface matching lume-term's opaque chrome standard (zero bleed-through).
    let bg = Color { a: 1.0, ..chrome.popover_bg };
    let border_col = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.14)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.13)
    };
    let shadow_col = Color::from_rgba(0.0, 0.0, 0.0, if is_dark { 0.52 } else { 0.18 });

    widget::container(content)
        .width(Length::Fixed(MENU_W))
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

/// Exact opacity, scale and logical offset for the menu card at animation
/// progress `p` (0..=1), shared by compositor-driven `lume_surface_motion_v1`
/// and the in-client `widget::motion` fallback.
///
/// - Open (145 ms): top-right anchored scale `0.94 -> 1.0` + `-4 px` drop,
///   pixel-snapped, zero bounce, opacity `p^0.75`.
/// - Close (110 ms): pure dissolve (opacity `1 -> 0`, subtle `0.985` scale,
///   zero slide-up).
fn menu_motion_params(p: f32, opening: bool, pane_count: usize) -> (f32, f32, Vector) {
    if opening && p >= 0.999 {
        return (1.0, 1.0, Vector::ZERO);
    }
    if opening {
        let est_h: f32 = if pane_count > 1 { 318.0 } else { 264.0 };
        let s = 0.94 + 0.06 * p;
        let dx = ((1.0 - s) * (MENU_W * 0.45)).round();
        let dy = (-(1.0 - s) * (est_h * 0.45) - 4.0 * (1.0 - p)).round();
        (p.powf(0.75).clamp(0.0, 1.0), s, Vector::new(dx, dy))
    } else {
        let s = 0.985 + 0.015 * p;
        (p.clamp(0.0, 1.0), s, Vector::ZERO)
    }
}

/// Builds the `lume_surface_motion_v1` pose equivalent to `widget::motion`
/// around the menu card's center inside the popup surface.
fn menu_surface_look(anim: Option<lume_ui::Anim>, pane_count: usize, place: PopupPlacement) -> SurfaceLook {
    let (p, opening) = match anim {
        Some(a) => (a.value(), a.opening()),
        None => (1.0, true),
    };
    let (opacity, scale, offset) = menu_motion_params(p, opening, pane_count);
    let origin = Point::new(place.pad_l + MENU_W * 0.5, place.pad_t + card_height(pane_count) * 0.5);
    SurfaceLook::new().opacity(opacity).scale(scale, origin).offset(offset)
}

/// Advances the menu's animation by one popup frame, marking only the popup
/// (or nothing, once the close finishes) as changed so the main window stays
/// asleep. Returns the popup `Id` to destroy when a close dissolve finishes.
fn step_menu_frame(
    menu: &mut bool,
    menu_anim: &mut Option<lume_ui::Anim>,
    menu_popup: &mut Option<window::Id>,
) -> Option<window::Id> {
    if let Some(anim) = *menu_anim
        && !anim.running()
    {
        *menu_anim = None;
        if !anim.opening() {
            *menu = false;
            let closed = menu_popup.take();
            cosmic::iced::runtime::window::changed(None);
            return closed;
        }
    }
    cosmic::iced::runtime::window::changed(*menu_popup);
    None
}

impl App {
    pub(crate) fn menu_closing(&self) -> bool {
        self.menu_anim.is_some_and(|a| !a.opening())
    }

    /// True while the menu is open and not playing its close dissolve.
    pub(crate) fn menu_active(&self) -> bool {
        self.menu && !self.menu_closing()
    }

    pub(crate) fn open_menu_popup(&self, popup_id: window::Id) -> Task<Message> {
        let Some(parent) = self.core.main_window_id() else {
            return Task::none();
        };
        let pane_count = self.pane_model.panes.panes.len();
        let maximized = self.core.window.is_maximized;
        let settings = popup_settings(parent, popup_id, self.win_size, pane_count, maximized);
        let open = cosmic::iced::platform_specific::shell::commands::popup::get_popup(settings);
        if motion::is_supported() {
            let place = popup_placement(self.win_size, maximized);
            let look = menu_surface_look(self.menu_anim, pane_count, place);
            return Task::batch([open, motion::surface_motion(popup_id, Motion::to(look).with_frame()).discard()]);
        }
        open
    }

    pub(crate) fn reposition_menu_popup(&self, popup_id: window::Id) -> Task<Message> {
        let pane_count = self.pane_model.panes.panes.len();
        reposition_popup_task(popup_id, self.win_size, pane_count)
    }

    pub(crate) fn sync_menu_popup_layout(&mut self) -> Task<Message> {
        let multi_pane = self.pane_model.panes.panes.len() > 1;
        if let Some(old_id) = self.menu_popup
            && self.menu_popup_multi_pane != multi_pane
        {
            self.menu_popup_multi_pane = multi_pane;
            let close_old = cosmic::iced::platform_specific::shell::commands::popup::destroy_popup(old_id);
            let new_id = window::Id::unique();
            self.menu_popup = Some(new_id);
            return Task::batch([close_old, self.open_menu_popup(new_id)]);
        }
        Task::none()
    }

    pub(crate) fn menu_popup_view(&self, chrome: lume::TermChrome) -> Element<'_, Message> {
        let config = shortcuts::ShortcutsConfig::new(self.config.shortcuts_custom.clone());
        let pane_count = self.pane_model.panes.panes.len();
        let card = build_menu_card(
            &config,
            self.config.app_theme,
            self.look.accent,
            chrome,
            pane_count,
            self.pane_model.panes.maximized().is_some(),
            self.zoom_percent(),
        );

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
                let (opacity, scale, offset) = menu_motion_params(p, opening, pane_count);
                widget::motion(card).opacity(opacity).scale(scale).offset(offset).into()
            }
        };

        let place = popup_placement(self.win_size, self.core.window.is_maximized);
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
        if let Some(closed_id) = step_menu_frame(&mut self.menu, &mut self.menu_anim, &mut self.menu_popup) {
            let destroy = cosmic::iced::platform_specific::shell::commands::popup::destroy_popup(closed_id);
            return Task::batch([destroy, self.focus_terminal()]);
        }
        if motion::is_supported()
            && let Some(popup_id) = self.menu_popup
        {
            let place = popup_placement(self.win_size, self.core.window.is_maximized);
            let look = menu_surface_look(self.menu_anim, self.pane_model.panes.panes.len(), place);
            return motion::surface_motion(popup_id, Motion::to(look).with_frame()).discard();
        }
        Task::none()
    }

    pub(crate) fn menu_set(&mut self, open: bool) -> Task<Message> {
        if open && !self.menu_active() {
            let multi_pane = self.pane_model.panes.panes.len() > 1;
            self.menu = true;
            self.menu_anim = Some(lume_ui::Anim::open(OPEN_MS));
            if let Some(existing) = self.menu_popup {
                if self.menu_popup_multi_pane == multi_pane {
                    return Task::none();
                }
                let close_old = cosmic::iced::platform_specific::shell::commands::popup::destroy_popup(existing);
                let id = window::Id::unique();
                self.menu_popup = Some(id);
                self.menu_popup_multi_pane = multi_pane;
                return Task::batch([close_old, self.open_menu_popup(id)]);
            }
            let id = window::Id::unique();
            self.menu_popup = Some(id);
            self.menu_popup_multi_pane = multi_pane;
            return self.open_menu_popup(id);
        } else if !open && self.menu_active() {
            if self.menu_popup.is_some() {
                self.menu_anim = Some(lume_ui::Anim::close(CLOSE_MS));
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
        self.menu_anim = None;
        self.menu_popup
            .take()
            .map(cosmic::iced::platform_specific::shell::commands::popup::destroy_popup)
            .unwrap_or_else(Task::none)
    }
}

/// Converts verbose shortcut text like `"Ctrl + Shift + T"` into compact macOS symbols `"⌃⇧T"`.
fn compact_accel(raw: &str) -> String {
    if raw.trim().is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len());
    for part in raw.split('+') {
        let tok = part.trim();
        match tok {
            "Ctrl" | "Control" => out.push('⌃'),
            "Shift" => out.push('⇧'),
            "Alt" | "Option" => out.push('⌥'),
            "Super" | "Meta" | "Cmd" => out.push('⌘'),
            other => out.push_str(other),
        }
    }
    out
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
    on_press: Message,
) -> Element<'a, Message> {
    let mut children: Vec<Element<'a, Message>> = vec![
        widget::container(icon::icon(glyph).size(13)).width(14).center_x(14).center_y(ROW_H).into(),
        lume_ui::text::body(label).width(Length::Fill).into(),
    ];
    if !accel.is_empty() {
        let kbd_col = Color { a: 0.48, ..fg };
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
                s.text_color = Some(fg);
                s.icon_color = Some(fg_icon);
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

fn appearance_segmented<'a>(active: AppTheme, is_dark: bool, fg: Color) -> Element<'a, Message> {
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
        let lbl = if selected {
            lume_ui::text::emphasized(label, lume_ui::text::Style::Subheadline)
        } else {
            lume_ui::text::subheadline(label)
        };
        let txt_col = if selected { fg } else { Color { a: 0.68, ..fg } };
        widget::button::custom(widget::container(lbl).center_x(Length::Fill).center_y(22))
            .width(Length::Fill)
            .padding(0)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| {
                    let mut s = widget::button::Style::new();
                    s.background = selected.then_some(Background::Color(on_bg));
                    s.border_radius = 6.0.into();
                    s.border_width = if selected { 0.5 } else { 0.0 };
                    s.border_color = if selected { on_edge } else { Color::TRANSPARENT };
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
            seg("Claro", AppTheme::Light),
            seg("Escuro", AppTheme::Dark),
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

fn zoom_row<'a>(pct: i32, is_dark: bool, fg: Color, fg_icon: Color) -> Element<'a, Message> {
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

    let cell_btn = |content: Element<'a, Message>, w: Length, msg: Message| -> Element<'a, Message> {
        widget::button::custom(widget::container(content).width(w).height(22).center_x(w).center_y(22))
            .padding(0)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| {
                    let mut s = widget::button::Style::new();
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
            .on_press(msg)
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
            cell_btn(lume_ui::text::body("−").into(), Length::Fixed(24.0), Message::Zoom(-1)),
            vdiv(),
            cell_btn(
                lume_ui::text::emphasized(format!("{pct}%"), lume_ui::text::Style::Subheadline).into(),
                Length::Fixed(44.0),
                Message::Zoom(0),
            ),
            vdiv(),
            cell_btn(lume_ui::text::body("+").into(), Length::Fixed(24.0), Message::Zoom(1)),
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

fn icon_zoom() -> icon::Handle {
    sym_svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round"><circle cx="11" cy="11" r="7"/><path d="M11 8v6M8 11h6M20 20l-3.6-3.6"/></svg>"##)
}

fn icon_keyboard() -> icon::Handle {
    sym_svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="5" width="20" height="14" rx="2.5"/><path d="M6 9.5h.01M10 9.5h.01M14 9.5h.01M18 9.5h.01M7 14.5h10"/></svg>"##)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layered;
    use cosmic::iced::advanced::layout::{self, Layout};
    use cosmic::iced::advanced::renderer;
    use cosmic::iced::advanced::widget::{Tree, Widget, tree};
    use cosmic::iced::{Rectangle, Size, mouse};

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
        widget::container(lume_ui::text::body("Nova aba")).into()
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

        let mut open = layered(content(), Some(menu_backdrop()));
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

    #[test]
    fn popup_geometry_matches_in_window_position_and_leaves_more_button_clickable() {
        let parent = window::Id::unique();
        let popup = window::Id::unique();
        for win_size in [Size::new(1024.0, 768.0), Size::new(1280.0, 762.0), Size::new(1023.0, 762.0), Size::new(420.0, 220.0)] {
            for maximized in [false, true] {
                let inset = window_frame_inset(maximized);
                for pane_count in [1, 2] {
                    let settings = popup_settings(parent, popup, win_size, pane_count, maximized);
                    assert!(!settings.grab, "grab must stay false so the 110 ms close dissolve runs");
                    let (w, h) = settings.positioner.size.expect("explicit popup size");
                    assert_eq!(w % 4, 0, "surface width {w} must be a multiple of 4 for fractional scales");
                    assert_eq!(h % 4, 0, "surface height {h} must be a multiple of 4 for fractional scales");

                    // Anchor::TopLeft + Gravity::BottomLeft places the surface's top-right
                    // at anchor_rect.top_left + offset.
                    let surf_right = settings.positioner.anchor_rect.x + settings.positioner.offset.0;
                    let surf_left = surf_right - w as i32;
                    let surf_top = settings.positioner.anchor_rect.y + settings.positioner.offset.1;
                    assert!(surf_right <= win_size.width as i32, "must not overflow past window right edge");
                    assert_eq!(surf_left % 2, 0, "surface left {surf_left} must stay even for exact 1.5x alignment");
                    assert_eq!(surf_top % 4, 0, "surface top {surf_top} must be a multiple of 4");
                    assert!(surf_top >= 0, "popup top {surf_top} must stay inside the window");

                    let zone = settings.input_zone.as_ref().expect("input_zone restricting hits to the card");
                    assert_eq!(zone.len(), 1);
                    let z = zone[0];
                    // Card position in main-window coordinates must match the in-window menu
                    // (including libcosmic's 1 px view_main border inset when unmaximized).
                    let card_left = surf_left as f32 + z.x;
                    let card_top = surf_top as f32 + z.y;
                    let expected_left = win_size.width - inset - CARD_RIGHT_MARGIN - MENU_W;
                    let expected_top = CARD_TOP + inset;
                    assert!(
                        (card_left - expected_left).abs() < 1e-4,
                        "win={win_size:?} max={maximized}: card_left {card_left} vs {expected_left}"
                    );
                    assert!(
                        (card_top - expected_top).abs() < 1e-4,
                        "win={win_size:?} max={maximized}: card_top {card_top} vs {expected_top}"
                    );
                    assert!((z.width - MENU_W).abs() < 1e-4);

                    // The `⋯` button center (win_w - 49, 22.5) must lie outside the popup's input_zone.
                    let more_in_popup = Point::new((win_size.width - 49.0) - surf_left as f32, 22.5 - surf_top as f32);
                    assert!(!z.contains(more_in_popup), "popup shadow margin must not intercept clicks on ⋯");

                    // The "Dividir à direita" row center (win_w - 137, 95) must lie inside the input_zone.
                    let split_in_popup = Point::new((win_size.width - 137.0) - surf_left as f32, 95.0 - surf_top as f32);
                    assert!(z.contains(split_in_popup), "menu row must lie inside popup input_zone");
                }
            }
        }
    }

    #[test]
    fn menu_card_layout_fits_inside_popup_input_zone_and_shadow_margins() {
        use cosmic::iced::core::renderer::Headless;
        let renderer = cosmic::iced::futures::executor::block_on(
            <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia")),
        )
        .expect("tiny-skia headless renderer");
        let config = shortcuts::ShortcutsConfig::new(Default::default());
        let chrome = lume::TermChrome::from_surface(Color::BLACK, Color::WHITE, 1.0, Color::from_rgb(0.0, 0.5, 1.0));

        for pane_count in [1, 2] {
            let mut card = build_menu_card(&config, AppTheme::Dark, chrome.accent, chrome, pane_count, false, 100);
            let mut tree = Tree::new(card.as_widget());
            let limits = layout::Limits::new(Size::ZERO, Size::new(MENU_W, 800.0));
            let node = card.as_widget_mut().layout(&mut tree, &renderer, &limits);
            let sz = node.size();
            let est = card_height(pane_count);
            let (_, surf_h) = popup_surface_size(pane_count);
            assert!((sz.width - MENU_W).abs() < 0.5, "pane_count={pane_count}: width {}", sz.width);
            assert!(
                (sz.height - est).abs() <= 1.0,
                "pane_count={pane_count}: measured height {} vs estimate {est}",
                sz.height
            );
            // Bottom shadow extends offset.y (14) + blur_radius (34) = 48 px below the card.
            assert!(
                MAX_PAD_T + sz.height + 48.0 <= surf_h as f32,
                "pane_count={pane_count}: bottom shadow clipped ({} + {} + 48 > {surf_h})",
                MAX_PAD_T,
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
        let closed = step_menu_frame(&mut menu, &mut anim, &mut popup);
        assert_eq!(closed, None);
        assert!(menu && popup == Some(popup_id));
        assert_eq!(cosmic::iced::runtime::window::take_changed(), Some(vec![popup_id]));

        // Opening finished: final crisp frame on the popup only.
        anim = Some(lume_ui::Anim::open(0));
        let closed = step_menu_frame(&mut menu, &mut anim, &mut popup);
        assert_eq!(closed, None);
        assert!(menu && anim.is_none() && popup == Some(popup_id));
        assert_eq!(cosmic::iced::runtime::window::take_changed(), Some(vec![popup_id]));

        // While closing: only the popup changes.
        anim = Some(lume_ui::Anim::close(CLOSE_MS));
        let closed = step_menu_frame(&mut menu, &mut anim, &mut popup);
        assert_eq!(closed, None);
        assert!(menu && anim.is_some() && popup == Some(popup_id));
        assert_eq!(cosmic::iced::runtime::window::take_changed(), Some(vec![popup_id]));

        // Closing finished: destroys the popup and marks zero windows changed.
        anim = Some(lume_ui::Anim::close(0));
        let closed = step_menu_frame(&mut menu, &mut anim, &mut popup);
        assert_eq!(closed, Some(popup_id));
        assert!(!menu && anim.is_none() && popup.is_none());
        assert_eq!(cosmic::iced::runtime::window::take_changed(), Some(Vec::new()));
    }

    #[test]
    fn menu_motion_params_and_surface_look_preserve_exact_curve_and_rest_pose() {
        // Opening start (p = 0): 0 opacity, 0.94 scale, top-right anchor + -4 px drop.
        let (op0, s0, off0) = menu_motion_params(0.0, true, 1);
        assert_eq!(op0, 0.0);
        assert!((s0 - 0.94).abs() < 1e-6);
        assert_eq!(off0, Vector::new((0.06f32 * MENU_W * 0.45).round(), (-0.06f32 * 264.0 * 0.45 - 4.0).round()));

        // Opening midpoint (p = 0.5): opacity = 0.5^0.75.
        let (op5, s5, _) = menu_motion_params(0.5, true, 2);
        assert!((op5 - 0.5f32.powf(0.75)).abs() < 1e-6);
        assert!((s5 - 0.97).abs() < 1e-6);

        // Rest pose (anim = None): opacity 1.0, scale 1.0, offset 0 around card center.
        let place = popup_placement(Size::new(1024.0, 762.0), false);
        let rest = menu_surface_look(None, 1, place);
        assert_eq!(rest.opacity, Some(1.0));
        assert_eq!(rest.offset, Some(Vector::ZERO));
        let (rs, ro) = rest.scale.expect("scale");
        assert_eq!(rs, 1.0);
        assert!((ro.x - (place.pad_l + MENU_W * 0.5)).abs() < 1e-4);
        assert!((ro.y - (place.pad_t + card_height(1) * 0.5)).abs() < 1e-4);

        // Close dissolve (p = 0.5): opacity = 0.5, scale = 0.9925, zero offset.
        let (cop, cs, coff) = menu_motion_params(0.5, false, 1);
        assert!((cop - 0.5).abs() < 1e-6);
        assert!((cs - (0.985 + 0.0075)).abs() < 1e-6);
        assert_eq!(coff, Vector::ZERO);
    }

    #[test]
    fn resizing_the_main_window_repositions_the_popup_instead_of_recreating_it() {
        use cosmic::iced::futures::StreamExt;
        use cosmic::iced::runtime::platform_specific::{self, wayland};
        use cosmic::iced::runtime::{Action, task};

        let popup_id = window::Id::unique();
        let maximized = Size::new(1280.0, 762.0);
        let task = reposition_popup_task(popup_id, maximized, 1);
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
                assert_eq!(surf_right, 1280, "repositioned popup must hug the maximized window's right edge");
            }
            _ => panic!("expected popup Reposition action, never get_popup with an existing id"),
        }
    }
}
