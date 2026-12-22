//! The pieces the status popovers are drawn with (the QML StatusPopover
//! family): title, section, divider, row, slider, the card. Generic over the
//! surface's message. To be replaced by lume-ui's shell widgets as they land.

use std::rc::Rc;

use cosmic::Element;
use cosmic::iced::core::event::Event;
use cosmic::iced::core::widget::{Operation, Tree, tree};
use cosmic::iced::core::{Clipboard, Layout, Rectangle, Shell, Size, Widget, layout, mouse, overlay, renderer};
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding, Shadow, Vector};
use cosmic::widget::{self, container, svg, text};
use lume_ui::shell::slider as shell_slider;
use lume_ui::tokens::menu as tm;

use crate::{Look, symbols};

/// The popovers' side padding.
pub const PAD: f32 = 14.0;

pub fn icon<M: 'static>(name: &'static str, size: f32, color: Color) -> Element<'static, M> {
    svg(symbols::get(name))
        .width(size)
        .height(size)
        .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(color) })))
        .into()
}

pub fn title<M: 'static>(s: &str, color: Color) -> Element<'static, M> {
    text(s.to_string()).size(lume_ui::text::px(14.0)).font(cosmic::font::bold()).class(cosmic::style::Text::Color(color)).into()
}

/// A one-line title in `font` at `size` that steps down to `smaller` when it
/// does not fit its width, and only then ends in an ellipsis: a Control
/// Center tile's title in any language. Both lines are laid out by iced's
/// own text (shaped once, kept in the tree); the smaller only when needed.
pub fn fitted_title<'a, M: 'a>(s: impl Into<String>, size: f32, smaller: f32, font: cosmic::font::Font, color: Color) -> Element<'a, M> {
    let s: String = s.into();
    let line = |size: f32| {
        text(s.clone())
            .size(lume_ui::text::px(size))
            .font(font)
            .wrapping(cosmic::iced::widget::text::Wrapping::None)
            .class(cosmic::style::Text::Color(color))
    };
    let full = line(size).into();
    let small = line(smaller)
        .width(Length::Fill)
        .ellipsize(cosmic::iced::core::text::Ellipsize::End(cosmic::iced::core::text::EllipsizeHeightLimit::Lines(1)))
        .into();
    Element::new(Fitted { lines: [full, small] })
}

/// See [`fitted_title`]: the title at its size, or the smaller one.
struct Fitted<'a, M> {
    lines: [Element<'a, M>; 2],
}

/// Whether the smaller line is the one laid out.
#[derive(Default)]
struct FittedState {
    small: bool,
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Fitted<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<FittedState>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(FittedState::default())
    }
    fn children(&self) -> Vec<Tree> {
        self.lines.iter().map(Tree::new).collect()
    }
    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut self.lines);
    }
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }
    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let max = limits.max();
        // Measured on one unbounded line.
        let free = layout::Limits::new(Size::ZERO, Size::new(1.0e5, max.height));
        let full = self.lines[0].as_widget_mut().layout(&mut tree.children[0], renderer, &free);
        let small = full.size().width > max.width + 0.01;
        tree.state.downcast_mut::<FittedState>().small = small;
        if small { self.lines[1].as_widget_mut().layout(&mut tree.children[1], renderer, limits) } else { full }
    }
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let i = usize::from(tree.state.downcast_ref::<FittedState>().small);
        self.lines[i].as_widget().draw(&tree.children[i], renderer, theme, style, layout, cursor, viewport);
    }
}

pub fn section<M: 'static>(s: &str, color: Color) -> Element<'static, M> {
    container(text(s.to_string()).size(lume_ui::text::px(11.0)).font(cosmic::font::bold()).class(cosmic::style::Text::Color(color)))
        .height(18)
        .align_y(Alignment::Center)
        .padding([0, PAD as u16])
        .into()
}

pub fn divider<M: 'static>(look: &Look) -> Element<'static, M> {
    let c = look.card.divider;
    container(
        container(widget::Space::new())
            .width(Length::Fill)
            .height(1)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(c.into()),
                ..Default::default()
            }))),
    )
    .padding([0, PAD as u16])
    .into()
}

/// A popover's list row on the popups' material (F70): 18, as the approved
/// preview's Wi-Fi networks.
pub const GLASS_ROW_RADIUS: f32 = 18.0;

/// A menu's highlight, and its rows: 12 on the popups' material (F70), as the
/// approved preview's menus (a card of 18, a margin of 6).
pub fn highlight_radius(look: &Look) -> f32 {
    if look.glass.is_some() { 12.0 } else { tm::HIGHLIGHT_RADIUS }
}

/// A menu's separator (tokens::menu): a hairline with `SEP_GAP` above and
/// below, indented to the rows' text.
pub const MENU_SEP_H: f32 = tm::SEP_GAP * 2.0 + tm::SEP_H;

pub fn menu_sep<M: 'static>(look: &Look) -> Element<'static, M> {
    let c = look.card.divider;
    let indent = tm::CARD_PAD + tm::TEXT_PAD_L;
    container(
        container(widget::Space::new())
            .width(Length::Fill)
            .height(tm::SEP_H)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(c.into()),
                ..Default::default()
            }))),
    )
    .height(MENU_SEP_H)
    .align_y(Alignment::Center)
    .padding(cosmic::iced::Padding { top: 0.0, bottom: 0.0, left: indent, right: indent })
    .into()
}

pub fn gap<M: 'static>(h: f32) -> Element<'static, M> {
    widget::Space::new().height(h).into()
}

/// A popover row (PopoverRow.qml): icon, label, a check when chosen; a
/// rounded veil on hover.
pub fn row_item<M: Clone + 'static>(
    look: &Look,
    icon_name: Option<&'static str>,
    label: String,
    checked: bool,
    footer: bool,
    on_press: M,
) -> Element<'static, M> {
    let lead = icon_name.map(|n| icon(n, 16.0, look.fg));
    row_with(look, lead, label, look.fg, checked, footer, on_press, None)
}

/// A `row_item` in a menu on the highlight plate (`plated`), measured by
/// tokens::menu: no hover veil of its own; `lit` (0 to 1, `MenuPlate::glow`) takes its text, icon and
/// check to the white on the accent.
pub fn plate_item<M: Clone + 'static>(
    look: &Look,
    icon_name: Option<&'static str>,
    label: String,
    checked: bool,
    on_press: M,
    lit: f32,
) -> Element<'static, M> {
    let lead = icon_name.map(|n| icon(n, 16.0, lume_ui::palette::over(look.fg, look.fg_on_accent, lit)));
    row_with(look, lead, label, look.fg, checked, false, on_press, Some(lit))
}

/// A row with a mark in a narrow column before its label (a dock menu's
/// minimized window: ◆), the label in `ink`; `plate`, how lit it is on a
/// menu's highlight plate (None: a row with its own hover veil).
pub fn marked_row<M: Clone + 'static>(
    look: &Look,
    mark: Option<&'static str>,
    label: String,
    ink: Color,
    checked: bool,
    on_press: M,
    plate: Option<f32>,
) -> Element<'static, M> {
    let mark_ink = lume_ui::palette::over(ink, look.fg_on_accent, plate.unwrap_or(0.0));
    let mark = text(mark.unwrap_or("")).size(lume_ui::text::px(9.0)).class(cosmic::style::Text::Color(mark_ink)).width(10).into();
    row_with(look, Some(mark), label, ink, checked, false, on_press, plate)
}

/// Where a plated menu's rows lie: each row's top, its height, and the
/// index its plate answers to (None where the plate goes out: a disabled
/// row). Between the spans (dividers) the plate goes out too.
pub type Spans = Vec<(f32, f32, Option<usize>)>;

/// A menu's rows over its one highlight plate (lume_ui::shell::menu_plate):
/// `inset` the rows' side margin (the plate's x), the plate the accent, full
/// (tokens::menu: the Finder's highlight, white text on it). The pointer over a span sends `on_hover(index, top)`;
/// over no lit span, or leaving the rows, `on_leave`.
#[allow(clippy::too_many_arguments)]
pub fn plated<'a, M: Clone + 'a>(
    look: &Look,
    plate: &lume_ui::shell::menu_plate::MenuPlate,
    now: std::time::Instant,
    width: f32,
    inset: f32,
    rows: Vec<Element<'a, M>>,
    spans: Spans,
    on_hover: impl Fn(usize, f32) -> M + 'a,
    on_leave: M,
) -> Element<'a, M> {
    let height = spans.last().map_or(0.0, |&(top, h, _)| top + h);
    let content: Element<'a, M> = cosmic::iced::widget::stack![
        widget::Space::new().width(width).height(height),
        plate.view(now, inset, width - 2.0 * inset, highlight_radius(look), look.accent),
        widget::column::with_children(rows).width(width),
    ]
    .into();
    // Observe pointer motion without capturing clicks: a stacked `mouse_area`
    // in libcosmic's iced unconditionally captures `ButtonPressed`/`ButtonReleased`
    // even when `on_press`/`on_release` are unset, swallowing every row click.
    Element::new(PlateHover { content, spans, on_hover: Box::new(on_hover), on_leave })
}

struct PlateHover<'a, M> {
    content: Element<'a, M>,
    spans: Spans,
    on_hover: Box<dyn Fn(usize, f32) -> M + 'a>,
    on_leave: M,
}

#[derive(Default)]
struct PlateHoverState {
    hovered: Option<usize>,
    inside: bool,
}

impl<M: Clone> Widget<M, cosmic::Theme, cosmic::Renderer> for PlateHover<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<PlateHoverState>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(PlateHoverState::default())
    }
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }
    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }
    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }
    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }
    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }
    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        self.content
            .as_widget_mut()
            .update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);

        let state = tree.state.downcast_mut::<PlateHoverState>();
        match event {
            Event::Mouse(mouse::Event::CursorLeft) => {
                if state.inside || state.hovered.is_some() {
                    state.inside = false;
                    state.hovered = None;
                    shell.publish(self.on_leave.clone());
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                let bounds = layout.bounds();
                if bounds.contains(*position) {
                    state.inside = true;
                    let y = position.y - bounds.y;
                    let hit = self.spans.iter().find(|&&(top, h, _)| y >= top && y < top + h);
                    match hit {
                        Some(&(top, _, Some(i))) => {
                            if state.hovered != Some(i) {
                                state.hovered = Some(i);
                                shell.publish((self.on_hover)(i, top));
                            }
                        }
                        _ => {
                            if state.hovered.take().is_some() {
                                shell.publish(self.on_leave.clone());
                            }
                        }
                    }
                } else if state.inside || state.hovered.is_some() {
                    state.inside = false;
                    state.hovered = None;
                    shell.publish(self.on_leave.clone());
                }
            }
            _ => {}
        }
    }
    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }
    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

#[allow(clippy::too_many_arguments)]
fn row_with<M: Clone + 'static>(
    look: &Look,
    lead: Option<Element<'static, M>>,
    label: String,
    label_ink: Color,
    checked: bool,
    footer: bool,
    on_press: M,
    plate: Option<f32>,
) -> Element<'static, M> {
    // On a plate: no veil of its own, the ink going white as it lights.
    let plated = plate.is_some();
    let lit = plate.unwrap_or(0.0);
    let ink = |c: Color| lume_ui::palette::over(c, look.fg_on_accent, lit);
    let mut items: Vec<Element<'static, M>> = lead.into_iter().collect();
    items.push(
        text(label)
            .size(lume_ui::text::px(if footer { 12.0 } else { 13.0 }))
            .wrapping(cosmic::iced::widget::text::Wrapping::None)
            .class(cosmic::style::Text::Color(ink(label_ink)))
            .width(Length::Fill)
            .into(),
    );
    if checked {
        items.push(icon("checkmark_alt", 15.0 * 0.9, ink(look.accent)));
    }
    // On a plate, a menu row (tokens::menu); else a LumeOS popover row (`border-radius: 10px`).
    // On the popups' material (F70): a menu's rows round to 12, a popover's to 18.
    let (gap, height, radius, inner, outer) = if plated {
        let p = cosmic::iced::Padding { top: 0.0, bottom: 0.0, left: tm::TEXT_PAD_L, right: tm::TEXT_PAD_R };
        (tm::ICON_GAP, tm::ROW_H, highlight_radius(look), p, tm::CARD_PAD)
    } else {
        let radius = if look.glass.is_some() { GLASS_ROW_RADIUS } else { 10.0 };
        (10.0, 32.0, radius, cosmic::iced::Padding::from([0, 9]), 6.0)
    };
    let content = widget::row::with_children(items).spacing(gap).align_y(Alignment::Center);
    let button = widget::button::custom(container(content).padding(inner).height(height).align_y(Alignment::Center))
        .width(Length::Fill)
        .padding(0)
        .class(bare_button(ink(look.fg), radius))
        .on_press(on_press);
    // On a plate the accent shows the hover and the press; a grey veil would
    // cover it.
    if plated {
        container(button).padding([0.0, outer]).into()
    } else {
        container(row_veil(look, button, radius)).padding([0.0, outer]).into()
    }
}

/// A button that draws no background of its own in any state: what is under
/// it (a [`row_veil`], a menu's plate) shows the pointer.
pub fn bare_button(fg: Color, radius: f32) -> cosmic::style::Button {
    let style = move || {
        let mut s = widget::button::Style::new();
        s.border_radius = radius.into();
        s.text_color = Some(fg);
        s.icon_color = Some(fg);
        s
    };
    cosmic::style::Button::Custom {
        active: Box::new(move |_, _| style()),
        disabled: Box::new(move |_| style()),
        hovered: Box::new(move |_, _| style()),
        pressed: Box::new(move |_, _| style()),
    }
}

/// A popover row's veil under a [`bare_button`]: the hover fades in and out
/// in the row itself (hover.rs), the press answers at once.
pub fn row_veil<'a, M: 'a>(look: &Look, row: impl Into<Element<'a, M>>, radius: f32) -> crate::hover::Veil<'a, M> {
    crate::hover::veil(row, look.card.row_hover, radius).pressed(look.card.row_pressed)
}

/// LumeOS popover row with a 28×28 circular icon well (`.pop-well`),
/// two-line title + optional subtitle, and optional checkmark or trailing text.
#[allow(clippy::too_many_arguments)]
pub fn well_row<M: Clone + 'static>(
    look: &Look,
    icon_name: &'static str,
    label: String,
    subtitle: Option<String>,
    active: bool,
    checked: bool,
    trail: Option<String>,
    on_press: M,
) -> Element<'static, M> {
    let well_bg = if active {
        look.accent
    } else if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.10)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.07)
    };
    let well_fg = if active { Color::WHITE } else { look.fg };
    let well = container(icon(icon_name, 14.0, well_fg))
        .width(28)
        .height(28)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(well_bg.into()),
            border: Border { radius: 14.0.into(), ..Default::default() },
            ..Default::default()
        })));

    let mut text_col: Vec<Element<'static, M>> = vec![
        text(label)
            .size(lume_ui::text::px(13.0))
            .font(cosmic::font::Font { weight: cosmic::iced::font::Weight::Medium, ..cosmic::font::default() })
            .wrapping(cosmic::iced::widget::text::Wrapping::None)
            .class(cosmic::style::Text::Color(look.fg))
            .into(),
    ];
    if let Some(sub) = subtitle {
        text_col.push(
            text(sub)
                .size(lume_ui::text::px(11.0))
                .wrapping(cosmic::iced::widget::text::Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg_subtle))
                .into(),
        );
    }

    let mut items: Vec<Element<'static, M>> = vec![
        well.into(),
        container(widget::column::with_children(text_col).spacing(1))
            .width(Length::Fill)
            .clip(true)
            .into(),
    ];
    if let Some(t) = trail {
        items.push(
            text(t)
                .size(lume_ui::text::px(11.5))
                .wrapping(cosmic::iced::widget::text::Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg_subtle))
                .into(),
        );
    }
    if checked {
        items.push(icon("checkmark_alt", 13.5, look.accent));
    }

    let content = widget::row::with_children(items).spacing(10).align_y(Alignment::Center);
    let button = widget::button::custom(container(content).padding([6, 8]).align_y(Alignment::Center))
        .width(Length::Fill)
        .padding(0)
        .class(bare_button(look.fg, 10.0))
        .on_press(on_press);
    container(row_veil(look, button, 10.0)).padding([0.0, 6.0]).into()
}

/// A segmented control on the popups' material (approved 21/12, `#bordas`):
/// a sunken capsule 32 tall (`PopupGlass::segment`), 4 in, the segments 24
/// tall and 2 apart, the active one a raised pill (`PopupGlass::pill`)
/// concentric with it (12 = 16 − 4). No border: the lens's light is the edge.
const SEG_H: f32 = 32.0;
const SEG_PAD: f32 = 4.0;
const SEG_BUTTON_H: f32 = SEG_H - 2.0 * SEG_PAD;

/// LumeOS segmented control (`html[data-design="lume"] .seg`): 10 px track
/// radius with subtle 1 px border and floating 7.5 px active pill. On the
/// popups' material, a capsule ([`SEG_H`]).
pub fn segmented<M: Clone + 'static>(
    look: &Look,
    items: Vec<(Option<&'static str>, String, bool, M)>,
) -> Element<'static, M> {
    let glass = look.glass;
    let track_bg = if look.dark {
        Color::from_rgba(120.0 / 255.0, 120.0 / 255.0, 128.0 / 255.0, 0.24)
    } else {
        Color::from_rgba(120.0 / 255.0, 120.0 / 255.0, 128.0 / 255.0, 0.16)
    };
    let track_edge = look.card.edge;
    let active_bg = if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.20)
    } else {
        Color::from_rgba(1.0, 1.0, 1.0, 0.94)
    };
    let active_edge = if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.18)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.10)
    };
    let active_fg = if look.dark { Color::WHITE } else { Color::from_rgb8(0x11, 0x13, 0x18) };
    let idle_fg = look.fg_subtle;
    let hover_fg = look.fg;

    let buttons: Vec<Element<'static, M>> = items
        .into_iter()
        .map(|(ic, label, active, msg)| {
            let fg = if active { active_fg } else { idle_fg };
            let mut parts: Vec<Element<'static, M>> = Vec::new();
            if let Some(name) = ic {
                parts.push(icon(name, 11.5, fg));
            }
            parts.push(
                text(label)
                    .size(lume_ui::text::px(11.5))
                    .font(if active {
                        cosmic::font::semibold()
                    } else {
                        cosmic::font::Font { weight: cosmic::iced::font::Weight::Medium, ..cosmic::font::default() }
                    })
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(fg))
                    .into(),
            );
            let inner = container(widget::row::with_children(parts).spacing(4).align_y(Alignment::Center))
                .width(Length::Fill)
                .height(SEG_BUTTON_H)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center);
            let btn_style = move |is_active: bool, is_hover: bool| {
                let mut s = widget::button::Style::new();
                if glass.is_some() {
                    // The pill under it is the active one's plate.
                    s.border_radius = (SEG_BUTTON_H / 2.0).into();
                    let c = if is_active { active_fg } else if is_hover { hover_fg } else { idle_fg };
                    s.text_color = Some(c);
                    s.icon_color = Some(c);
                    return s;
                }
                s.border_radius = 7.5.into();
                if is_active {
                    s.background = Some(Background::Color(active_bg));
                    s.border_width = 1.0;
                    s.border_color = active_edge;
                    s.text_color = Some(active_fg);
                    s.icon_color = Some(active_fg);
                } else {
                    s.background = None;
                    let c = if is_hover { hover_fg } else { idle_fg };
                    s.text_color = Some(c);
                    s.icon_color = Some(c);
                }
                s
            };
            let button = widget::button::custom(inner)
                .width(Length::Fill)
                .padding(0)
                .class(cosmic::style::Button::Custom {
                    active: Box::new(move |_, _| btn_style(active, false)),
                    disabled: Box::new(move |_| btn_style(active, false)),
                    hovered: Box::new(move |_, _| btn_style(active, true)),
                    pressed: Box::new(move |_, _| btn_style(active, true)),
                })
                .on_press(msg);
            match glass {
                Some(g) if active => lume_ui::relief::relief(button, g.pill, SEG_BUTTON_H / 2.0).into(),
                _ => button.into(),
            }
        })
        .collect();

    if let Some(g) = glass {
        let track = container(widget::row::with_children(buttons).spacing(2).width(Length::Fill))
            .padding(Padding::from(SEG_PAD))
            .width(Length::Fill)
            .height(SEG_H);
        return container(lume_ui::relief::relief(track, g.segment, SEG_H / 2.0))
            .padding([0, PAD as u16])
            .width(Length::Fill)
            .into();
    }

    container(
        container(widget::row::with_children(buttons).spacing(2).width(Length::Fill))
            .padding(Padding::from(3.0))
            .width(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(track_bg.into()),
                border: Border { radius: 10.0.into(), width: 1.0, color: track_edge },
                ..Default::default()
            }))),
    )
    .padding([0, PAD as u16])
    .width(Length::Fill)
    .into()
}

/// The Tahoe slider with its two drawn ends (`low` and `high` icons). 30 px tall.
pub fn slider_ends<M: Clone + 'static>(
    look: &Look,
    value: f32,
    low: &'static str,
    high: &'static str,
    on_change: impl Fn(f32) -> M + 'static,
    on_release: M,
) -> Element<'static, M> {
    const H: f32 = 30.0;
    let s = track(look, value, on_change, on_release);
    let end = |name, size: f32, width: f32| {
        container(icon(name, size, look.fg_subtle))
            .width(width)
            .height(H)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
    };
    container(
        widget::row::with_children(vec![
            end(low, 15.0, 18.0).into(),
            container(s).width(Length::Fill).into(),
            end(high, 17.0, 22.0).into(),
        ])
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .padding([0, PAD as u16])
    .height(H)
    .into()
}

/// [`track`]'s effective spacing inset.
pub const KNOB: f32 = 4.0;

/// LumeOS / Tahoe pill slider (22 × 15 px white pill thumb, 5 px glowing fill).
pub fn track<M: Clone + 'static>(
    look: &Look,
    value: f32,
    on_change: impl Fn(f32) -> M + 'static,
    on_release: M,
) -> Element<'static, M> {
    shell_slider::tahoe::slider(0.0..=1.0, value.clamp(0.0, 1.0), on_change, *look)
        .step(0.01_f32)
        .on_release(on_release)
        .into()
}

/// Obsidian Island palette for all bar popups/menus: 100% opaque `#050609`
/// capsule matching the Dynamic Island, with hairline border and dark internal
/// cards/controls. `content_alpha` (`0..=1`) smoothly crossfades all interior
/// text, plates, sliders, and dividers during emerge/absorption animations.
pub fn obsidian_popup_look(base: &Look, content_alpha: f32) -> Look {
    let a = content_alpha.clamp(0.0, 1.0);
    let fade = |c: Color| Color { a: c.a * a, ..c };
    let mut p = Look::new_with_blur(true, base.accent, 1.0, false);
    p.dark = true;
    p.shell = 1.0;
    p.surface = 1.0;
    p.card.bg = Color::from_rgb(0.020, 0.024, 0.035);
    p.card.edge = Color::from_rgba(1.0, 1.0, 1.0, 0.045);
    p.card.shadow = Color::from_rgba(0.0, 0.0, 0.0, 0.50);
    p.card.divider = fade(Color::from_rgba(1.0, 1.0, 1.0, 0.08));
    p.card.track = fade(Color::from_rgba(1.0, 1.0, 1.0, 0.12));
    p.card.row_hover = fade(Color::from_rgba(1.0, 1.0, 1.0, 0.075));
    p.card.row_pressed = fade(Color::from_rgba(1.0, 1.0, 1.0, 0.12));
    p.fg = fade(Color::WHITE);
    p.fg_subtle = fade(Color::from_rgba(1.0, 1.0, 1.0, 0.62));
    p.fg_on_accent = fade(Color::WHITE);
    p.accent = fade(base.accent);
    p.accent_soft = fade(p.accent_soft);
    p.accent_soft_hover = fade(p.accent_soft_hover);
    p.accent_outline = fade(p.accent_outline);
    p.track_filled = fade(base.accent);
    p.plate = fade(Color::from_rgb(0.078, 0.082, 0.098));
    p.plate_hover = fade(Color::from_rgb(0.118, 0.124, 0.145));
    p.plate_pressed = fade(Color::from_rgb(0.155, 0.162, 0.188));
    p.button = fade(Color::from_rgb(0.118, 0.124, 0.145));
    p.button_hover = fade(Color::from_rgb(0.178, 0.186, 0.212));
    p.button_pressed = fade(Color::from_rgb(0.220, 0.230, 0.260));
    p.chevron = fade(Color::from_rgba(1.0, 1.0, 1.0, 0.11));
    p.chevron_pressed = fade(Color::from_rgba(1.0, 1.0, 1.0, 0.18));
    p.notif_peek = fade(Color::from_rgb(0.065, 0.070, 0.088));
    p.divider = fade(Color::from_rgba(1.0, 1.0, 1.0, 0.08));
    p.separator = fade(Color::from_rgba(1.0, 1.0, 1.0, 0.08));
    p.selection = fade(p.selection);
    p.glyph_bg = fade(Color::from_rgba(1.0, 1.0, 1.0, 0.10));
    p.row_veil = fade(Color::from_rgba(1.0, 1.0, 1.0, 0.075));
    p.row_veil_pressed = fade(Color::from_rgba(1.0, 1.0, 1.0, 0.12));
    p.success = fade(Color::from_rgb8(0x30, 0xD1, 0x58));
    p.danger = fade(Color::from_rgb8(0xFF, 0x45, 0x3A));
    p.link = fade(p.link);
    p
}

/// The card around a popover's content, with its shadow and the frame of
/// a window (`lume_ui::frame`).
///
/// On the popups' material (F70) the card is the material's (`look.card`
/// from `Palette::popup_look`: the 246 or 34 gray at Popup transparency, the
/// light of lume-comp's lens inside its edge, a dark wire outside) and it
/// casts the material's two short contact shadows instead of the wide one,
/// light enough for lume-comp to never take them for card. The lens is
/// drawn as the material says (`PopupGlass::card_edge`): a topbar popup's
/// softer one, the widget's elsewhere.
pub fn card_frame<'a, M: 'a>(width: impl Into<Length>, radius: f32, look: &Look, content: Element<'a, M>) -> Element<'a, M> {
    let card = look.card;
    let framed = lume_ui::frame::framed(
        container(content).width(width).clip(true),
        card.bg,
        radius,
        card.frame,
        card_shadow(look),
    );
    match look.glass {
        Some(g) => framed.and_shadow(g.contact[1]).lens(g.tone).edge(g.card_edge).into(),
        None => framed.into(),
    }
}

/// The shadow under a popover's card (the first of the material's two).
pub fn card_shadow(look: &Look) -> Shadow {
    match look.glass {
        Some(g) => g.contact[0],
        None => Shadow { color: look.card.shadow, offset: Vector::new(0.0, 10.0), blur_radius: 24.0 },
    }
}

/// `content` as a module on the popups' glass (F70: the Control Center's
/// tiles, player and sliders' cards, the Wi-Fi's current network): a bubble
/// of the same glass, convex, with corners of `radius`. Without the material,
/// `content` as it is.
pub fn bubble<'a, M: 'a>(look: &Look, radius: f32, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    match look.glass {
        Some(g) => lume_ui::relief::relief(content, g.bubble, radius).into(),
        None => content.into(),
    }
}

/// `content` in a round well of the popups' glass (an icon's disc), lit in
/// `lit` when on. Without the material, `content` as it is.
pub fn disc<'a, M: 'a>(look: &Look, radius: f32, lit: Option<Color>, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    match look.glass {
        Some(g) => {
            let relief = lit.map_or(g.disc, |c| g.lit_disc(c));
            lume_ui::relief::relief(content, relief, radius).into()
        }
        None => content.into(),
    }
}

/// A popover's column: the content under the 14 px top padding, 8 px of air
/// at the bottom.
pub fn column<M: 'static>(mut col: Vec<Element<'static, M>>) -> Element<'static, M> {
    col.push(gap(8.0));
    widget::column::with_children(col)
        .padding(cosmic::iced::Padding { top: PAD, bottom: 0.0, left: 0.0, right: 0.0 })
        .into()
}
