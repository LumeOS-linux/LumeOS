//! The pieces the status popovers are drawn with (the QML StatusPopover
//! family): title, section, divider, row, slider, the card. Generic over the
//! surface's message. To be replaced by lume-ui's shell widgets as they land.
//!
//! The new look (`nevoa`) is asked for here and in no card: a card calls the
//! same pieces in both, and what differs is inside them.

use std::rc::Rc;

use cosmic::Element;
use cosmic::iced::core::event::Event;
use cosmic::iced::core::widget::{Operation, Tree, tree};
use cosmic::iced::core::{Clipboard, Layout, Rectangle, Shell, Size, Widget, layout, mouse, overlay, renderer};
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding, Shadow, Vector};
use cosmic::widget::{self, container, svg, text};
use lume_ui::palette::Place;
use lume_ui::relief::{Relief, relief};
use lume_ui::shell::menu_plate::MenuPlate;
use lume_ui::shell::slider as shell_slider;
use lume_ui::text::Style as TextStyle;
use lume_ui::tokens::{self, menu as tm};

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

/// Whether the pieces draw the new look.
pub(crate) fn nevoa() -> bool {
    tokens::now().nevoa()
}

pub(crate) use lume_ui::palette::no_fainter;

/// A shadow straight under what casts it.
fn under(y: f32, blur: f32, color: Color) -> Shadow {
    Shadow { color, offset: Vector::new(0.0, y), blur_radius: blur }
}

/// The two shadows of a raised control.
fn control_shadows(look: &Look) -> [Shadow; 2] {
    let t = &tokens::now().control;
    [under(t.shadow_y, t.shadow_blur, look.control.shadow), under(t.contact_y, t.contact_blur, look.control.contact)]
}

/// A plate from `top` to `base` on `shadows`, with no light along its edge.
fn plain_relief([top, base]: [Color; 2], shadows: [Shadow; 2]) -> Relief {
    Relief {
        fill: [top, lume_ui::palette::mix(top, base, 0.5), base],
        mid: 0.5,
        ring: Color::TRANSPARENT,
        top: Color::TRANSPARENT,
        bottom: Color::TRANSPARENT,
        wire: Color::TRANSPARENT,
        shadows,
        lens: None,
    }
}

/// The new look's raised plate, a button's: the row of a menu under the
/// pointer, the segment in use, a popover's last row.
fn raised(look: &Look) -> Relief {
    plain_relief([look.control.top, look.control.base], control_shadows(look))
}

/// `r` at `k` of its opacity.
fn faded(r: Relief, k: f32) -> Relief {
    let of = |c: Color| Color { a: c.a * k, ..c };
    Relief { fill: r.fill.map(of), shadows: r.shadows.map(|s| Shadow { color: of(s.color), ..s }), ..r }
}

/// A popover's title.
pub fn title<M: 'static>(s: &str, color: Color) -> Element<'static, M> {
    let size = if nevoa() { tokens::now().text.style.title3.size } else { 14.0 };
    text(s.to_string()).size(lume_ui::text::px(size)).font(cosmic::font::bold()).class(cosmic::style::Text::Color(color)).into()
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

/// The title of a group of rows. The new look's is in `Look::fg_subtle`.
pub fn section<M: 'static>(s: &str, color: Color) -> Element<'static, M> {
    let (font, height) = if nevoa() { (TextStyle::Subheadline.font_emphasized(), SECTION_H) } else { (cosmic::font::bold(), 18.0) };
    container(text(s.to_string()).size(TextStyle::Subheadline.size()).font(font).class(cosmic::style::Text::Color(color)))
        .height(height)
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

/// The new look's measures, of the approved panels: a group's title or a
/// line of text alone, a network or a device, the last row, and between the
/// content and a row's side.
const SECTION_H: f32 = 24.0;
const ENTRY_H: f32 = 44.0;
const LINE_H: f32 = 30.0;
const ROW_MARGIN: f32 = 6.0;
const ROW_PAD: f32 = 8.0;
const DISC: f32 = 28.0;

/// The corners of a popover's row in the new look.
fn row_radius() -> f32 {
    tokens::now().control.radius
}

/// A popover's list row on the popups' material (F70): 18, as the approved
/// preview's Wi-Fi networks.
pub const GLASS_ROW_RADIUS: f32 = 18.0;

/// A menu's highlight, and its rows: 12 on the popups' material (F70), as the
/// approved preview's menus (a card of 18, a margin of 6).
pub fn highlight_radius(look: &Look) -> f32 {
    let own = tokens::now().menu.highlight_radius;
    if nevoa() {
        own
    } else if look.glass.is_some() {
        12.0
    } else {
        own
    }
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
    if nevoa() {
        return LineRow { lead, checked, ..line_row(look, label) }.on_press_maybe(Some(on_press)).view();
    }
    row_with(look, lead, label, look.fg, checked, footer, on_press, None)
}

/// The new look's popover row of one line (its last one, and what is chosen
/// from a few): raised under the pointer, as a menu's.
pub fn line_row<M: Clone + 'static>(look: &Look, name: String) -> LineRow<M> {
    LineRow { look: *look, lead: None, name, detail: None, trailing: None, checked: false, on_press: None }
}

/// See [`line_row`]. Without a message to send it is off.
pub struct LineRow<M> {
    look: Look,
    lead: Option<Element<'static, M>>,
    name: String,
    detail: Option<String>,
    trailing: Option<Element<'static, M>>,
    checked: bool,
    on_press: Option<M>,
}

#[allow(dead_code)] // The panels take the rest as they come over.
impl<M: Clone + 'static> LineRow<M> {
    pub fn symbol(mut self, name: &'static str) -> Self {
        self.lead = Some(icon(name, 16.0, self.look.fg));
        self
    }

    /// What it says at its end.
    pub fn detail(mut self, s: impl Into<String>) -> Self {
        self.detail = Some(s.into());
        self
    }

    /// What is at its end, after what it says there.
    pub fn trailing(mut self, e: impl Into<Element<'static, M>>) -> Self {
        self.trailing = Some(e.into());
        self
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub fn on_press_maybe(mut self, message: Option<M>) -> Self {
        self.on_press = message;
        self
    }

    pub fn view(self) -> Element<'static, M> {
        let look = &self.look;
        let wrapping = cosmic::iced::widget::text::Wrapping::None;
        let mut items: Vec<Element<'static, M>> = self.lead.into_iter().collect();
        items.push(
            lume_ui::text::styled(self.name, TextStyle::Row, false)
                .wrapping(wrapping)
                .class(cosmic::style::Text::Color(look.fg))
                .width(Length::Fill)
                .into(),
        );
        if let Some(s) = self.detail {
            let s = lume_ui::text::styled(s, TextStyle::Callout, false).wrapping(wrapping);
            items.push(s.class(cosmic::style::Text::Color(line_detail_ink(look))).into());
        }
        items.extend(self.trailing);
        if self.checked {
            items.push(icon("checkmark_alt", 13.5, check_ink(look, false)));
        }
        let content = widget::row::with_children(items).spacing(tm::ICON_GAP).align_y(Alignment::Center);
        let radius = row_radius();
        let on = self.on_press.is_some();
        let button = widget::button::custom(container(content).padding([0.0, ROW_PAD]).height(LINE_H).align_y(Alignment::Center))
            .width(Length::Fill)
            .padding(0)
            .class(bare_button(look.fg, radius))
            .on_press_maybe(self.on_press);
        let row = raised_veil(look, button, radius).enabled(on);
        let shown = if on { 1.0 } else { tokens::now().row.disabled };
        container(widget::motion(row).opacity(shown)).padding([0.0, ROW_MARGIN]).into()
    }
}

/// A row's plate under a [`bare_button`] in the new look: a control's, raised
/// under the pointer and sunk while it is held.
fn raised_veil<'a, M: 'a>(look: &Look, row: impl Into<Element<'a, M>>, radius: f32) -> crate::hover::Veil<'a, M> {
    crate::hover::veil(row, look.control.top, radius).pressed(look.control.pressed).relief(raised(look))
}

/// What is written on a menu's lit row: white on the accent, or, in the new
/// look, the same ink as the others.
pub fn lit_ink(look: &Look) -> Color {
    if nevoa() { look.fg } else { look.fg_on_accent }
}

/// The plate of a menu's lit row, as a layer under the rows: the accent, or
/// the new look's raised control. `closes`: it is the row that closes
/// something, which the new look has soft in the danger's colour.
pub fn menu_plate<'a, M: 'a>(
    look: &Look,
    plate: &MenuPlate,
    now: std::time::Instant,
    x: f32,
    width: f32,
    closes: bool,
) -> Element<'a, M> {
    let radius = highlight_radius(look);
    if !nevoa() {
        return plate.view(now, x, width, radius, look.accent);
    }
    let Some((y, h, a)) = plate.rect(now) else {
        return widget::Space::new().width(0).height(0).into();
    };
    let lit = if closes { plain_relief([look.control.danger_soft; 2], Default::default()) } else { raised(look) };
    cosmic::iced::widget::pin(relief(widget::Space::new().width(width).height(h), faded(lit, a), radius)).x(x).y(y).into()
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
    let lead = icon_name.map(|n| icon(n, 16.0, lume_ui::palette::over(look.fg, lit_ink(look), lit)));
    row_with(look, lead, label, look.fg, checked, false, on_press, Some(lit))
}

/// A [`plate_item`] that closes something: lit, the new look has it in the
/// danger's colour.
#[allow(dead_code)] // For the menus, as they come over.
pub fn closing_item<M: Clone + 'static>(look: &Look, icon_name: Option<&'static str>, label: String, on_press: M, lit: f32) -> Element<'static, M> {
    if !nevoa() {
        return plate_item(look, icon_name, label, false, on_press, lit);
    }
    // Over the light glass the danger's colour does not read on its own soft plate.
    let to = if look.dark || look.place == Place::Solid { look.danger } else { look.fg };
    let ink = lume_ui::palette::over(look.fg, to, lit);
    let lead = icon_name.map(|n| icon(n, 16.0, ink));
    // Its ink is the same all the way: `row_with` takes it no further.
    row_with(&Look { fg: ink, ..*look }, lead, label, ink, false, false, on_press, Some(lit))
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
    let mark_ink = lume_ui::palette::over(ink, lit_ink(look), plate.unwrap_or(0.0));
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
    plate: &MenuPlate,
    now: std::time::Instant,
    width: f32,
    inset: f32,
    rows: Vec<Element<'a, M>>,
    spans: Spans,
    on_hover: impl Fn(usize, f32) -> M + 'a,
    on_leave: M,
) -> Element<'a, M> {
    plated_closing(look, plate, now, width, inset, rows, spans, |_| false, on_hover, on_leave)
}

/// [`plated`], for a menu with rows that close something (`closes`, by the
/// index their plate answers to): see [`menu_plate`]. Their rows are
/// [`closing_item`]s.
#[allow(clippy::too_many_arguments)]
pub fn plated_closing<'a, M: Clone + 'a>(
    look: &Look,
    plate: &MenuPlate,
    now: std::time::Instant,
    width: f32,
    inset: f32,
    rows: Vec<Element<'a, M>>,
    spans: Spans,
    closes: impl Fn(usize) -> bool,
    on_hover: impl Fn(usize, f32) -> M + 'a,
    on_leave: M,
) -> Element<'a, M> {
    let height = spans.last().map_or(0.0, |&(top, h, _)| top + h);
    let content: Element<'a, M> = cosmic::iced::widget::stack![
        widget::Space::new().width(width).height(height),
        menu_plate(look, plate, now, inset, width - 2.0 * inset, plate.row().is_some_and(closes)),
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
    let to = lit_ink(look);
    let ink = |c: Color| lume_ui::palette::over(c, to, lit);
    let mut items: Vec<Element<'static, M>> = lead.into_iter().collect();
    let mut said = text(label)
        .size(if footer { TextStyle::Callout } else { TextStyle::Row }.size())
        .wrapping(cosmic::iced::widget::text::Wrapping::None)
        .class(cosmic::style::Text::Color(ink(label_ink)))
        .width(Length::Fill);
    if nevoa() {
        said = said.font(TextStyle::Row.font());
    }
    items.push(said.into());
    if checked {
        // The new look's plate is no accent: the check keeps its colour on it.
        items.push(icon("checkmark_alt", 15.0 * 0.9, if nevoa() { check_ink(look, false) } else { ink(look.accent) }));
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
    inked_button(fg, fg, radius)
}

/// A [`bare_button`] whose ink is `lit` under the pointer.
fn inked_button(rest: Color, lit: Color, radius: f32) -> cosmic::style::Button {
    let style = move |fg: Color| {
        let mut s = widget::button::Style::new();
        s.border_radius = radius.into();
        s.text_color = Some(fg);
        s.icon_color = Some(fg);
        s
    };
    cosmic::style::Button::Custom {
        active: Box::new(move |_, _| style(rest)),
        disabled: Box::new(move |_| style(rest)),
        hovered: Box::new(move |_, _| style(lit)),
        pressed: Box::new(move |_, _| style(lit)),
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
    if nevoa() {
        let subtle = |s: String| {
            lume_ui::text::styled(s, TextStyle::Subheadline, false)
                .wrapping(cosmic::iced::widget::text::Wrapping::None)
                .class(cosmic::style::Text::Color(row_ink(look, look.fg_subtle, active)))
        };
        let mut end: Vec<Element<'static, M>> = trail.map(|t| subtle(t).into()).into_iter().collect();
        if checked {
            end.push(icon("checkmark_alt", 13.5, check_ink(look, active)));
        }
        let mut row = disc_row(look, icon(icon_name, 14.5, disc_ink(look, active)), label).on(active).on_press_maybe(Some(on_press));
        if let Some(s) = subtitle {
            row = row.detail(s);
        }
        if !end.is_empty() {
            row = row.trailing(widget::row::with_children(end).spacing(ROW_MARGIN).align_y(Alignment::Center));
        }
        return row.view();
    }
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
            .size(TextStyle::Row.size())
            .font(TextStyle::Row.font())
            .wrapping(cosmic::iced::widget::text::Wrapping::None)
            .class(cosmic::style::Text::Color(look.fg))
            .into(),
    ];
    if let Some(sub) = subtitle {
        text_col.push(
            text(sub)
                .size(TextStyle::Subheadline.size())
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
                .size(TextStyle::Compact.size())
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

/// What a row writes in `color`, under the pointer too: as near to it as reads
/// there. `on`: the row in use, on its card. Today's look writes in `color`.
pub fn row_ink(look: &Look, color: Color, on: bool) -> Color {
    let look = if on { look.on_card() } else { *look };
    look.on_row(color, lume_ui::palette::READS)
}

/// The same of a [`LineRow`]'s detail, whose plate under the pointer is a
/// raised control and not the veil.
fn line_detail_ink(look: &Look) -> Color {
    row_ink(look, look.subtle_on(look.control.top), false)
}

/// The check of what is chosen, as the menus of every program have it. `on`:
/// on the card of the row in use.
pub fn check_ink(look: &Look, on: bool) -> Color {
    if !nevoa() {
        return look.accent;
    }
    if on { look.on_card().mark() } else { look.mark() }
}

/// A symbol in the accent, straight on the sheet or on `plate`: as near the
/// accent as it is seen there.
pub fn accent_ink(look: &Look, plate: Color) -> Color {
    if nevoa() { look.on_soft_icon(look.accent, plate) } else { look.accent }
}

/// What a [`disc_row`]'s symbol is drawn in.
pub fn disc_ink(look: &Look, on: bool) -> Color {
    if on { look.control.on_accent } else { look.fg }
}

/// A network, a device, an output in the new look: `mark` (in [`disc_ink`])
/// in its disc, and its name.
pub fn disc_row<'a, M: Clone + 'static>(look: &Look, mark: impl Into<Element<'a, M>>, name: String) -> DiscRow<'a, M> {
    DiscRow {
        look: *look,
        mark: mark.into(),
        name,
        plain: false,
        detail: None,
        detail_mark: None,
        whole: false,
        trailing: None,
        on: false,
        lit: false,
        height: ENTRY_H,
        disc: DISC,
        on_press: None,
    }
}

/// See [`disc_row`].
pub struct DiscRow<'a, M> {
    look: Look,
    mark: Element<'a, M>,
    name: String,
    plain: bool,
    detail: Option<(String, Color)>,
    detail_mark: Option<Element<'a, M>>,
    whole: bool,
    trailing: Option<Element<'a, M>>,
    on: bool,
    lit: bool,
    height: f32,
    disc: f32,
    on_press: Option<M>,
}

#[allow(dead_code)] // The panels take the rest as they come over.
impl<'a, M: Clone + 'static> DiscRow<'a, M> {
    /// A line under the name.
    pub fn detail(mut self, s: impl Into<String>) -> Self {
        self.detail = Some((s.into(), self.look.fg_subtle));
        self
    }

    /// The same, when it says what went wrong.
    pub fn wrong(mut self, s: impl Into<String>) -> Self {
        self.detail = Some((s.into(), self.look.danger));
        self
    }

    /// That line whole, on as many as it takes: the row grows with it.
    pub fn whole(mut self) -> Self {
        self.whole = true;
        self
    }

    /// A small symbol before that line.
    pub fn detail_mark(mut self, e: impl Into<Element<'a, M>>) -> Self {
        self.detail_mark = Some(e.into());
        self
    }

    /// Its name in the regular weight.
    pub fn plain(mut self) -> Self {
        self.plain = true;
        self
    }

    /// What is at its end.
    pub fn trailing(mut self, e: impl Into<Element<'a, M>>) -> Self {
        self.trailing = Some(e.into());
        self
    }

    /// The one in use: its disc in the accent, and a card under it.
    pub fn on(mut self, on: bool) -> Self {
        self.on = on;
        self
    }

    /// Its disc alone in the accent: one of several in use at once.
    pub fn lit(mut self, lit: bool) -> Self {
        self.lit = lit;
        self
    }

    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }

    pub fn disc(mut self, side: f32) -> Self {
        self.disc = side;
        self
    }

    /// Without one it only shows, with no veil under the pointer.
    pub fn on_press_maybe(mut self, message: Option<M>) -> Self {
        self.on_press = message;
        self
    }

    pub fn view(self) -> Element<'a, M> {
        let look = &self.look;
        let line = |s: String, style: TextStyle, color: Color| {
            lume_ui::text::styled(s, style, false)
                .wrapping(cosmic::iced::widget::text::Wrapping::None)
                .ellipsize(cosmic::iced::core::text::Ellipsize::End(cosmic::iced::core::text::EllipsizeHeightLimit::Lines(1)))
                .class(cosmic::style::Text::Color(color))
        };
        let mut lines: Vec<Element<'a, M>> = vec![line(self.name, if self.plain { TextStyle::Body } else { TextStyle::Row }, look.fg).into()];
        if let Some((s, color)) = self.detail {
            let mut under: Vec<Element<'a, M>> = self.detail_mark.into_iter().collect();
            let ink = row_ink(look, color, self.on);
            under.push(if self.whole {
                lume_ui::text::styled(s, TextStyle::Subheadline, false).class(cosmic::style::Text::Color(ink)).into()
            } else {
                line(s, TextStyle::Subheadline, ink).into()
            });
            lines.push(widget::row::with_children(under).spacing(5).align_y(Alignment::Center).into());
        }
        let mark = container(self.mark).center(self.disc);
        let mut items: Vec<Element<'a, M>> = vec![
            disc(look, self.disc / 2.0, (self.on || self.lit).then_some(look.accent), mark),
            container(widget::column::with_children(lines).spacing(1)).width(Length::Fill).clip(true).into(),
        ];
        items.extend(self.trailing);
        let content = widget::row::with_children(items).spacing(10).align_y(Alignment::Center);
        let content = container(content).align_y(Alignment::Center);
        let content = if self.whole { content.padding([6.0, ROW_PAD]) } else { content.padding([0.0, ROW_PAD]).height(self.height) };
        let radius = row_radius();
        let presses = self.on_press.is_some();
        let button = widget::button::custom(content)
            .width(Length::Fill)
            .padding(0)
            .class(bare_button(look.fg, radius))
            .on_press_maybe(self.on_press);
        let row: Element<'a, M> = row_veil(look, button, radius).enabled(presses).into();
        let row = if self.on { bubble(look, radius, row) } else { row };
        container(row).padding([0.0, ROW_MARGIN]).into()
    }
}

/// A line across a panel, `SECTION_H` tall: `left`, and what is at its end.
fn line_with<'a, M: 'a>(left: Element<'a, M>, trailing: Option<Element<'a, M>>) -> Element<'a, M> {
    let mut items = vec![container(left).width(Length::Fill).into()];
    items.extend(trailing);
    container(widget::row::with_children(items).align_y(Alignment::Center))
        .height(SECTION_H)
        .align_y(Alignment::Center)
        .padding([0.0, PAD])
        .into()
}

/// The head of a panel in the new look: its title, and what is at its end (a
/// switch, a percentage).
#[allow(dead_code)] // For the panels, as they come over.
pub fn head<'a, M: 'static>(look: &Look, s: &str, trailing: Option<Element<'a, M>>) -> Element<'a, M> {
    line_with(title(s, look.fg), trailing)
}

/// The title of a group of rows in the new look, with what is at its end («Scan»).
#[allow(dead_code)] // For the panels, as they come over.
pub fn heading<'a, M: 'static>(look: &Look, s: String, trailing: Option<Element<'a, M>>) -> Element<'a, M> {
    let title = lume_ui::text::styled(s, TextStyle::Subheadline, true).class(cosmic::style::Text::Color(look.fg_subtle));
    line_with(title.into(), trailing)
}

/// A line of text alone in a panel of the new look («No other networks»).
#[allow(dead_code)] // For the panels, as they come over.
pub fn note<M: 'static>(look: &Look, s: String) -> Element<'static, M> {
    let text = lume_ui::text::styled(s, TextStyle::Subheadline, false).class(cosmic::style::Text::Color(look.fg_subtle));
    line_with(text.into(), None)
}

/// A [`divider`] with the new look's air around it.
#[allow(dead_code)] // For the panels, as they come over.
pub fn rule<M: 'static>(look: &Look) -> Element<'static, M> {
    container(divider(look)).padding(Padding { top: 8.0, right: 0.0, bottom: 4.0, left: 0.0 }).into()
}

/// What a panel of the new look asks before it goes on (a password, whether
/// to forget a device): a solid card `width` wide in the middle of it, over
/// all of it and without darkening it. A click outside sends `on_cancel`. It
/// is a layer, for a `stack` with the panel's content.
#[allow(dead_code)] // For the panels, as they come over.
pub fn ask<'a, M: Clone + 'static>(look: &Look, width: f32, content: impl Into<Element<'a, M>>, on_cancel: M) -> Element<'a, M> {
    // Solid whatever the panel is of.
    let solid = Look { place: Place::Solid, glass: None, ..*look };
    let framed = sheet(width, tokens::now().sheet.radius, &solid, container(content).padding(PAD).into());
    // The area over the card keeps to itself the clicks nothing in it takes.
    let card = container(widget::mouse_area(framed)).center(Length::Fill);
    widget::mouse_area(card).on_press(on_cancel).into()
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
    if nevoa() {
        return new_segmented(look, items);
    }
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
                    .size(TextStyle::Compact.size())
                    .font(if active {
                        cosmic::font::semibold()
                    } else {
                        TextStyle::Compact.font_emphasized()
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

/// `lume_ui::shell::segmented` filled, with a symbol before the label, which
/// it does not take.
fn new_segmented<M: Clone + 'static>(look: &Look, items: Vec<(Option<&'static str>, String, bool, M)>) -> Element<'static, M> {
    let t = &tokens::now().segmented;
    let inner_h = t.height - 2.0 * t.inset;
    let buttons = items.into_iter().map(|(symbol, label, active, msg)| {
        // In the hollow of the track; under the pointer it is the ink itself.
        let ink = if active { look.fg } else { look.subtle_on(look.control.fill_2) };
        let mut parts: Vec<Element<'static, M>> = symbol.map(|n| icon(n, 13.0, ink)).into_iter().collect();
        parts.push(
            lume_ui::text::styled(label, TextStyle::Control, active)
                .size(lume_ui::text::px(t.text))
                .wrapping(cosmic::iced::widget::text::Wrapping::None)
                .into(),
        );
        let content = container(widget::row::with_children(parts).spacing(6).align_y(Alignment::Center))
            .center_x(Length::Fill)
            .center_y(inner_h);
        let button = widget::button::custom(content)
            .width(Length::Fill)
            .padding(0)
            .class(inked_button(ink, look.fg, t.thumb_radius))
            .on_press(msg);
        if active { relief(button, raised(look), t.thumb_radius).into() } else { button.into() }
    });
    let track = widget::row::with_children(buttons.collect::<Vec<Element<'static, M>>>()).spacing(t.gap).width(Length::Fill);
    let sunken = plain_relief([look.control.fill_2; 2], Default::default());
    container(relief(container(track).padding(t.inset).width(Length::Fill).height(t.height), sunken, t.radius))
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
        .spacing(if nevoa() { 10 } else { 8 })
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
    if nevoa() {
        return themed_popup_look(base, fade);
    }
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

/// The new look has no card dark on both themes: `base`, the theme's, with
/// what is drawn on the card through `fade`.
fn themed_popup_look(base: &Look, fade: impl Fn(Color) -> Color) -> Look {
    let mut p = *base;
    for c in [
        &mut p.card.divider,
        &mut p.card.track,
        &mut p.card.row_hover,
        &mut p.card.row_pressed,
        &mut p.fg,
        &mut p.fg_subtle,
        &mut p.fg_on_accent,
        &mut p.accent,
        &mut p.accent_soft,
        &mut p.accent_soft_hover,
        &mut p.accent_outline,
        &mut p.track_filled,
        &mut p.plate,
        &mut p.plate_hover,
        &mut p.plate_pressed,
        &mut p.button,
        &mut p.button_hover,
        &mut p.button_pressed,
        &mut p.divider,
        &mut p.separator,
        &mut p.selection,
        &mut p.glyph_bg,
        &mut p.row_veil,
        &mut p.row_veil_pressed,
        &mut p.success,
        &mut p.danger,
        &mut p.link,
        &mut p.control.top,
        &mut p.control.base,
        &mut p.control.hover,
        &mut p.control.pressed,
        &mut p.control.fill,
        &mut p.control.fill_2,
        &mut p.control.ink_3,
        &mut p.control.shadow,
        &mut p.control.contact,
        &mut p.control.line,
        &mut p.control.on_accent,
    ] {
        *c = fade(*c);
    }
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
    if nevoa() {
        return sheet(width, radius, look, content);
    }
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

/// The new look's sheet, as every program of the shell draws it.
fn sheet<'a, M: 'a>(width: impl Into<Length>, radius: f32, look: &Look, content: Element<'a, M>) -> Element<'a, M> {
    let width = width.into();
    lume_ui::shell::sheet::sheet(*look, |_| container(content).width(width).clip(true)).width(width).corners(radius).view()
}

/// The shadow under a popover's card (the first of the material's two).
pub fn card_shadow(look: &Look) -> Shadow {
    if nevoa() {
        // As much less as the sheet is clearer than the drawing's, for
        // lume-comp never to take it for the sheet.
        let (t, c) = (tokens::now(), look.sheet.shadow);
        let share = look.glass.map_or(1.0, |g| (g.opacity / t.popup_glass.opacity).min(1.0));
        return under(t.sheet.shadow_y, t.sheet.shadow_blur, Color { a: c.a * share, ..c });
    }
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
    if nevoa() {
        return relief(content, card_relief(look), radius).into();
    }
    match look.glass {
        Some(g) => lume_ui::relief::relief(content, g.bubble, radius).into(),
        None => content.into(),
    }
}

/// The new look's card on a sheet (`lume_ui::shell::sheet::card`), for a card
/// with corners of its own.
fn card_relief(look: &Look) -> Relief {
    let (t, c) = (&tokens::now().sheet, &look.sheet);
    let fill = if look.place == Place::Solid { c.card_solid } else { c.card };
    let shadows = [
        under(t.card_shadow_y, t.card_shadow_blur, c.card_shadow),
        under(t.card_contact_y, t.card_contact_blur, c.card_contact),
    ];
    plain_relief([fill; 2], shadows)
}

/// `content` in a round well of the popups' glass (an icon's disc), lit in
/// `lit` when on. Without the material, `content` as it is.
pub fn disc<'a, M: 'a>(look: &Look, radius: f32, lit: Option<Color>, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    if nevoa() {
        let fill = lit.unwrap_or(look.control.fill_2);
        return relief(content, plain_relief([fill; 2], Default::default()), radius).into();
    }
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
    col.push(gap(if nevoa() { ROW_MARGIN } else { 8.0 }));
    widget::column::with_children(col)
        .padding(cosmic::iced::Padding { top: PAD, bottom: 0.0, left: 0.0, right: 0.0 })
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(dark: bool) -> Look {
        Look::new_with_blur(dark, Color::from_rgb8(0x3E, 0x86, 0xBE), 1.0, true)
    }

    /// The check at 3:1 and a second line, or a red one, at 4.5 on the glass
    /// over the worst wallpaper, at rest and under the pointer, on the sheet and
    /// on the card of the row in use. Today's are as they were.
    #[test]
    fn what_a_row_says_reads_under_the_pointer() {
        use lume_ui::palette::{atop, contrast};
        for dark in [false, true] {
            for accent in [Color::from_rgb8(0x00, 0x6E, 0xCE), lume_ui::theme::accent(None, dark)] {
                let base = Look::new_with_blur(dark, accent, 1.0, true)
                    .with_popup_material(Some(lume_ui::palette::POPUP_OPACITY_DEFAULT));
                let look = base.popup_look(if dark { 1.0 } else { 0.0 }).on_sheet();
                for on in [false, true] {
                    let (check, words) = (check_ink(&look, on), [look.fg_subtle, look.danger].map(|c| row_ink(&look, c, on)));
                    if !nevoa() {
                        assert_eq!((check, words), (look.accent, [look.fg_subtle, look.danger]));
                        assert_eq!(line_detail_ink(&look), look.fg_subtle);
                        continue;
                    }
                    let behind = if dark { Color::WHITE } else { Color::BLACK };
                    let sheet = atop(look.card.bg, behind);
                    let rest = if on { atop(look.sheet.card, sheet) } else { sheet };
                    // A line of a panel lies on the sheet, and is raised.
                    for ground in [Color::TRANSPARENT, look.control.fill, look.control.top, look.control.base] {
                        let c = contrast(line_detail_ink(&look), atop(ground, sheet));
                        assert!(c >= 4.48, "a line's detail, dark {dark}, on {ground:?}: {c:.2}");
                    }
                    for ground in [rest, atop(look.control.fill, rest), atop(look.card.row_hover, rest)] {
                        let c = contrast(check, ground);
                        assert!(c >= 2.98, "the check, dark {dark}, on {on}, {accent:?}: {c:.2}");
                        for ink in words {
                            let c = contrast(ink, ground);
                            assert!(c >= 4.48, "dark {dark}, on {on}, {ink:?}: {c:.2}");
                        }
                    }
                }
            }
        }
    }

    /// A symbol in the accent (the transcription's microphone, the category of
    /// emoji in use, a copy's kind) at 3:1 over the worst wallpaper, on what it
    /// lies on. Today's are the accent.
    #[test]
    fn a_symbol_in_the_accent_is_seen_on_its_plate() {
        use lume_ui::palette::{atop, contrast};
        for dark in [false, true] {
            for accent in [Color::from_rgb8(0x00, 0x6E, 0xCE), lume_ui::theme::accent(None, dark)] {
                for opacity in [0.92, lume_ui::palette::POPUP_OPACITY_DEFAULT] {
                    let base = Look::new_with_blur(dark, accent, 1.0, true).with_popup_material(Some(opacity));
                    let look = base.popup_look(if dark { 1.0 } else { 0.0 }).on_sheet();
                    let sheet = atop(look.card.bg, if dark { Color::WHITE } else { Color::BLACK });
                    // A copy's tile is on the chosen row or on none, in one colour.
                    let tile = atop(look.sheet.card, look.control.fill_2);
                    let grounds = [(Color::TRANSPARENT, Color::TRANSPARENT), (look.control.fill_2, look.control.fill_2), (tile, tile), (tile, look.sheet.card)];
                    for (of, plate) in grounds {
                        let ink = accent_ink(&look, of);
                        if !nevoa() {
                            assert_eq!(ink, look.accent);
                            continue;
                        }
                        let c = contrast(ink, atop(plate, sheet));
                        assert!(c >= 2.98, "dark {dark}, {accent:?} at {opacity} on {plate:?}: {c:.2}");
                    }
                }
            }
        }
    }

    /// Each build is asked for its own: today's kit stays as it was, and the
    /// new look's plate is a control, never the accent.
    #[test]
    fn a_menus_lit_row_is_of_its_look() {
        for dark in [false, true] {
            let look = look(dark);
            if nevoa() {
                assert_eq!(lit_ink(&look), look.fg);
                assert_eq!(highlight_radius(&look), tokens::now().menu.highlight_radius);
                let plate = raised(&look);
                assert_eq!((plate.fill[0], plate.fill[2]), (look.control.top, look.control.base));
                assert!(plate.lens.is_none() && plate.wire.a == 0.0, "no light along an edge");
            } else {
                assert_eq!(lit_ink(&look), look.fg_on_accent);
                assert_eq!(highlight_radius(&look), 8.0);
                let glass = Look { glass: Some(lume_ui::palette::PopupGlass::new(0.55, 0.0)), ..look };
                assert_eq!(highlight_radius(&glass), 12.0);
            }
        }
    }

    /// The cards that were dark on both themes follow the theme in the new
    /// look, and still come and go with what is on them.
    #[test]
    fn the_dark_card_follows_the_theme_only_in_the_new_look() {
        let light = look(false);
        let whole = obsidian_popup_look(&light, 1.0);
        let gone = obsidian_popup_look(&light, 0.0);
        assert_eq!((gone.fg.a, gone.fg_subtle.a, gone.danger.a), (0.0, 0.0, 0.0));
        if nevoa() {
            assert_eq!(whole, light);
            assert_eq!(gone.card.bg, light.card.bg, "the card itself stays");
        } else {
            assert!(whole.dark);
            assert_eq!(whole.card.bg, Color::from_rgb(0.020, 0.024, 0.035));
            assert_eq!(whole.fg, Color::WHITE);
        }
    }

    #[test]
    fn a_plate_fades_whole() {
        let plate = raised(&look(true));
        assert_eq!(faded(plate, 1.0), plate);
        let none = faded(plate, 0.0);
        assert!(none.fill.iter().all(|c| c.a == 0.0) && none.shadows.iter().all(|s| s.color.a == 0.0));
    }
}
