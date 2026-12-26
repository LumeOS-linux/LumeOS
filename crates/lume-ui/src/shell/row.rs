//! Popover list row (`PopoverRow.qml`) and real-travel hover gate (`ClipboardManager.qml`).
//!
//! Rows live inside a [`HoverGate`] (`hover_gate(column)`) so a card opening
//! under a resting pointer—or rows scrolled under it—never highlights a row
//! until the pointer actually moves at least 4 px.

use std::borrow::Cow;
use std::rc::Rc;

use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay, renderer};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Color, Event, Length, Point, Rectangle, Size, Vector};
use cosmic::widget::{self, container, svg};
use cosmic::Element;

use crate::palette::{self, Palette};
use crate::tokens::row as t;

/// Standard popover row height in px (`PopoverRow.qml`: `rowH`).
pub const ROW_HEIGHT: f32 = t::HEIGHT;

/// Minimum Manhattan pointer travel in px before hover activates (`ClipboardManager.qml`: `pointerAt`).
pub const POINTER_TRAVEL_PX: f32 = 4.0;

const CHECK_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><path fill="none" stroke="#2e3436" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" d="M3.2 8.4L6.5 11.7L13 4.8"/></svg>"##;

/// Creates a popover list row with `label` and `palette`.
pub fn row<'a, M: Clone + 'static>(
    label: impl Into<Cow<'a, str>>,
    palette: Palette,
) -> Row<'a, M> {
    Row {
        label: label.into(),
        detail: None,
        icon: None,
        trailing: None,
        checked: false,
        footer: false,
        height: ROW_HEIGHT,
        on_press: None,
        palette,
    }
}

/// Builder for a popover list row (`PopoverRow.qml`).
#[allow(missing_debug_implementations)]
pub struct Row<'a, M> {
    label: Cow<'a, str>,
    detail: Option<Cow<'a, str>>,
    icon: Option<Element<'a, M>>,
    trailing: Option<Element<'a, M>>,
    checked: bool,
    footer: bool,
    height: f32,
    on_press: Option<M>,
    palette: Palette,
}

impl<'a, M: Clone + 'static> Row<'a, M> {
    /// Sets the leading icon element.
    #[must_use]
    pub fn icon(mut self, icon: impl Into<Element<'a, M>>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Sets an optional subtle detail label next to the main label (`PopoverRow.qml`: `detail`).
    #[must_use]
    pub fn detail(mut self, detail: impl Into<Cow<'a, str>>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// Sets a custom trailing element on the right edge of the row.
    #[must_use]
    pub fn trailing(mut self, trailing: impl Into<Element<'a, M>>) -> Self {
        self.trailing = Some(trailing.into());
        self
    }

    /// Shows an accent checkmark on the right when `checked` is true (`PopoverRow.qml`: `checked`).
    #[must_use]
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    /// Uses the smaller 12 px footer action typography (`PopoverRow.qml`: `footer`).
    #[must_use]
    pub fn footer(mut self, footer: bool) -> Self {
        self.footer = footer;
        self
    }

    /// Overrides the row height (defaults to [`ROW_HEIGHT`] = 32 px).
    #[must_use]
    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }

    /// Sets the message emitted when the row is clicked.
    #[must_use]
    pub fn on_press(mut self, msg: M) -> Self {
        self.on_press = Some(msg);
        self
    }

    /// Sets the click message when `Some`, or disables interaction when `None`.
    #[must_use]
    pub fn on_press_maybe(mut self, msg: Option<M>) -> Self {
        self.on_press = msg;
        self
    }

    /// Consumes the builder and returns the row as an [`Element`].
    pub fn view(self) -> Element<'a, M> {
        let p = self.palette;
        let enabled = self.on_press.is_some();
        // `PopoverRow.qml`: disabled rows stay visible at 0.4 opacity; mixed opaque over card.bg.
        let fg = if enabled { p.fg } else { palette::over(p.card.bg, p.fg, t::DISABLED) };

        let mut items: Vec<Element<'a, M>> = Vec::with_capacity(4);
        if let Some(icon) = self.icon {
            items.push(icon);
        }
        items.push(
            // `PopoverRow.qml`: `footer ? 12 : 13`, Callout or Body.
            crate::text::text(self.label, if self.footer { crate::text::Style::Callout } else { crate::text::Style::Body })
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(fg))
                .width(Length::Fill)
                .into(),
        );
        if let Some(detail) = self.detail {
            let subtle = if enabled {
                p.subtle_on(p.card.row_pressed)
            } else {
                palette::over(p.card.bg, p.fg_subtle, t::DISABLED)
            };
            items.push(
                crate::text::callout(detail)
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(subtle))
                    .into(),
            );
        }
        if let Some(trailing) = self.trailing {
            items.push(trailing);
        }
        if self.checked {
            let check_color = if enabled {
                p.accent
            } else {
                palette::over(p.card.bg, p.accent, t::DISABLED)
            };
            items.push(check_icon(check_color));
        }

        // `PopoverRow.qml`: `spacing: 10`, inner pad 8 px (14 - 6 outer), veil radius 8 px.
        let content = widget::row::with_children(items).spacing(t::SPACING).align_y(Alignment::Center);
        let veil = move |bg: Option<Color>| {
            let mut s = widget::button::Style::new();
            s.background = bg.map(Background::Color);
            s.border_radius = t::VEIL_RADIUS.into();
            s.text_color = Some(fg);
            s.icon_color = Some(fg);
            s
        };
        let row_hover = p.card.row_hover;
        let row_pressed = p.card.row_pressed;

        container(
            widget::button::custom(
                container(content).padding([0.0, t::INNER_PAD_X]).height(self.height).align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding(0)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| veil(None)),
                disabled: Box::new(move |_| veil(None)),
                hovered: Box::new(move |_, _| veil(Some(row_hover))),
                pressed: Box::new(move |_, _| veil(Some(row_pressed))),
            })
            .on_press_maybe(self.on_press),
        )
        // `PopoverRow.qml`: `leftMargin: 6; rightMargin: 6`.
        .padding([0.0, t::OUTER_PAD_X])
        .into()
    }
}

impl<'a, M: Clone + 'static> From<Row<'a, M>> for Element<'a, M> {
    fn from(r: Row<'a, M>) -> Self {
        r.view()
    }
}

/// Renders the row's 14 px checkmark icon in `color`.
pub(crate) fn check_icon<'a, M: 'a>(color: Color) -> Element<'a, M> {
    // `PopoverRow.qml`: `size: 15`, `popups.rs`: `15.0 * 0.9` (~14 px).
    check_of(t::CHECK, color)
}

pub(crate) fn check_of<'a, M: 'a>(size: f32, color: Color) -> Element<'a, M> {
    svg(svg::Handle::from_memory(CHECK_SVG))
        .width(size)
        .height(size)
        .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(color) })))
        .into()
}

/// Wraps a list column so row hover activates only after 4 px of real pointer travel.
pub fn hover_gate<'a, M: Clone + 'static>(content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    HoverGate::new(content).into()
}

/// Custom widget enforcing `ClipboardManager.qml`'s 4 px pointer-travel rule for hover.
#[allow(missing_debug_implementations)]
pub struct HoverGate<'a, M> {
    content: Element<'a, M>,
}

impl<'a, M> HoverGate<'a, M> {
    /// Creates a new [`HoverGate`] wrapping `content`.
    pub fn new(content: impl Into<Element<'a, M>>) -> Self {
        Self { content: content.into() }
    }
}

#[derive(Debug, Default)]
struct HoverGateState {
    anchor: Option<Point>,
    live: bool,
    pressed: bool,
}

impl HoverGateState {
    fn on_move(&mut self, position: Point) -> bool {
        match self.anchor {
            None => {
                self.anchor = Some(position);
                false
            }
            Some(anchor) if !self.live => {
                // `ClipboardManager.qml` `pointerAt`: Manhattan distance >= 4 px wakes hover.
                let travel = (position.x - anchor.x).abs() + (position.y - anchor.y).abs();
                if travel >= POINTER_TRAVEL_PX {
                    self.live = true;
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for HoverGate<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<HoverGateState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(HoverGateState::default())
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

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &cosmic::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        if let Some(child_tree) = tree.children.first_mut() {
            self.content.as_widget_mut().layout(child_tree, renderer, limits)
        } else {
            layout::Node::new(Size::ZERO)
        }
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn Operation,
    ) {
        if let Some(child_tree) = tree.children.first_mut() {
            self.content.as_widget_mut().operate(child_tree, layout, renderer, operation);
        }
    }

    fn drag_destinations(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        dnd_rectangles: &mut cosmic::iced::advanced::clipboard::DndDestinationRectangles,
    ) {
        if let Some(child_tree) = tree.children.first() {
            self.content.as_widget().drag_destinations(child_tree, layout, renderer, dnd_rectangles);
        }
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
        let state = tree.state.downcast_mut::<HoverGateState>();
        let mut pass_real_cursor = state.live;

        match event {
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                if state.on_move(*position) {
                    pass_real_cursor = true;
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::WheelScrolled { .. }) => {
                // Rows moving under a still pointer must not light up until the pointer moves.
                if state.live {
                    state.live = false;
                    shell.request_redraw();
                }
                state.anchor = cursor.position();
                // Scrollable children still need the real cursor to accept wheel input.
                pass_real_cursor = true;
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                if state.live || state.pressed {
                    state.live = false;
                    state.pressed = false;
                    shell.request_redraw();
                }
                state.anchor = None;
                pass_real_cursor = false;
            }
            Event::Mouse(mouse::Event::ButtonPressed(_)) => {
                state.pressed = cursor.is_over(layout.bounds());
                pass_real_cursor = true;
            }
            Event::Mouse(mouse::Event::ButtonReleased(_)) => {
                state.pressed = false;
                pass_real_cursor = true;
            }
            Event::Touch(_) => {
                pass_real_cursor = true;
            }
            _ => {}
        }

        let child_cursor = if pass_real_cursor { cursor } else { mouse::Cursor::Unavailable };
        if let Some(child_tree) = tree.children.first_mut() {
            self.content.as_widget_mut().update(
                child_tree,
                event,
                layout,
                child_cursor,
                renderer,
                clipboard,
                shell,
                viewport,
            );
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
        let state = tree.state.downcast_ref::<HoverGateState>();
        let child_cursor = if state.live { cursor } else { mouse::Cursor::Unavailable };
        tree.children.first().map_or(mouse::Interaction::None, |child_tree| {
            self.content.as_widget().mouse_interaction(
                child_tree,
                layout,
                child_cursor,
                viewport,
                renderer,
            )
        })
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        let said = tree.children.first().map(|tree| self.content.as_widget().a11y_nodes(layout, tree, cursor));
        said.unwrap_or_else(cosmic::iced_accessibility::A11yTree::unsaid)
    }

    /// lume: what is in it covers, and it does not.
    #[cfg(feature = "a11y")]
    fn a11y_covers(
        &self,
        layout: Layout<'_>,
        state: &Tree,
        out: &mut Vec<cosmic::iced_accessibility::Over>,
    ) {
        if let Some(state) = state.children.first() {
            self.content.as_widget().a11y_covers(layout, state, out);
        }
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
        let state = tree.state.downcast_ref::<HoverGateState>();
        let child_cursor =
            if state.live || state.pressed { cursor } else { mouse::Cursor::Unavailable };
        if let Some(child_tree) = tree.children.first() {
            self.content.as_widget().draw(
                child_tree,
                renderer,
                theme,
                style,
                layout,
                child_cursor,
                viewport,
            );
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        tree.children.first_mut().and_then(|child_tree| {
            self.content.as_widget_mut().overlay(
                child_tree,
                layout,
                renderer,
                viewport,
                translation,
            )
        })
    }
}

impl<'a, M: 'a> From<HoverGate<'a, M>> for Element<'a, M> {
    fn from(gate: HoverGate<'a, M>) -> Self {
        Element::new(gate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_gate_requires_four_px_travel() {
        let mut s = HoverGateState::default();
        assert!(!s.live);
        // First seen position only anchors; never activates hover.
        assert!(!s.on_move(Point::new(10.0, 20.0)));
        assert!(!s.live);
        // 3 px total travel is still under threshold.
        assert!(!s.on_move(Point::new(12.0, 21.0)));
        assert!(!s.live);
        // 4 px Manhattan travel wakes hover.
        assert!(s.on_move(Point::new(12.0, 22.0)));
        assert!(s.live);
        // Subsequent moves do not re-trigger wake.
        assert!(!s.on_move(Point::new(20.0, 30.0)));
        assert!(s.live);
    }
}
