//! The card's views: the header, the footer, the windows' thumbnails, pills
//! and quick-action buttons, and the four styles. What differs where it is
//! shown (the windows' pictures and icons, how pieces are put on top of each
//! other, where the selection ring is, the messages) comes from a [`Host`].

use std::rc::Rc;
use std::sync::LazyLock;

use cosmic::Element;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::mouse::Interaction;
use cosmic::iced::widget::{mouse_area, pin};
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding, Point, Shadow, Vector};
use cosmic::widget::{self, container, svg, text};
use lume_shell_core::switcher::SwitcherStyle;
use lume_ui::palette::{self, Palette};

use crate::geo::*;

/// A quick action on a window: its buttons on the card, and the keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickAction {
    Close,
    Minimize,
}

/// A window (or an app's windows, grouped) on the card.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Item {
    /// The app's name ("Google Chrome").
    pub app: String,
    /// The window's title, or the app's name when it has none.
    pub title: String,
    /// "WS 2".
    pub ws_label: String,
    /// Its display ("HDMI-A-1"), "" when unknown.
    pub monitor: String,
    pub minimized: bool,
    /// The windows it stands for (`>= 1`).
    pub group_count: usize,
}

/// What the card shows.
pub struct Card<'c> {
    pub look: &'c Palette,
    pub style: SwitcherStyle,
    /// The screen the card is laid out for (logical px, the bar included).
    pub screen: (f32, f32),
    pub items: &'c [Item],
    pub selected: usize,
    /// The selection is shown (the bar's switcher: while it runs).
    pub active: bool,
    pub hovered: Option<usize>,
    pub hover_action: Option<(usize, QuickAction)>,
    pub quick_actions: bool,
    /// The minimized windows' picker (Super+Shift+M).
    pub minimized: bool,
    /// The header's pill ("Alt+Tab", "Minimized").
    pub tag: &'static str,
    /// The header's title ("Workspace 1", "All Workspaces").
    pub scope: String,
    /// Windows grouped by app: the count says apps.
    pub grouped: bool,
    /// Opened by a held modifier: the footer says to let it go.
    pub holding: bool,
    /// "Alt" or "Super".
    pub modifier: &'static str,
}

/// A window's thumbnail box, for [`Host::picture`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Picture {
    pub w: f32,
    pub h: f32,
    pub radius: f32,
    /// The app icon's size while there is no capture.
    pub icon_px: f32,
    /// The whole picture's opacity (a minimized or far window is faded).
    pub alpha: f32,
    /// The box's own fill, under the capture.
    pub bg: Color,
}

/// What the card's host gives it.
pub trait Host<'a, M: Clone + 'a> {
    /// Window `i`'s app icon, `size` px, at `opacity`.
    fn icon(&self, i: usize, size: f32, opacity: f32) -> Element<'a, M>;
    /// Window `i`'s picture, filling `pic.w` x `pic.h`.
    fn picture(&self, i: usize, pic: Picture) -> Element<'a, M>;
    /// `layers` on top of each other, the first one giving the size (an
    /// iced `stack`, or anything that draws the same).
    fn stack(&self, layers: Vec<Element<'a, M>>) -> Element<'a, M>;
    /// The selection ring (TahoeCards), for the window whose card is at
    /// `at`: placed where the ring is now.
    fn ring(&self, ring: Element<'a, M>, at: Point) -> Element<'a, M>;
    fn activate(&self, i: usize) -> M;
    /// The pointer came over window `i` (`true`), or left it.
    fn hover(&self, i: usize, entered: bool) -> M;
    fn hover_action(&self, action: Option<(usize, QuickAction)>) -> M;
    /// A press on a quick-action button (none: the press goes to the window).
    fn act(&self, i: usize, kind: QuickAction) -> Option<M>;
}

/// The card's symbols (the bar's, from the icon fonts the QML shell draws
/// with; see the bar's assets/icons).
pub const SYMBOLS: &[(&str, &[u8])] = &[
    ("desktop_windows", include_bytes!("../assets/desktop_windows.svg")),
    ("minimize", include_bytes!("../assets/minimize.svg")),
    ("minus", include_bytes!("../assets/minus.svg")),
    ("monitor", include_bytes!("../assets/monitor.svg")),
    ("select_window", include_bytes!("../assets/select_window.svg")),
    ("xmark", include_bytes!("../assets/xmark.svg")),
];

fn symbol(name: &str) -> svg::Handle {
    static HANDLES: LazyLock<Vec<(&'static str, svg::Handle)>> =
        LazyLock::new(|| SYMBOLS.iter().map(|&(n, bytes)| (n, svg::Handle::from_memory(bytes))).collect());
    HANDLES.iter().find(|(n, _)| *n == name).map_or_else(
        || HANDLES.iter().find(|(n, _)| *n == "xmark").map(|(_, h)| h.clone()).expect("xmark"),
        |(_, h)| h.clone(),
    )
}

/// A symbol, recolored.
pub fn icon<'a, M: 'a>(name: &str, size: f32, color: Color) -> Element<'a, M> {
    svg(symbol(name))
        .width(size)
        .height(size)
        .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(color) })))
        .into()
}

/// What stands for an app with no icon: in the theme's secondary text color
/// (a fixed white faded to nothing on the light card).
pub fn fallback_icon<'a, M: 'a>(look: &Palette, size: f32, opacity: f32) -> Element<'a, M> {
    icon("desktop_windows", (size * 0.72).max(14.0), fallback_color(look, opacity))
}

/// The color of [`fallback_icon`].
pub fn fallback_color(look: &Palette, opacity: f32) -> Color {
    let c = look.fg_subtle;
    Color { a: c.a * opacity, ..c }
}

/// The card's frame: its glass, the opaque frame every shell card has
/// (`lume_ui::frame`) and its shadow, clipping what is inside.
///
/// On the popups' material (F70; `look` from `Palette::popup_look`) the card
/// is the material's and casts its two short contact shadows instead of the
/// wide one, light enough for lume-comp never to take them for card.
pub fn frame<'a, M: 'a>(width: f32, look: &Palette, content: Element<'a, M>) -> Element<'a, M> {
    let card = look.card;
    let shadow = match look.glass {
        Some(g) => g.contact[0],
        None => Shadow { color: card.shadow, offset: Vector::new(0.0, 10.0), blur_radius: 24.0 },
    };
    let framed = lume_ui::frame::framed(container(content).width(width).clip(true), card.bg, CARD_RADIUS, card.frame, shadow);
    match look.glass {
        Some(g) => framed.and_shadow(g.contact[1]).into(),
        None => framed.into(),
    }
}

/// A window's tile on the popups' material: a bubble of the same glass, the
/// material's hover veil over it under the pointer, the accent's soft tint
/// and outline when selected. None off the material (the tile keeps its own
/// background and hairline).
fn glass_tile(look: &Palette, selected: bool, hovered: bool) -> Option<lume_ui::relief::Relief> {
    let g = look.glass?;
    let bubble = g.bubble;
    Some(if selected {
        lume_ui::relief::Relief {
            ring: look.accent_outline,
            ..bubble.filled(bubble.fill.map(|c| palette::over(c, look.accent_soft, 0.72)))
        }
    } else if hovered {
        bubble.filled(bubble.fill.map(|c| palette::atop(g.hover, c)))
    } else {
        bubble
    })
}

/// The card's content, in its style (the frame goes around it).
pub fn view<'a, M: Clone + 'a>(c: &Card<'_>, host: &impl Host<'a, M>) -> Element<'a, M> {
    match c.style {
        SwitcherStyle::TahoeCards => tahoe_cards(c, host),
        SwitcherStyle::MacosIcons => macos_icons(c, host),
        SwitcherStyle::SpotlightList => spotlight_list(c, host),
        SwitcherStyle::CoverStrip => cover_strip(c, host),
    }
}

impl Card<'_> {
    pub fn size(&self) -> (f32, f32) {
        card_size(self.style, self.items.len(), self.screen)
    }

    fn header<'a, M: 'a>(&self, width: f32) -> Element<'a, M> {
        let look = self.look;
        let count = self.items.len();
        let unit = if self.grouped {
            if count == 1 { "app" } else { "apps" }
        } else if count == 1 {
            "window"
        } else {
            "windows"
        };
        let pill_bg = look.accent_soft;
        let pill_edge = look.accent_outline;
        let slot_pill = container(
            text(self.tag).size(lume_ui::text::px(11.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.accent)),
        )
        .padding([3.0, 8.0])
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(pill_bg)),
            border: Border { radius: 8.0.into(), width: 1.0, color: pill_edge },
            ..Default::default()
        })));

        let mut right_parts = Vec::new();
        if count > 0 {
            right_parts.push(format!("{count} {unit}"));
            if self.style == SwitcherStyle::CoverStrip && count > 1 {
                right_parts.push(format!("{} / {count}", self.selected + 1));
            }
        }
        let header = widget::row::with_children(vec![
            icon(if self.minimized { "minimize" } else { "select_window" }, 16.0, look.fg_subtle),
            widget::Space::new().width(8).into(),
            slot_pill.into(),
            widget::Space::new().width(10).into(),
            text(self.scope.clone())
                .size(lume_ui::text::px(13.0))
                .font(cosmic::font::semibold())
                .class(cosmic::style::Text::Color(look.fg))
                .into(),
            widget::Space::new().width(Length::Fill).into(),
            text(right_parts.join("  ·  ")).size(lume_ui::text::px(12.0)).class(cosmic::style::Text::Color(look.fg_subtle)).into(),
        ])
        .align_y(Alignment::Center)
        .padding([0.0, PAD + 4.0]);

        container(header).width(width).height(HEADER_H).align_y(Alignment::Center).into()
    }

    fn footer<'a, M: 'a>(&self, width: f32) -> Element<'a, M> {
        let look = self.look;
        let count = self.items.len();
        let mod_name = self.modifier;
        let content: Element<'a, M> = if count == 0 {
            let msg = if self.minimized { "Super+M minimizes the active window" } else { "No windows available" };
            text(msg).size(lume_ui::text::px(11.5)).class(cosmic::style::Text::Color(look.fg_subtle)).into()
        } else if self.quick_actions {
            let release_text = if self.holding {
                format!("Release {mod_name} to switch")
            } else {
                "Enter Switch  ·  Esc Close".into()
            };
            widget::row::with_children(vec![
                keycap(look, "Tab"),
                hint_lbl(look, "Next"),
                hint_dot(look),
                keycap(look, "Shift+Tab"),
                hint_lbl(look, "Prev"),
                hint_dot(look),
                keycap(look, "Q"),
                hint_lbl(look, "Close"),
                hint_dot(look),
                keycap(look, "M"),
                hint_lbl(look, "Minimize"),
                widget::Space::new().width(Length::Fill).into(),
                // One line: what does not fit ends in an ellipsis (the
                // card is wide enough for it, `FOOTER_MIN_W`, at the
                // usual text size).
                text(release_text)
                    .size(lume_ui::text::px(11.0))
                    .font(cosmic::font::semibold())
                    .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                    .class(cosmic::style::Text::Color(look.fg_subtle))
                    .into(),
            ])
            .spacing(5)
            .align_y(Alignment::Center)
            .padding([0.0, PAD + 4.0])
            .into()
        } else {
            let hint = if self.holding {
                format!("Tab Next  ·  Shift+Tab Prev  ·  Release {mod_name} to switch  ·  Esc Cancel")
            } else {
                "IJKL / Arrows Navigate  ·  Enter Switch  ·  Esc Close".into()
            };
            text(hint)
                .size(lume_ui::text::px(11.0))
                .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                .class(cosmic::style::Text::Color(look.fg_subtle))
                .into()
        };

        container(content)
            .width(width)
            .height(HINT_H)
            .align_x(if count > 0 && self.quick_actions { Alignment::Start } else { Alignment::Center })
            .align_y(Alignment::Center)
            .into()
    }

    fn selected(&self, i: usize) -> bool {
        self.active && i == self.selected
    }

    /// A window's picture inside `w x h`, with its WS/min pills at the top
    /// left and its quick actions at the top right.
    #[allow(clippy::too_many_arguments)]
    fn thumb_box<'a, M: Clone + 'a>(
        &self,
        host: &impl Host<'a, M>,
        i: usize,
        w: f32,
        h: f32,
        radius: f32,
        icon_px: f32,
        show_badges: bool,
        show_actions: bool,
        dim_factor: f32,
    ) -> Element<'a, M> {
        let look = self.look;
        let e = &self.items[i];
        let bg = palette::over(look.card.bg, look.button, 0.85);
        let alpha = if e.minimized { 0.52 * dim_factor } else { dim_factor };
        let mut layers: Vec<Element<'a, M>> = vec![host.picture(i, Picture { w, h, radius, icon_px, alpha, bg })];

        if show_badges {
            let mut pills: Vec<Element<'a, M>> = vec![overlay_pill(
                e.ws_label.clone(),
                Color::from_rgba(0.07, 0.08, 0.11, 0.72),
                Color::from_rgba(1.0, 1.0, 1.0, 0.94),
            )];
            if e.minimized {
                pills.push(overlay_pill("min".into(), Color::from_rgba(0.75, 0.52, 0.12, 0.82), Color::WHITE));
            }
            if e.group_count > 1 {
                pills.push(overlay_pill(format!("×{}", e.group_count), look.accent, look.fg_on_accent));
            }
            let bar = widget::row::with_children(pills).spacing(4).align_y(Alignment::Center);
            layers.push(pin(bar).x(7.0).y(7.0).into());
        }

        if show_actions && self.quick_actions {
            let mut btns: Vec<Element<'a, M>> = Vec::new();
            if !e.minimized {
                btns.push(self.action_btn(host, i, QuickAction::Minimize, 24.0));
            }
            btns.push(self.action_btn(host, i, QuickAction::Close, 24.0));
            let row_w = btns.len() as f32 * 24.0 + (btns.len().saturating_sub(1) as f32) * 5.0;
            let bar = widget::row::with_children(btns).spacing(5).align_y(Alignment::Center);
            layers.push(pin(bar).x((w - row_w - 7.0).max(4.0)).y(7.0).into());
        }

        container(host.stack(layers)).width(w).height(h).into()
    }

    fn action_btn<'a, M: Clone + 'a>(&self, host: &impl Host<'a, M>, i: usize, kind: QuickAction, size: f32) -> Element<'a, M> {
        let look = self.look;
        let hot = self.hover_action == Some((i, kind));
        let rest = if look.dark { Color::from_rgba(0.11, 0.12, 0.16, 0.82) } else { Color::from_rgba(0.98, 0.98, 1.0, 0.88) };
        let rest_edge = Color::from_rgba(1.0, 1.0, 1.0, if look.dark { 0.14 } else { 0.35 });
        let (icon_name, lit) = match kind {
            QuickAction::Close => ("xmark", look.danger),
            QuickAction::Minimize => ("minus", look.accent),
        };
        let (bg, fg, edge) = if hot { (lit, look.fg_on_accent, lit) } else { (rest, look.fg, rest_edge) };
        let r = size / 2.0;
        let glyph = icon(icon_name, (size * 0.44).max(10.0), fg);
        let pill = container(glyph)
            .width(size)
            .height(size)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(bg)),
                border: Border { radius: r.into(), width: 1.0, color: edge },
                ..Default::default()
            })));
        let area = mouse_area(pill)
            .interaction(Interaction::Pointer)
            .on_enter(host.hover_action(Some((i, kind))))
            .on_exit(host.hover_action(None));
        match host.act(i, kind) {
            Some(msg) => area.on_press(msg).into(),
            None => area.into(),
        }
    }

    /// A window's place on the card: a press activates it, and the pointer
    /// over it lights it.
    fn target<'a, M: Clone + 'a>(&self, host: &impl Host<'a, M>, content: impl Into<Element<'a, M>>, i: usize) -> Element<'a, M> {
        mouse_area(content)
            .interaction(Interaction::Pointer)
            .on_press(host.activate(i))
            .on_enter(host.hover(i, true))
            .on_exit(host.hover(i, false))
            .into()
    }

    fn empty<'a, M: 'a>(&self, label: &'static str, w: f32, h: f32) -> Element<'a, M> {
        container(text(label).size(lume_ui::text::px(13.0)).class(cosmic::style::Text::Color(self.look.fg_subtle)))
            .width(w)
            .height(h)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
    }
}

fn edge_soft(look: &Palette, a: f32) -> Color {
    if look.dark { Color::from_rgba(1.0, 1.0, 1.0, a) } else { Color::from_rgba(0.0, 0.0, 0.0, a) }
}

fn divider<'a, M: 'a>(look: &Palette, width: f32) -> Element<'a, M> {
    let rule = look.card.divider;
    container(widget::Space::new().width(width).height(1))
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(rule.into()),
            ..Default::default()
        })))
        .into()
}

fn one_line<'a>(s: String, size: f32, color: Color) -> widget::Text<'a, cosmic::Theme, cosmic::Renderer> {
    text(s)
        .size(lume_ui::text::px(size))
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .width(Length::Fill)
        .class(cosmic::style::Text::Color(color))
}

// ── 4 Visual Style Views ───────────────────────────────────────────────────

/// Style 1: `TahoeCards` — frosted elevated grid with live thumbnails,
/// workspace pills, app icon + bold app name + truncated title, and quick actions.
fn tahoe_cards<'a, M: Clone + 'a>(c: &Card<'_>, host: &impl Host<'a, M>) -> Element<'a, M> {
    let look = c.look;
    let count = c.items.len();
    let geo = TahoeGeo::new(count, c.screen.0, c.screen.1);
    let mut layers: Vec<Element<'a, M>> = vec![widget::Space::new().width(geo.card_w).height(geo.card_h).into()];

    layers.push(pin(c.header(geo.card_w)).into());
    layers.push(pin(divider(look, geo.card_w)).y(HEADER_H).into());

    if count == 0 {
        let empty = if c.minimized { "No minimized windows here" } else { "No windows here" };
        layers.push(pin(c.empty(empty, geo.card_w, EMPTY_H)).y(HEADER_H + 1.0).into());
    } else {
        // Sliding selection ring sits behind/around cards cleanly.
        if c.active && c.selected < count {
            let accent = look.accent;
            let glow = Color { a: 0.24, ..accent };
            let ring = container(widget::Space::new())
                .width(geo.cell_w + RING_OUT * 2.0)
                .height(geo.cell_h + RING_OUT * 2.0)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    border: Border { radius: (TAHOE_CARD_RADIUS + RING_OUT).into(), width: RING_W, color: accent },
                    shadow: Shadow { color: glow, offset: Vector::new(0.0, 4.0), blur_radius: 14.0 },
                    ..Default::default()
                })));
            layers.push(host.ring(ring.into(), geo.cell(c.selected)));
        }

        for (i, e) in c.items.iter().enumerate() {
            let at = geo.cell(i);
            let selected = c.selected(i);
            let hovered = c.hovered == Some(i);
            let show_actions = selected || hovered;
            let card_bg = if selected {
                palette::over(look.plate, look.accent_soft, 0.72)
            } else if hovered {
                look.plate_hover
            } else {
                look.plate
            };
            let card_edge = if selected { look.accent_outline } else { edge_soft(look, 0.08) };

            let thumb = c.thumb_box(host, i, geo.thumb_w, geo.thumb_h, TAHOE_THUMB_RADIUS, 40.0, true, show_actions, 1.0);

            let app_color = if e.minimized { look.fg_subtle } else { look.fg };
            let meta = widget::row::with_children(vec![
                host.icon(i, 24.0, if e.minimized { 0.55 } else { 1.0 }),
                widget::column::with_children(vec![
                    one_line(e.app.clone(), 12.5, app_color).font(cosmic::font::semibold()).into(),
                    one_line(e.title.clone(), 11.0, look.fg_subtle).into(),
                ])
                .spacing(1)
                .width(Length::Fill)
                .into(),
            ])
            .spacing(9)
            .align_y(Alignment::Center)
            .width(geo.thumb_w)
            .height(TAHOE_FOOTER_H);

            let inner = widget::column::with_children(vec![thumb, meta.into()]).spacing(6).padding(TAHOE_CARD_PAD);

            let card = container(inner).width(geo.cell_w).height(geo.cell_h);
            let card: Element<'a, M> = match glass_tile(look, selected, hovered) {
                Some(relief) => lume_ui::relief::relief(card, relief, TAHOE_CARD_RADIUS).into(),
                None => card
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(Background::Color(card_bg)),
                        border: Border { radius: TAHOE_CARD_RADIUS.into(), width: 1.0, color: card_edge },
                        ..Default::default()
                    })))
                    .into(),
            };

            layers.push(pin(c.target(host, card, i)).x(at.x).y(at.y).into());
        }
    }

    let footer_y = geo.card_h - HINT_H - 4.0;
    layers.push(pin(divider(look, geo.card_w)).y(footer_y - 1.0).into());
    layers.push(pin(c.footer(geo.card_w)).y(footer_y).into());

    container(host.stack(layers)).width(geo.card_w).height(geo.card_h).into()
}

/// Style 2: `MacosIcons` — minimal frosted-glass pill capsule with large app
/// icon tiles, accent ring, count badges, and centered selected caption.
fn macos_icons<'a, M: Clone + 'a>(c: &Card<'_>, host: &impl Host<'a, M>) -> Element<'a, M> {
    let look = c.look;
    let count = c.items.len();
    let geo = IconsGeo::new(count, c.screen.0, c.screen.1);

    if count == 0 {
        let col = widget::column::with_children(vec![
            c.empty("No windows here", geo.card_w, EMPTY_H),
            divider(look, geo.card_w),
            c.footer(geo.card_w),
        ]);
        return container(col).width(geo.card_w).height(geo.card_h).into();
    }

    let mut grid_rows: Vec<Element<'a, M>> = Vec::new();
    for chunk_start in (0..count).step_by(geo.columns) {
        let chunk_end = (chunk_start + geo.columns).min(count);
        let mut row_items: Vec<Element<'a, M>> = Vec::new();
        for i in chunk_start..chunk_end {
            let e = &c.items[i];
            let selected = c.selected(i);
            let hovered = c.hovered == Some(i);
            let tile_bg = if selected {
                look.accent_soft
            } else if hovered {
                look.plate_hover
            } else {
                Color::TRANSPARENT
            };
            let tile_border_color = if selected {
                look.accent
            } else if hovered {
                look.accent_outline
            } else {
                Color::TRANSPARENT
            };
            let tile_border_w = if selected {
                2.0
            } else if hovered {
                1.0
            } else {
                0.0
            };

            let icon_box = container(host.icon(i, ICON_SIZE, if e.minimized { 0.48 } else { 1.0 }))
                .width(ICON_TILE)
                .height(ICON_TILE)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: (tile_bg.a > 0.0).then_some(Background::Color(tile_bg)),
                    border: Border { radius: 20.0.into(), width: tile_border_w, color: tile_border_color },
                    ..Default::default()
                })));

            let mut tile_layers: Vec<Element<'a, M>> = vec![icon_box.into()];

            // Bottom-right window count badge when grouped (>1).
            if e.group_count > 1 {
                let badge_bg = look.accent;
                let badge_fg = look.fg_on_accent;
                let badge_ring = look.card.bg;
                let badge_w = if e.group_count >= 10 { 26.0 } else { 20.0 };
                let count_badge = container(
                    text(e.group_count.to_string())
                        .size(lume_ui::text::px(10.5))
                        .font(cosmic::font::bold())
                        .class(cosmic::style::Text::Color(badge_fg)),
                )
                .width(badge_w)
                .height(20.0)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(Background::Color(badge_bg)),
                    border: Border { radius: 10.0.into(), width: 1.5, color: badge_ring },
                    ..Default::default()
                })));
                tile_layers.push(pin(count_badge).x(ICON_TILE - badge_w - 5.0).y(ICON_TILE - 25.0).into());
            } else if e.minimized {
                let min_pill = overlay_pill("min".into(), Color::from_rgba(0.75, 0.52, 0.12, 0.85), Color::WHITE);
                tile_layers.push(pin(min_pill).x(ICON_TILE - 34.0).y(ICON_TILE - 23.0).into());
            }

            // Quick-action buttons on top corners when hovered/selected and quick_actions enabled.
            if c.quick_actions && (selected || hovered) {
                if !e.minimized {
                    tile_layers.push(pin(c.action_btn(host, i, QuickAction::Minimize, 20.0)).x(4.0).y(4.0).into());
                }
                tile_layers.push(pin(c.action_btn(host, i, QuickAction::Close, 20.0)).x(ICON_TILE - 24.0).y(4.0).into());
            }

            let tile = container(host.stack(tile_layers)).width(ICON_TILE).height(ICON_TILE);
            row_items.push(c.target(host, tile, i));
        }
        grid_rows.push(widget::row::with_children(row_items).spacing(ICON_GAP).align_y(Alignment::Center).into());
    }

    let tiles = container(widget::column::with_children(grid_rows).spacing(ICON_GAP).align_x(Alignment::Center))
        .width(geo.card_w)
        .padding(Padding { top: ICON_PAD_TOP, right: ICON_PAD_X, bottom: 14.0, left: ICON_PAD_X })
        .align_x(Alignment::Center);

    // Centered caption for the currently selected app/window.
    let caption: Element<'a, M> = if let Some(sel) = c.items.get(c.selected) {
        let mut title_row: Vec<Element<'a, M>> = vec![
            text(sel.app.clone())
                .size(lume_ui::text::px(14.5))
                .font(cosmic::font::semibold())
                .class(cosmic::style::Text::Color(look.fg))
                .into(),
            subtle_chip(look, sel.ws_label.clone()),
        ];
        if sel.minimized {
            title_row.push(overlay_pill("Minimized".into(), Color::from_rgba(0.75, 0.52, 0.12, 0.80), Color::WHITE));
        }
        if sel.group_count > 1 {
            title_row.push(subtle_chip(look, format!("{} windows", sel.group_count)));
        }
        let sub = text(sel.title.clone())
            .size(lume_ui::text::px(12.0))
            .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
            .width(Length::Fixed((geo.card_w - 64.0).max(200.0)))
            .align_x(Alignment::Center)
            .class(cosmic::style::Text::Color(look.fg_subtle));

        container(
            widget::column::with_children(vec![
                widget::row::with_children(title_row).spacing(7).align_y(Alignment::Center).into(),
                sub.into(),
            ])
            .spacing(4)
            .align_x(Alignment::Center),
        )
        .width(geo.card_w)
        .height(ICON_CAPTION_H)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .into()
    } else {
        widget::Space::new().width(geo.card_w).height(ICON_CAPTION_H).into()
    };

    let col = widget::column::with_children(vec![tiles.into(), caption, divider(look, geo.card_w), c.footer(geo.card_w)]);
    container(col).width(geo.card_w).height(geo.card_h).into()
}

/// Style 3: `SpotlightList` — two-column card with vertical window list on
/// the left and large live preview + monitor/workspace metadata on the right.
fn spotlight_list<'a, M: Clone + 'a>(c: &Card<'_>, host: &impl Host<'a, M>) -> Element<'a, M> {
    let look = c.look;
    let count = c.items.len();
    let geo = SpotlightGeo::new(count, c.screen.0, c.screen.1);

    let body: Element<'a, M> = if count == 0 {
        c.empty("No windows here", geo.card_w, geo.body_h)
    } else {
        // Windowed slice centered on the selection so keyboard cycling
        // through large window lists always keeps the active row visible.
        let win_start = if count <= SPOT_MAX_ROWS { 0 } else { c.selected.saturating_sub(SPOT_MAX_ROWS / 2).min(count - SPOT_MAX_ROWS) };
        let win_end = (win_start + SPOT_MAX_ROWS).min(count);

        let mut rows: Vec<Element<'a, M>> = Vec::with_capacity(win_end - win_start);
        for i in win_start..win_end {
            let e = &c.items[i];
            let selected = c.selected(i);
            let hovered = c.hovered == Some(i);
            let row_bg = if selected {
                look.accent_soft
            } else if hovered {
                look.plate_hover
            } else {
                Color::TRANSPARENT
            };
            let row_edge = if selected { look.accent } else { Color::TRANSPARENT };
            let row_border_w = if selected { 1.5 } else { 0.0 };

            let mut trailing: Vec<Element<'a, M>> = Vec::new();
            if e.minimized {
                trailing.push(overlay_pill("min".into(), Color::from_rgba(0.75, 0.52, 0.12, 0.78), Color::WHITE));
            }
            if e.group_count > 1 {
                trailing.push(overlay_pill(format!("×{}", e.group_count), look.accent, look.fg_on_accent));
            }
            trailing.push(subtle_chip(look, e.ws_label.clone()));
            if c.quick_actions && (selected || hovered) {
                if !e.minimized {
                    trailing.push(c.action_btn(host, i, QuickAction::Minimize, 22.0));
                }
                trailing.push(c.action_btn(host, i, QuickAction::Close, 22.0));
            }

            let app_lbl = one_line(e.app.clone(), 12.5, if e.minimized { look.fg_subtle } else { look.fg })
                .font(if selected { cosmic::font::semibold() } else { cosmic::font::default() });
            let line_items: Vec<Element<'a, M>> = vec![
                host.icon(i, 26.0, if e.minimized { 0.52 } else { 1.0 }),
                widget::column::with_children(vec![app_lbl.into(), one_line(e.title.clone(), 11.0, look.fg_subtle).into()])
                    .spacing(1)
                    .width(Length::Fill)
                    .into(),
                widget::row::with_children(trailing).spacing(5).align_y(Alignment::Center).into(),
            ];

            let row_box = container(widget::row::with_children(line_items).spacing(10).align_y(Alignment::Center))
                .width(Length::Fill)
                .height(SPOT_ROW_H - 4.0)
                .padding([0.0, 10.0])
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: (row_bg.a > 0.0).then_some(Background::Color(row_bg)),
                    border: Border { radius: 11.0.into(), width: row_border_w, color: row_edge },
                    ..Default::default()
                })));
            rows.push(c.target(host, row_box, i));
        }

        if count > SPOT_MAX_ROWS {
            rows.push(
                container(
                    text(format!("Showing {}–{} of {count}", win_start + 1, win_end))
                        .size(lume_ui::text::px(10.5))
                        .class(cosmic::style::Text::Color(look.fg_subtle)),
                )
                .width(Length::Fill)
                .align_x(Alignment::Center)
                .padding([2.0, 0.0])
                .into(),
            );
        }

        let left_col = container(widget::column::with_children(rows).spacing(4)).width(geo.list_w).height(geo.body_h).padding([10.0, 10.0]);

        let v_rule = look.card.divider;
        let v_div = container(widget::Space::new().width(1).height(geo.body_h)).class(cosmic::style::Container::Custom(Box::new(
            move |_| container::Style { background: Some(v_rule.into()), ..Default::default() },
        )));

        // Right preview column for the selected window.
        let right_col: Element<'a, M> = if let Some(sel) = c.items.get(c.selected) {
            let preview = c.thumb_box(host, c.selected, geo.preview_w, geo.preview_h, 14.0, 52.0, false, false, 1.0);
            let frame_edge = edge_soft(look, 0.11);
            let preview_frame = container(preview).class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                border: Border { radius: 14.0.into(), width: 1.0, color: frame_edge },
                ..Default::default()
            })));

            let head = widget::row::with_children(vec![
                host.icon(c.selected, 28.0, if sel.minimized { 0.55 } else { 1.0 }),
                widget::column::with_children(vec![
                    text(sel.app.clone())
                        .size(lume_ui::text::px(14.0))
                        .font(cosmic::font::semibold())
                        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                        .class(cosmic::style::Text::Color(look.fg))
                        .into(),
                    text(sel.title.clone())
                        .size(lume_ui::text::px(11.5))
                        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(2)))
                        .class(cosmic::style::Text::Color(look.fg_subtle))
                        .into(),
                ])
                .spacing(2)
                .width(Length::Fill)
                .into(),
            ])
            .spacing(10)
            .align_y(Alignment::Center);

            let mut chips: Vec<Element<'a, M>> = vec![subtle_chip(look, sel.ws_label.clone())];
            if !sel.monitor.is_empty() {
                chips.push(icon_chip(look, "monitor", sel.monitor.clone()));
            }
            if sel.minimized {
                chips.push(overlay_pill("Minimized".into(), Color::from_rgba(0.75, 0.52, 0.12, 0.80), Color::WHITE));
            }
            if sel.group_count > 1 {
                chips.push(subtle_chip(look, format!("{} windows", sel.group_count)));
            }
            if c.quick_actions {
                chips.push(widget::Space::new().width(Length::Fill).into());
                if !sel.minimized {
                    chips.push(c.action_btn(host, c.selected, QuickAction::Minimize, 24.0));
                }
                chips.push(c.action_btn(host, c.selected, QuickAction::Close, 24.0));
            }
            let meta_row = widget::row::with_children(chips).spacing(6).align_y(Alignment::Center);

            container(widget::column::with_children(vec![preview_frame.into(), head.into(), meta_row.into()]).spacing(12).width(geo.preview_w))
                .width(geo.preview_col_w)
                .height(geo.body_h)
                .padding([16.0, 18.0])
                .align_x(Alignment::Center)
                .into()
        } else {
            widget::Space::new().width(geo.preview_col_w).height(geo.body_h).into()
        };

        widget::row::with_children(vec![left_col.into(), v_div.into(), right_col]).width(geo.card_w).height(geo.body_h).into()
    };

    let col = widget::column::with_children(vec![
        c.header(geo.card_w),
        divider(look, geo.card_w),
        body,
        divider(look, geo.card_w),
        c.footer(geo.card_w),
    ]);
    container(col).width(geo.card_w).height(geo.card_h).into()
}

/// Style 4: `CoverStrip` — horizontal strip with a large elevated hero card
/// in the center and smaller translucent neighbors on both sides.
fn cover_strip<'a, M: Clone + 'a>(c: &Card<'_>, host: &impl Host<'a, M>) -> Element<'a, M> {
    let look = c.look;
    let count = c.items.len();
    let geo = CoverGeo::new(count, c.screen.0, c.screen.1);

    let body: Element<'a, M> = if count == 0 {
        c.empty("No windows here", geo.card_w, EMPTY_H)
    } else {
        let wrap_idx = |offset: isize| -> usize { (c.selected as isize + offset).rem_euclid(count as isize) as usize };

        // Determine visible slots (left-to-right), keeping the hero centered.
        let slots: Vec<(Option<usize>, i8)> = if count == 1 {
            vec![(Some(0), 0)]
        } else if count == 2 {
            // Keep hero centered with the other window on the right if selected==0, left if selected==1.
            if c.selected == 0 { vec![(None, -1), (Some(0), 0), (Some(1), 1)] } else { vec![(Some(0), -1), (Some(1), 0), (None, 1)] }
        } else if geo.show_outer {
            vec![
                (Some(wrap_idx(-2)), -2),
                (Some(wrap_idx(-1)), -1),
                (Some(c.selected), 0),
                (Some(wrap_idx(1)), 1),
                (Some(wrap_idx(2)), 2),
            ]
        } else {
            vec![(Some(wrap_idx(-1)), -1), (Some(c.selected), 0), (Some(wrap_idx(1)), 1)]
        };

        let mut cards: Vec<Element<'a, M>> = Vec::with_capacity(slots.len());
        for (maybe_idx, rel) in slots {
            let abs_rel = rel.abs();
            let (w, thumb_h, h, opacity, radius) = match abs_rel {
                0 => (geo.hero_w, geo.hero_thumb_h, geo.hero_h, 1.0_f32, 18.0_f32),
                1 => (geo.side1_w, geo.side1_thumb_h, geo.side1_h, 0.78_f32, 14.0_f32),
                _ => (geo.side2_w, geo.side2_thumb_h, geo.side2_h, 0.50_f32, 12.0_f32),
            };

            let Some(idx) = maybe_idx else {
                cards.push(widget::Space::new().width(w).height(h).into());
                continue;
            };
            let e = &c.items[idx];
            let is_hero = abs_rel == 0;
            let hovered = c.hovered == Some(idx);

            let pad = if is_hero { 10.0 } else { 7.0 };
            let thumb = c.thumb_box(
                host,
                idx,
                w - pad * 2.0,
                thumb_h - pad,
                (radius - 5.0).max(8.0),
                if is_hero { 48.0 } else { 32.0 },
                is_hero || abs_rel == 1,
                is_hero,
                opacity,
            );

            let label_block: Element<'a, M> = if is_hero {
                widget::row::with_children(vec![
                    host.icon(idx, 26.0, if e.minimized { 0.55 } else { 1.0 }),
                    widget::column::with_children(vec![
                        one_line(e.app.clone(), 13.5, look.fg).font(cosmic::font::semibold()).into(),
                        one_line(e.title.clone(), 11.5, look.fg_subtle).into(),
                    ])
                    .spacing(1)
                    .width(Length::Fill)
                    .into(),
                ])
                .spacing(9)
                .align_y(Alignment::Center)
                .into()
            } else {
                let fg = Color { a: look.fg.a * opacity, ..look.fg };
                widget::row::with_children(vec![
                    host.icon(idx, 18.0, opacity * if e.minimized { 0.6 } else { 1.0 }),
                    one_line(e.app.clone(), if abs_rel == 1 { 11.5 } else { 10.5 }, fg).font(cosmic::font::semibold()).into(),
                ])
                .spacing(6)
                .align_y(Alignment::Center)
                .into()
            };

            let card_bg = if is_hero {
                palette::over(look.plate, look.accent_soft, 0.55)
            } else if hovered {
                look.plate_hover
            } else {
                Color { a: look.plate.a * opacity, ..look.plate }
            };
            let card_edge = if is_hero {
                look.accent
            } else if hovered {
                look.accent_outline
            } else {
                edge_soft(look, 0.08 * opacity)
            };
            let border_w = if is_hero { 2.0 } else { 1.0 };
            let shadow = if is_hero {
                Shadow { color: Color { a: 0.30, ..look.accent }, offset: Vector::new(0.0, 8.0), blur_radius: 22.0 }
            } else {
                Shadow::default()
            };

            let card = container(widget::column::with_children(vec![thumb, label_block]).spacing(if is_hero { 8 } else { 6 }).padding(pad))
                .width(w)
                .height(h)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(Background::Color(card_bg)),
                    border: Border { radius: radius.into(), width: border_w, color: card_edge },
                    shadow,
                    ..Default::default()
                })));
            cards.push(c.target(host, card, idx));
        }

        container(widget::row::with_children(cards).spacing(COVER_GAP).align_y(Alignment::Center))
            .width(geo.card_w)
            .height(geo.hero_h + 36.0)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
    };

    let col = widget::column::with_children(vec![
        c.header(geo.card_w),
        divider(look, geo.card_w),
        body,
        divider(look, geo.card_w),
        c.footer(geo.card_w),
    ]);
    container(col).width(geo.card_w).height(geo.card_h).into()
}

fn overlay_pill<'a, M: 'a>(label: String, bg: Color, fg: Color) -> Element<'a, M> {
    container(text(label).size(lume_ui::text::px(10.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(fg)))
        .padding([2.0, 6.0])
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(bg)),
            border: Border { radius: 6.0.into(), ..Default::default() },
            ..Default::default()
        })))
        .into()
}

fn subtle_chip<'a, M: 'a>(look: &Palette, label: String) -> Element<'a, M> {
    let bg = look.plate;
    let edge = edge_soft(look, 0.10);
    container(text(label).size(lume_ui::text::px(10.5)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.fg_subtle)))
        .padding([2.5, 7.0])
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(bg)),
            border: Border { radius: 7.0.into(), width: 1.0, color: edge },
            ..Default::default()
        })))
        .into()
}

fn icon_chip<'a, M: 'a>(look: &Palette, icon_name: &'static str, label: String) -> Element<'a, M> {
    let bg = look.plate;
    let edge = edge_soft(look, 0.10);
    let row = widget::row::with_children(vec![
        icon(icon_name, 11.0, look.fg_subtle),
        text(label).size(lume_ui::text::px(10.5)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.fg_subtle)).into(),
    ])
    .spacing(5)
    .align_y(Alignment::Center);
    container(row)
        .padding([2.5, 7.0])
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(bg)),
            border: Border { radius: 7.0.into(), width: 1.0, color: edge },
            ..Default::default()
        })))
        .into()
}

fn keycap<'a, M: 'a>(look: &Palette, label: &'static str) -> Element<'a, M> {
    let bg = look.plate;
    let edge = edge_soft(look, 0.14);
    container(text(label).size(lume_ui::text::px(10.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.fg)))
        .padding([2.0, 6.0])
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(bg)),
            border: Border { radius: 5.0.into(), width: 1.0, color: edge },
            ..Default::default()
        })))
        .into()
}

fn hint_lbl<'a, M: 'a>(look: &Palette, label: &'static str) -> Element<'a, M> {
    text(label).size(lume_ui::text::px(11.0)).class(cosmic::style::Text::Color(look.fg_subtle)).into()
}

fn hint_dot<'a, M: 'a>(look: &Palette) -> Element<'a, M> {
    text("·").size(lume_ui::text::px(11.0)).class(cosmic::style::Text::Color(look.fg_subtle)).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Color) -> f32 {
        let f = |v: f32| if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        0.2126 * f(c.r) + 0.7152 * f(c.g) + 0.0722 * f(c.b)
    }

    fn contrast(ink: Color, base: Color) -> f32 {
        let seen = palette::over(base, Color { a: 1.0, ..ink }, ink.a);
        let (a, b) = (luminance(seen), luminance(base));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// F70: on the popups' material a window's tile is a bubble of the
    /// glass (lit by the hover veil, tinted in the accent when selected);
    /// off it, the tile keeps its own background.
    #[test]
    fn on_the_material_the_tiles_are_bubbles() {
        let accent = Color::from_rgb8(0x3B, 0x82, 0xF6);
        let off = Palette::new_with_blur(false, accent, 1.0, true);
        assert!(glass_tile(&off, false, false).is_none());
        let on = off.with_popup_material(Some(0.335)).popup_look(0.0);
        let g = on.glass.unwrap();
        assert_eq!(glass_tile(&on, false, false), Some(g.bubble));
        let hovered = glass_tile(&on, false, true).unwrap();
        assert_eq!(hovered.fill[0], palette::atop(g.hover, g.bubble.fill[0]));
        let selected = glass_tile(&on, true, false).unwrap();
        assert_eq!(selected.ring, on.accent_outline);
    }

    /// Before: a fixed white at 0.45, 1.05:1 on the light card (it was not
    /// there). Now the theme's secondary text color, seen on both cards.
    #[test]
    fn the_stand_in_icon_is_seen_on_light_and_dark_cards() {
        let accent = Color::from_rgb8(0x3B, 0x82, 0xF6);
        for dark in [false, true] {
            let look = Palette::new(dark, accent, 1.0);
            let base = Color { a: 1.0, ..look.card.bg };
            let c = contrast(fallback_color(&look, 1.0), base);
            assert!(c >= 3.0, "dark {dark}: {c}");
        }
        let light = Palette::new(false, accent, 1.0);
        assert!(contrast(Color::from_rgba(1.0, 1.0, 1.0, 0.45), Color { a: 1.0, ..light.card.bg }) < 1.5);
    }
}
